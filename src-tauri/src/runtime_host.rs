//! P16-B external agent runtime host.
//!
//! Contract: `data/decisions/0018-p16-external-runtime.md` §1–§6 and
//! `data/SPEC-v2.md` §3.3 (`agent_runtime`).
//!
//! This host only wires processes and events. All descriptor validation,
//! detection rules, screen compilation, state arbitration and resumable
//! metadata live in `witcode_core::agent_runtime` (P16-A):
//!
//! - descriptors from `test/runtimes/*/descriptor.json` and
//!   `<data>/runtimes/*.json` are parsed and validated by core;
//! - `detect` is core's pure function over the `tasklist` image list + env;
//! - screen rules are compiled once per pane and evaluated per output line;
//! - `StateArbiter` owns the decision chain and `explain()`;
//! - `<data>/runtimes/sessions.json` is owned by `RuntimeSessionStore`
//!   (atomic writes, pane-keyed, pinned protection) and resume planning uses
//!   `plan_resume`.
//!
//! Security: the PTY is not a sandbox. Every launch and every text send goes
//! through an `always_ask` `ApprovalSubject::Command` bound to the exact argv
//! (send text includes the runtime id and text in the hashed subject). No
//! runtime status authorizes auto-send; `RuntimeStatus::permits_auto_send()`
//! is always false and the host still asks.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;
use witcode_core::agent_runtime::{
    arbitrate, detect, is_valid_rule_id, parse_osc_signal, plan_resume, strip_osc_sequences,
    AgentRuntimeDescriptor, CompiledScreenManifest, ResumeKind, ResumeOutcome,
    ResumeUnavailableReason, RuntimeDecision, RuntimeSessionMeta, RuntimeSessionStore,
    RuntimeStatus, StateArbiter, StateSignal, StateSource, UpsertOutcome,
    SESSION_REF_PLACEHOLDER,
};
use witcode_core::approval::{
    ApprovalAnswerer, ApprovalAuditEvent, ApprovalAuditKind, ApprovalContext, ApprovalOutcome,
    ApprovalPolicy, ApprovalRequest, ApprovalService, ApprovalSubject, AuditError, AuditSink,
    Capability,
};
use witcode_core::events::EventRegistry;
use witcode_core::projection::{ProjectionHub, ProjectionMessage};
use witcode_core::session::SessionStore;

use crate::host::{ApprovalBridge, UiAnswerer};

// ---------------------------------------------------------------------------
// Events (core owns the closed-set kinds)
// ---------------------------------------------------------------------------

const RUNTIME_STARTED: &str = EventRegistry::RUNTIME_STARTED;
const RUNTIME_EXITED: &str = EventRegistry::RUNTIME_EXITED;
const RUNTIME_STATE_CHANGED: &str = EventRegistry::RUNTIME_STATE_CHANGED;
const RUNTIME_OUTPUT: &str = EventRegistry::RUNTIME_OUTPUT;
const RUNTIME_SEND_BLOCKED: &str = EventRegistry::RUNTIME_SEND_BLOCKED;
const RUNTIME_RESUMED: &str = EventRegistry::RUNTIME_RESUMED;
const RUNTIME_RESUME_UNAVAILABLE: &str = EventRegistry::RUNTIME_RESUME_UNAVAILABLE;

/// Receives runtime events. The desktop implementation also appends the event
/// to the current session log; tests use an in-memory recorder.
pub(crate) trait RuntimeEventSink: Send + Sync {
    /// Emits one event (`kind` is a `runtime/*` kind).
    fn emit(&self, kind: &str, payload: Value);

    /// Installs the Tauri app handle once it exists (no-op in tests).
    fn attach_app(&self, _app: AppHandle) {}
}

/// Desktop event sink: Tauri event + session log + projection broadcast.
pub(crate) struct HostRuntimeEvents {
    app: Mutex<Option<AppHandle>>,
    store: Arc<Mutex<SessionStore>>,
    hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
    subscribers: Arc<Mutex<HashMap<String, Vec<Channel<ProjectionMessage>>>>>,
    current_session: Arc<Mutex<Option<String>>>,
}

impl HostRuntimeEvents {
    pub(crate) fn new(
        store: Arc<Mutex<SessionStore>>,
        hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
        subscribers: Arc<Mutex<HashMap<String, Vec<Channel<ProjectionMessage>>>>>,
        current_session: Arc<Mutex<Option<String>>>,
    ) -> Self {
        Self {
            app: Mutex::new(None),
            store,
            hubs,
            subscribers,
            current_session,
        }
    }

    fn append_session_event(&self, kind: &str, payload: Value) {
        use witcode_core::events::Event;
        use witcode_core::session::paths::is_valid_session_id;

        let Some(session_id) = lock(&self.current_session).clone() else {
            return;
        };
        if !is_valid_session_id(&session_id) {
            return;
        }
        let event = match Event::new_session(&session_id, kind, payload) {
            Ok(event) => event,
            Err(error) => {
                eprintln!("witcode: failed to build {kind}: {error}");
                return;
            }
        };
        let stored = {
            let store = lock(&self.store);
            match store.append(event) {
                Ok(stored) => stored,
                Err(error) => {
                    eprintln!("witcode: failed to append {kind}: {error}");
                    return;
                }
            }
        };
        let delta = {
            let mut hubs = lock(&self.hubs);
            hubs.get_mut(&session_id)
                .and_then(|hub| hub.apply(stored).ok().flatten())
        };
        if let Some(delta) = delta {
            self.broadcast(&session_id, ProjectionMessage::Delta(delta));
        }
    }

    fn broadcast(&self, session_id: &str, message: ProjectionMessage) {
        let channels: Vec<Channel<ProjectionMessage>> = {
            let subscribers = lock(&self.subscribers);
            subscribers
                .get(session_id)
                .map(|list| list.to_vec())
                .unwrap_or_default()
        };
        if channels.is_empty() {
            return;
        }

        let mut failed = Vec::new();
        for channel in &channels {
            if channel.send(message.clone()).is_err() {
                failed.push(channel.id());
            }
        }
        if failed.is_empty() {
            return;
        }

        let mut subscribers = lock(&self.subscribers);
        if let Some(list) = subscribers.get_mut(session_id) {
            list.retain(|channel| !failed.contains(&channel.id()));
        }
    }
}

impl RuntimeEventSink for HostRuntimeEvents {
    fn emit(&self, kind: &str, payload: Value) {
        if let Some(app) = lock(&self.app).as_ref() {
            if let Err(error) = app.emit(kind, payload.clone()) {
                eprintln!("witcode: failed to emit {kind}: {error}");
            }
        }
        self.append_session_event(kind, payload);
    }

    fn attach_app(&self, app: AppHandle) {
        *lock(&self.app) = Some(app);
    }
}

// ---------------------------------------------------------------------------
// Approval gate
// ---------------------------------------------------------------------------

/// Closed-set outcome of a runtime approval gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimeApproval {
    /// Exactly this action may run once.
    Allowed,
    /// The user rejected it.
    Rejected,
    /// The prompt was withdrawn or timed out.
    Cancelled,
    /// No answerer could decide.
    Unavailable,
}

impl RuntimeApproval {
    fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
        }
    }

    fn allowed(self) -> bool {
        self == Self::Allowed
    }
}

/// Approval port used by the runtime host.
pub(crate) trait RuntimeApprover: Send + Sync {
    /// Approves spawning `argv` in `cwd` for `descriptor_id`.
    fn approve_launch(
        &self,
        session_id: Option<&str>,
        descriptor_id: &str,
        argv: &[String],
        cwd: &str,
    ) -> RuntimeApproval;

    /// Approves writing `text` to `runtime_id`'s PTY stdin.
    fn approve_send(
        &self,
        session_id: Option<&str>,
        runtime_id: &str,
        text: &str,
        cwd: &str,
    ) -> RuntimeApproval;
}

struct RuntimeApprovalAudit {
    events: Arc<dyn RuntimeEventSink>,
}

impl AuditSink for RuntimeApprovalAudit {
    fn write(&self, event: &ApprovalAuditEvent) -> Result<(), AuditError> {
        let kind = match event.event {
            ApprovalAuditKind::Asked => "approval/asked",
            ApprovalAuditKind::Decided => "approval/decided",
        };
        let payload = serde_json::to_value(event)
            .map_err(|err| AuditError::Rejected(format!("audit serialization: {err}")))?;
        self.events.emit(kind, payload);
        Ok(())
    }
}

/// Desktop approval gate backed by the existing `approval_answer` flow.
pub(crate) struct UiRuntimeApprover {
    bridge: Arc<ApprovalBridge>,
    events: Arc<dyn RuntimeEventSink>,
}

impl UiRuntimeApprover {
    pub(crate) fn new(bridge: Arc<ApprovalBridge>, events: Arc<dyn RuntimeEventSink>) -> Self {
        Self { bridge, events }
    }

    fn evaluate(
        &self,
        session_id: Option<&str>,
        subject: ApprovalSubject,
        reason: String,
    ) -> RuntimeApproval {
        let correlation_id = Uuid::now_v7().to_string();
        let request =
            ApprovalRequest::new("witcode-runtime-host", &correlation_id, subject, reason)
                .with_always_ask()
                .with_capability(Capability::Shell);
        let answerer: Arc<dyn ApprovalAnswerer> = Arc::new(UiAnswerer::new(
            Arc::clone(&self.bridge),
            session_id.unwrap_or_default(),
        ));
        let audit: Arc<dyn AuditSink> = Arc::new(RuntimeApprovalAudit {
            events: Arc::clone(&self.events),
        });
        let service =
            ApprovalService::with_answerers(ApprovalPolicy::default(), vec![answerer], audit);
        map_outcome(
            service
                .evaluate(&request, &ApprovalContext::interactive(), &[])
                .outcome,
        )
    }
}

fn map_outcome(outcome: ApprovalOutcome) -> RuntimeApproval {
    match outcome {
        ApprovalOutcome::AllowedOnce => RuntimeApproval::Allowed,
        ApprovalOutcome::Rejected => RuntimeApproval::Rejected,
        ApprovalOutcome::Cancelled => RuntimeApproval::Cancelled,
        ApprovalOutcome::Unavailable => RuntimeApproval::Unavailable,
    }
}

/// Builds the fail-closed send-text approval subject.
///
/// `argv` carries both the runtime id and the text, so the subject hash (used
/// as `args_hash`) binds the approval to exactly this runtime and text.
fn send_subject(runtime_id: &str, text: &str, cwd: &str) -> ApprovalSubject {
    ApprovalSubject::Command {
        argv: vec![
            "witcode-runtime-send-text".to_owned(),
            runtime_id.to_owned(),
            text.to_owned(),
        ],
        cwd: cwd.to_owned(),
        call_id: None,
    }
}

impl RuntimeApprover for UiRuntimeApprover {
    fn approve_launch(
        &self,
        session_id: Option<&str>,
        descriptor_id: &str,
        argv: &[String],
        cwd: &str,
    ) -> RuntimeApproval {
        let subject = ApprovalSubject::Command {
            argv: argv.to_vec(),
            cwd: cwd.to_owned(),
            call_id: None,
        };
        self.evaluate(
            session_id,
            subject,
            format!("启动外部运行时 `{descriptor_id}`（PTY，非沙箱）"),
        )
    }

    fn approve_send(
        &self,
        session_id: Option<&str>,
        runtime_id: &str,
        text: &str,
        cwd: &str,
    ) -> RuntimeApproval {
        // The audit sink stores hashes only; the text itself never lands in
        // `approval/asked|decided`.
        let subject = send_subject(runtime_id, text, cwd);
        self.evaluate(
            session_id,
            subject,
            format!("向外部运行时 `{runtime_id}` 发送文本"),
        )
    }
}

// ---------------------------------------------------------------------------
// Descriptor discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum DescriptorSource {
    Builtin,
    User,
}

#[derive(Debug, Clone)]
struct LoadedDescriptor {
    descriptor: AgentRuntimeDescriptor,
    source: DescriptorSource,
    path: PathBuf,
}

impl LoadedDescriptor {
    fn dir(&self) -> PathBuf {
        self.path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

fn discover_builtin_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("WITCODE_RUNTIME_DIR") {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            return Some(path);
        }
    }
    // Development/source checkout: `src-tauri/../test/runtimes`. Packaged
    // builds can set `WITCODE_RUNTIME_DIR` or ship `<exe>/runtimes`.
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test")
        .join("runtimes");
    if source.is_dir() {
        return Some(source);
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("runtimes")))
        .filter(|dir| dir.is_dir())
}

fn load_descriptor_file(path: &Path) -> Result<AgentRuntimeDescriptor, String> {
    let raw = std::fs::read_to_string(path).map_err(|error| format!("读取失败：{error}"))?;
    let descriptor: AgentRuntimeDescriptor =
        serde_json::from_str(&raw).map_err(|error| format!("JSON 解析失败：{error}"))?;
    descriptor.validate().map_err(|error| error.to_string())?;
    Ok(descriptor)
}

/// Lists image names via `tasklist` (Windows) or `ps` (Unix), lowercase.
fn list_process_names() -> Result<Vec<String>, String> {
    #[cfg(windows)]
    let output = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .map_err(|err| format!("执行 tasklist 失败：{err}"))?;
    #[cfg(not(windows))]
    let output = std::process::Command::new("ps")
        .args(["-eo", "comm="])
        .output()
        .map_err(|err| format!("执行 ps 失败：{err}"))?;
    if !output.status.success() {
        return Err(format!("进程列表命令退出码 {:?}", output.status.code()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut names = Vec::new();
    #[cfg(windows)]
    for line in text.lines() {
        let Some(start) = line.find('"') else {
            continue;
        };
        let rest = &line[start + 1..];
        let Some(end) = rest.find('"') else {
            continue;
        };
        names.push(rest[..end].to_owned());
    }
    #[cfg(not(windows))]
    for line in text.lines() {
        if !line.trim().is_empty() {
            names.push(line.trim().to_owned());
        }
    }
    let mut normalized: Vec<String> = names
        .into_iter()
        .map(|name| normalize_process_name(&name))
        .filter(|name| !name.is_empty())
        .collect();
    normalized.sort();
    normalized.dedup();
    Ok(normalized)
}

fn normalize_process_name(name: &str) -> String {
    let file_name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_ascii_lowercase();
    file_name
        .strip_suffix(".exe")
        .unwrap_or(file_name.as_str())
        .to_owned()
}

fn env_map() -> BTreeMap<String, String> {
    std::env::vars()
        .map(|(key, _)| (key, String::new()))
        .collect()
}

fn env_hint_matched(descriptor: &AgentRuntimeDescriptor, env: &BTreeMap<String, String>) -> bool {
    descriptor.detect.env_hint.as_deref().is_some_and(|hint| {
        !hint.is_empty() && env.keys().any(|key| key.eq_ignore_ascii_case(hint))
    })
}

fn process_hit<'a>(
    descriptor: &AgentRuntimeDescriptor,
    processes: &'a [String],
) -> Option<&'a str> {
    descriptor.detect.process_names.iter().find_map(|wanted| {
        let wanted = normalize_process_name(wanted);
        if wanted.is_empty() {
            return None;
        }
        processes
            .iter()
            .find(|process| process.as_str() == wanted)
            .map(String::as_str)
    })
}

// ---------------------------------------------------------------------------
// Output ring
// ---------------------------------------------------------------------------

/// Per-runtime output cap (`1 MiB`, decision 0018 §4).
const RING_BYTES: usize = 1024 * 1024;
/// Longest single line kept in the ring.
const MAX_LINE_BYTES: usize = 64 * 1024;
/// Longest unterminated line buffered before it is flushed as a line.
const MAX_PARTIAL_BYTES: usize = 64 * 1024;
/// Truncated summary length for `runtime/output` events.
const OUTPUT_EVENT_BYTES: usize = 512;
/// Signals retained for arbitration (newest last).
const MAX_SIGNALS: usize = 64;

#[derive(Debug)]
struct RingLine {
    seq: u64,
    text: String,
}

#[derive(Debug, Default)]
struct LineRing {
    lines: VecDeque<RingLine>,
    next_seq: u64,
    first_seq: u64,
    bytes: usize,
}

impl LineRing {
    /// Starts a ring whose next sequence continues a persisted transcript.
    fn resumed(next_seq: u64) -> Self {
        Self {
            lines: VecDeque::new(),
            next_seq,
            first_seq: next_seq,
            bytes: 0,
        }
    }

    fn push(&mut self, line: &str) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let text = truncate_utf8(line, MAX_LINE_BYTES).to_owned();
        self.bytes = self.bytes.saturating_add(text.len() + 1);
        self.lines.push_back(RingLine { seq, text });
        while self.bytes > RING_BYTES && self.lines.len() > 1 {
            if let Some(removed) = self.lines.pop_front() {
                self.bytes = self.bytes.saturating_sub(removed.text.len() + 1);
                self.first_seq = removed.seq.saturating_add(1);
            }
        }
        seq
    }

    /// Returns `(joined text, next_seq, first_seq, truncated)`.
    fn since(&self, since_seq: u64) -> (String, u64, u64, bool) {
        let truncated = since_seq < self.first_seq;
        let text = self
            .lines
            .iter()
            .filter(|line| line.seq >= since_seq)
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        (text, self.next_seq, self.first_seq, truncated)
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

// ---------------------------------------------------------------------------
// Transcript persistence (decision 0020 §5)
// ---------------------------------------------------------------------------

/// Single transcript file cap before rotation to `<pane>.jsonl.1`.
const TRANSCRIPT_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Transcript file suffix, appended to the pane id.
const TRANSCRIPT_SUFFIX: &str = ".jsonl";
/// Rotated transcript suffix, appended after [`TRANSCRIPT_SUFFIX`].
const TRANSCRIPT_ROTATED_SUFFIX: &str = ".1";

/// One persisted output line: `{seq,ts,line}`.
#[derive(Debug, Serialize, Deserialize)]
struct TranscriptRecord {
    seq: u64,
    ts: u64,
    line: String,
}

/// Persisted + in-memory transcript lines keyed by sequence number.
#[derive(Debug, Default)]
struct TranscriptHistory {
    lines: BTreeMap<u64, String>,
}

impl TranscriptHistory {
    fn first_seq(&self) -> Option<u64> {
        self.lines.keys().next().copied()
    }

    fn last_seq(&self) -> Option<u64> {
        self.lines.keys().next_back().copied()
    }
}

/// Appends `{seq,ts,line}` JSONL records and rotates at a size cap.
#[derive(Debug)]
struct TranscriptWriter {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
    limit: u64,
}

impl TranscriptWriter {
    /// Opens (creating parent directories) the transcript for `path`.
    fn open(path: PathBuf) -> Self {
        Self::open_with_limit(path, TRANSCRIPT_MAX_BYTES)
    }

    fn open_with_limit(path: PathBuf, limit: u64) -> Self {
        if let Some(parent) = path.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                eprintln!(
                    "witcode: failed to create transcript dir {}: {error}",
                    parent.display()
                );
            }
        }
        let mut writer = Self {
            path,
            file: None,
            bytes: 0,
            limit,
        };
        writer.reopen();
        writer
    }

    /// A writer that drops every record (used when the pane id cannot map to a
    /// safe file name). PTY output keeps working.
    fn disabled() -> Self {
        Self {
            path: PathBuf::new(),
            file: None,
            bytes: 0,
            limit: TRANSCRIPT_MAX_BYTES,
        }
    }

    /// Opens the current file for append and refreshes the byte count.
    fn reopen(&mut self) {
        match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            Ok(file) => {
                self.bytes = std::fs::metadata(&self.path).map(|meta| meta.len()).unwrap_or(0);
                self.file = Some(file);
            }
            Err(error) => {
                eprintln!(
                    "witcode: failed to open transcript {}: {error}",
                    self.path.display()
                );
                self.file = None;
            }
        }
    }

    /// Appends one line, rotating first when the next record would exceed the
    /// cap. Write failures are logged and disable further writes for this pane
    /// (PTY output must never be blocked by disk problems).
    fn append(&mut self, seq: u64, line: &str, ts: u64) {
        let record = TranscriptRecord {
            seq,
            ts,
            line: line.to_owned(),
        };
        let Ok(mut encoded) = serde_json::to_vec(&record) else {
            return;
        };
        encoded.push(b'\n');
        let encoded_len = u64::try_from(encoded.len()).unwrap_or(u64::MAX);
        if self.bytes > 0 && self.bytes.saturating_add(encoded_len) > self.limit {
            self.rotate();
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        match file.write_all(&encoded).and_then(|()| file.flush()) {
            Ok(()) => {
                self.bytes = self.bytes.saturating_add(encoded_len);
            }
            Err(error) => {
                eprintln!(
                    "witcode: failed to append transcript {}: {error}",
                    self.path.display()
                );
                self.file = None;
            }
        }
    }

    /// Moves the current file to `<path>.1` and starts a new one.
    fn rotate(&mut self) {
        self.file = None;
        let rotated = rotated_transcript_path(&self.path);
        let _ = std::fs::remove_file(&rotated);
        if let Err(error) = std::fs::rename(&self.path, &rotated) {
            eprintln!(
                "witcode: failed to rotate transcript {}: {error}",
                self.path.display()
            );
        }
        self.reopen();
    }
}

fn rotated_transcript_path(path: &Path) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(TRANSCRIPT_ROTATED_SUFFIX);
    PathBuf::from(value)
}

/// Rejects path components that could escape the transcript directory.
fn is_safe_path_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value.len() <= 128
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
}

fn transcript_dir(root: &Path, runtime_id: &str) -> Result<PathBuf, String> {
    if !is_safe_path_component(runtime_id) {
        return Err(format!("无效的运行时 id：{runtime_id}"));
    }
    Ok(root
        .join("runtimes")
        .join("transcripts")
        .join(runtime_id))
}

fn transcript_path(root: &Path, runtime_id: &str, pane_id: &str) -> Result<PathBuf, String> {
    if !is_safe_path_component(pane_id) {
        return Err(format!("无效的 pane id：{pane_id}"));
    }
    let mut path = transcript_dir(root, runtime_id)?;
    path.push(format!("{pane_id}{TRANSCRIPT_SUFFIX}"));
    Ok(path)
}

fn read_transcript_file(path: &Path, history: &mut TranscriptHistory) {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return,
    };
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else {
            break;
        };
        let Ok(record) = serde_json::from_str::<TranscriptRecord>(&line) else {
            continue;
        };
        history.lines.insert(record.seq, record.line);
    }
}

/// Reads `.1` (older) then the current file; duplicate seqs keep the newer
/// record. Invalid runtime/pane ids yield an empty history (no path access).
fn read_transcript(root: &Path, runtime_id: &str, pane_id: &str) -> TranscriptHistory {
    let mut history = TranscriptHistory::default();
    let Ok(path) = transcript_path(root, runtime_id, pane_id) else {
        return history;
    };
    read_transcript_file(&rotated_transcript_path(&path), &mut history);
    read_transcript_file(&path, &mut history);
    history
}

fn transcript_last_seq(root: &Path, runtime_id: &str, pane_id: &str) -> Option<u64> {
    read_transcript(root, runtime_id, pane_id).last_seq()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// PTY cursor queries
// ---------------------------------------------------------------------------

/// Detects ConPTY cursor-position requests (`ESC[6n`) that arrive split
/// across reads. The terminal emulator (us) must answer them or ConPTY
/// stalls before the agent produces output.
#[derive(Default)]
struct CursorQueryDetector {
    carry: Vec<u8>,
}

impl CursorQueryDetector {
    const PATTERN: &'static [u8] = b"\x1b[6n";

    fn scan(&mut self, chunk: &[u8]) -> usize {
        let mut data = Vec::with_capacity(self.carry.len() + chunk.len());
        data.extend_from_slice(&self.carry);
        data.extend_from_slice(chunk);

        let mut count = 0;
        let mut index = 0;
        while index + Self::PATTERN.len() <= data.len() {
            if &data[index..index + Self::PATTERN.len()] == Self::PATTERN {
                count += 1;
                index += Self::PATTERN.len();
            } else {
                index += 1;
            }
        }

        let keep = (Self::PATTERN.len() - 1).min(data.len());
        self.carry.clear();
        self.carry.extend_from_slice(&data[data.len() - keep..]);
        count
    }
}

// ---------------------------------------------------------------------------
// Live pane
// ---------------------------------------------------------------------------

struct ChildSlot {
    child: Box<dyn Child + Send + Sync>,
    exited: bool,
    exit_code: Option<i32>,
}

struct PaneRuntime {
    sources: Vec<StateSource>,
    screen: Option<CompiledScreenManifest>,
    resume: Option<witcode_core::agent_runtime::ResumeSpec>,
}

struct PaneState {
    arbiter: StateArbiter,
    signals: Vec<StateSignal>,
    visible_approval: bool,
    /// Last signal timestamp; guarantees strictly increasing observation times
    /// so back-to-back hook/OSC reports keep "newest wins" ordering.
    last_signal_ms: u64,
    native_ref: Option<String>,
    exited: bool,
    exit_code: Option<i32>,
}

struct RuntimePane {
    /// Descriptor id; also the `runtimeId` exposed to the UI.
    runtime_id: String,
    pane_id: String,
    cwd: String,
    descriptor: PaneRuntime,
    child: Mutex<ChildSlot>,
    writer: Mutex<Box<dyn Write + Send>>,
    _master: Mutex<Box<dyn MasterPty + Send>>,
    ring: Mutex<LineRing>,
    transcript: Mutex<TranscriptWriter>,
    partial: Mutex<Vec<u8>>,
    cursor_queries: Mutex<CursorQueryDetector>,
    state: Mutex<PaneState>,
    events: Arc<dyn RuntimeEventSink>,
    store: Arc<Mutex<RuntimeSessionStore>>,
    last_status: Arc<Mutex<HashMap<String, String>>>,
    resume_unavailable: Arc<Mutex<HashSet<String>>>,
    finished: AtomicBool,
}

impl RuntimePane {
    fn initial_state(runtime: &PaneRuntime) -> PaneState {
        let now = now_ms();
        let signals = if runtime.sources.contains(&StateSource::Process) {
            vec![
                StateSignal::new(StateSource::Process, RuntimeStatus::Working, now)
                    .with_evidence("process started"),
            ]
        } else {
            Vec::new()
        };
        let mut arbiter = StateArbiter::new();
        let _ = arbiter.observe(&signals, true, false, now);
        PaneState {
            arbiter,
            signals,
            visible_approval: false,
            last_signal_ms: now,
            native_ref: None,
            exited: false,
            exit_code: None,
        }
    }

    fn decision(&self) -> RuntimeDecision {
        lock(&self.state)
            .arbiter
            .current()
            .cloned()
            .unwrap_or_else(|| arbitrate(&[], true, false))
    }

    fn poll_exit(&self) -> Option<i32> {
        let mut child = lock(&self.child);
        if child.exited {
            return child.exit_code;
        }
        match child.child.try_wait() {
            Ok(Some(status)) => {
                child.exited = true;
                child.exit_code = Some(status.exit_code() as i32);
                child.exit_code
            }
            Ok(None) => None,
            Err(_) => {
                child.exited = true;
                None
            }
        }
    }

    fn is_exited(&self) -> bool {
        let _ = self.poll_exit();
        self.finished.load(Ordering::SeqCst) || lock(&self.state).exited
    }

    fn handle_chunk(&self, chunk: &[u8]) {
        let queries = lock(&self.cursor_queries).scan(chunk);
        if queries > 0 {
            let mut writer = lock(&self.writer);
            for _ in 0..queries {
                let _ = writer.write_all(b"\x1b[1;1R");
            }
            let _ = writer.flush();
        }

        let mut lines = Vec::new();
        {
            let mut partial = lock(&self.partial);
            partial.extend_from_slice(chunk);
            while let Some(position) = partial.iter().position(|byte| *byte == b'\n') {
                let mut raw: Vec<u8> = partial.drain(..=position).collect();
                raw.pop();
                lines.push(String::from_utf8_lossy(&raw).into_owned());
            }
            if partial.len() > MAX_PARTIAL_BYTES {
                let raw = std::mem::take(&mut *partial);
                lines.push(String::from_utf8_lossy(&raw).into_owned());
            }
        }
        for line in lines {
            self.handle_line(&line);
        }
    }

    fn handle_line(&self, line: &str) {
        let line = line.trim_end_matches('\r');
        let observed_at = now_ms();
        // External OSC reports are parsed first; the control envelope itself is
        // never part of the transcript (decision 0020 §4).
        if let Some(signal) = parse_osc_signal(line, observed_at) {
            self.apply_signal(signal, None, true);
        }
        let line = strip_osc_sequences(line);
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            return;
        }
        let seq = lock(&self.ring).push(line);
        lock(&self.transcript).append(seq, line, observed_at);
        self.events.emit(
            RUNTIME_OUTPUT,
            json!({
                "runtimeId": self.runtime_id,
                "paneId": self.pane_id,
                "seq": seq,
                "text": truncate_utf8(line, OUTPUT_EVENT_BYTES),
            }),
        );
        self.note_session_ref(line);
        self.apply_screen_rules(line);
    }

    fn note_session_ref(&self, line: &str) {
        static SESSION_REF: OnceLock<Regex> = OnceLock::new();
        let regex = SESSION_REF.get_or_init(|| {
            Regex::new(r"(?i)session_ref\s*=\s*([A-Za-z0-9._:/@-]+)")
                .expect("session_ref pattern is valid")
        });
        if let Some(captures) = regex.captures(line) {
            let Some(value) = captures.get(1).map(|capture| capture.as_str().to_owned()) else {
                return;
            };
            let changed = {
                let mut state = lock(&self.state);
                if state.native_ref.as_deref() == Some(value.as_str()) {
                    false
                } else {
                    state.native_ref = Some(value);
                    true
                }
            };
            if changed {
                self.refresh_meta();
            }
        }
        if line.to_ascii_lowercase().contains("resume")
            && line.to_ascii_lowercase().contains("unavailable")
        {
            let already = {
                let mut unavailable = lock(&self.resume_unavailable);
                !unavailable.insert(self.pane_id.clone())
            };
            if !already {
                self.events.emit(
                    RUNTIME_RESUME_UNAVAILABLE,
                    json!({
                        "runtimeId": self.runtime_id,
                        "paneId": self.pane_id,
                        "reason": "agent-reported",
                        "evidence": truncate_utf8(line, OUTPUT_EVENT_BYTES),
                    }),
                );
            }
        }
    }

    fn apply_screen_rules(&self, line: &str) {
        let Some(screen) = &self.descriptor.screen else {
            return;
        };
        let Some(signal) = screen.evaluate_screen(line, now_ms()) else {
            return;
        };
        let visible = signal.status == RuntimeStatus::Blocked;
        self.apply_signal(signal, Some(visible), false);
    }

    /// Injects one signal into the pane arbiter and emits
    /// `runtime/state-changed`.
    ///
    /// `visible_override` updates the screen-derived visible-approval flag;
    /// hook/OSC producers pass `None`. `always_emit` is used for external
    /// producer signals so every accepted report is visible in the session
    /// log (audit), even when the effective status is unchanged.
    fn apply_signal(
        &self,
        mut signal: StateSignal,
        visible_override: Option<bool>,
        always_emit: bool,
    ) -> RuntimeDecision {
        let previous;
        let (change, decision);
        {
            let mut state = lock(&self.state);
            previous = state.arbiter.current().map(|current| current.status);
            // Strictly increasing timestamps keep same-priority ordering
            // deterministic for back-to-back reports within one millisecond.
            let observed_at = now_ms().max(state.last_signal_ms.saturating_add(1));
            signal.observed_at_ms = observed_at;
            state.last_signal_ms = observed_at;
            if let Some(visible) = visible_override {
                state.visible_approval = visible;
            }
            state.signals.push(signal);
            while state.signals.len() > MAX_SIGNALS {
                state.signals.remove(0);
            }
            let signals = state.signals.clone();
            let visible = state.visible_approval;
            let update = state.arbiter.observe(&signals, true, visible, now_ms());
            change = update.change;
            decision = update.decision;
        }
        lock(&self.last_status).insert(self.pane_id.clone(), decision.status.as_str().to_owned());
        if always_emit || change.is_some() {
            self.events.emit(
                RUNTIME_STATE_CHANGED,
                json!({
                    "runtimeId": self.runtime_id,
                    "paneId": self.pane_id,
                    "from": previous.map(RuntimeStatus::as_str),
                    "to": decision.status.as_str(),
                    "source": decision.source.as_str(),
                    "ruleId": decision.rule_id,
                    "evidence": decision.evidence,
                }),
            );
        }
        decision
    }

    /// Marks the pane finished exactly once, records the exit and emits
    /// `runtime/exited`.
    fn finish(&self, exit_code: Option<i32>) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        let (change, decision) = {
            let mut state = lock(&self.state);
            state.exited = true;
            state.exit_code = exit_code;
            if self.descriptor.sources.contains(&StateSource::Process) {
                state.signals.push(
                    StateSignal::new(StateSource::Process, RuntimeStatus::Unknown, now_ms())
                        .with_evidence("process exited"),
                );
                while state.signals.len() > MAX_SIGNALS {
                    state.signals.remove(0);
                }
            }
            let signals = state.signals.clone();
            let visible = state.visible_approval;
            let update = state.arbiter.observe(&signals, true, visible, now_ms());
            (update.change, update.decision)
        };
        lock(&self.last_status).insert(self.pane_id.clone(), decision.status.as_str().to_owned());
        self.refresh_meta();
        if let Some(change) = change {
            self.events.emit(
                RUNTIME_STATE_CHANGED,
                json!({
                    "runtimeId": self.runtime_id,
                    "paneId": self.pane_id,
                    "from": change.from.map(RuntimeStatus::as_str),
                    "to": decision.status.as_str(),
                    "source": decision.source.as_str(),
                    "ruleId": decision.rule_id,
                    "evidence": decision.evidence,
                }),
            );
        }
        self.events.emit(
            RUNTIME_EXITED,
            json!({
                "runtimeId": self.runtime_id,
                "paneId": self.pane_id,
                "exitCode": exit_code,
            }),
        );
    }

    fn terminate(&self) -> Option<i32> {
        {
            let mut child = lock(&self.child);
            if !child.exited {
                let _ = child.child.kill();
                let mut code = None;
                for _ in 0..25 {
                    match child.child.try_wait() {
                        Ok(Some(status)) => {
                            code = Some(status.exit_code() as i32);
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(10)),
                        Err(_) => break,
                    }
                }
                child.exited = true;
                child.exit_code = child.exit_code.or(code);
            }
        }
        let code = self.poll_exit();
        self.finish(code);
        code
    }

    fn write_text(&self, text: &str) -> Result<(), String> {
        #[cfg(windows)]
        const ENTER: &[u8] = b"\r";
        #[cfg(not(windows))]
        const ENTER: &[u8] = b"\n";
        let mut writer = lock(&self.writer);
        writer
            .write_all(text.as_bytes())
            .and_then(|()| writer.write_all(ENTER))
            .and_then(|()| writer.flush())
            .map_err(|error| format!("写入运行时 stdin 失败：{error}"))
    }

    fn resume_argv(&self, reference: Option<&str>) -> Vec<String> {
        let (Some(resume), Some(reference)) = (self.descriptor.resume.as_ref(), reference) else {
            return Vec::new();
        };
        if reference.trim().is_empty() {
            return Vec::new();
        }
        resume
            .argv_template
            .iter()
            .map(|argument| argument.replace(SESSION_REF_PLACEHOLDER, reference))
            .collect()
    }

    /// Persists the latest native reference + resume argv through the core
    /// store. Pinned state is preserved by `RuntimeSessionStore::upsert`.
    fn refresh_meta(&self) {
        let native_ref = lock(&self.state).native_ref.clone();
        let resume_argv = self.resume_argv(native_ref.as_deref());
        let mut store = lock(&self.store);
        if let Some(meta) = store.get(&self.pane_id).cloned() {
            let mut meta = meta;
            meta.native_session_ref = native_ref;
            meta.resume_argv = resume_argv;
            let _ = store.upsert(meta);
        }
    }

    fn state_view(&self) -> RuntimeStateView {
        let pinned = lock(&self.store)
            .get(&self.pane_id)
            .map(|meta| meta.pinned)
            .unwrap_or(false);
        let resume_unavailable = lock(&self.resume_unavailable).contains(&self.pane_id);
        let state = lock(&self.state);
        let decision = state
            .arbiter
            .current()
            .cloned()
            .unwrap_or_else(|| arbitrate(&[], true, false));
        RuntimeStateView {
            runtime_id: self.runtime_id.clone(),
            pane_id: self.pane_id.clone(),
            status: decision.status.as_str().to_owned(),
            source: Some(decision.source.as_str().to_owned()),
            rule_id: decision.rule_id.clone(),
            evidence: decision.evidence.clone(),
            fallback: decision.fallback,
            explain: state.arbiter.explain(),
            running: !state.exited && !self.finished.load(Ordering::SeqCst),
            exited: state.exited,
            exit_code: state.exit_code,
            pinned,
            resume_unavailable,
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime host
// ---------------------------------------------------------------------------

/// External runtime host shared by every window/session.
pub(crate) struct RuntimeHost {
    data_root: PathBuf,
    builtin_dir: Option<PathBuf>,
    /// Live panes keyed by `pane_id` (descriptor id lives on the pane).
    panes: Mutex<HashMap<String, Arc<RuntimePane>>>,
    store: Arc<Mutex<RuntimeSessionStore>>,
    last_status: Arc<Mutex<HashMap<String, String>>>,
    resume_unavailable: Arc<Mutex<HashSet<String>>>,
    approver: Arc<dyn RuntimeApprover>,
    events: Arc<dyn RuntimeEventSink>,
}

impl RuntimeHost {
    /// Opens the host and the core `<data>/runtimes/sessions.json` store.
    pub(crate) fn open(
        data_root: &Path,
        builtin_dir: Option<PathBuf>,
        approver: Arc<dyn RuntimeApprover>,
        events: Arc<dyn RuntimeEventSink>,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(data_root.join("runtimes"))
            .map_err(|err| format!("创建运行时目录失败：{err}"))?;
        let store = RuntimeSessionStore::open(data_root)
            .map_err(|err| format!("打开运行时会话失败：{err}"))?;
        Ok(Self {
            data_root: data_root.to_path_buf(),
            builtin_dir: builtin_dir.or_else(discover_builtin_dir),
            panes: Mutex::new(HashMap::new()),
            store: Arc::new(Mutex::new(store)),
            last_status: Arc::new(Mutex::new(HashMap::new())),
            resume_unavailable: Arc::new(Mutex::new(HashSet::new())),
            approver,
            events,
        })
    }

    /// Installs the Tauri emitter used for `runtime/*` events.
    pub(crate) fn attach_app(&self, app: AppHandle) {
        self.events.attach_app(app);
    }

    fn load_descriptors(&self) -> (Vec<LoadedDescriptor>, Vec<String>) {
        let mut loaded: BTreeMap<String, LoadedDescriptor> = BTreeMap::new();
        let mut diagnostics = Vec::new();

        if let Some(dir) = &self.builtin_dir {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.path())
                        .collect()
                })
                .unwrap_or_default();
            entries.sort();
            for entry in entries {
                let path = entry.join("descriptor.json");
                if !path.is_file() {
                    continue;
                }
                match load_descriptor_file(&path) {
                    Ok(descriptor) => {
                        loaded.insert(
                            descriptor.id.clone(),
                            LoadedDescriptor {
                                descriptor,
                                source: DescriptorSource::Builtin,
                                path,
                            },
                        );
                    }
                    Err(error) => diagnostics.push(format!("{}: {error}", path.display())),
                }
            }
        }

        let user_dir = self.data_root.join("runtimes");
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&user_dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .collect()
            })
            .unwrap_or_default();
        entries.sort();
        for path in entries {
            if !path.is_file()
                || path.extension().and_then(|ext| ext.to_str()) != Some("json")
                || path.file_name().and_then(|name| name.to_str())
                    == Some(witcode_core::agent_runtime::SESSIONS_FILE_NAME)
            {
                continue;
            }
            match load_descriptor_file(&path) {
                Ok(descriptor) => {
                    // A user descriptor overrides a built-in descriptor with
                    // the same id (local customisation).
                    loaded.insert(
                        descriptor.id.clone(),
                        LoadedDescriptor {
                            descriptor,
                            source: DescriptorSource::User,
                            path,
                        },
                    );
                }
                Err(error) => diagnostics.push(format!("{}: {error}", path.display())),
            }
        }

        (loaded.into_values().collect(), diagnostics)
    }

    fn find_descriptor(&self, id: &str) -> Result<LoadedDescriptor, String> {
        let (loaded, diagnostics) = self.load_descriptors();
        loaded
            .into_iter()
            .find(|entry| entry.descriptor.id == id)
            .ok_or_else(|| {
                let mut message = format!("未知运行时描述符：{id}");
                if !diagnostics.is_empty() {
                    message.push_str(&format!("（{} 个描述符无效）", diagnostics.len()));
                }
                message
            })
    }

    /// Lists descriptors with their current detection result.
    pub(crate) fn descriptors(&self) -> Vec<RuntimeDescriptorView> {
        let (loaded, diagnostics) = self.load_descriptors();
        for diagnostic in diagnostics {
            eprintln!("witcode: ignoring runtime descriptor: {diagnostic}");
        }
        let processes = list_process_names().unwrap_or_default();
        let env = env_map();
        loaded
            .into_iter()
            .map(|entry| {
                let descriptor = &entry.descriptor;
                let detected = detect(descriptor, &processes, &env);
                let process_match = process_hit(descriptor, &processes).map(str::to_owned);
                let env_hit = env_hint_matched(descriptor, &env);
                let (resume_kind, resume_template) = match &descriptor.resume {
                    Some(resume) => (
                        Some(
                            match resume.kind {
                                ResumeKind::Id => "id",
                                ResumeKind::Path => "path",
                            }
                            .to_owned(),
                        ),
                        Some(resume.argv_template.clone()),
                    ),
                    None => (None, None),
                };
                RuntimeDescriptorView {
                    id: descriptor.id.clone(),
                    display_name: descriptor.label().to_owned(),
                    tags: descriptor.tags.clone(),
                    source: match entry.source {
                        DescriptorSource::Builtin => "builtin",
                        DescriptorSource::User => "user",
                    }
                    .to_owned(),
                    argv: descriptor.launch.argv.clone(),
                    cwd: descriptor.launch.cwd.clone(),
                    state_sources: descriptor
                        .state_sources
                        .iter()
                        .map(|source| source.as_str().to_owned())
                        .collect(),
                    detect_process_names: descriptor.detect.process_names.clone(),
                    env_hint: descriptor.detect.env_hint.clone(),
                    can_prompt: descriptor.capabilities.can_prompt,
                    can_approve: descriptor.capabilities.can_approve,
                    can_resume: descriptor.capabilities.can_resume,
                    can_stream_transcript: descriptor.capabilities.can_stream_transcript,
                    resume_kind,
                    resume_template,
                    detected,
                    detect_source: if process_match.is_some() {
                        Some("process".to_owned())
                    } else if env_hit {
                        Some("env_hint".to_owned())
                    } else {
                        None
                    },
                }
            })
            .collect()
    }

    /// Runs detection (`tasklist` process names + env hints) read-only.
    pub(crate) fn detect(&self) -> Vec<RuntimeDetectView> {
        let (loaded, _) = self.load_descriptors();
        let processes = list_process_names();
        let env = env_map();
        loaded
            .into_iter()
            .map(|entry| {
                let descriptor = &entry.descriptor;
                let env_hit = env_hint_matched(descriptor, &env);
                match &processes {
                    Ok(processes) => RuntimeDetectView {
                        runtime_id: descriptor.id.clone(),
                        display_name: descriptor.label().to_owned(),
                        detected: detect(descriptor, processes, &env),
                        process_match: process_hit(descriptor, processes).map(str::to_owned),
                        env_hint: descriptor.detect.env_hint.clone(),
                        env_hint_matched: env_hit,
                        error: None,
                    },
                    Err(error) => RuntimeDetectView {
                        runtime_id: descriptor.id.clone(),
                        display_name: descriptor.label().to_owned(),
                        detected: env_hit,
                        process_match: None,
                        env_hint: descriptor.detect.env_hint.clone(),
                        env_hint_matched: env_hit,
                        error: Some(error.clone()),
                    },
                }
            })
            .collect()
    }

    /// Launches a descriptor in `workspace`; approval is mandatory.
    pub(crate) fn launch(
        &self,
        session_id: Option<String>,
        descriptor_id: &str,
        workspace: &str,
        pane_id: Option<String>,
    ) -> Result<RuntimeLaunchView, String> {
        let loaded = self.find_descriptor(descriptor_id)?;
        let pane_id = pane_id
            .filter(|pane| !pane.trim().is_empty())
            .unwrap_or_else(|| format!("pane-{}", Uuid::now_v7()));
        RuntimeSessionMeta::new(
            &loaded.descriptor.id,
            crate::state::workspace_key(workspace),
            workspace,
            &pane_id,
        )
        .validate()
        .map_err(|error| format!("无效的 pane id：{error}"))?;

        if let Some(meta) = lock(&self.store).get(&pane_id) {
            if meta.pinned {
                return Err(format!("pane `{pane_id}` 已固定（pinned），不会被自动替换"));
            }
        }
        {
            let panes = lock(&self.panes);
            if panes
                .values()
                .any(|pane| pane.runtime_id == loaded.descriptor.id)
            {
                return Err(format!(
                    "运行时 `{}` 已在运行；P16 每个运行时只保留一个活动 pane",
                    loaded.descriptor.id
                ));
            }
            if panes.contains_key(&pane_id) {
                return Err(format!("pane `{pane_id}` 已有运行中的运行时"));
            }
        }

        let argv = loaded.descriptor.launch.argv.clone();
        self.spawn(SpawnRequest {
            session_id,
            loaded: &loaded,
            runtime_id: loaded.descriptor.id.clone(),
            pane_id,
            workspace: workspace.to_owned(),
            argv,
            start: StartKind::Launch,
            initial_ref: None,
            pinned: false,
            started_at: None,
            resume_argv: Vec::new(),
        })
    }

    /// Sends one line to a runtime's stdin after an explicit approval.
    pub(crate) fn send_text(
        &self,
        session_id: Option<String>,
        runtime_id: &str,
        text: &str,
    ) -> Result<RuntimeSendView, String> {
        let pane = self.require_pane(runtime_id)?;
        if pane.is_exited() {
            return Err("运行时已退出，无法发送文本".to_owned());
        }
        if text.trim().is_empty() {
            return Err("发送文本不能为空".to_owned());
        }
        if text.chars().count() > 8_192 {
            return Err("发送文本超过 8192 字符".to_owned());
        }
        if text.contains(['\r', '\n']) {
            return Err("发送文本不能包含换行".to_owned());
        }
        // Core guarantees this is always false; keep the explicit check so a
        // future status can never silently become an authorization.
        if pane.decision().permits_auto_send() {
            return Err("运行时状态不允许自动发送".to_owned());
        }

        let approval =
            self.approver
                .approve_send(session_id.as_deref(), runtime_id, text, &pane.cwd);
        if !approval.allowed() {
            self.events.emit(
                RUNTIME_SEND_BLOCKED,
                json!({
                    "runtimeId": runtime_id,
                    "paneId": pane.pane_id,
                    "outcome": approval.as_str(),
                    "reason": "approval-required",
                }),
            );
            return Ok(RuntimeSendView {
                runtime_id: runtime_id.to_owned(),
                pane_id: pane.pane_id.clone(),
                status: "rejected".to_owned(),
                outcome: approval.as_str().to_owned(),
            });
        }

        pane.write_text(text)?;
        Ok(RuntimeSendView {
            runtime_id: runtime_id.to_owned(),
            pane_id: pane.pane_id.clone(),
            status: "sent".to_owned(),
            outcome: "allowed".to_owned(),
        })
    }

    /// Injects a hook/OSC signal into a live pane (decision 0020 §4).
    ///
    /// `source` is limited to `hook|osc` and `status` to the frozen status
    /// vocabulary; unknown runtimes and invalid values fail closed. Accepted
    /// signals arbitrate normally (`hook`/`osc` outrank `screen`/`process`)
    /// and emit `runtime/state-changed`, which the host also appends to the
    /// session log as the audit trail.
    pub(crate) fn ingest_signal(
        &self,
        runtime_id: &str,
        source: &str,
        status: &str,
        rule_id: Option<String>,
        evidence: Option<String>,
    ) -> Result<RuntimeStateView, String> {
        let source = match source {
            "hook" => StateSource::Hook,
            "osc" => StateSource::Osc,
            other => {
                return Err(format!(
                    "无效的信号来源 `{other}`：仅允许 hook|osc"
                ))
            }
        };
        let status = RuntimeStatus::from_token(status)
            .ok_or_else(|| format!("无效的运行时状态 `{status}`"))?;
        let rule_id = normalize_rule_id(rule_id)?;
        let evidence = normalize_evidence(evidence)?;
        let pane = self.require_pane(runtime_id)?;

        let mut signal = StateSignal::new(source, status, now_ms());
        if let Some(rule_id) = rule_id {
            signal = signal.with_rule_id(rule_id);
        }
        if let Some(evidence) = evidence {
            signal = signal.with_evidence(evidence);
        }
        let _ = pane.apply_signal(signal, None, true);
        Ok(pane.state_view())
    }

    /// Sets the pinned flag for a live or stored pane.
    ///
    /// A pinned pane is never replaced by `runtime_launch`; `runtime_resume`
    /// is the explicit way to bring it back.
    pub(crate) fn pin(&self, runtime_id: &str, pinned: bool) -> Result<RuntimeSessionView, String> {
        let pane_id = self
            .live_pane(runtime_id)
            .map(|pane| pane.pane_id.clone())
            .or_else(|| self.stored_for_runtime(runtime_id).map(|meta| meta.pane_id))
            .ok_or_else(|| format!("运行时不存在：{runtime_id}"))?;
        lock(&self.store)
            .set_pinned(&pane_id, pinned)
            .map_err(|error| format!("更新 pin 失败：{error}"))?;
        let meta = lock(&self.store)
            .get(&pane_id)
            .cloned()
            .ok_or_else(|| format!("运行时 pane 不存在：{pane_id}"))?;
        Ok(self.session_view(meta))
    }

    /// Stores or clears the native session reference used by resume.
    ///
    /// An empty/`None` value clears the reference. A non-empty value must be
    /// valid for the descriptor's resume kind; invalid values are rejected and
    /// leave the stored reference untouched.
    pub(crate) fn set_native_session_ref(
        &self,
        runtime_id: &str,
        session_ref: Option<String>,
    ) -> Result<RuntimeSessionView, String> {
        let live = self.live_pane(runtime_id);
        let pane_id = live
            .as_ref()
            .map(|pane| pane.pane_id.clone())
            .or_else(|| self.stored_for_runtime(runtime_id).map(|meta| meta.pane_id))
            .ok_or_else(|| format!("运行时不存在：{runtime_id}"))?;
        let existing = lock(&self.store)
            .get(&pane_id)
            .cloned()
            .ok_or_else(|| format!("运行时 pane 不存在：{pane_id}"))?;

        let normalized = session_ref
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let resume_argv = match &normalized {
            None => Vec::new(),
            Some(value) => {
                let loaded = self.find_descriptor(&existing.runtime_id)?;
                let Some(resume) = loaded.descriptor.resume.as_ref() else {
                    return Err(format!(
                        "运行时 `{}` 未声明 resume，不能保存会话引用",
                        existing.runtime_id
                    ));
                };
                if let Err(error) =
                    witcode_core::agent_runtime::validate_session_ref(resume.kind, value)
                {
                    return Err(format!("会话引用无效：{error}"));
                }
                resume
                    .argv_template
                    .iter()
                    .map(|argument| argument.replace(SESSION_REF_PLACEHOLDER, value))
                    .collect()
            }
        };

        if let Some(pane) = &live {
            lock(&pane.state).native_ref = normalized.clone();
        }
        let mut meta = existing;
        meta.native_session_ref = normalized;
        meta.resume_argv = resume_argv;
        lock(&self.store)
            .upsert(meta.clone())
            .map_err(|error| format!("保存会话引用失败：{error}"))?;
        Ok(self.session_view(meta))
    }

    /// Returns the current arbitrated state + explain chain.
    pub(crate) fn state(&self, runtime_id: &str) -> Result<RuntimeStateView, String> {
        if let Some(pane) = self.live_pane(runtime_id) {
            return Ok(pane.state_view());
        }
        let Some(meta) = self.stored_for_runtime(runtime_id) else {
            return Err(format!("运行时不存在：{runtime_id}"));
        };
        let status = lock(&self.last_status)
            .get(&meta.pane_id)
            .cloned()
            .unwrap_or_else(|| "unknown".to_owned());
        Ok(RuntimeStateView {
            runtime_id: runtime_id.to_owned(),
            pane_id: meta.pane_id.clone(),
            status: status.clone(),
            source: None,
            rule_id: None,
            evidence: Some("no live pane".to_owned()),
            fallback: true,
            explain: format!("无活动 pane；上次状态 {status}"),
            running: false,
            exited: true,
            exit_code: None,
            pinned: meta.pinned,
            resume_unavailable: lock(&self.resume_unavailable).contains(&meta.pane_id),
        })
    }

    /// Returns output lines with `seq >= since_seq`.
    ///
    /// Live panes read the in-memory ring and fall back to the persisted
    /// transcript when the cursor predates the ring. Panes restored after a
    /// restart read the transcript only. Lines are deduplicated by sequence.
    pub(crate) fn output(
        &self,
        runtime_id: &str,
        since_seq: u64,
    ) -> Result<RuntimeOutputView, String> {
        let live = self.live_pane(runtime_id);
        let (pane_runtime_id, pane_id, exited, exit_code) = match &live {
            Some(pane) => (
                pane.runtime_id.clone(),
                pane.pane_id.clone(),
                pane.is_exited(),
                lock(&pane.state).exit_code,
            ),
            None => {
                let meta = self
                    .stored_for_runtime(runtime_id)
                    .ok_or_else(|| format!("运行时未在运行或不存在：{runtime_id}"))?;
                (meta.runtime_id, meta.pane_id, true, None)
            }
        };

        // Fast path: every requested line is still in the ring.
        if let Some(pane) = &live {
            let ring = lock(&pane.ring);
            let (text, next_seq, first_seq, truncated) = ring.since(since_seq);
            if !truncated {
                return Ok(RuntimeOutputView {
                    runtime_id: runtime_id.to_owned(),
                    pane_id: pane.pane_id.clone(),
                    text,
                    since_seq,
                    next_seq,
                    first_seq,
                    truncated: false,
                    exited,
                    exit_code,
                });
            }
        }

        let mut history = read_transcript(&self.data_root, &pane_runtime_id, &pane_id);
        let mut ring_next = 0;
        if let Some(pane) = &live {
            let ring = lock(&pane.ring);
            ring_next = ring.next_seq;
            for line in &ring.lines {
                history.lines.insert(line.seq, line.text.clone());
            }
        }

        let first_seq = history.first_seq().unwrap_or(0);
        let next_seq = history
            .last_seq()
            .map(|seq| seq.saturating_add(1))
            .unwrap_or(0)
            .max(ring_next);
        let text = history
            .lines
            .iter()
            .filter(|(seq, _)| **seq >= since_seq)
            .map(|(_, line)| line.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        Ok(RuntimeOutputView {
            runtime_id: runtime_id.to_owned(),
            pane_id,
            text,
            since_seq,
            next_seq,
            first_seq,
            truncated: since_seq < first_seq,
            exited,
            exit_code,
        })
    }

    /// Closes the PTY and keeps (or forgets) its persisted metadata.
    pub(crate) fn close(&self, runtime_id: &str, forget: bool) -> Result<RuntimeCloseView, String> {
        let live = self.live_pane(runtime_id);
        let pane_id = live
            .as_ref()
            .map(|pane| pane.pane_id.clone())
            .or_else(|| self.stored_for_runtime(runtime_id).map(|meta| meta.pane_id));
        let Some(pane_id) = pane_id else {
            return Err(format!("运行时不存在：{runtime_id}"));
        };

        let exit_code = live.as_ref().and_then(|pane| pane.terminate());
        if let Some(pane) = &live {
            pane.refresh_meta();
            lock(&self.panes).remove(&pane.pane_id);
        }
        if forget {
            lock(&self.store)
                .remove(&pane_id)
                .map_err(|error| format!("遗忘运行时会话失败：{error}"))?;
            lock(&self.last_status).remove(&pane_id);
            lock(&self.resume_unavailable).remove(&pane_id);
        }
        Ok(RuntimeCloseView {
            runtime_id: runtime_id.to_owned(),
            pane_id,
            exit_code,
            forgotten: forget,
        })
    }

    /// Lists persisted panes merged with live status.
    pub(crate) fn sessions(&self) -> Vec<RuntimeSessionView> {
        let metas: Vec<RuntimeSessionMeta> = {
            let store = lock(&self.store);
            store.list().cloned().collect()
        };
        metas
            .into_iter()
            .map(|meta| self.session_view(meta))
            .collect()
    }

    fn session_view(&self, meta: RuntimeSessionMeta) -> RuntimeSessionView {
        let pane = lock(&self.panes).get(&meta.pane_id).cloned();
        let (status, running, exited, exit_code, resume_unavailable) = match pane {
            Some(pane) => {
                let state = pane.state_view();
                (
                    state.status,
                    state.running,
                    state.exited,
                    state.exit_code,
                    state.resume_unavailable,
                )
            }
            None => (
                lock(&self.last_status)
                    .get(&meta.pane_id)
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_owned()),
                false,
                true,
                None,
                lock(&self.resume_unavailable).contains(&meta.pane_id),
            ),
        };
        RuntimeSessionView {
            runtime_id: meta.runtime_id.clone(),
            descriptor_id: meta.runtime_id.clone(),
            display_name: self.display_name_for(&meta.runtime_id),
            pane_id: meta.pane_id,
            session_ref: meta.native_session_ref,
            resume_argv: meta.resume_argv,
            cwd: meta.cwd.display().to_string(),
            workspace_key: meta.workspace_key,
            pinned: meta.pinned,
            started_at: meta.started_at.to_rfc3339(),
            running,
            exited,
            exit_code,
            status,
            resume_unavailable,
        }
    }

    fn display_name_for(&self, runtime_id: &str) -> Option<String> {
        self.find_descriptor(runtime_id)
            .ok()
            .map(|loaded| loaded.descriptor.label().to_owned())
    }

    /// Resumes a persisted pane using core's resume planner.
    ///
    /// A missing/invalid reference keeps the pane and emits
    /// `runtime/resume_unavailable`.
    pub(crate) fn resume(
        &self,
        session_id: Option<String>,
        runtime_id: &str,
    ) -> Result<RuntimeResumeView, String> {
        if let Some(pane) = self.live_pane(runtime_id) {
            if !pane.is_exited() {
                return Err("运行时仍在运行，无需恢复".to_owned());
            }
            lock(&self.panes).remove(&pane.pane_id);
        }
        let Some(meta) = self.stored_for_runtime(runtime_id) else {
            return Err(format!("运行时不存在或无已存 pane：{runtime_id}"));
        };
        let loaded = match self.find_descriptor(&meta.runtime_id) {
            Ok(loaded) => loaded,
            Err(_) => {
                return Ok(self.mark_resume_unavailable(
                    runtime_id,
                    &meta.pane_id,
                    meta.native_session_ref.clone(),
                    "descriptor_missing",
                ))
            }
        };
        let plan = match plan_resume(&loaded.descriptor, &meta) {
            ResumeOutcome::Ready(plan) => plan,
            ResumeOutcome::Unavailable(unavailable) => {
                return Ok(self.mark_resume_unavailable(
                    runtime_id,
                    &unavailable.pane_id,
                    meta.native_session_ref.clone(),
                    resume_reason(unavailable.reason),
                ))
            }
        };
        if !plan.cwd.is_dir() {
            return Ok(self.mark_resume_unavailable(
                runtime_id,
                &plan.pane_id,
                Some(plan.session_ref.clone()),
                "workspace_missing",
            ));
        }

        self.spawn(SpawnRequest {
            session_id,
            loaded: &loaded,
            runtime_id: plan.runtime_id,
            pane_id: plan.pane_id,
            workspace: plan.cwd.display().to_string(),
            argv: plan.argv.clone(),
            start: StartKind::Resume {
                session_ref: plan.session_ref.clone(),
            },
            initial_ref: Some(plan.session_ref.clone()),
            pinned: plan.pinned,
            started_at: Some(meta.started_at),
            resume_argv: plan.argv,
        })
        .map(|view| RuntimeResumeView {
            runtime_id: view.runtime_id,
            pane_id: view.pane_id,
            status: "resumed".to_owned(),
            session_ref: view.session_ref,
            pid: view.pid,
            reason: None,
        })
    }

    fn mark_resume_unavailable(
        &self,
        runtime_id: &str,
        pane_id: &str,
        session_ref: Option<String>,
        reason: &str,
    ) -> RuntimeResumeView {
        lock(&self.resume_unavailable).insert(pane_id.to_owned());
        self.events.emit(
            RUNTIME_RESUME_UNAVAILABLE,
            json!({
                "runtimeId": runtime_id,
                "paneId": pane_id,
                "reason": reason,
            }),
        );
        RuntimeResumeView {
            runtime_id: runtime_id.to_owned(),
            pane_id: pane_id.to_owned(),
            status: "unavailable".to_owned(),
            session_ref,
            pid: None,
            reason: Some(reason.to_owned()),
        }
    }

    fn live_pane(&self, runtime_id: &str) -> Option<Arc<RuntimePane>> {
        lock(&self.panes)
            .values()
            .find(|pane| pane.runtime_id == runtime_id)
            .cloned()
    }

    fn require_pane(&self, runtime_id: &str) -> Result<Arc<RuntimePane>, String> {
        self.live_pane(runtime_id)
            .ok_or_else(|| format!("运行时未在运行或不存在：{runtime_id}"))
    }

    fn stored_for_runtime(&self, runtime_id: &str) -> Option<RuntimeSessionMeta> {
        let store = lock(&self.store);
        store
            .list()
            .filter(|meta| meta.runtime_id == runtime_id)
            .max_by_key(|meta| meta.started_at)
            .cloned()
    }

    fn spawn(&self, request: SpawnRequest<'_>) -> Result<RuntimeLaunchView, String> {
        let SpawnRequest {
            session_id,
            loaded,
            runtime_id,
            pane_id,
            workspace,
            argv,
            start,
            initial_ref,
            pinned,
            started_at,
            resume_argv,
        } = request;
        let workspace_path = PathBuf::from(&workspace);
        if !workspace_path.is_dir() {
            return Err(format!("工作区目录不存在：{workspace}"));
        }
        let spec = resolve_launch(&argv, &loaded.dir())?;

        // Mandatory fail-closed approval before any process is spawned.
        let approval =
            self.approver
                .approve_launch(session_id.as_deref(), &runtime_id, &argv, &workspace);
        if !approval.allowed() {
            return Err(format!(
                "启动未获批准（{}），未创建运行时",
                approval.as_str()
            ));
        }

        let spawned = open_pty(&spec, &workspace_path)?;
        let runtime = PaneRuntime {
            sources: loaded.descriptor.state_sources.clone(),
            screen: loaded
                .descriptor
                .screen_manifest
                .as_ref()
                .and_then(|manifest| manifest.compile().ok()),
            resume: loaded.descriptor.resume.clone(),
        };
        let mut initial = RuntimePane::initial_state(&runtime);
        let initial_status = initial.arbiter.current().map(|decision| decision.status);
        initial.native_ref = initial_ref.clone();
        // Continue sequence numbers from a persisted transcript (resume after
        // restart) and append new lines to the same file.
        let transcript = match transcript_path(&self.data_root, &runtime_id, &pane_id) {
            Ok(path) => TranscriptWriter::open(path),
            Err(error) => {
                eprintln!("witcode: transcript disabled for pane `{pane_id}`: {error}");
                TranscriptWriter::disabled()
            }
        };
        let ring_start = transcript_last_seq(&self.data_root, &runtime_id, &pane_id)
            .map(|seq| seq.saturating_add(1))
            .unwrap_or(0);
        let pane = Arc::new(RuntimePane {
            runtime_id: runtime_id.clone(),
            pane_id: pane_id.clone(),
            cwd: workspace.clone(),
            descriptor: runtime,
            child: Mutex::new(ChildSlot {
                child: spawned.child,
                exited: false,
                exit_code: None,
            }),
            writer: Mutex::new(spawned.writer),
            _master: Mutex::new(spawned.master),
            ring: Mutex::new(LineRing::resumed(ring_start)),
            transcript: Mutex::new(transcript),
            partial: Mutex::new(Vec::new()),
            cursor_queries: Mutex::new(CursorQueryDetector::default()),
            state: Mutex::new(initial),
            events: Arc::clone(&self.events),
            store: Arc::clone(&self.store),
            last_status: Arc::clone(&self.last_status),
            resume_unavailable: Arc::clone(&self.resume_unavailable),
            finished: AtomicBool::new(false),
        });

        lock(&self.panes).insert(pane_id.clone(), Arc::clone(&pane));

        let mut meta = RuntimeSessionMeta::new(
            &runtime_id,
            crate::state::workspace_key(&workspace),
            &workspace,
            &pane_id,
        );
        let view_session_ref = initial_ref.clone();
        meta.native_session_ref = initial_ref;
        meta.resume_argv = resume_argv;
        meta.pinned = pinned;
        if let Some(started_at) = started_at {
            meta.started_at = started_at;
        }
        let upsert = lock(&self.store).upsert(meta);
        match upsert {
            Ok(UpsertOutcome::RejectedPinned) => {
                let _ = pane.terminate();
                lock(&self.panes).remove(&pane_id);
                return Err(format!("pane `{pane_id}` 已固定（pinned），不会被自动替换"));
            }
            Ok(_) => {}
            Err(error) => {
                let _ = pane.terminate();
                lock(&self.panes).remove(&pane_id);
                return Err(format!("保存运行时会话失败：{error}"));
            }
        }
        if let Some(status) = initial_status {
            lock(&self.last_status).insert(pane_id.clone(), status.as_str().to_owned());
        }
        lock(&self.resume_unavailable).remove(&pane_id);

        let payload = json!({
            "runtimeId": runtime_id,
            "paneId": pane_id,
            "descriptorId": loaded.descriptor.id,
            "pid": spawned.pid,
            "cwd": workspace,
            "argv": argv,
        });
        let resumed_ref = match &start {
            StartKind::Launch => None,
            StartKind::Resume { session_ref } => Some(session_ref.clone()),
        };
        if let Some(session_ref) = resumed_ref {
            self.events.emit(
                RUNTIME_RESUMED,
                json!({
                    "runtimeId": runtime_id,
                    "paneId": pane_id,
                    "sessionRef": session_ref,
                }),
            );
        }
        self.events.emit(RUNTIME_STARTED, payload);

        let reader = spawned.reader;
        let reader_pane = Arc::clone(&pane);
        thread::Builder::new()
            .name(format!("witcode-runtime-{runtime_id}"))
            .spawn(move || {
                let mut reader = reader;
                let mut buffer = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => reader_pane.handle_chunk(&buffer[..count]),
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                let code = reader_pane.poll_exit();
                reader_pane.finish(code);
            })
            .map_err(|error| {
                let _ = pane.terminate();
                lock(&self.panes).remove(&pane_id);
                format!("启动运行时读取线程失败：{error}")
            })?;

        Ok(RuntimeLaunchView {
            runtime_id,
            pane_id,
            descriptor_id: loaded.descriptor.id.clone(),
            pid: spawned.pid,
            argv,
            cwd: workspace,
            status: initial_status
                .unwrap_or(RuntimeStatus::Idle)
                .as_str()
                .to_owned(),
            session_ref: view_session_ref,
        })
    }
}

struct SpawnRequest<'a> {
    session_id: Option<String>,
    loaded: &'a LoadedDescriptor,
    runtime_id: String,
    pane_id: String,
    workspace: String,
    argv: Vec<String>,
    start: StartKind,
    initial_ref: Option<String>,
    pinned: bool,
    started_at: Option<DateTime<Utc>>,
    resume_argv: Vec<String>,
}

fn resume_reason(reason: ResumeUnavailableReason) -> &'static str {
    match reason {
        ResumeUnavailableReason::NoResumeSupport => "no_resume_support",
        ResumeUnavailableReason::MissingSessionRef => "missing_session_ref",
        ResumeUnavailableReason::InvalidSessionRef => "invalid_session_ref",
        ResumeUnavailableReason::RuntimeMismatch => "runtime_mismatch",
        ResumeUnavailableReason::InvalidTemplate => "invalid_template",
    }
}

#[derive(Debug, Clone)]
enum StartKind {
    Launch,
    Resume { session_ref: String },
}

// ---------------------------------------------------------------------------
// PTY spawning
// ---------------------------------------------------------------------------

struct SpawnSpec {
    program: String,
    args: Vec<String>,
}

struct SpawnedPty {
    child: Box<dyn Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    pid: Option<u32>,
}

/// Resolves `argv[0]` relative to the descriptor directory and wraps scripts
/// that `CreateProcess` cannot execute directly (`.cmd`, `.ps1`).
fn resolve_launch(argv: &[String], descriptor_dir: &Path) -> Result<SpawnSpec, String> {
    let program = argv
        .first()
        .ok_or_else(|| "launch.argv 为空".to_owned())?
        .clone();
    let rest = &argv[1..];
    let resolved = resolve_program(&program, descriptor_dir)?;
    let extension_source = resolved.clone().unwrap_or_else(|| program.clone());
    let extension = Path::new(&extension_source)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (program, mut args) = match extension.as_str() {
        "cmd" | "bat" => {
            let script = resolved
                .ok_or_else(|| format!("找不到命令脚本 `{program}`（已搜索描述符目录）"))?;
            (
                std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned()),
                vec!["/d".to_owned(), "/s".to_owned(), "/c".to_owned(), script],
            )
        }
        "ps1" => {
            let script = resolved
                .ok_or_else(|| format!("找不到 PowerShell 脚本 `{program}`（已搜索描述符目录）"))?;
            (
                "powershell.exe".to_owned(),
                vec![
                    "-NoProfile".to_owned(),
                    "-ExecutionPolicy".to_owned(),
                    "Bypass".to_owned(),
                    "-File".to_owned(),
                    script,
                ],
            )
        }
        _ => (resolved.unwrap_or_else(|| program.clone()), Vec::new()),
    };
    args.extend(rest.iter().cloned());

    Ok(SpawnSpec { program, args })
}

fn resolve_program(program: &str, descriptor_dir: &Path) -> Result<Option<String>, String> {
    let path = Path::new(program);
    if path.is_absolute() {
        if path.is_file() {
            return Ok(Some(program.to_owned()));
        }
        return Err(format!("启动命令不存在：{program}"));
    }
    if program.contains('/') || program.contains('\\') {
        let joined = descriptor_dir.join(path);
        if joined.is_file() {
            return Ok(Some(joined.display().to_string()));
        }
        return Ok(None);
    }
    let mut candidates = vec![descriptor_dir.join(path)];
    if let Some(parent) = descriptor_dir.parent() {
        candidates.push(parent.join(path));
    }
    for candidate in candidates {
        if candidate.is_file() {
            return Ok(Some(candidate.display().to_string()));
        }
    }
    Ok(None)
}

fn open_pty(spec: &SpawnSpec, cwd: &Path) -> Result<SpawnedPty, String> {
    let pty_system = portable_pty::native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 30,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| format!("创建 PTY 失败：{error}"))?;

    let mut command = CommandBuilder::new(&spec.program);
    command.args(spec.args.iter());
    command.cwd(cwd);
    #[cfg(unix)]
    if std::env::var_os("TERM").is_none() {
        command.env("TERM", "xterm-256color");
    }

    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| format!("启动 `{}` 失败：{error}", spec.program))?;
    drop(pair.slave);

    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| format!("读取 PTY 失败：{error}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|error| format!("获取 PTY stdin 失败：{error}"))?;
    let pid = child.process_id();
    let master = pair.master;

    Ok(SpawnedPty {
        child,
        reader,
        writer,
        master,
        pid,
    })
}

// ---------------------------------------------------------------------------
// Views (camelCase)
// ---------------------------------------------------------------------------

/// Descriptor row for the runtime panel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeDescriptorView {
    /// Descriptor id.
    pub id: String,
    /// Display name (falls back to the id).
    pub display_name: String,
    /// Tags.
    pub tags: Vec<String>,
    /// `builtin` / `user`.
    pub source: String,
    /// Launch argv.
    pub argv: Vec<String>,
    /// Launch cwd policy.
    pub cwd: String,
    /// Declared state sources.
    pub state_sources: Vec<String>,
    /// Detection process names.
    pub detect_process_names: Vec<String>,
    /// Detection env hint.
    pub env_hint: Option<String>,
    /// Capabilities.
    pub can_prompt: bool,
    /// Capabilities.
    pub can_approve: bool,
    /// Capabilities.
    pub can_resume: bool,
    /// Capabilities.
    pub can_stream_transcript: bool,
    /// `id`/`path`, when resumable.
    pub resume_kind: Option<String>,
    /// Resume argv template.
    pub resume_template: Option<Vec<String>>,
    /// Current detection result.
    pub detected: bool,
    /// `process` / `env_hint`, when detected.
    pub detect_source: Option<String>,
}

/// Detection row.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeDetectView {
    /// Descriptor id.
    pub runtime_id: String,
    /// Display name.
    pub display_name: String,
    /// Detection result.
    pub detected: bool,
    /// Matched process image.
    pub process_match: Option<String>,
    /// Configured env hint.
    pub env_hint: Option<String>,
    /// Whether the env hint matched.
    pub env_hint_matched: bool,
    /// Process enumeration error, when any.
    pub error: Option<String>,
}

/// Launch result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeLaunchView {
    /// Descriptor id.
    pub runtime_id: String,
    /// Layout pane id.
    pub pane_id: String,
    /// Descriptor id.
    pub descriptor_id: String,
    /// Process id, when available.
    pub pid: Option<u32>,
    /// Spawned argv.
    pub argv: Vec<String>,
    /// Working directory.
    pub cwd: String,
    /// Initial status.
    pub status: String,
    /// Native session reference used by a resume (internal).
    #[serde(skip)]
    pub session_ref: Option<String>,
}

/// Send result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeSendView {
    /// Runtime id.
    pub runtime_id: String,
    /// Layout pane id.
    pub pane_id: String,
    /// `sent` or `rejected`.
    pub status: String,
    /// `allowed` / `rejected` / `cancelled` / `unavailable`.
    pub outcome: String,
}

/// State view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeStateView {
    /// Runtime id.
    pub runtime_id: String,
    /// Layout pane id.
    pub pane_id: String,
    /// `idle` / `working` / `blocked` / `unknown`.
    pub status: String,
    /// Winning source.
    pub source: Option<String>,
    /// Winning rule id.
    pub rule_id: Option<String>,
    /// Short evidence.
    pub evidence: Option<String>,
    /// Whether the status is a no-signal fallback.
    pub fallback: bool,
    /// Decision chain from `StateArbiter::explain`.
    pub explain: String,
    /// Whether the PTY is still running.
    pub running: bool,
    /// Whether the PTY exited.
    pub exited: bool,
    /// Exit code, when known.
    pub exit_code: Option<i32>,
    /// Whether the pane is pinned.
    pub pinned: bool,
    /// Whether the agent reported the resume reference unusable.
    pub resume_unavailable: bool,
}

/// Incremental output view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeOutputView {
    /// Runtime id.
    pub runtime_id: String,
    /// Layout pane id.
    pub pane_id: String,
    /// Joined lines with `seq >= since_seq`.
    pub text: String,
    /// Requested cursor.
    pub since_seq: u64,
    /// Cursor for the next call.
    pub next_seq: u64,
    /// First sequence still buffered.
    pub first_seq: u64,
    /// True when `since_seq` fell out of the ring.
    pub truncated: bool,
    /// Whether the PTY exited.
    pub exited: bool,
    /// Exit code, when known.
    pub exit_code: Option<i32>,
}

/// Close result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeCloseView {
    /// Runtime id.
    pub runtime_id: String,
    /// Layout pane id.
    pub pane_id: String,
    /// Exit code, when known.
    pub exit_code: Option<i32>,
    /// Whether metadata was forgotten.
    pub forgotten: bool,
}

/// Persisted pane row.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeSessionView {
    /// Runtime id (descriptor id).
    pub runtime_id: String,
    /// Descriptor that produced this pane (same value as `runtime_id`; kept
    /// explicit for the UI's post-restart restore path).
    pub descriptor_id: String,
    /// Friendly descriptor name; `None` when the descriptor is missing.
    pub display_name: Option<String>,
    /// Layout pane id.
    pub pane_id: String,
    /// Agent-native session reference.
    pub session_ref: Option<String>,
    /// Current resume argv.
    pub resume_argv: Vec<String>,
    /// Working directory.
    pub cwd: String,
    /// Workspace key.
    pub workspace_key: String,
    /// Pinned flag.
    pub pinned: bool,
    /// Start time (RFC3339).
    pub started_at: String,
    /// Whether the PTY is running.
    pub running: bool,
    /// Whether the PTY exited.
    pub exited: bool,
    /// Exit code, when known.
    pub exit_code: Option<i32>,
    /// Last observed status.
    pub status: String,
    /// Whether the agent reported the reference unusable.
    pub resume_unavailable: bool,
}

/// Resume result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeResumeView {
    /// Runtime id.
    pub runtime_id: String,
    /// Layout pane id.
    pub pane_id: String,
    /// `resumed` / `unavailable`.
    pub status: String,
    /// Session reference used.
    pub session_ref: Option<String>,
    /// New process id.
    pub pid: Option<u32>,
    /// Unavailable reason.
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Longest accepted hook/OSC evidence snippet.
const MAX_SIGNAL_EVIDENCE_CHARS: usize = 240;

/// Normalizes an optional hook/OSC rule id; invalid tokens fail closed.
fn normalize_rule_id(rule_id: Option<String>) -> Result<Option<String>, String> {
    let Some(value) = rule_id else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if !is_valid_rule_id(value) {
        return Err(format!(
            "无效的 ruleId `{value}`：需为 1..=128 字节的字母数字/.-_ token"
        ));
    }
    Ok(Some(value.to_owned()))
}

/// Normalizes an optional evidence snippet; control characters are rejected.
fn normalize_evidence(evidence: Option<String>) -> Result<Option<String>, String> {
    let Some(value) = evidence else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > MAX_SIGNAL_EVIDENCE_CHARS {
        return Err(format!(
            "evidence 超过 {MAX_SIGNAL_EVIDENCE_CHARS} 字符"
        ));
    }
    if value.chars().any(char::is_control) {
        return Err("evidence 不能包含控制字符".to_owned());
    }
    Ok(Some(value.to_owned()))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Instant;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("witcode-p16b-{}", Uuid::now_v7()));
            fs::create_dir_all(&path).expect("create temp root");
            Self(path)
        }

        fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct TestApprover {
        launch: Mutex<RuntimeApproval>,
        send: Mutex<RuntimeApproval>,
        launches: Mutex<Vec<(String, Vec<String>, String)>>,
        sends: Mutex<Vec<(String, String, String)>>,
    }

    impl Default for TestApprover {
        fn default() -> Self {
            Self {
                launch: Mutex::new(RuntimeApproval::Allowed),
                send: Mutex::new(RuntimeApproval::Rejected),
                launches: Mutex::new(Vec::new()),
                sends: Mutex::new(Vec::new()),
            }
        }
    }

    impl TestApprover {
        fn set_launch(&self, outcome: RuntimeApproval) {
            *lock(&self.launch) = outcome;
        }

        fn set_send(&self, outcome: RuntimeApproval) {
            *lock(&self.send) = outcome;
        }

        fn launch_calls(&self) -> Vec<(String, Vec<String>, String)> {
            lock(&self.launches).clone()
        }

        fn send_calls(&self) -> Vec<(String, String, String)> {
            lock(&self.sends).clone()
        }
    }

    impl RuntimeApprover for TestApprover {
        fn approve_launch(
            &self,
            _session_id: Option<&str>,
            descriptor_id: &str,
            argv: &[String],
            cwd: &str,
        ) -> RuntimeApproval {
            lock(&self.launches).push((descriptor_id.to_owned(), argv.to_vec(), cwd.to_owned()));
            *lock(&self.launch)
        }

        fn approve_send(
            &self,
            _session_id: Option<&str>,
            runtime_id: &str,
            text: &str,
            cwd: &str,
        ) -> RuntimeApproval {
            lock(&self.sends).push((runtime_id.to_owned(), text.to_owned(), cwd.to_owned()));
            *lock(&self.send)
        }
    }

    #[derive(Default)]
    struct TestEvents {
        events: Mutex<Vec<(String, Value)>>,
    }

    impl TestEvents {
        fn kinds(&self) -> Vec<String> {
            lock(&self.events)
                .iter()
                .map(|(kind, _)| kind.clone())
                .collect()
        }

        fn count(&self, kind: &str) -> usize {
            lock(&self.events)
                .iter()
                .filter(|(event, _)| event == kind)
                .count()
        }
    }

    impl RuntimeEventSink for TestEvents {
        fn emit(&self, kind: &str, payload: Value) {
            lock(&self.events).push((kind.to_owned(), payload));
        }
    }

    const FAKE_SCRIPT: &str = r#"param([Alias("Resume")][string]$ResumeRef = "")
$out = [Console]::Out
function W($t) { $out.WriteLine($t); $out.Flush() }
if ($ResumeRef) {
  if ($ResumeRef -match '(?i)^(invalid|forged)') {
    W "[resume] unavailable session_ref=$ResumeRef"
  } else {
    W "[resume] session_ref=$ResumeRef"
  }
}
W "[runtime] fake session_ref=test-ref-1"
W "[state] working"
while ($null -ne ($line = [Console]::In.ReadLine())) {
  W "[echo] $line"
  W "[state] idle"
  if ($line -match '^(?i)exit$') { break }
}
    W "[exit] fake"
"#;

    /// Prints a screen rule signal and then a custom OSC state report.
    const OSC_SCRIPT: &str = r#"param([Alias("Resume")][string]$ResumeRef = "")
$out = [Console]::Out
$esc = [char]27
$bel = [char]7
function W($t) { $out.WriteLine($t); $out.Flush() }
W "[state] working"
W ($esc + "]1337;witcode;blocked;osc-approval" + $bel)
while ($null -ne ($line = [Console]::In.ReadLine())) {
  W "[echo] $line"
  if ($line -match '^(?i)exit$') { break }
}
"#;

    struct TestEnv {
        root: TempRoot,
        builtin: PathBuf,
        script: PathBuf,
    }

    impl TestEnv {
        fn new() -> Self {
            let root = TempRoot::new();
            let builtin = root.path().join("builtin");
            let fake_dir = builtin.join("fake");
            fs::create_dir_all(&fake_dir).expect("create fake descriptor dir");
            let script = fake_dir.join("fake-agent.ps1");
            fs::write(&script, FAKE_SCRIPT).expect("write fake agent");
            let script_text = script.display().to_string();
            let descriptor = json!({
                "id": "fake",
                "display_name": "Fake Agent",
                "tags": ["test"],
                "detect": {
                    "process_names": ["fake-agent"],
                    "env_hint": "WITCODE_FAKE_AGENT"
                },
                "launch": {
                    "argv": [
                        "powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
                        "-File", script_text
                    ],
                    "cwd": "workspace"
                },
                "resume": {
                    "kind": "id",
                    "argv_template": [
                        "powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
                        "-File", script_text, "-ResumeRef", "{session_ref}"
                    ]
                },
                "state_sources": ["screen", "process"],
                "screen_manifest": {
                    "version": "1",
                    "rules": [
                        {"id": "fake-working", "pattern": "(?m)^\\[state\\] working\\s*$", "status": "working"},
                        {"id": "fake-idle", "pattern": "(?m)^\\[state\\] idle\\s*$", "status": "idle"},
                        {"id": "fake-blocked", "pattern": "(?m)^\\[resume\\] unavailable", "status": "blocked"}
                    ]
                },
                "transcript": null,
                "capabilities": {
                    "can_prompt": true,
                    "can_approve": false,
                    "can_resume": true,
                    "can_stream_transcript": false
                }
            });
            fs::write(
                fake_dir.join("descriptor.json"),
                serde_json::to_vec_pretty(&descriptor).expect("descriptor json"),
            )
            .expect("write fake descriptor");

            let osc_dir = builtin.join("osc-fake");
            fs::create_dir_all(&osc_dir).expect("create osc descriptor dir");
            let osc_script = osc_dir.join("osc-agent.ps1");
            fs::write(&osc_script, OSC_SCRIPT).expect("write osc agent");
            let osc_script_text = osc_script.display().to_string();
            let osc_descriptor = json!({
                "id": "osc-fake",
                "display_name": "OSC Fake Agent",
                "tags": ["test"],
                "detect": {"process_names": ["osc-agent"]},
                "launch": {
                    "argv": [
                        "powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
                        "-File", osc_script_text
                    ],
                    "cwd": "workspace"
                },
                "resume": null,
                // Deliberately does not declare `osc`: OSC reports are accepted
                // from any pane and outrank screen rules.
                "state_sources": ["screen", "process"],
                "screen_manifest": {
                    "version": "1",
                    "rules": [
                        {"id": "osc-fake-working", "pattern": "(?m)^\\[state\\] working\\s*$", "status": "working"},
                        {"id": "osc-fake-idle", "pattern": "(?m)^\\[state\\] idle\\s*$", "status": "idle"}
                    ]
                },
                "transcript": null,
                "capabilities": {
                    "can_prompt": false,
                    "can_approve": false,
                    "can_resume": false,
                    "can_stream_transcript": false
                }
            });
            fs::write(
                osc_dir.join("descriptor.json"),
                serde_json::to_vec_pretty(&osc_descriptor).expect("osc descriptor json"),
            )
            .expect("write osc descriptor");

            Self {
                root,
                builtin,
                script,
            }
        }

        fn state(&self) -> (Arc<RuntimeHost>, Arc<TestApprover>, Arc<TestEvents>) {
            let approver = Arc::new(TestApprover::default());
            let events = Arc::new(TestEvents::default());
            let host = RuntimeHost::open(
                &self.root.path(),
                Some(self.builtin.clone()),
                Arc::clone(&approver) as Arc<dyn RuntimeApprover>,
                Arc::clone(&events) as Arc<dyn RuntimeEventSink>,
            )
            .expect("open runtime host");
            (Arc::new(host), approver, events)
        }

        fn state_with(
            &self,
            approver: Arc<TestApprover>,
            events: Arc<TestEvents>,
        ) -> Arc<RuntimeHost> {
            Arc::new(
                RuntimeHost::open(
                    &self.root.path(),
                    Some(self.builtin.clone()),
                    approver as Arc<dyn RuntimeApprover>,
                    events as Arc<dyn RuntimeEventSink>,
                )
                .expect("open runtime host"),
            )
        }

        fn workspace(&self) -> PathBuf {
            let workspace = self.root.path().join("workspace");
            fs::create_dir_all(&workspace).expect("create workspace");
            workspace
        }

        fn seeded_meta(&self, pane_id: &str) -> RuntimeSessionMeta {
            RuntimeSessionMeta::new(
                "fake",
                crate::state::workspace_key(&self.workspace().display().to_string()),
                self.workspace(),
                pane_id,
            )
        }
    }

    fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if check() {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        check()
    }

    fn output_text(host: &RuntimeHost, runtime_id: &str) -> String {
        host.output(runtime_id, 0)
            .map(|view| view.text)
            .unwrap_or_default()
    }

    #[test]
    fn descriptor_loading_reads_user_files_and_skips_invalid_ones() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();

        let user_dir = env.root.path().join("runtimes");
        fs::write(
            user_dir.join("rt-user.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "rt-user",
                "display_name": "User Runtime",
                "tags": [],
                "detect": {"process_names": ["rt-user"]},
                "launch": {"argv": ["cmd.exe", "/c", "exit"], "cwd": "workspace"},
                "resume": null,
                "state_sources": ["process"],
                "screen_manifest": null,
                "transcript": null,
                "capabilities": {
                    "can_prompt": false,
                    "can_approve": false,
                    "can_resume": false,
                    "can_stream_transcript": false
                }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            user_dir.join("invalid.json"),
            br#"{"id":"Bad_ID","display_name":"bad","detect":{},"launch":{"argv":[],"cwd":"workspace"},"state_sources":[]}"#,
        )
        .unwrap();

        let descriptors = host.descriptors();
        let by_id = |id: &str| descriptors.iter().find(|view| view.id == id);
        let fake = by_id("fake").expect("builtin descriptor loaded");
        assert_eq!(fake.source, "builtin");
        assert!(fake.can_resume);
        let user = by_id("rt-user").expect("user descriptor loaded");
        assert_eq!(user.source, "user");
        assert!(by_id("Bad_ID").is_none(), "invalid descriptor skipped");
        assert!(by_id("invalid").is_none());
    }

    #[test]
    fn detect_uses_core_process_and_env_matching() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        let loaded = host.find_descriptor("fake").expect("fake descriptor");
        let processes = vec!["fake-agent".to_owned(), "explorer".to_owned()];
        assert!(detect(&loaded.descriptor, &processes, &BTreeMap::new()));
        assert_eq!(
            process_hit(&loaded.descriptor, &processes),
            Some("fake-agent")
        );
        let env_vars = BTreeMap::from([("WITCODE_FAKE_AGENT".to_owned(), String::new())]);
        assert!(detect(&loaded.descriptor, &[], &env_vars));
        assert!(!detect(
            &loaded.descriptor,
            &["other".to_owned()],
            &BTreeMap::new()
        ));
    }

    #[test]
    fn arbitration_prioritizes_sources_and_promotes_visible_approval() {
        let signals = vec![
            StateSignal::new(StateSource::Process, RuntimeStatus::Working, 10),
            StateSignal::new(StateSource::Screen, RuntimeStatus::Idle, 20).with_rule_id("idle"),
        ];
        let decision = arbitrate(&signals, true, false);
        assert_eq!(decision.status, RuntimeStatus::Idle);
        assert_eq!(decision.source, StateSource::Screen);
        assert!(!decision.fallback);
        // No status is ever an auto-send authorization.
        assert!(!decision.permits_auto_send());

        let signals = vec![
            StateSignal::new(StateSource::Hook, RuntimeStatus::Working, 30),
            StateSignal::new(StateSource::Screen, RuntimeStatus::Blocked, 20)
                .with_rule_id("approval-box"),
        ];
        let decision = arbitrate(&signals, true, true);
        assert_eq!(decision.status, RuntimeStatus::Blocked);
        assert_eq!(decision.source, StateSource::Screen);
        assert_eq!(decision.rule_id.as_deref(), Some("visible-approval"));
        let no_promotion = arbitrate(&signals, true, false);
        assert_eq!(no_promotion.status, RuntimeStatus::Working);
    }

    #[test]
    fn arbitration_without_signals_falls_back_to_idle() {
        let decision = arbitrate(&[], true, false);
        assert_eq!(decision.status, RuntimeStatus::Idle);
        assert!(decision.fallback);
        let unknown = arbitrate(&[], false, false);
        assert_eq!(unknown.status, RuntimeStatus::Unknown);
        assert!(!unknown.fallback);
    }

    #[test]
    fn ring_keeps_one_megabyte_and_reports_truncation() {
        let mut ring = LineRing::default();
        let line = "x".repeat(4096);
        for _ in 0..400 {
            ring.push(&line);
        }
        assert!(ring.bytes <= RING_BYTES);
        let (_, next, first, truncated) = ring.since(0);
        assert!(truncated);
        assert!(first > 0);
        assert_eq!(next, 400);
        let (text, _, _, truncated) = ring.since(first);
        assert!(!truncated);
        assert!(!text.is_empty());
    }

    #[test]
    fn approval_binding_differs_by_runtime_and_text() {
        let first = send_subject("rt-a", "hello", "C:/work").subject_hash();
        let second = send_subject("rt-b", "hello", "C:/work").subject_hash();
        let third = send_subject("rt-a", "bye", "C:/work").subject_hash();
        assert_ne!(first, second);
        assert_ne!(first, third);
    }

    #[test]
    fn launch_is_denied_before_spawn_when_approval_rejects() {
        let env = TestEnv::new();
        let (host, approver, events) = env.state();
        approver.set_launch(RuntimeApproval::Rejected);
        let error = host
            .launch(
                Some("session".to_owned()),
                "fake",
                &env.workspace().display().to_string(),
                Some("pane-denied".to_owned()),
            )
            .unwrap_err();
        assert!(error.contains("未获批准"), "{error}");
        assert!(host.sessions().is_empty());
        assert_eq!(events.count(RUNTIME_STARTED), 0);
        assert_eq!(approver.launch_calls().len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn launch_output_state_send_and_close_round_trip() {
        let env = TestEnv::new();
        let (host, approver, events) = env.state();
        let workspace = env.workspace();

        let launched = host
            .launch(
                Some("session".to_owned()),
                "fake",
                &workspace.display().to_string(),
                Some("pane-1".to_owned()),
            )
            .expect("launch approved");
        assert_eq!(launched.runtime_id, "fake");
        assert_eq!(launched.pane_id, "pane-1");
        assert!(launched.pid.is_some());
        assert_eq!(approver.launch_calls().len(), 1);

        assert!(
            wait_until(Duration::from_secs(20), || output_text(&host, "fake")
                .contains("[state] working")),
            "fake agent printed working"
        );
        // Output is emitted before screen rules run, so wait for arbitration to
        // attribute the state to the screen rule instead of the startup process
        // signal (same `working` status, different source).
        assert!(
            wait_until(Duration::from_secs(20), || {
                host.state("fake")
                    .map(|view| {
                        view.status == "working" && view.source.as_deref() == Some("screen")
                    })
                    .unwrap_or(false)
            }),
            "screen working rule observed: {:?}",
            host.state("fake").ok()
        );
        let state = host.state("fake").expect("state");
        assert_eq!(state.status, "working");
        assert_eq!(state.source.as_deref(), Some("screen"));
        assert!(!state.explain.is_empty());

        // Default: sending requires approval. A rejection must not write stdin.
        approver.set_send(RuntimeApproval::Rejected);
        let rejected = host
            .send_text(Some("session".to_owned()), "fake", "hello")
            .expect("send returns a rejected view");
        assert_eq!(rejected.status, "rejected");
        thread::sleep(Duration::from_millis(300));
        assert!(!output_text(&host, "fake").contains("[echo] hello"));
        assert_eq!(events.count(RUNTIME_SEND_BLOCKED), 1);

        approver.set_send(RuntimeApproval::Allowed);
        let sent = host
            .send_text(Some("session".to_owned()), "fake", "hello")
            .expect("send approved");
        assert_eq!(sent.status, "sent");
        assert!(
            wait_until(Duration::from_secs(20), || output_text(&host, "fake")
                .contains("[echo] hello")),
            "approved text reached stdin"
        );
        assert!(
            wait_until(Duration::from_secs(20), || {
                host.state("fake")
                    .map(|view| view.status == "idle")
                    .unwrap_or(false)
            }),
            "screen idle rule observed"
        );
        let sends = approver.send_calls();
        assert_eq!(sends.len(), 2);
        assert_eq!(sends[0].0, "fake");
        assert_eq!(sends[0].1, "hello");

        let closed = host.close("fake", false).expect("close runtime");
        assert!(!closed.forgotten);
        let sessions = host.sessions();
        assert_eq!(sessions.len(), 1);
        assert!(!sessions[0].running);
        assert_eq!(sessions[0].session_ref.as_deref(), Some("test-ref-1"));
        assert!(!sessions[0].resume_argv.is_empty());
        assert!(events.count(RUNTIME_EXITED) >= 1);
        assert!(events.kinds().contains(&RUNTIME_STARTED.to_owned()));
        assert!(events.kinds().contains(&RUNTIME_STATE_CHANGED.to_owned()));
    }

    #[cfg(windows)]
    #[test]
    fn resume_uses_template_and_invalid_refs_keep_the_pane() {
        let env = TestEnv::new();
        let (host, approver, events) = env.state();
        let workspace = env.workspace();

        let _launched = host
            .launch(
                None,
                "fake",
                &workspace.display().to_string(),
                Some("pane-resume".to_owned()),
            )
            .expect("launch");
        assert!(wait_until(Duration::from_secs(20), || {
            host.sessions()
                .first()
                .and_then(|session| session.session_ref.clone())
                .is_some()
        }));
        host.close("fake", false).expect("close");

        approver.set_launch(RuntimeApproval::Allowed);
        let resumed = host.resume(None, "fake").expect("resume call");
        assert_eq!(resumed.status, "resumed");
        assert_eq!(resumed.session_ref.as_deref(), Some("test-ref-1"));
        assert!(
            wait_until(Duration::from_secs(20), || output_text(&host, "fake")
                .contains("[resume] session_ref=test-ref-1")),
            "resume template substituted {{session_ref}}"
        );
        host.close("fake", false).expect("close again");

        {
            let mut store = lock(&host.store);
            store
                .set_native_session_ref("pane-resume", Some("../escape".to_owned()))
                .expect("seed invalid ref");
        }
        let unavailable = host.resume(None, "fake").expect("resume");
        assert_eq!(unavailable.status, "unavailable");
        assert_eq!(unavailable.reason.as_deref(), Some("invalid_session_ref"));
        assert_eq!(host.sessions().len(), 1, "pane metadata retained");
        assert_eq!(events.count(RUNTIME_RESUME_UNAVAILABLE), 1);
        assert_eq!(events.count(RUNTIME_RESUMED), 1);
    }

    #[cfg(windows)]
    #[test]
    fn pinned_panes_are_not_auto_replaced_and_pin_persists() {
        let env = TestEnv::new();
        let (host, _approver, events) = env.state();
        let workspace = env.workspace();

        host.launch(
            None,
            "fake",
            &workspace.display().to_string(),
            Some("pane-pin".to_owned()),
        )
        .expect("launch");
        host.close("fake", false).expect("close");

        let pinned = host.pin("fake", true).expect("pin");
        assert!(pinned.pinned);
        let error = host
            .launch(
                None,
                "fake",
                &workspace.display().to_string(),
                Some("pane-pin".to_owned()),
            )
            .unwrap_err();
        assert!(error.contains("pinned"), "{error}");

        drop(host);
        let approver = Arc::new(TestApprover::default());
        let reopened = env.state_with(approver, events);
        let sessions = reopened.sessions();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].pinned, "pin persisted through the core store");
    }

    #[test]
    fn pin_updates_core_store_and_returns_latest_meta() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        lock(&host.store)
            .upsert(env.seeded_meta("pane-pin-meta"))
            .expect("seed meta");
        let pinned = host.pin("fake", true).expect("pin");
        assert_eq!(pinned.pane_id, "pane-pin-meta");
        assert!(pinned.pinned);
        assert_eq!(pinned.descriptor_id, "fake");
        assert_eq!(pinned.display_name.as_deref(), Some("Fake Agent"));
        assert!(host.sessions()[0].pinned);
    }

    #[test]
    fn session_view_reports_descriptor_identity_and_missing_names() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        lock(&host.store)
            .upsert(env.seeded_meta("pane-known"))
            .expect("seed known meta");
        let unknown = RuntimeSessionMeta::new(
            "ghost",
            crate::state::workspace_key(&env.workspace().display().to_string()),
            env.workspace(),
            "pane-ghost",
        );
        lock(&host.store).upsert(unknown).expect("seed ghost meta");

        let sessions = host.sessions();
        let known = sessions
            .iter()
            .find(|session| session.pane_id == "pane-known")
            .expect("known pane");
        assert_eq!(known.runtime_id, "fake");
        assert_eq!(known.descriptor_id, "fake");
        assert_eq!(known.display_name.as_deref(), Some("Fake Agent"));

        let ghost = sessions
            .iter()
            .find(|session| session.pane_id == "pane-ghost")
            .expect("ghost pane");
        assert_eq!(ghost.runtime_id, "ghost");
        assert_eq!(ghost.descriptor_id, "ghost");
        assert!(ghost.display_name.is_none());
    }

    #[test]
    fn native_ref_is_persisted_and_feeds_resume_planning() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        lock(&host.store)
            .upsert(env.seeded_meta("pane-ref"))
            .expect("seed meta");

        let updated = host
            .set_native_session_ref("fake", Some("abc-123".to_owned()))
            .expect("save ref");
        assert_eq!(updated.session_ref.as_deref(), Some("abc-123"));
        assert!(updated
            .resume_argv
            .iter()
            .any(|arg| arg.contains("abc-123")));

        {
            let store = lock(&host.store);
            let loaded = host.find_descriptor("fake").expect("descriptor");
            match store
                .resume_for_pane(&loaded.descriptor, "pane-ref")
                .expect("resume outcome")
            {
                ResumeOutcome::Ready(plan) => {
                    assert_eq!(plan.session_ref, "abc-123");
                    assert!(plan.argv.iter().any(|arg| arg.contains("abc-123")));
                }
                other => panic!("expected ready resume, got {other:?}"),
            }
        }

        drop(host);
        let reopened = env.state_with(
            Arc::new(TestApprover::default()),
            Arc::new(TestEvents::default()),
        );
        let sessions = reopened.sessions();
        assert_eq!(sessions[0].session_ref.as_deref(), Some("abc-123"));
    }

    #[test]
    fn invalid_native_ref_is_rejected_and_empty_clears() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        lock(&host.store)
            .upsert(env.seeded_meta("pane-ref-bad"))
            .expect("seed meta");
        host.set_native_session_ref("fake", Some("good-ref".to_owned()))
            .expect("save valid ref");

        let error = host
            .set_native_session_ref("fake", Some("../escape".to_owned()))
            .unwrap_err();
        assert!(error.contains("会话引用无效"), "{error}");
        assert_eq!(
            host.sessions()[0].session_ref.as_deref(),
            Some("good-ref"),
            "invalid ref leaves the previous value untouched"
        );

        let cleared = host
            .set_native_session_ref("fake", Some("   ".to_owned()))
            .expect("clear ref");
        assert!(cleared.session_ref.is_none());
        assert!(cleared.resume_argv.is_empty());
    }

    #[test]
    fn session_metadata_uses_core_store_and_leaves_no_temp_files() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        lock(&host.store)
            .upsert(env.seeded_meta("pane-atomic"))
            .expect("upsert");
        let path = env.root.path().join("runtimes").join("sessions.json");
        let raw = fs::read_to_string(&path).expect("sessions.json written");
        assert!(raw.contains("\"pane-atomic\""));
        assert!(raw.contains("\"version\": 1"));
        let left_over: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(left_over.is_empty(), "no temp files left behind");
    }

    #[cfg(windows)]
    #[test]
    fn builtin_generic_descriptor_launches_through_the_cmd_wrapper() {
        let root = TempRoot::new();
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let builtin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("test")
            .join("runtimes");
        let approver = Arc::new(TestApprover::default());
        let events = Arc::new(TestEvents::default());
        let host = RuntimeHost::open(
            &root.path(),
            Some(builtin),
            Arc::clone(&approver) as Arc<dyn RuntimeApprover>,
            Arc::clone(&events) as Arc<dyn RuntimeEventSink>,
        )
        .expect("open host");

        let launched = host
            .launch(
                None,
                "generic",
                &workspace.display().to_string(),
                Some("pane-generic".to_owned()),
            )
            .expect("generic mock agent launches");
        assert_eq!(launched.runtime_id, "generic");
        assert!(
            wait_until(Duration::from_secs(20), || output_text(&host, "generic")
                .contains("[state] working")),
            "mock-agent.cmd output observed: {:?}",
            output_text(&host, "generic")
        );
        host.close("generic", true).expect("close generic");
        assert!(host.sessions().is_empty(), "forget removes the pane");
    }

    #[test]
    fn transcript_rotates_drops_old_lines_and_reports_truncation() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        lock(&host.store)
            .upsert(env.seeded_meta("pane-rot"))
            .expect("seed meta");

        let path = transcript_path(&env.root.path(), "fake", "pane-rot").expect("path");
        {
            let mut writer = TranscriptWriter::open_with_limit(path.clone(), 256);
            for seq in 0..10 {
                writer.append(seq, &format!("line-{seq}-{}", "x".repeat(40)), 100 + seq);
            }
        }
        assert!(
            rotated_transcript_path(&path).is_file(),
            "rotation created .1"
        );

        let history = read_transcript(&env.root.path(), "fake", "pane-rot");
        let first = history.first_seq().expect("history");
        assert!(first > 0, "oldest records rotated away, first={first}");
        assert_eq!(history.last_seq(), Some(9));
        assert!(
            !history.lines.values().any(|line| line.contains("line-0-")),
            "oldest line dropped after the second rotation"
        );

        let view = host.output("fake", 0).expect("persisted output");
        assert!(view.truncated, "since_seq 0 predates the retained history");
        assert!(view.first_seq > 0);
        assert!(view.text.contains("line-9-"));
        assert!(!view.text.contains("line-0-"));
        assert!(view.next_seq > view.first_seq);
        assert!(view.exited);
    }

    #[cfg(windows)]
    #[test]
    fn ingest_signal_validates_source_status_and_outranks_screen() {
        let env = TestEnv::new();
        let (host, _approver, events) = env.state();
        let workspace = env.workspace();
        host.launch(
            None,
            "fake",
            &workspace.display().to_string(),
            Some("pane-hook".to_owned()),
        )
        .expect("launch");
        assert!(
            wait_until(Duration::from_secs(20), || {
                host.state("fake")
                    .map(|view| view.status == "working" && view.source.as_deref() == Some("screen"))
                    .unwrap_or(false)
            }),
            "screen rule observed first"
        );
        let events_before = events.count(RUNTIME_STATE_CHANGED);

        // Fail closed: wrong source, wrong status, invalid rule id/evidence and
        // unknown runtimes are all rejected without touching the arbiter.
        assert!(host
            .ingest_signal("fake", "screen", "idle", None, None)
            .is_err());
        assert!(host
            .ingest_signal("fake", "hook", "sleeping", None, None)
            .is_err());
        assert!(host
            .ingest_signal("fake", "hook", "idle", Some("bad rule".to_owned()), None)
            .is_err());
        assert!(host
            .ingest_signal(
                "fake",
                "hook",
                "idle",
                None,
                Some("line\nbreak".to_owned())
            )
            .is_err());
        assert!(host
            .ingest_signal("ghost", "hook", "idle", None, None)
            .is_err());
        assert_eq!(host.state("fake").expect("state").status, "working");

        // hook outranks the newer screen signal.
        let blocked = host
            .ingest_signal(
                "fake",
                "hook",
                "blocked",
                Some("hook-approval".to_owned()),
                Some("approval needed".to_owned()),
            )
            .expect("hook accepted");
        assert_eq!(blocked.status, "blocked");
        assert_eq!(blocked.source.as_deref(), Some("hook"));
        assert_eq!(blocked.rule_id.as_deref(), Some("hook-approval"));
        assert_eq!(blocked.evidence.as_deref(), Some("approval needed"));

        // osc shares the top priority; the newest signal wins.
        let idle = host
            .ingest_signal("fake", "osc", "idle", Some("osc-idle".to_owned()), None)
            .expect("osc accepted");
        assert_eq!(idle.status, "idle");
        assert_eq!(idle.source.as_deref(), Some("osc"));
        assert_eq!(idle.rule_id.as_deref(), Some("osc-idle"));

        assert!(
            events.count(RUNTIME_STATE_CHANGED) >= events_before + 2,
            "accepted ingest signals are broadcast/audited"
        );
        host.close("fake", true).expect("close");
    }

    #[cfg(windows)]
    #[test]
    fn osc_output_is_applied_and_removed_from_the_transcript() {
        let env = TestEnv::new();
        let (host, _approver, events) = env.state();
        let workspace = env.workspace();
        host.launch(
            None,
            "osc-fake",
            &workspace.display().to_string(),
            Some("pane-osc".to_owned()),
        )
        .expect("launch");
        assert!(
            wait_until(Duration::from_secs(20), || {
                host.state("osc-fake")
                    .map(|view| view.status == "blocked" && view.source.as_deref() == Some("osc"))
                    .unwrap_or(false)
            }),
            "OSC signal outranked the screen working rule: {:?}",
            host.state("osc-fake").map(|view| view.status)
        );
        let state = host.state("osc-fake").expect("state");
        assert_eq!(state.rule_id.as_deref(), Some("osc-approval"));

        let output = host.output("osc-fake", 0).expect("output");
        assert!(output.text.contains("[state] working"));
        assert!(
            !output.text.contains("1337"),
            "OSC control envelope must not reach output: {:?}",
            output.text
        );
        let path = env
            .root
            .path()
            .join("runtimes")
            .join("transcripts")
            .join("osc-fake")
            .join("pane-osc.jsonl");
        let raw = fs::read_to_string(&path).expect("transcript written");
        assert!(raw.contains("[state] working"));
        assert!(!raw.contains("1337"), "control envelope persisted: {raw}");
        assert!(events.count(RUNTIME_STATE_CHANGED) >= 1);
        host.close("osc-fake", true).expect("close");
    }

    #[cfg(windows)]
    #[test]
    fn transcript_survives_host_restart_and_isolates_panes() {
        let env = TestEnv::new();
        let (host, _approver, _events) = env.state();
        let workspace = env.workspace();
        host.launch(
            None,
            "fake",
            &workspace.display().to_string(),
            Some("pane-t1".to_owned()),
        )
        .expect("launch");
        assert!(
            wait_until(Duration::from_secs(20), || output_text(&host, "fake")
                .contains("[state] working")),
            "fake agent produced output"
        );
        host.close("fake", false).expect("close");
        let path = env
            .root
            .path()
            .join("runtimes")
            .join("transcripts")
            .join("fake")
            .join("pane-t1.jsonl");
        let raw = fs::read_to_string(&path).expect("transcript written");
        assert!(raw.contains("[state] working"));
        assert!(raw.contains("\"seq\":0"));
        drop(host);

        let reopened = env.state_with(
            Arc::new(TestApprover::default()),
            Arc::new(TestEvents::default()),
        );
        let output = reopened.output("fake", 0).expect("persisted output");
        assert!(
            output.text.contains("[state] working"),
            "history readable after restart: {:?}",
            output.text
        );
        assert!(output.next_seq > 0);
        assert!(!output.truncated);
        assert!(output.exited);

        // A sibling pane's jsonl must never leak into this runtime's output.
        let other = env
            .root
            .path()
            .join("runtimes")
            .join("transcripts")
            .join("fake")
            .join("pane-other.jsonl");
        fs::write(&other, "{\"seq\":999,\"ts\":1,\"line\":\"OTHER-PANE\"}\n")
            .expect("write sibling transcript");
        let isolated = reopened.output("fake", 0).expect("isolated output");
        assert!(!isolated.text.contains("OTHER-PANE"));

        assert!(
            reopened.output("ghost", 0).is_err(),
            "unknown runtimes still fail closed"
        );
    }

    #[test]
    fn fake_script_fixture_exists() {
        let env = TestEnv::new();
        assert!(env.script.is_file());
    }
}

//! Tool observation contract, execution context and file version state.
//!
//! Contract: `data/decisions/0007-p7-tools-contract.md` §2–§3. Tools only
//! produce structured observations; the host renders them into role messages.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use witcode_core::fs_pipeline::{
    Eol, ExternalWriteGate, FilePipeline, FileSnapshot, FileVersion, FsError, WriteIntent,
    WriteIntentHook, WriteOutcome, WriteRequest, WriteTarget,
};

/// Four-state observation status (SPEC §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    /// The tool completed and produced useful output.
    Ok,
    /// The tool failed; `code` and `summary` explain why.
    Error,
    /// The tool completed but the observation was clipped; artifacts carry the
    /// lossless remainder.
    Truncated,
    /// The tool completed with no output (empty file, no matches).
    Empty,
}

impl ToolStatus {
    /// Stable lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Truncated => "truncated",
            Self::Empty => "empty",
        }
    }
}

/// Unified tool observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    /// Observation state.
    pub status: ToolStatus,
    /// Machine-readable error/notice code (`stale_read`, `edit_ambiguous`, …).
    pub code: Option<String>,
    /// One-line human/model summary. Always populated.
    pub summary: String,
    /// Tool payload, already formatted by the tool (never a role message).
    pub body: Option<String>,
    /// Whether `body` or the raw observation was clipped.
    pub truncated: bool,
    /// `artifact://<session>/<id>` pointers to lossless payloads.
    pub artifact_refs: Vec<String>,
}

impl ToolResult {
    /// Successful result without a body.
    pub fn ok(summary: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Ok,
            code: None,
            summary: summary.into(),
            body: None,
            truncated: false,
            artifact_refs: Vec::new(),
        }
    }

    /// Successful result with a body.
    pub fn ok_with_body(summary: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Ok,
            code: None,
            summary: summary.into(),
            body: Some(body.into()),
            truncated: false,
            artifact_refs: Vec::new(),
        }
    }

    /// Failed result.
    pub fn error(code: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Error,
            code: Some(code.into()),
            summary: summary.into(),
            body: None,
            truncated: false,
            artifact_refs: Vec::new(),
        }
    }

    /// Failed result with a structured body.
    pub fn error_with_body(
        code: impl Into<String>,
        summary: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            status: ToolStatus::Error,
            code: Some(code.into()),
            summary: summary.into(),
            body: Some(body.into()),
            truncated: false,
            artifact_refs: Vec::new(),
        }
    }

    /// Result with no output.
    pub fn empty(summary: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Empty,
            code: None,
            summary: summary.into(),
            body: None,
            truncated: false,
            artifact_refs: Vec::new(),
        }
    }

    /// Clipped result that points at lossless artifacts.
    pub fn truncated(
        summary: impl Into<String>,
        body: impl Into<String>,
        artifact_refs: Vec<String>,
    ) -> Self {
        Self {
            status: ToolStatus::Truncated,
            code: Some("truncated".to_owned()),
            summary: summary.into(),
            body: Some(body.into()),
            truncated: true,
            artifact_refs,
        }
    }

    /// True when the observation is an error.
    pub fn is_error(&self) -> bool {
        self.status == ToolStatus::Error
    }
}

/// How much fidelity the host must preserve for this tool's output (SPEC §10.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputSafety {
    /// No lossy compression; overflow is offloaded with a recallable pointer.
    #[default]
    Exact,
    /// Structured compression/offload is allowed.
    Compact,
    /// Pass through untouched (binary/image/base64).
    Passthrough,
}

/// Tool risk level for approval decisions (SPEC §5.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    /// Low risk.
    #[default]
    Low,
    /// Medium risk.
    Medium,
    /// High risk.
    High,
    /// Critical risk.
    Critical,
}

/// Side-effect scope vocabulary (SPEC §5.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideEffectScope {
    /// No side effects.
    #[default]
    None,
    /// Mutates the workspace.
    Workspace,
    /// Mutates git state.
    Git,
    /// Network access.
    Network,
    /// System-level operations.
    System,
    /// Mutates session state.
    Session,
    /// Interacts with the user.
    #[serde(rename = "userInteraction")]
    UserInteraction,
}

/// Declarative tool metadata consumed by the host, approval layer and profiles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Stable tool name used in model tool calls.
    pub name: String,
    /// Model-facing description.
    pub description: String,
    /// JSON Schema for arguments.
    pub input_schema: Value,
    /// Fidelity requirement for observations.
    pub output_safety: OutputSafety,
    /// Risk level assigned by the host.
    pub risk_level: RiskLevel,
    /// Side-effect scope assigned by the host.
    pub side_effect_scope: SideEffectScope,
    /// True when the tool never mutates state.
    pub read_only: bool,
    /// True when the tool deletes/overwrites destructive state.
    pub destructive: bool,
    /// True when every invocation must be approved regardless of policy.
    pub always_ask: bool,
}

impl ToolSpec {
    /// Builds a read-only, low-risk spec with an empty schema.
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema: Value::Object(serde_json::Map::new()),
            output_safety: OutputSafety::Exact,
            risk_level: RiskLevel::Low,
            side_effect_scope: SideEffectScope::None,
            read_only: true,
            destructive: false,
            always_ask: false,
        }
    }

    /// Attaches a JSON input schema.
    pub fn with_schema(mut self, schema: Value) -> Self {
        self.input_schema = schema;
        self
    }

    /// Declares that bounded/compact observations are acceptable.
    pub fn compact_output(mut self) -> Self {
        self.output_safety = OutputSafety::Compact;
        self
    }

    /// Marks the tool as a workspace writer.
    pub fn workspace_writer(mut self, risk: RiskLevel) -> Self {
        self.output_safety = OutputSafety::Compact;
        self.risk_level = risk;
        self.side_effect_scope = SideEffectScope::Workspace;
        self.read_only = false;
        self
    }
}

/// A file version observed by the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRecord {
    /// Version returned to the model at read time.
    pub version: FileVersion,
    /// Monotonic read sequence (later reads get larger values).
    pub seq: u64,
    /// Path as supplied by the tool call.
    pub path: PathBuf,
}

/// Session-local read ledger used to enforce read-before-write.
///
/// Keys are normalised lexically below the workspace root (see
/// [`ToolContext::state_key`]) so `a/b.txt` and an absolute spelling of the
/// same path share one entry. Windows comparison is case-insensitive.
#[derive(Debug, Clone, Default)]
pub struct FileState {
    reads: HashMap<PathBuf, ReadRecord>,
    next_seq: u64,
}

impl FileState {
    /// Creates an empty ledger.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a successful read and returns its sequence number.
    pub fn record_read(&mut self, path: impl Into<PathBuf>, version: FileVersion) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        let path = path.into();
        self.reads
            .insert(state_key(&path), ReadRecord { version, seq, path });
        seq
    }

    /// Most recent read of `path`, if any.
    pub fn last_read(&self, path: &Path) -> Option<&ReadRecord> {
        self.reads.get(&state_key(path))
    }

    /// True when `path` was read and the on-disk version still matches.
    pub fn is_fresh(&self, path: &Path, current: &FileVersion) -> bool {
        self.last_read(path)
            .is_some_and(|record| same_version(&record.version, current))
    }

    /// Forgets a path (used after a write records the new version).
    pub fn forget(&mut self, path: &Path) {
        self.reads.remove(&state_key(path));
    }

    /// Enforces read-before-write.
    ///
    /// Returns `Ok(seq)` when the current version matches the last read, or a
    /// [`StaleRead`] describing whether the file was never read or changed.
    pub fn check(&self, path: &Path, current: &FileVersion) -> Result<u64, StaleRead> {
        match self.last_read(path) {
            None => Err(StaleRead {
                path: path.to_path_buf(),
                expected: None,
                actual: Some(current.clone()),
                reason: StaleReadKind::NotRead,
            }),
            Some(record) if !same_version(&record.version, current) => Err(StaleRead {
                path: path.to_path_buf(),
                expected: Some(record.version.clone()),
                actual: Some(current.clone()),
                reason: StaleReadKind::Modified,
            }),
            Some(record) => Ok(record.seq),
        }
    }

    /// Number of tracked paths (used by hosts/tests).
    pub fn len(&self) -> usize {
        self.reads.len()
    }

    /// True when nothing has been read.
    pub fn is_empty(&self) -> bool {
        self.reads.is_empty()
    }
}

/// Why a write was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StaleReadKind {
    /// The session never read the file.
    NotRead,
    /// The file changed after the last read.
    Modified,
}

/// Read-before-write failure returned by [`FileState::check`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("stale read for {path}: expected {expected:?}, actual {actual:?}; re-read the file before writing")]
pub struct StaleRead {
    /// Target path.
    pub path: PathBuf,
    /// Version last read in this session, `None` when never read.
    pub expected: Option<FileVersion>,
    /// Current on-disk version.
    pub actual: Option<FileVersion>,
    /// Distinguishes never-read from externally modified.
    pub reason: StaleReadKind,
}

impl StaleRead {
    /// Machine-readable code for [`ToolResult::code`].
    pub fn code(&self) -> &'static str {
        match self.reason {
            StaleReadKind::NotRead => "not_read",
            StaleReadKind::Modified => "stale_read",
        }
    }
}

/// True when two versions describe the same raw bytes (all fields equal).
pub fn same_version(a: &FileVersion, b: &FileVersion) -> bool {
    a.mtime_ms == b.mtime_ms && a.size == b.size && a.sha256 == b.sha256
}

/// Normalises a path into the session ledger key.
///
/// Paths passed to this function are already resolved to absolute workspace
/// paths. On Windows keys are lowercased because the filesystem is
/// case-insensitive.
pub fn state_key(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    {
        PathBuf::from(text.to_lowercase())
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(text.as_ref())
    }
}

/// Execution context handed to every tool.
///
/// `pipeline` is the only write path; `file_state` enforces read-before-write;
/// `artifacts_dir` receives lossless payloads referenced by
/// [`ToolResult::artifact_refs`].
#[derive(Clone)]
pub struct ToolContext {
    /// Canonical workspace root.
    pub workspace_root: PathBuf,
    /// Session identifier used in artifact refs.
    pub session_id: String,
    /// Read ledger shared by all tools in one session.
    pub file_state: Arc<Mutex<FileState>>,
    /// Locked, atomic file pipeline rooted at `workspace_root`.
    pub pipeline: Arc<FilePipeline>,
    /// Optional PTY shell manager sharing the same workspace/artifacts.
    pub shell: Option<Arc<crate::shell::ShellManager>>,
    /// Optional writer/executor for sandboxed commands (P10).
    ///
    /// When absent, `shell_exec` keeps the P7 PTY behavior and reports the
    /// reduced enforcement; `sandbox_exec` fails closed with
    /// `sandbox_unavailable`.
    pub sandbox: Option<Arc<witcode_sandbox::ExecutionWorld>>,
    /// Optional gate for writes outside the workspace (P10).
    ///
    /// Without a gate, write/edit/patch reject external targets before reading
    /// or writing, preserving the P7 fail-closed default.
    pub external_write_gate: Option<Arc<dyn ExternalWriteGate>>,
    /// Provider tool-call id for write intents/approval correlation.
    pub call_id: Option<String>,
    /// Session artifact directory (created lazily).
    pub artifacts_dir: PathBuf,
}

impl ToolContext {
    /// Builds a context from a pipeline (its root is reused as workspace root).
    pub fn new(
        session_id: impl Into<String>,
        pipeline: Arc<FilePipeline>,
        artifacts_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            workspace_root: pipeline.workspace_root().to_path_buf(),
            session_id: session_id.into(),
            file_state: Arc::new(Mutex::new(FileState::new())),
            pipeline,
            shell: None,
            sandbox: None,
            external_write_gate: None,
            call_id: None,
            artifacts_dir: artifacts_dir.into(),
        }
    }

    /// Attaches a PTY shell manager.
    pub fn with_shell(mut self, shell: Arc<crate::shell::ShellManager>) -> Self {
        self.shell = Some(shell);
        self
    }

    /// Attaches the sandbox execution world used by `sandbox_exec` and
    /// `shell_exec`.
    pub fn with_sandbox(mut self, sandbox: Arc<witcode_sandbox::ExecutionWorld>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    /// Attaches the external-write authorization gate.
    ///
    /// The pipeline-level gate installed with
    /// [`FilePipeline::with_external_write_gate`] remains a fallback.
    pub fn with_external_write_gate(mut self, gate: Arc<dyn ExternalWriteGate>) -> Self {
        self.external_write_gate = Some(gate);
        self
    }

    /// Sets the provider tool-call id used for write intents.
    pub fn with_call_id(mut self, call_id: impl Into<String>) -> Self {
        self.call_id = Some(call_id.into());
        self
    }

    /// Shell manager for shell tools, when the host enabled one.
    pub fn shell_manager(&self) -> Option<&Arc<crate::shell::ShellManager>> {
        self.shell.as_ref()
    }

    /// Sandbox execution world, when the host enabled one.
    pub fn sandbox_world(&self) -> Option<&Arc<witcode_sandbox::ExecutionWorld>> {
        self.sandbox.as_ref()
    }

    /// Call id for the current write intent.
    ///
    /// Hosts should set [`Self::call_id`] per provider call. When absent, a
    /// process-unique id is generated so approval correlation never collides.
    pub fn write_call_id(&self) -> String {
        if let Some(call_id) = self.call_id.as_ref().filter(|id| !id.trim().is_empty()) {
            return call_id.clone();
        }
        static NEXT_INTENT: AtomicU64 = AtomicU64::new(1);
        let n = NEXT_INTENT.fetch_add(1, Ordering::Relaxed);
        format!("{}-write-{}-{n}", self.session_id, std::process::id())
    }

    /// External write gate, if the host attached one.
    pub fn external_write_gate(&self) -> Option<&Arc<dyn ExternalWriteGate>> {
        self.external_write_gate.as_ref()
    }

    /// Builds a context with an explicit workspace root.
    pub fn with_workspace_root(
        workspace_root: impl Into<PathBuf>,
        session_id: impl Into<String>,
        pipeline: Arc<FilePipeline>,
        artifacts_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            session_id: session_id.into(),
            file_state: Arc::new(Mutex::new(FileState::new())),
            pipeline,
            shell: None,
            sandbox: None,
            external_write_gate: None,
            call_id: None,
            artifacts_dir: artifacts_dir.into(),
        }
    }

    /// Locks the read ledger, recovering from a poisoned mutex.
    pub fn file_state(&self) -> MutexGuard<'_, FileState> {
        self.file_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Ledger key for an already-resolved absolute path.
    pub fn state_key(&self, path: &Path) -> PathBuf {
        state_key(path)
    }

    /// Writes a lossless artifact and returns its `artifact://` reference.
    pub fn write_artifact(
        &self,
        kind: &str,
        suggested_name: &str,
        content: &str,
    ) -> Option<String> {
        let dir = &self.artifacts_dir;
        if std::fs::create_dir_all(dir).is_err() {
            return None;
        }
        let hash = crate::fs::hash::sha256_hex(content);
        let safe = crate::fs::path::sanitize_file_name(suggested_name);
        let file_name = format!("{kind}-{}-{safe}.txt", &hash[..12.min(hash.len())]);
        let path = dir.join(&file_name);
        if std::fs::write(&path, content).is_err() {
            return None;
        }
        Some(format!("artifact://{}/{}", self.session_id, file_name))
    }
}

/// A built-in tool implementation.
pub trait Tool: Send + Sync {
    /// Static metadata for registry/approval/profile use.
    fn spec(&self) -> &ToolSpec;

    /// Executes the tool. Implementations must return an observation, never
    /// panic; host-level errors are represented as [`ToolResult::error`].
    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult;
}

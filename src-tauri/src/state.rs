//! Desktop-side state: session store, projection hubs and channel subscribers.
//!
//! Decision 0004 §6 fixes the shape:
//!
//! - one [`SessionStore`] rooted at the app data directory (sessions live in
//!   `<data>/sessions/<session_id>`),
//! - one [`ProjectionHub`] per opened session,
//! - one subscriber list per session holding `tauri::ipc::Channel`s.
//!
//! The UI never writes session state directly: it submits a [`UserIntent`] and
//! receives snapshots/deltas through [`ProjectionMessage`] channels. All state
//! mutations go through the append-only session log first.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::ipc::Channel;
use uuid::Uuid;
use witcode_core::events::Event;
use witcode_core::partner::PartnerBroker;
use witcode_core::projection::{
    ProjectionHub, ProjectionMessage, Snapshot, UserIntent, MAX_USER_MESSAGE_CHARS,
};
use witcode_core::secrets::{SecretsSession, SecretsStore};
use witcode_core::session::paths::is_valid_session_id;
use witcode_core::session::{SessionMeta, SessionPaths, SessionStore, StoreError};
use witcode_core::settings::{Settings, SettingsStore};
use witcode_core::web::{ReadOnlyShare, ShareContent, ShareInfo, ShareMessage, ShareStatus};
use witcode_engine::MemoryRuntime;

use crate::host::{ApprovalBridge, SessionEngineEntry, StreamBridge};
use crate::plugin_host::{PluginRuntime, PluginRuntimeWiring};
use crate::runtime_host::{
    HostRuntimeEvents, RuntimeApprover, RuntimeEventSink, RuntimeHost, UiRuntimeApprover,
};

/// Checks a user intent before anything is written to the session log.
///
/// The intent enum itself lives in `witcode_core::projection` (decision 0004
/// §5); only the desktop-side policy (non-empty, length cap) lives here.
pub fn validate_intent(intent: &UserIntent) -> Result<(), String> {
    match intent {
        UserIntent::SendMessage { text } => {
            if text.trim().is_empty() {
                return Err("message text must not be empty".to_owned());
            }
            if text.chars().count() > MAX_USER_MESSAGE_CHARS {
                return Err(format!(
                    "message text exceeds {MAX_USER_MESSAGE_CHARS} characters"
                ));
            }
            Ok(())
        }
        UserIntent::CancelRun | UserIntent::Resync => Ok(()),
    }
}

/// Result returned to the UI after an intent has been processed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IntentResult {
    /// A `message/user` event was appended at `seq`.
    MessageAppended { seq: u64 },
    /// A `turn/aborted` event was appended at `seq` (P4 always logs it).
    TurnAborted { seq: u64 },
    /// A running turn received the cancel flag; its engine writes the terminal
    /// `turn/aborted` event itself.
    CancelRequested,
    /// The projection generation was bumped and a fresh snapshot is available.
    Resynced { gen: u64, rev: u64 },
}

/// One row of the sidebar session list (decision 0015 §3.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    /// Canonical session id (also the directory name).
    pub id: String,
    /// First user message, truncated to 60 characters; `新会话` when absent.
    pub title: String,
    /// Workspace recorded in `meta.json`.
    pub workspace: String,
    /// Creation timestamp (RFC3339).
    pub created_at: String,
    /// Last mutation timestamp (RFC3339).
    pub updated_at: String,
    /// Lifecycle status (`active` / `closed`).
    pub status: String,
    /// Highest sequence number known for the session.
    pub last_seq: u64,
    /// Whether the host engine currently runs a turn for this session.
    pub running: bool,
}

/// Aggregated token/cost usage for one session (decision 0015 §3.1).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsage {
    /// Total input tokens (including cached and cache-write tokens).
    pub input_tokens: u64,
    /// Cached input tokens.
    pub cached_input_tokens: u64,
    /// Cache-write input tokens.
    pub cache_write_input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Sum of `cost.total` over every recorded usage event.
    pub cost_usd: f64,
    /// Currency of the first recorded usage event; `USD` when none recorded.
    pub currency: String,
    /// Number of distinct turns that recorded usage.
    pub turns: u32,
    /// Number of `usage/recorded` events.
    pub steps: u32,
}

/// Per-window desktop state managed by Tauri.
///
/// Every field is shared behind an `Arc` so background engine threads and the
/// H1 `SessionLog`/`AuditSink` implementations can use the same host state.
#[derive(Clone)]
pub struct DesktopState {
    pub(crate) data_root: Arc<PathBuf>,
    pub(crate) store: Arc<Mutex<SessionStore>>,
    pub(crate) hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
    pub(crate) subscribers: Arc<Mutex<HashMap<String, Vec<Channel<ProjectionMessage>>>>>,
    pub(crate) settings_store: SettingsStore,
    pub(crate) settings: Arc<Mutex<Settings>>,
    pub(crate) settings_epoch: Arc<AtomicU64>,
    pub(crate) secrets_store: SecretsStore,
    pub(crate) secrets: Arc<Mutex<Option<SecretsSession>>>,
    pub(crate) engines: Arc<Mutex<HashMap<String, SessionEngineEntry>>>,
    pub(crate) approval: Arc<ApprovalBridge>,
    /// P20 streaming delta/end event bridge (non-persistent display channel).
    pub(crate) stream: Arc<StreamBridge>,
    /// Long-term memory runtime (P14); shared by every session engine and the
    /// memory commands.
    pub(crate) memory: Arc<MemoryRuntime>,
    /// Settings epoch for which the memory embedder was last applied (P18).
    /// `ensure_engine` refreshes the embedder at most once per epoch.
    pub(crate) memory_embedder_epoch: Arc<AtomicU64>,
    /// Partner brokers per session (epoch-scoped) so concurrent consults for
    /// one decision point share a panel.
    pub(crate) partner_brokers: Arc<Mutex<HashMap<String, (u64, PartnerBroker)>>>,
    /// Session most recently opened by the UI; partner/memory commands that do
    /// not carry a session id audit against it.
    pub(crate) current_session: Arc<Mutex<Option<String>>>,
    /// P15 read-only localhost web share (at most one at a time).
    pub(crate) web_share: Arc<ReadOnlyShare>,
    /// P15 plugin installer, gateway, slot catalog and MCP runtime.
    pub(crate) plugins: Arc<PluginRuntime>,
    /// P16 external agent runtimes (descriptors, PTY panes, resume store).
    pub(crate) runtimes: Arc<RuntimeHost>,
}

impl DesktopState {
    /// Opens the session store below `data_root` (sessions land in
    /// `<data_root>/sessions`). Tests inject a temporary directory here.
    pub fn new(data_root: impl Into<PathBuf>) -> Result<Self, String> {
        let data_root = data_root.into();
        std::fs::create_dir_all(&data_root).map_err(|err| {
            format!(
                "failed to create data directory {}: {err}",
                data_root.display()
            )
        })?;
        let store = SessionStore::open(&data_root).map_err(|err| err.to_string())?;
        let settings_store = SettingsStore::new(&data_root);
        let settings = settings_store.load().map_err(|err| err.to_string())?;
        let secrets_store = SecretsStore::new(data_root.join("secrets.enc.json"));
        let memory = MemoryRuntime::open(data_root.join("memory"))
            .map_err(|err| format!("打开记忆库失败：{err}"))?;
        // Settings are the durable source of truth after P14; mirror the saved
        // policy into the runtime so a restart matches what the user last saved.
        memory
            .set_policy(settings.memory_policy.clone())
            .map_err(|err| format!("应用设置中的记忆策略失败：{err}"))?;

        // P15 shared primitives: the plugin runtime's installer/gateway hooks
        // only hold these Arcs (never `DesktopState`), so no cycle is created.
        let store = Arc::new(Mutex::new(store));
        let hubs: Arc<Mutex<HashMap<String, ProjectionHub>>> = Arc::new(Mutex::new(HashMap::new()));
        let subscribers: Arc<Mutex<HashMap<String, Vec<Channel<ProjectionMessage>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let engines = Arc::new(Mutex::new(HashMap::new()));
        let approval = Arc::new(ApprovalBridge::new());
        let stream = Arc::new(StreamBridge::new());
        let current_session = Arc::new(Mutex::new(None));
        let plugins = Arc::new(
            PluginRuntime::open_with_sink(
                &data_root,
                PluginRuntimeWiring {
                    store: Arc::clone(&store),
                    hubs: Arc::clone(&hubs),
                    subscribers: Arc::clone(&subscribers),
                    engines: Arc::clone(&engines),
                    approval: Arc::clone(&approval),
                    current_session: Arc::clone(&current_session),
                },
            )
            .map_err(|err| format!("初始化插件运行时失败：{err}"))?,
        );

        // P16: runtime events and approvals reuse the same session primitives
        // (no `DesktopState` cycle). The app handle is attached later.
        let runtime_events: Arc<dyn RuntimeEventSink> = Arc::new(HostRuntimeEvents::new(
            Arc::clone(&store),
            Arc::clone(&hubs),
            Arc::clone(&subscribers),
            Arc::clone(&current_session),
        ));
        let runtime_approver: Arc<dyn RuntimeApprover> = Arc::new(UiRuntimeApprover::new(
            Arc::clone(&approval),
            Arc::clone(&runtime_events),
        ));
        let runtimes = Arc::new(
            RuntimeHost::open(&data_root, None, runtime_approver, runtime_events)
                .map_err(|err| format!("初始化外部运行时失败：{err}"))?,
        );

        Ok(Self {
            data_root: Arc::new(data_root),
            store,
            hubs,
            subscribers,
            settings_store,
            settings: Arc::new(Mutex::new(settings)),
            settings_epoch: Arc::new(AtomicU64::new(1)),
            secrets_store,
            secrets: Arc::new(Mutex::new(None)),
            engines,
            approval,
            stream,
            memory: Arc::new(memory),
            memory_embedder_epoch: Arc::new(AtomicU64::new(0)),
            partner_brokers: Arc::new(Mutex::new(HashMap::new())),
            current_session,
            web_share: Arc::new(ReadOnlyShare::new()),
            plugins,
            runtimes,
        })
    }

    /// Root directory holding settings, secrets, sessions and artifacts.
    pub(crate) fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// Current settings snapshot.
    pub(crate) fn settings_snapshot(&self) -> Settings {
        lock(&self.settings).clone()
    }

    /// Monotonic configuration generation; engines built for an older epoch
    /// are discarded before the next turn.
    pub(crate) fn settings_epoch(&self) -> u64 {
        self.settings_epoch
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Marks every cached engine stale and cancels running turns.
    pub(crate) fn invalidate_engines(&self) {
        self.settings_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        lock(&self.partner_brokers).clear();
        let entries: Vec<SessionEngineEntry> = {
            let mut engines = lock(&self.engines);
            engines.drain().map(|(_, entry)| entry).collect()
        };
        for entry in entries {
            self.approval.cancel_session(&entry.session_id);
            entry.approval.settle_all("设置或密钥已变更");
            entry.engine.cancel(&entry.session_id);
        }
    }

    /// Creates or loads a session and returns its current projection snapshot.
    ///
    /// `session_id = None` generates a fresh UUID v7. A requested id that does
    /// not exist on disk is created with a `session/created` event, matching
    /// decision 0004 §6.
    pub fn open_session(
        &self,
        session_id: Option<String>,
        workspace_path: Option<String>,
    ) -> Result<Snapshot, String> {
        let session_id = match session_id {
            Some(id) => {
                if !is_valid_session_id(&id) {
                    return Err(format!("invalid session id: {id}"));
                }
                id
            }
            None => Uuid::now_v7().to_string(),
        };
        *lock(&self.current_session) = Some(session_id.clone());

        {
            let hubs = lock(&self.hubs);
            if let Some(hub) = hubs.get(&session_id) {
                return Ok(hub.snapshot());
            }
        }

        // New sessions use the explicitly requested workspace, then the
        // configured settings root, and only then the process cwd. Existing
        // sessions keep the path recorded in their original `session/created`
        // event because the hub/session is reused above.
        let workspace = workspace_path
            .or_else(|| self.settings_snapshot().workspace_root)
            .unwrap_or_else(default_workspace);
        let workspace_key = workspace_key(&workspace);

        let events = {
            let store = lock(&self.store);
            let paths = SessionPaths::new(store.root(), &session_id);
            if !paths.session_dir().is_dir() {
                let meta = SessionMeta::new(&session_id, &workspace_key, &workspace);
                store.create_session(meta).map_err(|err| err.to_string())?;
                let created = Event::new_session(
                    &session_id,
                    "session/created",
                    json!({
                        "workspace_path": workspace,
                        "workspace_key": workspace_key,
                    }),
                )
                .map_err(|err| err.to_string())?;
                store.append(created).map_err(|err| err.to_string())?;
            }
            store.read_all(&session_id).map_err(|err| err.to_string())?
        };

        let hub = ProjectionHub::open(session_id.clone(), events);
        let mut hubs = lock(&self.hubs);
        Ok(hubs.entry(session_id).or_insert(hub).snapshot())
    }

    /// Lists every indexed session for the sidebar, newest `updated_at` first.
    ///
    /// A session whose event log cannot be read is skipped (with a diagnostic
    /// on stderr) instead of failing the whole list; the sidebar should still
    /// render when one session directory is damaged or removed.
    pub fn session_summaries(&self) -> Result<Vec<SessionSummary>, String> {
        let mut sessions = {
            let store = lock(&self.store);
            store
                .list_sessions()
                .map_err(|err| format!("读取会话列表失败：{err}"))?
        };
        // SQLite lists by created_at; the sidebar needs updated_at semantics.
        sessions.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.session_id.cmp(&right.session_id))
        });

        let mut summaries = Vec::with_capacity(sessions.len());
        for meta in sessions {
            match self.session_summary(&meta) {
                Ok(summary) => summaries.push(summary),
                Err(err) => {
                    eprintln!(
                        "witcode: skipping unreadable session {}: {err}",
                        meta.session_id
                    );
                }
            }
        }
        Ok(summaries)
    }

    /// Aggregates `usage/recorded` events for one session.
    ///
    /// The event log is append-only, so this is a read-only fold over all
    /// events; sessions with no usage events return a zeroed summary.
    pub fn session_usage(&self, session_id: &str) -> Result<SessionUsage, String> {
        let events = {
            let store = lock(&self.store);
            store.read_all(session_id).map_err(|err| match err {
                StoreError::SessionNotFound(id) => format!("会话不存在：{id}"),
                StoreError::InvalidSessionId(id) => format!("无效的会话 id：{id}"),
                other => format!("读取会话用量失败：{other}"),
            })?
        };
        Ok(aggregate_usage(&events))
    }

    /// Starts the read-only localhost share for one session.
    ///
    /// The shared snapshot is captured here: page/JSON readers see the session
    /// state as of this call. A second start while running is rejected by the
    /// core singleton.
    pub fn start_share(&self, session_id: &str) -> Result<ShareInfo, String> {
        if !is_valid_session_id(session_id) {
            return Err(format!("无效的会话 id：{session_id}"));
        }
        let snapshot = self.snapshot(session_id)?;
        let title = {
            let store = lock(&self.store);
            session_title(&store, session_id)?
        };
        let workspace = {
            let store = lock(&self.store);
            let paths = SessionPaths::new(store.root(), session_id);
            SessionMeta::load(&paths)
                .map(|meta| meta.workspace_path.display().to_string())
                .unwrap_or_default()
        };
        let status = snapshot.state["status"]
            .as_str()
            .unwrap_or("idle")
            .to_owned();
        let last_seq = snapshot.state["last_seq"].as_u64().unwrap_or(0);
        let messages = snapshot.state["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|message| {
                let role = message.get("role").and_then(Value::as_str)?;
                let content = message.get("content").and_then(Value::as_str).unwrap_or("");
                Some(ShareMessage::new(role, content))
            })
            .collect();

        self.web_share
            .start(ShareContent::new(
                session_id, title, workspace, status, last_seq, messages,
            ))
            .map_err(|err| err.to_string())
            .inspect(|info| {
                // Best-effort audit: the share is already running, and a log
                // failure must not tear it down.
                if let Err(error) = self.append_audit_event(
                    session_id,
                    "web/share_started",
                    json!({
                        "port": info.port,
                        "executionLocation": "本机 · 只读",
                    }),
                ) {
                    eprintln!("witcode: failed to audit web share start: {error}");
                }
            })
    }

    /// Stops the read-only share; returns whether one was running.
    pub fn stop_share(&self) -> bool {
        let status = self.web_share.status();
        let stopped = self.web_share.stop();
        if stopped {
            if let Some(session_id) = status.session_id.as_deref() {
                if let Err(error) = self.append_audit_event(
                    session_id,
                    "web/share_stopped",
                    json!({ "port": status.port }),
                ) {
                    eprintln!("witcode: failed to audit web share stop: {error}");
                }
            }
        }
        stopped
    }

    /// Current share status view.
    pub fn share_status(&self) -> ShareStatus {
        self.web_share.status()
    }

    fn session_summary(&self, meta: &SessionMeta) -> Result<SessionSummary, String> {
        let (title, last_seq) = {
            let store = lock(&self.store);
            let title = session_title(&store, &meta.session_id)?;
            let last_seq = store
                .last_seq(&meta.session_id)
                .map_err(|err| err.to_string())?;
            (title, last_seq)
        };
        Ok(SessionSummary {
            id: meta.session_id.clone(),
            title,
            workspace: meta.workspace_path.display().to_string(),
            created_at: meta.created_at.to_rfc3339(),
            updated_at: meta.updated_at.to_rfc3339(),
            status: meta.status.as_str().to_owned(),
            last_seq,
            running: self.engine_is_running(&meta.session_id),
        })
    }

    fn engine_is_running(&self, session_id: &str) -> bool {
        let engines = lock(&self.engines);
        engines
            .get(session_id)
            .is_some_and(|entry| entry.engine.is_running(session_id))
    }

    /// Re-fetches the snapshot for an already opened session.
    pub fn snapshot(&self, session_id: &str) -> Result<Snapshot, String> {
        self.ensure_hub(session_id)?;
        let hubs = lock(&self.hubs);
        let hub = hubs
            .get(session_id)
            .ok_or_else(|| format!("session is not open: {session_id}"))?;
        Ok(hub.snapshot())
    }

    /// Registers a subscription after sending the initial snapshot on it.
    ///
    /// A failed initial send (window already closed) is an error and the
    /// channel is not registered.
    pub fn subscribe(
        &self,
        session_id: &str,
        channel: Channel<ProjectionMessage>,
    ) -> Result<(), String> {
        let snapshot = self.snapshot(session_id)?;
        channel
            .send(ProjectionMessage::Snapshot(snapshot))
            .map_err(|err| format!("failed to send initial snapshot: {err}"))?;

        let mut subscribers = lock(&self.subscribers);
        let list = subscribers.entry(session_id.to_owned()).or_default();
        // Re-subscribing with the same channel must not duplicate messages.
        list.retain(|existing| existing.id() != channel.id());
        list.push(channel);
        Ok(())
    }

    /// Applies one validated user intent to the session log and projection.
    pub fn submit_intent(
        &self,
        session_id: &str,
        intent: UserIntent,
    ) -> Result<IntentResult, String> {
        validate_intent(&intent)?;
        if !is_valid_session_id(session_id) {
            return Err(format!("invalid session id: {session_id}"));
        }
        self.ensure_hub(session_id)?;

        match intent {
            UserIntent::SendMessage { text } => {
                // Fail before writing anything when no provider/key/engine is
                // ready; the user gets a readable error instead of an orphan
                // user message.
                let engine = self.ensure_engine(session_id)?;
                if engine.is_running(session_id) {
                    return Err("当前会话已有运行中的 turn".to_owned());
                }
                let event = Event::new_session(session_id, "message/user", json!({ "text": text }))
                    .map_err(|err| err.to_string())?;
                let stored = self.append(event)?;
                let seq = stored.seq;
                self.apply_and_broadcast(session_id, stored)?;

                let worker_state = self.clone();
                let worker_session = session_id.to_owned();
                std::thread::spawn(move || {
                    if let Err(err) = engine.run_turn(&worker_session) {
                        worker_state.record_engine_failure(&worker_session, &err);
                    }
                });

                Ok(IntentResult::MessageAppended { seq })
            }
            UserIntent::CancelRun => {
                let running_engine = {
                    let engines = lock(&self.engines);
                    engines
                        .get(session_id)
                        .map(|entry| Arc::clone(&entry.engine))
                };
                if let Some(engine) = running_engine {
                    if engine.is_running(session_id) {
                        // Wake the desktop answerer first so an approval wait
                        // does not block the cancel, then set the engine flag.
                        self.approval.cancel_session(session_id);
                        engine.cancel(session_id);
                        return Ok(IntentResult::CancelRequested);
                    }
                }

                let event =
                    Event::new_session(session_id, "turn/aborted", json!({ "reason": "user" }))
                        .map_err(|err| err.to_string())?;
                let stored = self.append(event)?;
                let seq = stored.seq;
                self.apply_and_broadcast(session_id, stored)?;
                Ok(IntentResult::TurnAborted { seq })
            }
            UserIntent::Resync => {
                let snapshot = {
                    let mut hubs = lock(&self.hubs);
                    let hub = hubs
                        .get_mut(session_id)
                        .ok_or_else(|| format!("session is not open: {session_id}"))?;
                    hub.resync()
                };
                self.broadcast(
                    session_id,
                    ProjectionMessage::ResyncRequired {
                        gen: snapshot.gen,
                        reason: "client_requested".to_owned(),
                    },
                );
                self.broadcast(session_id, ProjectionMessage::Snapshot(snapshot.clone()));
                Ok(IntentResult::Resynced {
                    gen: snapshot.gen,
                    rev: snapshot.rev,
                })
            }
        }
    }

    /// Appends an event to the session log.
    pub(crate) fn append(&self, event: Event) -> Result<Event, String> {
        let store = lock(&self.store);
        store.append(event).map_err(|err| err.to_string())
    }

    /// Applies one persisted event to the hub and broadcasts a delta when the
    /// projection changed (decision 0004 §2: no change, no delta, no rev).
    pub(crate) fn apply_and_broadcast(&self, session_id: &str, event: Event) -> Result<(), String> {
        let delta = {
            let mut hubs = lock(&self.hubs);
            let hub = hubs
                .get_mut(session_id)
                .ok_or_else(|| format!("session is not open: {session_id}"))?;
            hub.apply(event).map_err(|err| err.to_string())?
        };
        if let Some(delta) = delta {
            self.broadcast(session_id, ProjectionMessage::Delta(delta));
        }
        Ok(())
    }

    /// Sends a message to every subscriber of `session_id`.
    ///
    /// Channels whose send fails (closed window) are removed; other
    /// subscribers keep receiving.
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

    /// Loads a hub from the session log when it is not cached yet.
    pub(crate) fn ensure_hub(&self, session_id: &str) -> Result<(), String> {
        if !is_valid_session_id(session_id) {
            return Err(format!("invalid session id: {session_id}"));
        }
        {
            let hubs = lock(&self.hubs);
            if hubs.contains_key(session_id) {
                return Ok(());
            }
        }

        let events = {
            let store = lock(&self.store);
            store.read_all(session_id).map_err(|err| err.to_string())?
        };
        let hub = ProjectionHub::open(session_id.to_owned(), events);
        let mut hubs = lock(&self.hubs);
        hubs.entry(session_id.to_owned()).or_insert(hub);
        Ok(())
    }
}

/// Default workspace path when the UI does not supply one.
fn default_workspace() -> String {
    std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_default()
}

/// Stable key for a workspace path (FNV-1a 64-bit, hex encoded).
///
/// SPEC calls for a workspace identity key; P4 does not do path
/// canonicalisation yet, so the exact string is hashed as given.
pub(crate) fn workspace_key(workspace: &str) -> String {
    // Memory scopes compare this key with the canonical pipeline root, so the
    // configured string must be canonicalised the same way.
    let text = Path::new(workspace)
        .canonicalize()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| workspace.to_owned());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Longest sidebar title taken from the first user message.
const SESSION_TITLE_MAX_CHARS: usize = 60;

/// Title fallback for sessions without a usable user message.
const SESSION_TITLE_FALLBACK: &str = "新会话";

/// Default currency when no usage event recorded one.
const DEFAULT_USAGE_CURRENCY: &str = "USD";

/// Finds the first `message/user` in the session's opening events.
///
/// Only the first 50 events are scanned: the first user message can only be
/// preceded by `session/created` (and at most a handful of setup events), so
/// this keeps `session_list` cheap for long sessions.
pub(crate) fn session_title(store: &SessionStore, session_id: &str) -> Result<String, String> {
    let events = store
        .read_range(session_id, 1, 50)
        .map_err(|err| err.to_string())?;
    for event in events {
        if event.kind != "message/user" {
            continue;
        }
        let Some(text) = event.payload.get("text").and_then(Value::as_str) else {
            continue;
        };
        let text = text.trim();
        if !text.is_empty() {
            return Ok(text.chars().take(SESSION_TITLE_MAX_CHARS).collect());
        }
    }
    Ok(SESSION_TITLE_FALLBACK.to_owned())
}

/// Folds every `usage/recorded` event into one summary.
///
/// Missing fields count as zero (older/partial records must not discard the
/// whole session's usage). `turn_id` is taken from the event envelope first
/// (the engine sets it there) and from the payload as a fallback.
fn aggregate_usage(events: &[Event]) -> SessionUsage {
    let mut usage = SessionUsage::default();
    let mut turns = std::collections::BTreeSet::new();
    let mut currency: Option<String> = None;

    for event in events.iter().filter(|event| event.kind == "usage/recorded") {
        usage.steps = usage.steps.saturating_add(1);
        let payload = &event.payload;

        if let Some(tokens) = payload.get("usage") {
            usage.input_tokens = usage
                .input_tokens
                .saturating_add(token_count(tokens, "input_tokens"));
            usage.cached_input_tokens = usage
                .cached_input_tokens
                .saturating_add(token_count(tokens, "cached_input_tokens"));
            usage.cache_write_input_tokens = usage
                .cache_write_input_tokens
                .saturating_add(token_count(tokens, "cache_write_input_tokens"));
            usage.output_tokens = usage
                .output_tokens
                .saturating_add(token_count(tokens, "output_tokens"));
        }

        if let Some(cost) = payload.get("cost") {
            if let Some(total) = cost.get("total").and_then(Value::as_f64) {
                usage.cost_usd += total;
            }
            if currency.is_none() {
                currency = cost
                    .get("currency")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned);
            }
        }

        let turn_id = event
            .turn_id
            .as_deref()
            .or_else(|| payload.get("turn_id").and_then(Value::as_str));
        if let Some(turn_id) = turn_id.filter(|value| !value.is_empty()) {
            turns.insert(turn_id.to_owned());
        }
    }

    usage.turns = u32::try_from(turns.len()).unwrap_or(u32::MAX);
    usage.currency = currency.unwrap_or_else(|| DEFAULT_USAGE_CURRENCY.to_owned());
    usage
}

/// Reads one unsigned token counter, treating absent/mistyped fields as zero.
fn token_count(tokens: &Value, field: &str) -> u64 {
    tokens.get(field).and_then(Value::as_u64).unwrap_or(0)
}

/// Locks a mutex, recovering the guard if a previous holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Test-only helpers shared by the state tests.
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::time::Duration;
    use tauri::ipc::InvokeResponseBody;
    use witcode_core::approval::{
        ApprovalAuditEvent, ApprovalPolicy, ApprovalService, AuditError, AuditSink,
    };
    use witcode_core::budget::BudgetLimits;
    use witcode_core::context::ContextPolicy;
    use witcode_engine::{Engine, EngineConfig, EngineError, SessionLog};
    use witcode_llm::{
        AdapterCapabilities, ChatRequest, ChatResponse, LlmError, LlmErrorKind, ModelAdapter,
        PriceTable, StreamEvent,
    };
    use witcode_tools::ToolRegistry;

    use crate::host::SessionEngineEntry;

    /// Creates an in-process channel recording every deserialised message.
    fn recording_channel() -> (
        Channel<ProjectionMessage>,
        Arc<Mutex<Vec<ProjectionMessage>>>,
    ) {
        let received = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let channel = Channel::new(move |body: InvokeResponseBody| {
            if let InvokeResponseBody::Json(json) = body {
                let message: ProjectionMessage =
                    serde_json::from_str(&json).expect("channel carries projection JSON");
                sink.lock().unwrap().push(message);
            }
            Ok(())
        });
        (channel, received)
    }

    fn opened_session(state: &DesktopState) -> String {
        state.open_session(None, None).unwrap().state["session_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Appends a user message through the same log path `submit_intent` uses,
    /// without requiring a configured engine. Projection/broadcast tests use
    /// this so they stay independent of provider credentials.
    fn append_user_message(state: &DesktopState, session_id: &str, text: &str) -> u64 {
        let event = Event::new_session(session_id, "message/user", json!({ "text": text }))
            .expect("valid user event");
        let stored = state.append(event).expect("append user message");
        let seq = stored.seq;
        state
            .apply_and_broadcast(session_id, stored)
            .expect("project user message");
        seq
    }

    fn set_workspace_root(state: &DesktopState, workspace: &str) {
        let mut settings = state.settings_snapshot();
        settings.workspace_root = Some(workspace.to_owned());
        state
            .settings_store
            .save(&settings)
            .expect("save workspace setting");
        *state
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
    }

    fn created_workspace(state: &DesktopState, session_id: &str) -> String {
        let store = state
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let events = store.read_all(session_id).expect("read session events");
        events
            .iter()
            .find(|event| event.kind == "session/created")
            .and_then(|event| event.payload.get("workspace_path"))
            .and_then(serde_json::Value::as_str)
            .expect("session/created workspace_path")
            .to_owned()
    }

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("witcode-p4b-{}", Uuid::now_v7()));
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

    fn state() -> (TempRoot, DesktopState) {
        let root = TempRoot::new();
        let state = DesktopState::new(root.path()).expect("open desktop state");
        (root, state)
    }

    #[test]
    fn user_intent_deserializes_with_type_tag() {
        let send: UserIntent =
            serde_json::from_str(r#"{"type":"send_message","text":"hello"}"#).unwrap();
        assert_eq!(
            send,
            UserIntent::SendMessage {
                text: "hello".to_owned()
            }
        );

        let cancel: UserIntent = serde_json::from_str(r#"{"type":"cancel_run"}"#).unwrap();
        assert_eq!(cancel, UserIntent::CancelRun);

        let resync: UserIntent = serde_json::from_str(r#"{"type":"resync"}"#).unwrap();
        assert_eq!(resync, UserIntent::Resync);
    }

    #[test]
    fn unknown_or_malformed_intents_are_rejected() {
        assert!(serde_json::from_str::<UserIntent>(r#"{"type":"delete_everything"}"#).is_err());
        assert!(serde_json::from_str::<UserIntent>(r#"{"type":"send_message"}"#).is_err());
        assert!(serde_json::from_str::<UserIntent>(r#"{"text":"no tag"}"#).is_err());
        assert!(serde_json::from_str::<UserIntent>(r#"{"type":42}"#).is_err());
    }

    #[test]
    fn send_message_validation_enforces_non_empty_and_length_cap() {
        let empty = UserIntent::SendMessage {
            text: String::new(),
        };
        assert!(validate_intent(&empty).is_err());

        let whitespace = UserIntent::SendMessage {
            text: " \n\t ".to_owned(),
        };
        assert!(validate_intent(&whitespace).is_err());

        let at_cap = UserIntent::SendMessage {
            text: "a".repeat(MAX_USER_MESSAGE_CHARS),
        };
        assert!(validate_intent(&at_cap).is_ok());

        let over_cap = UserIntent::SendMessage {
            text: "a".repeat(MAX_USER_MESSAGE_CHARS + 1),
        };
        assert!(validate_intent(&over_cap).is_err());

        // The cap counts Unicode scalar values, not bytes.
        let multibyte = UserIntent::SendMessage {
            text: "б".repeat(MAX_USER_MESSAGE_CHARS),
        };
        assert!(validate_intent(&multibyte).is_ok());
        let UserIntent::SendMessage { text } = &multibyte else {
            unreachable!("constructed a SendMessage intent");
        };
        assert!(text.len() > MAX_USER_MESSAGE_CHARS);

        assert!(validate_intent(&UserIntent::CancelRun).is_ok());
        assert!(validate_intent(&UserIntent::Resync).is_ok());
    }

    #[test]
    fn open_creates_session_with_created_event_and_empty_messages() {
        let (root, state) = state();
        let snapshot = state
            .open_session(None, Some("C:/work/example".to_owned()))
            .unwrap();

        assert_eq!(snapshot.gen, 1);
        assert_eq!(snapshot.rev, 0);
        assert_eq!(snapshot.state["status"], "idle");
        assert_eq!(snapshot.state["last_seq"], 1);
        assert_eq!(snapshot.state["messages"].as_array().unwrap().len(), 0);
        assert!(snapshot.state["inbox"].as_array().unwrap().is_empty());
        assert!(is_valid_session_id(
            snapshot.state["session_id"].as_str().unwrap()
        ));

        let sessions = fs::read_dir(root.path().join("sessions")).unwrap().count();
        assert_eq!(sessions, 1);
    }

    #[test]
    fn new_session_records_settings_workspace_when_ui_sends_none() {
        let (root, state) = state();
        let workspace = root.path().join("configured-workspace");
        fs::create_dir_all(&workspace).unwrap();
        let workspace = workspace.display().to_string();
        set_workspace_root(&state, &workspace);

        let snapshot = state.open_session(None, None).unwrap();
        let id = snapshot.state["session_id"].as_str().unwrap().to_owned();

        assert_eq!(created_workspace(&state, &id), workspace);
    }

    #[test]
    fn existing_session_keeps_its_recorded_workspace_after_settings_change() {
        let (root, state) = state();
        let first = root.path().join("first-workspace");
        let second = root.path().join("second-workspace");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();

        let snapshot = state
            .open_session(None, Some(first.display().to_string()))
            .unwrap();
        let id = snapshot.state["session_id"].as_str().unwrap().to_owned();

        set_workspace_root(&state, &second.display().to_string());
        state.open_session(Some(id.clone()), None).unwrap();

        assert_eq!(created_workspace(&state, &id), first.display().to_string());
    }

    #[test]
    fn opening_the_same_id_twice_reuses_the_hub() {
        let (_root, state) = state();
        let first = state.open_session(None, None).unwrap();
        let id = first.state["session_id"].as_str().unwrap().to_owned();

        let second = state.open_session(Some(id.clone()), None).unwrap();
        assert_eq!(second.state["session_id"], id);
        assert_eq!(second.rev, first.rev);
        assert_eq!(first.state["last_seq"], 1, "no duplicate session/created");
    }

    #[test]
    fn invalid_session_ids_are_rejected_before_touching_disk() {
        let (root, state) = state();
        let err = state
            .open_session(Some("../escape".to_owned()), None)
            .unwrap_err();
        assert!(err.contains("invalid session id"));
        assert_eq!(
            fs::read_dir(root.path().join("sessions")).unwrap().count(),
            0
        );
    }

    #[test]
    fn send_without_configured_provider_fails_before_appending() {
        let (_root, state) = state();
        let opened = state.open_session(None, None).unwrap();
        let id = opened.state["session_id"].as_str().unwrap().to_owned();

        let err = state
            .submit_intent(
                &id,
                UserIntent::SendMessage {
                    text: "hello".to_owned(),
                },
            )
            .unwrap_err();
        assert!(err.contains("active provider"));

        let snapshot = state.snapshot(&id).unwrap();
        assert_eq!(snapshot.state["last_seq"], 1);
        assert_eq!(snapshot.state["messages"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn appended_user_message_updates_snapshot() {
        let (_root, state) = state();
        let id = opened_session(&state);

        let seq = append_user_message(&state, &id, "hello");
        assert_eq!(seq, 2);

        let snapshot = state.snapshot(&id).unwrap();
        assert_eq!(snapshot.state["last_seq"], 2);
        let messages = snapshot.state["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"], "hello");
        assert_eq!(snapshot.rev, 1);
    }

    #[test]
    fn rejected_intent_does_not_append() {
        let (_root, state) = state();
        let opened = state.open_session(None, None).unwrap();
        let id = opened.state["session_id"].as_str().unwrap().to_owned();

        let err = state
            .submit_intent(
                &id,
                UserIntent::SendMessage {
                    text: "   ".to_owned(),
                },
            )
            .unwrap_err();
        assert!(err.contains("must not be empty"));

        let snapshot = state.snapshot(&id).unwrap();
        assert_eq!(snapshot.state["last_seq"], 1);
        assert_eq!(snapshot.state["messages"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn cancel_run_logs_turn_aborted() {
        let (_root, state) = state();
        let opened = state.open_session(None, None).unwrap();
        let id = opened.state["session_id"].as_str().unwrap().to_owned();

        let result = state.submit_intent(&id, UserIntent::CancelRun).unwrap();
        assert_eq!(result, IntentResult::TurnAborted { seq: 2 });

        let snapshot = state.snapshot(&id).unwrap();
        assert_eq!(snapshot.state["last_seq"], 2);
        assert_eq!(snapshot.state["status"], "idle");
    }

    #[test]
    fn resync_bumps_generation_and_returns_fresh_snapshot() {
        let (_root, state) = state();
        let opened = state.open_session(None, None).unwrap();
        let id = opened.state["session_id"].as_str().unwrap().to_owned();

        let result = state.submit_intent(&id, UserIntent::Resync).unwrap();
        assert_eq!(result, IntentResult::Resynced { gen: 2, rev: 0 });

        let snapshot = state.snapshot(&id).unwrap();
        assert_eq!(snapshot.gen, 2);
    }

    #[test]
    fn unknown_session_snapshot_is_an_error() {
        let (_root, state) = state();
        let err = state
            .snapshot("0199c0f0-0000-7000-8000-0000000000aa")
            .unwrap_err();
        assert!(err.contains("not found") || err.contains("session storage"));
    }

    #[test]
    fn workspace_key_is_stable_and_path_sensitive() {
        assert_eq!(workspace_key("C:/a"), workspace_key("C:/a"));
        assert_ne!(workspace_key("C:/a"), workspace_key("C:/b"));
        assert_eq!(workspace_key("C:/a").len(), 16);
    }

    #[test]
    fn snapshot_state_serializes_as_expected_shape() {
        let (_root, state) = state();
        let snapshot = state.open_session(None, None).unwrap();
        let value = serde_json::to_value(&snapshot).unwrap();
        for field in ["gen", "rev", "state"] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        for field in ["session_id", "status", "messages", "inbox", "last_seq"] {
            assert!(value["state"].get(field).is_some(), "missing state.{field}");
        }
    }

    #[test]
    fn subscribe_sends_snapshot_then_streams_deltas() {
        let (_root, state) = state();
        let id = opened_session(&state);
        let (channel, received) = recording_channel();

        state.subscribe(&id, channel).unwrap();
        {
            let messages = received.lock().unwrap();
            assert_eq!(messages.len(), 1);
            assert!(matches!(messages[0], ProjectionMessage::Snapshot(_)));
        }

        append_user_message(&state, &id, "hello");

        let messages = received.lock().unwrap();
        assert_eq!(messages.len(), 2);
        let ProjectionMessage::Delta(delta) = &messages[1] else {
            panic!("second message must be a delta");
        };
        assert_eq!(delta.gen, 1);
        assert_eq!(delta.base_rev, 0);
        assert!(!delta.patch.is_empty());
    }

    #[test]
    fn failed_channel_is_removed_without_affecting_other_subscribers() {
        let (_root, state) = state();
        let id = opened_session(&state);
        let (good, received) = recording_channel();

        let alive = Arc::new(AtomicBool::new(true));
        let attempts = Arc::new(AtomicUsize::new(0));
        let alive_for_handler = Arc::clone(&alive);
        let attempts_for_handler = Arc::clone(&attempts);
        let bad = Channel::<ProjectionMessage>::new(move |_| {
            attempts_for_handler.fetch_add(1, Ordering::SeqCst);
            if alive_for_handler.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(tauri::Error::FailedToReceiveMessage)
            }
        });

        state.subscribe(&id, good).unwrap();
        state.subscribe(&id, bad).unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "initial snapshot sent");

        alive.store(false, Ordering::SeqCst);
        append_user_message(&state, &id, "first");
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "failed send attempted");

        append_user_message(&state, &id, "second");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            2,
            "failed channel must be removed"
        );
        // The healthy subscriber sees its snapshot plus both deltas.
        assert_eq!(received.lock().unwrap().len(), 3);
    }

    #[test]
    fn resync_broadcasts_resync_required_then_snapshot() {
        let (_root, state) = state();
        let id = opened_session(&state);
        let (channel, received) = recording_channel();
        state.subscribe(&id, channel).unwrap();

        state.submit_intent(&id, UserIntent::Resync).unwrap();

        let messages = received.lock().unwrap();
        assert_eq!(messages.len(), 3);
        assert!(matches!(messages[0], ProjectionMessage::Snapshot(_)));
        let ProjectionMessage::ResyncRequired { gen, reason } = &messages[1] else {
            panic!("second message must be resync_required");
        };
        assert_eq!(*gen, 2);
        assert_eq!(reason, "client_requested");
        let ProjectionMessage::Snapshot(snapshot) = &messages[2] else {
            panic!("third message must be the fresh snapshot");
        };
        assert_eq!(snapshot.gen, 2);
        assert_eq!(snapshot.rev, 0);
    }

    fn append_usage(
        state: &DesktopState,
        session_id: &str,
        turn_id: Option<&str>,
        tokens: [u64; 4],
        cost: (f64, &str),
    ) {
        let [input, cached, cache_write, output] = tokens;
        let (total, currency) = cost;
        let payload = json!({
            "turn_id": turn_id,
            "usage": {
                "input_tokens": input,
                "cached_input_tokens": cached,
                "cache_write_input_tokens": cache_write,
                "output_tokens": output,
            },
            "cost": { "total": total, "currency": currency },
        });
        let mut event =
            Event::new_session(session_id, "usage/recorded", payload).expect("valid usage event");
        if let Some(turn_id) = turn_id {
            event = event.with_turn_id(turn_id);
        }
        state.append(event).expect("append usage event");
    }

    #[test]
    fn session_list_uses_first_user_message_as_title() {
        let (_root, state) = state();
        let id = opened_session(&state);
        append_user_message(&state, &id, "  第一条消息  ");
        append_user_message(&state, &id, "第二条消息");

        let summaries = state.session_summaries().unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, id);
        assert_eq!(summaries[0].title, "第一条消息");
        assert_eq!(summaries[0].status, "active");
        assert_eq!(summaries[0].last_seq, 3);
        assert!(!summaries[0].running);
        assert!(!summaries[0].workspace.is_empty());
        assert!(summaries[0].created_at.contains('T'));
        assert!(!summaries[0].updated_at.is_empty());
    }

    #[test]
    fn session_list_truncates_title_to_60_chars_and_falls_back() {
        let (_root, state) = state();
        let long = opened_session(&state);
        append_user_message(&state, &long, &"长".repeat(80));

        let empty = opened_session(&state);

        let summaries = state.session_summaries().unwrap();
        let title_of = |id: &str| {
            summaries
                .iter()
                .find(|summary| summary.id == id)
                .map(|summary| summary.title.clone())
                .expect("session listed")
        };
        let truncated = title_of(&long);
        assert_eq!(truncated.chars().count(), 60);
        assert_eq!(truncated, "长".repeat(60));
        assert_eq!(title_of(&empty), "新会话");
    }

    #[test]
    fn session_list_sorts_by_updated_at_descending() {
        let (root, state) = state();
        let older = opened_session(&state);
        std::thread::sleep(Duration::from_millis(5));
        let newer = opened_session(&state);

        // SQLite lists by created_at; touching the older session must move it
        // to the top of the sidebar list.
        std::thread::sleep(Duration::from_millis(5));
        let paths = SessionPaths::new(root.path(), older.clone());
        let mut meta = SessionMeta::load(&paths).expect("load older meta");
        meta.touch();
        state
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .create_session(meta)
            .expect("update older meta");

        let ids: Vec<String> = state
            .session_summaries()
            .unwrap()
            .into_iter()
            .map(|summary| summary.id)
            .collect();
        assert_eq!(ids, vec![older, newer]);
    }

    #[test]
    fn session_list_skips_unreadable_sessions() {
        let (root, state) = state();
        let healthy = opened_session(&state);
        let broken = opened_session(&state);
        fs::remove_dir_all(SessionPaths::new(root.path(), &broken).session_dir())
            .expect("remove broken session directory");

        let summaries = state.session_summaries().unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, healthy);
    }

    #[test]
    fn session_usage_aggregates_tokens_cost_and_turns() {
        let (_root, state) = state();
        let id = opened_session(&state);
        append_user_message(&state, &id, "hello");
        append_usage(&state, &id, Some("turn-1"), [100, 10, 5, 20], (0.5, "USD"));
        append_usage(&state, &id, Some("turn-1"), [50, 0, 0, 10], (0.25, "USD"));
        append_usage(&state, &id, Some("turn-2"), [1, 2, 3, 4], (1.0, "EUR"));
        // Missing turn id: still a step, but not a distinct turn.
        append_usage(&state, &id, None, [10, 0, 0, 5], (0.5, "GBP"));

        let usage = state.session_usage(&id).unwrap();
        assert_eq!(usage.input_tokens, 161);
        assert_eq!(usage.cached_input_tokens, 12);
        assert_eq!(usage.cache_write_input_tokens, 8);
        assert_eq!(usage.output_tokens, 39);
        assert!((usage.cost_usd - 2.25).abs() < f64::EPSILON);
        assert_eq!(usage.currency, "USD", "currency comes from the first event");
        assert_eq!(usage.steps, 4);
        assert_eq!(usage.turns, 2);
    }

    #[test]
    fn session_usage_empty_session_is_zeroed() {
        let (_root, state) = state();
        let id = opened_session(&state);

        let usage = state.session_usage(&id).unwrap();
        assert_eq!(usage.input_tokens, 0);
        assert_eq!(usage.cached_input_tokens, 0);
        assert_eq!(usage.cache_write_input_tokens, 0);
        assert_eq!(usage.output_tokens, 0);
        assert_eq!(usage.cost_usd, 0.0);
        assert_eq!(usage.currency, "USD");
        assert_eq!(usage.turns, 0);
        assert_eq!(usage.steps, 0);
    }

    #[test]
    fn session_usage_unknown_session_returns_readable_error() {
        let (_root, state) = state();
        let err = state
            .session_usage("0199c0f0-0000-7000-8000-0000000000aa")
            .unwrap_err();
        assert!(err.contains("会话不存在"), "{err}");

        let err = state.session_usage("../escape").unwrap_err();
        assert!(err.contains("无效的会话 id"), "{err}");
    }

    #[test]
    fn session_views_serialize_with_camel_case_fields() {
        let summary = SessionSummary {
            id: "id".to_owned(),
            title: "title".to_owned(),
            workspace: "C:/work".to_owned(),
            created_at: "2026-12-07T00:00:00+00:00".to_owned(),
            updated_at: "2026-12-07T00:00:00+00:00".to_owned(),
            status: "active".to_owned(),
            last_seq: 3,
            running: true,
        };
        let value = serde_json::to_value(&summary).unwrap();
        for field in [
            "id",
            "title",
            "workspace",
            "createdAt",
            "updatedAt",
            "status",
            "lastSeq",
            "running",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert!(value.get("created_at").is_none());
        assert!(value.get("last_seq").is_none());

        let usage = SessionUsage::default();
        let value = serde_json::to_value(&usage).unwrap();
        for field in [
            "inputTokens",
            "cachedInputTokens",
            "cacheWriteInputTokens",
            "outputTokens",
            "costUsd",
            "currency",
            "turns",
            "steps",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert!(value.get("input_tokens").is_none());
    }

    /// Adapter that blocks inside `complete` so a turn stays observably
    /// running until the test releases it.
    struct BlockingAdapter {
        capabilities: AdapterCapabilities,
        entered: Mutex<Option<mpsc::Sender<()>>>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl ModelAdapter for BlockingAdapter {
        fn id(&self) -> &str {
            "blocking-test"
        }

        fn capabilities(&self) -> &AdapterCapabilities {
            &self.capabilities
        }

        fn complete(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
            if let Some(sender) = self
                .entered
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take()
            {
                let _ = sender.send(());
            }
            let _ = self
                .release
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .recv();
            Err(LlmError::new(LlmErrorKind::Other, "test adapter stopped"))
        }

        fn stream(
            &self,
            _request: ChatRequest,
        ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError>
        {
            Err(LlmError::new(
                LlmErrorKind::NotImplemented,
                "stream is unused in this test",
            ))
        }
    }

    #[derive(Default)]
    struct MemoryLog {
        events: Mutex<Vec<Event>>,
    }

    impl SessionLog for MemoryLog {
        fn append(&self, session_id: &str, mut event: Event) -> Result<Event, EngineError> {
            if event.session_id != session_id {
                return Err(EngineError::Log("event session mismatch".to_owned()));
            }
            let mut events = self
                .events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            event.seq = events.len() as u64 + 1;
            events.push(event.clone());
            Ok(event)
        }

        fn read_all(&self, _session_id: &str) -> Result<Vec<Event>, EngineError> {
            Ok(self
                .events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone())
        }
    }

    struct NoAudit;

    impl AuditSink for NoAudit {
        fn write(&self, _event: &ApprovalAuditEvent) -> Result<(), AuditError> {
            Ok(())
        }
    }

    fn blocking_engine(
        root: &std::path::Path,
    ) -> (Arc<Engine>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let capabilities = AdapterCapabilities {
            streaming: false,
            tool_calls: false,
            vision: false,
            context_window: 8_192,
            max_input_tokens: 8_192,
            max_output_tokens: 1_024,
            usage_semantics: "test.v1".to_owned(),
            cost_table: PriceTable {
                version: "test-v1".to_owned(),
                input_per_mtok: 1.0,
                cached_input_per_mtok: 1.0,
                cache_write_per_mtok: 1.0,
                output_per_mtok: 1.0,
                currency: "USD".to_owned(),
            },
        };
        let adapter = Arc::new(BlockingAdapter {
            capabilities,
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(release_rx),
        });
        let engine = Engine::new(EngineConfig {
            workspace_root: root.to_path_buf(),
            artifacts_root: root.join("artifacts"),
            log: Arc::new(MemoryLog::default()),
            registry: Arc::new(ToolRegistry::with_builtins()),
            adapter,
            model: "test-model".to_owned(),
            system_prompt: String::new(),
            approval: Arc::new(ApprovalService::with_answerers(
                ApprovalPolicy::default(),
                Vec::new(),
                Arc::new(NoAudit),
            )),
            context_policy: ContextPolicy::new(8_192, 1_024),
            budget_limits: BudgetLimits::default(),
            max_steps: 1,
            sandbox: None,
            memory: None,
            stream_sink: None,
        })
        .expect("test engine builds");
        (Arc::new(engine), entered_rx, release_tx)
    }

    #[test]
    fn session_list_reports_running_engine() {
        let (root, state) = state();
        let id = opened_session(&state);
        let (engine, entered, release) = blocking_engine(&root.path());
        let entry_approval = Arc::new(ApprovalService::with_answerers(
            ApprovalPolicy::default(),
            Vec::new(),
            Arc::new(NoAudit),
        ));
        state
            .engines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                id.clone(),
                SessionEngineEntry {
                    session_id: id.clone(),
                    epoch: state.settings_epoch(),
                    engine: Arc::clone(&engine),
                    approval: entry_approval,
                },
            );

        let runner = {
            let engine = Arc::clone(&engine);
            let id = id.clone();
            std::thread::spawn(move || engine.run_turn(&id))
        };
        entered
            .recv_timeout(Duration::from_secs(5))
            .expect("turn reached the adapter");
        assert!(engine.is_running(&id));

        let summaries = state.session_summaries().unwrap();
        let summary = summaries
            .iter()
            .find(|summary| summary.id == id)
            .expect("running session listed");
        assert!(summary.running);

        release.send(()).expect("release blocking adapter");
        runner
            .join()
            .expect("turn thread")
            .expect("turn finishes after adapter error");
        assert!(!engine.is_running(&id));
    }
}

#[cfg(test)]
mod p14_settings_tests {
    use std::fs;

    use super::*;

    #[test]
    fn startup_mirrors_persisted_memory_policy_into_the_runtime() {
        let root = std::env::temp_dir().join(format!("witcode-p14-policy-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).expect("create root");
        {
            let store = SettingsStore::new(&root);
            let mut settings = Settings::default();
            settings.memory_policy.auto_extract = witcode_core::memory::MemoryAutoExtract::Off;
            settings.memory_policy.require_review = true;
            settings.memory_policy.inject_top_k = 4;
            settings.memory_policy.min_score = 0.25;
            settings.memory_policy.incognito_default = true;
            settings.memory_policy.scopes_enabled = vec![witcode_core::memory::MemoryScope::User];
            store.save(&settings).expect("save settings");
        }

        let state = DesktopState::new(&root).expect("state");
        let policy = state.memory.policy();
        assert_eq!(
            policy.auto_extract,
            witcode_core::memory::MemoryAutoExtract::Off
        );
        assert!(policy.require_review);
        assert_eq!(policy.inject_top_k, 4);
        assert!((policy.min_score - 0.25).abs() < f64::EPSILON);
        assert!(policy.incognito_default);
        assert_eq!(
            policy.scopes_enabled,
            vec![witcode_core::memory::MemoryScope::User]
        );

        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod p15_share_tests {
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    use super::*;

    fn temp_state() -> (PathBuf, DesktopState) {
        let root = std::env::temp_dir().join(format!("witcode-p15-share-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).expect("temp root");
        let state = DesktopState::new(&root).expect("state");
        (root, state)
    }

    fn http_get(port: u16, path: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect share");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        )
        .expect("write request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read response");
        let text = String::from_utf8(raw).expect("utf8");
        let (head, body) = text.split_once("\r\n\r\n").expect("headers");
        let status = head
            .lines()
            .next()
            .expect("status")
            .split_whitespace()
            .nth(1)
            .expect("code")
            .parse()
            .expect("numeric");
        (status, body.to_owned())
    }

    #[test]
    fn web_share_serves_token_scoped_read_only_snapshot() {
        let (root, state) = temp_state();
        let id = state.open_session(None, None).unwrap().state["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
        {
            let event = Event::new_session(&id, "message/user", json!({"text": "share me"}))
                .expect("user event");
            let stored = state.append(event).expect("append");
            state
                .apply_and_broadcast(&id, stored)
                .expect("project message");
        }

        let info = state.start_share(&id).expect("share starts");
        assert_eq!(info.token.len(), 64);
        assert!(info.url.contains(&info.token));
        assert!(info.url.contains(&id));
        assert!(state.share_status().running);
        assert_eq!(
            state.share_status().session_id.as_deref(),
            Some(id.as_str())
        );

        let path = format!("/share/{}/{}/", info.token, id);
        let (status, body) = http_get(info.port, &path);
        assert_eq!(status, 200);
        assert!(body.contains("share me"));
        assert!(body.contains("本机 · 只读"));
        assert!(!body.contains("<script"));

        let (status, body) = http_get(info.port, &format!("{path}api/session"));
        assert_eq!(status, 200);
        let value: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(value["sessionId"], id);
        assert_eq!(value["executionLocation"], "本机 · 只读");
        assert!(value["messages"].as_array().is_some());

        let (status, _) = http_get(info.port, &format!("/share/{}/{}/", "0".repeat(64), id));
        assert_eq!(status, 404);
        let (status, _) = http_get(info.port, &format!("/share/{}/{}/intent", info.token, id));
        assert_eq!(status, 404);

        let second = state.start_share(&id).unwrap_err();
        assert!(second.contains("已有分享"), "{second}");

        assert!(state.stop_share());
        assert!(!state.share_status().running);
        let events = {
            let store = state
                .store
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            store.read_all(&id).expect("events")
        };
        let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
        assert!(kinds.contains(&"web/share_started"));
        assert!(kinds.contains(&"web/share_stopped"));

        let _ = fs::remove_dir_all(root);
    }
}

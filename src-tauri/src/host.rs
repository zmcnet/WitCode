//! H1 engine host: session log, audit sink, desktop approval answerer and
//! per-session engine construction (decision 0014 §5–§6).
//!
//! The UI never talks to the engine directly. `submit_intent` records the
//! user message, builds one [`Engine`] per session from the current settings +
//! unlocked secrets, and runs the turn on a background thread. Every event the
//! engine writes goes through [`HostSessionLog`], which persists it and
//! broadcasts the resulting projection delta.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use witcode_core::approval::{
    AnswererResponse, ApprovalAnswerer, ApprovalAuditEvent, ApprovalAuditKind, ApprovalDecision,
    ApprovalPolicy, ApprovalRequest, ApprovalService, ApprovalSubject, AuditError, AuditSink,
};
use witcode_core::budget::BudgetLimits;
use witcode_core::context::ContextPolicy;
use witcode_core::events::Event;
use witcode_core::memory::HashedEmbedder;
use witcode_core::partner::{
    evaluate_quorum, project, ConsultEnvelope, ConsultPanel, ConsultRequest, DecisionPoint,
    PartnerBroker, PartnerProfile, PartnerRegistry, ProjectionBudget, ProjectionVerbosity, Quorum,
    QuorumKind, SnapshotRef,
};
use witcode_core::settings::{ProviderConfig, ProviderProtocol, Settings};
use witcode_engine::{
    builtin_partner_registry, LlmPartnerCaller, ProviderEmbedder, RuntimeMemorySink, SessionLog,
    StreamSink,
};
use witcode_engine::{Engine, EngineConfig, EngineError};
use witcode_llm::embeddings::EmbeddingsConfig;
use witcode_llm::{
    AdapterCapabilities, AnthropicAdapter, ChatMessage, ChatRequest, Config as LlmConfig,
    OpenAiCompatibleAdapter, PriceTable, RetryPolicy, StaticToken, SystemSleeper,
};
use witcode_tools::{MemoryWriteTool, ToolRegistry};

use crate::state::DesktopState;

/// Independent Tauri event channel for approval prompts (decision 0014 §6).
pub const APPROVAL_EVENT: &str = "witcode://approval-requested";

/// Streaming text / tool-argument deltas (P20, decision 0022).
///
/// Deliberately an `emit` channel, not a command: streaming never enters the
/// session log, the projection hub or the ACL surface.
pub const STREAM_DELTA_EVENT: &str = "witcode://stream-delta";

/// End-of-stream marker for one step (P20, decision 0022).
pub const STREAM_END_EVENT: &str = "witcode://stream-end";

/// Provider test output returned to the settings panel.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderTestView {
    pub ok: bool,
    pub latency_ms: u64,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Session log
// ---------------------------------------------------------------------------

/// Host [`SessionLog`]: persist → update projection hub → broadcast delta.
pub(crate) struct HostSessionLog {
    state: DesktopState,
}

impl HostSessionLog {
    pub(crate) fn new(state: DesktopState) -> Self {
        Self { state }
    }
}

impl SessionLog for HostSessionLog {
    fn append(&self, session_id: &str, event: Event) -> Result<Event, EngineError> {
        if event.session_id != session_id {
            return Err(EngineError::Log(format!(
                "event belongs to session {} but was appended to {session_id}",
                event.session_id
            )));
        }
        let stored = self
            .state
            .append(event)
            .map_err(|err| EngineError::Log(err.to_string()))?;
        self.state
            .apply_and_broadcast(session_id, stored.clone())
            .map_err(|err| EngineError::Log(err.to_string()))?;
        Ok(stored)
    }

    fn read_all(&self, session_id: &str) -> Result<Vec<Event>, EngineError> {
        let store = self
            .state
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        store
            .read_all(session_id)
            .map_err(|err| EngineError::Log(err.to_string()))
    }
}

/// Host [`AuditSink`]: approval audit pairs become ordinary session events.
pub(crate) struct HostAuditSink {
    log: Arc<dyn SessionLog>,
    session_id: String,
}

impl AuditSink for HostAuditSink {
    fn write(&self, event: &ApprovalAuditEvent) -> Result<(), AuditError> {
        let kind = match event.event {
            ApprovalAuditKind::Asked => "approval/asked",
            ApprovalAuditKind::Decided => "approval/decided",
        };
        let payload = serde_json::to_value(event)
            .map_err(|err| AuditError::Rejected(format!("audit serialization: {err}")))?;
        let wrapped = Event::new_session(&self.session_id, kind, payload)
            .map_err(|err| AuditError::Rejected(format!("audit event: {err}")))?;
        self.log
            .append(&self.session_id, wrapped)
            .map(|_| ())
            .map_err(|err| AuditError::Rejected(err.to_string()))
    }
}

// ---------------------------------------------------------------------------
// Desktop approval answerer
// ---------------------------------------------------------------------------

/// Delivers one approval prompt to the UI surface.
pub(crate) trait ApprovalNotifier: Send + Sync {
    fn notify(&self, payload: &Value) -> Result<(), String>;
}

struct TauriNotifier {
    app: AppHandle,
}

impl ApprovalNotifier for TauriNotifier {
    fn notify(&self, payload: &Value) -> Result<(), String> {
        self.app
            .emit(APPROVAL_EVENT, payload.clone())
            .map_err(|err| format!("failed to emit approval event: {err}"))
    }
}

#[derive(Default)]
struct PendingSignal {
    decision: Option<ApprovalDecision>,
    cancelled: bool,
}

struct PendingAnswer {
    session_id: String,
    summary: Value,
    signal: Mutex<PendingSignal>,
    ready: Condvar,
}

/// Correlates `approval_answer` commands with answerers blocked inside
/// `ApprovalService::evaluate`.
pub(crate) struct ApprovalBridge {
    notifier: Mutex<Option<Arc<dyn ApprovalNotifier>>>,
    pending: Mutex<std::collections::HashMap<String, Arc<PendingAnswer>>>,
}

impl ApprovalBridge {
    pub(crate) fn new() -> Self {
        Self {
            notifier: Mutex::new(None),
            pending: Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Installs the Tauri emitter once the app handle exists.
    pub(crate) fn attach_app(&self, app: AppHandle) {
        *self
            .notifier
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(Arc::new(TauriNotifier { app }));
    }

    /// Delivers a decision to the answerer waiting on `correlation_id`.
    pub(crate) fn answer(
        &self,
        correlation_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), String> {
        let pending = {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            pending.get(correlation_id).cloned()
        };
        let Some(pending) = pending else {
            return Err("审批请求不存在、已超时或已处理".to_owned());
        };
        {
            let mut signal = pending
                .signal
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if signal.cancelled {
                return Err("审批请求已取消".to_owned());
            }
            if signal.decision.is_some() {
                return Err("审批请求已提交过结果".to_owned());
            }
            signal.decision = Some(decision);
        }
        pending.ready.notify_all();
        Ok(())
    }

    /// Wakes every pending approval of `session_id` (cancel/lock path).
    pub(crate) fn cancel_session(&self, session_id: &str) {
        let pending: Vec<Arc<PendingAnswer>> = {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            pending
                .values()
                .filter(|entry| entry.session_id == session_id)
                .cloned()
                .collect()
        };
        for entry in pending {
            entry
                .signal
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .cancelled = true;
            entry.ready.notify_all();
        }
    }

    /// Snapshot of unanswered approval prompts for `notifications.list`.
    ///
    /// The summary is intentionally shallow: id, session, kind and risk only.
    /// Paths, argv and tool arguments stay out of the notification body.
    pub(crate) fn pending_summaries(&self) -> Vec<Value> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut summaries: Vec<Value> = pending
            .values()
            .filter_map(|entry| {
                let signal = entry
                    .signal
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if signal.cancelled || signal.decision.is_some() {
                    return None;
                }
                Some(entry.summary.clone())
            })
            .collect();
        summaries.sort_by(|left, right| {
            left.get("id")
                .and_then(Value::as_str)
                .cmp(&right.get("id").and_then(Value::as_str))
        });
        summaries
    }

    fn register(
        &self,
        session_id: &str,
        correlation_id: &str,
        summary: Value,
    ) -> Result<Arc<PendingAnswer>, String> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pending.contains_key(correlation_id) {
            return Err("重复的审批 correlation_id".to_owned());
        }
        let entry = Arc::new(PendingAnswer {
            session_id: session_id.to_owned(),
            summary,
            signal: Mutex::new(PendingSignal::default()),
            ready: Condvar::new(),
        });
        pending.insert(correlation_id.to_owned(), Arc::clone(&entry));
        Ok(entry)
    }

    fn remove(&self, correlation_id: &str) {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(correlation_id);
    }
}

/// `ApprovalAnswerer` backed by the desktop UI event channel.
pub(crate) struct UiAnswerer {
    bridge: Arc<ApprovalBridge>,
    session_id: String,
}

impl UiAnswerer {
    pub(crate) fn new(bridge: Arc<ApprovalBridge>, session_id: impl Into<String>) -> Self {
        Self {
            bridge,
            session_id: session_id.into(),
        }
    }
}

impl ApprovalAnswerer for UiAnswerer {
    fn id(&self) -> &str {
        "desktop-ui"
    }

    fn answer(&self, request: &ApprovalRequest, deadline_ms: u64) -> AnswererResponse {
        let correlation_id = request.correlation_id.clone();
        let pending = match self.bridge.register(
            &self.session_id,
            &correlation_id,
            approval_notification_summary(&self.session_id, request),
        ) {
            Ok(pending) => pending,
            Err(_) => return AnswererResponse::Unavailable,
        };

        let payload = approval_payload(&self.session_id, request);
        let notified = {
            let notifier = self
                .bridge
                .notifier
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            match notifier {
                Some(notifier) => notifier.notify(&payload).is_ok(),
                None => false,
            }
        };
        if !notified {
            self.bridge.remove(&correlation_id);
            return AnswererResponse::Unavailable;
        }

        let deadline = Instant::now() + Duration::from_millis(deadline_ms.max(1));
        let mut signal = pending
            .signal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let response = loop {
            if signal.cancelled {
                break AnswererResponse::Cancelled;
            }
            if let Some(decision) = signal.decision.take() {
                break AnswererResponse::Decision(decision);
            }
            let now = Instant::now();
            if now >= deadline {
                break AnswererResponse::Unavailable;
            }
            let (guard, timeout) = match pending.ready.wait_timeout(signal, deadline - now) {
                Ok(result) => result,
                Err(poisoned) => poisoned.into_inner(),
            };
            signal = guard;
            if timeout.timed_out() && signal.decision.is_none() && !signal.cancelled {
                break AnswererResponse::Unavailable;
            }
        };

        drop(signal);
        self.bridge.remove(&correlation_id);
        response
    }
}

/// Builds the shallow pending-approval summary used by `notifications.list`.
///
/// Deliberately excludes argv, paths and argument text.
fn approval_notification_summary(session_id: &str, request: &ApprovalRequest) -> Value {
    let (kind, title, risk) = match &request.subject {
        ApprovalSubject::Command { .. } => ("command", "命令审批", "high"),
        ApprovalSubject::ToolCall { tool_name, .. } => match tool_name.as_str() {
            "write_file" | "edit" | "patch" => ("edit", "编辑审批", "high"),
            "shell_exec" | "sandbox_exec" | "write_stdin" => ("command", "命令审批", "high"),
            name if name.contains("delete") => ("delete", "删除审批", "critical"),
            _name => ("mcp", "工具审批", "medium"),
        },
    };
    json!({
        "id": request.correlation_id,
        "correlationId": request.correlation_id,
        "sessionId": session_id,
        "kind": kind,
        "title": title,
        "riskLevel": risk,
        "waiting": true,
    })
}

/// Builds the serialized model consumed by `ui/src/approval/request.ts`.
fn approval_payload(session_id: &str, request: &ApprovalRequest) -> Value {
    let kind;
    let title;
    let risk;
    let mut command = Value::Null;
    let mut edit = Value::Null;
    let mut delete = Value::Null;
    let mut mcp = Value::Null;

    match &request.subject {
        ApprovalSubject::Command { argv, cwd, .. } => {
            kind = "command";
            title = "命令审批".to_owned();
            risk = "high";
            command = json!({ "argv": argv, "cwd": cwd });
        }
        ApprovalSubject::ToolCall {
            tool_name,
            args_summary,
            ..
        } => {
            let parsed = serde_json::from_str::<Value>(args_summary).ok();
            let parse_failed = parsed.is_none();
            let path = parsed
                .as_ref()
                .and_then(|value| string_field(value, &["path", "file_path", "target"]))
                .unwrap_or_else(|| {
                    if parse_failed {
                        "（参数摘要已截断，路径未知）".to_owned()
                    } else {
                        "（未提供路径）".to_owned()
                    }
                });
            match tool_name.as_str() {
                "write_file" => {
                    kind = "edit";
                    title = format!("写入文件：{path}");
                    risk = "high";
                    let diff = if parse_failed {
                        args_summary.clone()
                    } else {
                        synthetic_write_diff(&path, parsed.as_ref())
                    };
                    edit = json!({ "path": path, "diff": diff });
                }
                "edit" | "patch" => {
                    kind = "edit";
                    title = format!("编辑文件：{path}");
                    risk = "high";
                    edit = json!({
                        "path": path,
                        "diff": synthetic_edit_diff(&path, parsed.as_ref(), args_summary),
                    });
                }
                "shell_exec" | "sandbox_exec" | "write_stdin" => {
                    kind = "command";
                    title = format!("执行命令：{tool_name}");
                    risk = "high";
                    let argv = parsed
                        .as_ref()
                        .and_then(|value| value.get("argv"))
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .or_else(|| {
                            parsed
                                .as_ref()
                                .and_then(|value| string_field(value, &["command", "cmd"]))
                                .map(|text| vec![text])
                        })
                        .unwrap_or_else(|| vec![args_summary.clone()]);
                    let cwd = parsed
                        .as_ref()
                        .and_then(|value| string_field(value, &["cwd", "workdir"]))
                        .unwrap_or_default();
                    command = json!({ "argv": argv, "cwd": cwd });
                }
                name if name.contains("delete") => {
                    kind = "delete";
                    title = format!("删除文件：{path}");
                    risk = "critical";
                    let paths = parsed
                        .as_ref()
                        .and_then(|value| value.get("paths"))
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_else(|| vec![path]);
                    delete = json!({ "paths": paths });
                }
                name => {
                    kind = "mcp";
                    title = format!("调用工具：{name}");
                    risk = "medium";
                    mcp = json!({
                        "server_id": "tool",
                        "tool_name": name,
                        "args": parsed.unwrap_or_else(|| Value::String(args_summary.clone())),
                    });
                }
            }
        }
    }

    json!({
        "session_id": session_id,
        "item_id": request.correlation_id,
        "correlation_id": request.correlation_id,
        "agent_id": request.agent_id,
        "reason": request.reason,
        "args_hash": request.args_hash,
        "kind": kind,
        "title": title,
        "risk_level": risk,
        "actions": ["approve", "approve_for_session", "deny", "abort"],
        "command": command,
        "edit": edit,
        "delete": delete,
        "mcp": mcp,
    })
}

fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    let object = value.as_object()?;
    for key in keys {
        if let Some(text) = object.get(*key).and_then(Value::as_str) {
            return Some(text.to_owned());
        }
    }
    None
}

fn synthetic_write_diff(path: &str, args: Option<&Value>) -> String {
    let Some(content) = args.and_then(|value| string_field(value, &["content"])) else {
        return String::new();
    };
    let mut diff = format!("--- /dev/null\n+++ b/{path}\n");
    let lines: Vec<&str> = content.lines().collect();
    diff.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len().max(1)));
    for line in lines {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    diff
}

fn synthetic_edit_diff(path: &str, args: Option<&Value>, fallback: &str) -> String {
    let Some(value) = args else {
        return fallback.to_owned();
    };
    let old = string_field(value, &["old_string"]).unwrap_or_default();
    let new = string_field(value, &["new_string"]).unwrap_or_default();
    if old.is_empty() && new.is_empty() {
        return fallback.to_owned();
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut diff = format!("--- a/{path}\n+++ b/{path}\n");
    diff.push_str(&format!(
        "@@ -1,{} +1,{} @@\n",
        old_lines.len(),
        new_lines.len()
    ));
    for line in old_lines {
        diff.push('-');
        diff.push_str(line);
        diff.push('\n');
    }
    for line in new_lines {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    diff
}

// ---------------------------------------------------------------------------
// Streaming bridge (P20 / decision 0022)
// ---------------------------------------------------------------------------

/// Emits `witcode://stream-delta` / `witcode://stream-end` to the desktop UI.
///
/// Same attach pattern as [`ApprovalBridge`]: the app handle is installed once
/// after startup, and a missing handle or a failed emit is logged, never
/// propagated — streaming is a display channel and must not fail a turn.
pub(crate) struct StreamBridge {
    app: Mutex<Option<AppHandle>>,
}

impl StreamBridge {
    pub(crate) fn new() -> Self {
        Self {
            app: Mutex::new(None),
        }
    }

    /// Installs the Tauri emitter once the app handle exists.
    pub(crate) fn attach_app(&self, app: AppHandle) {
        *self
            .app
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(app);
    }

    fn emit(&self, event: &str, payload: Value) {
        let app = self
            .app
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(app) = app else {
            return;
        };
        if let Err(error) = app.emit(event, payload) {
            eprintln!("witcode: failed to emit {event}: {error}");
        }
    }

    fn delta(&self, payload: Value) {
        self.emit(STREAM_DELTA_EVENT, payload);
    }

    fn end(&self, session_id: &str, turn_id: &str, reason: &str) {
        self.emit(
            STREAM_END_EVENT,
            json!({
                "sessionId": session_id,
                "turnId": turn_id,
                "reason": reason,
            }),
        );
    }
}

/// [`StreamSink`] backed by the desktop event bridge.
///
/// Holds `DesktopState` (an `Arc` bundle of shared primitives), not the app
/// handle itself, so engines can be built before the window exists.
pub(crate) struct HostStreamSink {
    state: DesktopState,
}

impl HostStreamSink {
    pub(crate) fn new(state: DesktopState) -> Self {
        Self { state }
    }
}

impl StreamSink for HostStreamSink {
    fn on_text_delta(&self, session_id: &str, turn_id: &str, step: u32, delta: &str) {
        self.state.stream.delta(json!({
            "sessionId": session_id,
            "turnId": turn_id,
            "step": step,
            "textDelta": delta,
        }));
    }

    fn on_tool_args_delta(
        &self,
        session_id: &str,
        turn_id: &str,
        step: u32,
        index: u32,
        name: Option<&str>,
        delta: &str,
    ) {
        self.state.stream.delta(json!({
            "sessionId": session_id,
            "turnId": turn_id,
            "step": step,
            "toolCallIndex": index,
            "toolName": name,
            "toolArgsDelta": delta,
        }));
    }

    fn on_stream_end(&self, session_id: &str, turn_id: &str, reason: &str) {
        self.state.stream.end(session_id, turn_id, reason);
    }
}

// ---------------------------------------------------------------------------
// Engine construction
// ---------------------------------------------------------------------------

/// One cached engine plus the approval service it belongs to.
pub(crate) struct SessionEngineEntry {
    pub(crate) session_id: String,
    pub(crate) epoch: u64,
    pub(crate) engine: Arc<Engine>,
    pub(crate) approval: Arc<ApprovalService>,
}

impl DesktopState {
    /// Installs the Tauri emitter used for approval prompts and runtime events.
    pub fn attach_app_handle(&self, app: AppHandle) {
        self.approval.attach_app(app.clone());
        self.stream.attach_app(app.clone());
        self.runtimes.attach_app(app);
    }

    /// Returns the engine for `session_id`, rebuilding it after a settings or
    /// secrets change. Never uses an empty API key.
    pub(crate) fn ensure_engine(&self, session_id: &str) -> Result<Arc<Engine>, String> {
        let settings = self.settings_snapshot();
        let provider = active_provider(&settings)?;
        let api_key = self.api_key_for(&provider.id)?;
        let epoch = self.settings_epoch();
        // P18: keep the shared memory runtime on the active provider's
        // embedding model. Runs at most once per settings epoch; failures fall
        // back to hashed vectors instead of blocking the conversation.
        self.apply_memory_embedder_for_epoch(&settings, &api_key, epoch);

        if let Some(engine) = self.cached_engine(session_id, epoch) {
            if engine.is_running(session_id) {
                return Err("当前会话已有运行中的 turn".to_owned());
            }
            return Ok(engine);
        }

        {
            let engines = self
                .engines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = engines.get(session_id) {
                if entry.engine.is_running(session_id) {
                    return Err("设置已变更，当前 turn 仍在运行；请先取消或等待结束".to_owned());
                }
            }
        }

        let workspace = self.effective_workspace(&settings, session_id);
        let artifacts_root = self.data_root().join("artifacts");
        let adapter = build_adapter(provider, &api_key)?;

        let log: Arc<dyn SessionLog> = Arc::new(HostSessionLog::new(self.clone()));
        let audit: Arc<dyn AuditSink> = Arc::new(HostAuditSink {
            log: Arc::clone(&log),
            session_id: session_id.to_owned(),
        });
        let answerer: Arc<dyn ApprovalAnswerer> =
            Arc::new(UiAnswerer::new(Arc::clone(&self.approval), session_id));
        let approval = Arc::new(ApprovalService::with_answerers(
            ApprovalPolicy::default(),
            vec![answerer],
            audit,
        ));

        let mut registry = ToolRegistry::with_builtins();
        registry
            .register(Arc::new(MemoryWriteTool::new(Arc::new(
                RuntimeMemorySink::new(Arc::clone(&self.memory)),
            ))))
            .map_err(|err| format!("注册 memory_write 工具失败：{err}"))?;
        // P15: projected MCP tools are injected per engine so a confirmed
        // server appears in the model's tool list with host-assigned risk
        // metadata. Tool calls then flow through the engine approval path.
        self.plugins
            .register_mcp_tools(&mut registry)
            .map_err(|err| format!("注入 MCP 工具失败：{err}"))?;
        let registry = Arc::new(registry);
        let context_policy = ContextPolicy::new(
            u64::from(provider.context_window),
            u64::from(provider.max_output_tokens),
        );
        let budget_limits = BudgetLimits {
            session_usd: settings.session_budget_usd,
            ..BudgetLimits::default()
        };

        // P20: the sink is attached only when the user keeps streaming on; a
        // disabled toggle must reproduce the pre-P20 `complete()` path exactly.
        let stream_sink: Option<Arc<dyn StreamSink>> = if settings.streaming_enabled {
            Some(Arc::new(HostStreamSink::new(self.clone())))
        } else {
            None
        };

        let engine = Engine::new(EngineConfig {
            workspace_root: std::path::PathBuf::from(workspace),
            artifacts_root,
            log,
            registry,
            adapter,
            model: provider.model.clone(),
            system_prompt: settings.system_prompt.clone(),
            approval: Arc::clone(&approval),
            context_policy,
            budget_limits,
            max_steps: settings.max_steps_per_turn.clamp(1, 64),
            sandbox: None,
            memory: Some(Arc::clone(&self.memory)),
            stream_sink,
        })
        .map_err(|err| format!("引擎初始化失败：{err}"))?;
        let engine = Arc::new(engine);

        let mut engines = self
            .engines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // A concurrent send may have won the race; keep its engine only when
        // it was built for the same configuration epoch.
        if let Some(existing) = engines.get(session_id) {
            if existing.epoch == epoch {
                return Ok(Arc::clone(&existing.engine));
            }
        }
        engines.insert(
            session_id.to_owned(),
            SessionEngineEntry {
                session_id: session_id.to_owned(),
                epoch,
                engine: Arc::clone(&engine),
                approval,
            },
        );
        Ok(engine)
    }

    /// Applies the memory embedder once per settings epoch.
    fn apply_memory_embedder_for_epoch(&self, settings: &Settings, api_key: &str, epoch: u64) {
        if self
            .memory_embedder_epoch
            .load(std::sync::atomic::Ordering::SeqCst)
            == epoch
        {
            return;
        }
        self.apply_memory_embedder(settings, api_key);
        self.memory_embedder_epoch
            .store(epoch, std::sync::atomic::Ordering::SeqCst);
    }

    /// Points the memory runtime at the active provider's embedding endpoint.
    ///
    /// - no active provider or no `embedding_model`: deterministic hashed
    ///   embedder (not a failure, so no audit event);
    /// - Anthropic protocol: explicit warning + hashed fallback, because the
    ///   Messages API has no embeddings endpoint;
    /// - OpenAI-compatible: [`ProviderEmbedder`] with retry/redaction.
    ///
    /// A client build failure also degrades to hashes: memory is auxiliary and
    /// must never block a turn.
    fn apply_memory_embedder(&self, settings: &Settings, api_key: &str) {
        let Some(provider) = settings
            .active_provider
            .as_deref()
            .and_then(|id| settings.providers.iter().find(|provider| provider.id == id))
        else {
            self.memory.set_embedder(Box::new(HashedEmbedder::new()));
            return;
        };

        let Some(model) = provider
            .embedding_model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
        else {
            self.memory.set_embedder(Box::new(HashedEmbedder::new()));
            return;
        };

        if provider.protocol == ProviderProtocol::Anthropic {
            eprintln!(
                "witcode: provider `{}` is Anthropic-compatible and does not support /v1/embeddings; using hashed embeddings",
                provider.id
            );
            self.memory
                .set_embedder(Box::new(ProviderEmbedder::hashed_only()));
            return;
        }

        let config = EmbeddingsConfig {
            base_url: normalize_base_url(&provider.base_url),
            model: model.to_owned(),
            retry_policy: RetryPolicy::default(),
            timeout: Duration::from_secs(provider.request_timeout_secs.max(1)),
        };
        match ProviderEmbedder::new(
            config,
            Arc::new(StaticToken::new(api_key)),
            Arc::new(SystemSleeper),
        ) {
            Ok(embedder) => self.memory.set_embedder(Box::new(embedder)),
            Err(error) => {
                eprintln!(
                    "witcode: failed to build embedding client for provider `{}`: {error}; using hashed embeddings",
                    provider.id
                );
                self.memory
                    .set_embedder(Box::new(ProviderEmbedder::hashed_only()));
            }
        }
    }

    fn cached_engine(&self, session_id: &str, epoch: u64) -> Option<Arc<Engine>> {
        let engines = self
            .engines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        engines
            .get(session_id)
            .filter(|entry| entry.epoch == epoch)
            .map(|entry| Arc::clone(&entry.engine))
    }

    fn api_key_for(&self, provider_id: &str) -> Result<String, String> {
        let secrets = self
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(session) = secrets.as_ref() else {
            return Err("密钥库未解锁：请先在设置中解锁或初始化主密码".to_owned());
        };
        match session.get(provider_id) {
            Some(key) if !key.trim().is_empty() => Ok(key.to_owned()),
            _ => Err(format!(
                "provider `{provider_id}` 未配置 API key：请在设置中写入密钥"
            )),
        }
    }

    /// Effective workspace passed to `EngineConfig`.
    ///
    /// The settings root wins so a user who configures a repository after the
    /// UI already opened its boot session still gets tools rooted there. The
    /// recorded `session/created` event is never rewritten; an explicit
    /// per-session workspace is only used when settings leave it unset.
    pub(crate) fn effective_workspace(&self, settings: &Settings, session_id: &str) -> String {
        settings
            .workspace_root
            .clone()
            .or_else(|| self.session_workspace(session_id))
            .unwrap_or_else(default_workspace)
    }

    fn session_workspace(&self, session_id: &str) -> Option<String> {
        let events = {
            let store = self
                .store
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            store.read_all(session_id).ok()?
        };
        events
            .iter()
            .find(|event| event.kind == "session/created")
            .and_then(|event| event.payload.get("workspace_path"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    /// Writes a fallback terminal event when `run_turn` failed before the
    /// engine could guarantee one. A turn that already settled is left alone.
    pub(crate) fn record_engine_failure(&self, session_id: &str, error: &EngineError) {
        // A concurrent send lost the engine's slot; the running turn must keep
        // its own terminal event.
        if matches!(error, EngineError::TurnInProgress) {
            return;
        }
        if !self.session_is_running(session_id) {
            return;
        }
        let event = Event::new_session(
            session_id,
            "turn/aborted",
            json!({ "reason": "engine_error", "error": error.to_string() }),
        );
        if let Ok(event) = event {
            if let Ok(stored) = self.append(event) {
                let _ = self.apply_and_broadcast(session_id, stored);
            }
        }
    }

    fn session_is_running(&self, session_id: &str) -> bool {
        let hubs = self
            .hubs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        hubs.get(session_id)
            .and_then(|hub| hub.state().get("status"))
            .and_then(Value::as_str)
            .map(|status| status == "running")
            .unwrap_or(false)
    }

    /// Tests one configured provider without writing to any session log.
    pub(crate) fn test_provider(&self, provider_id: &str) -> Result<ProviderTestView, String> {
        let settings = self.settings_snapshot();
        let provider = settings
            .providers
            .iter()
            .find(|provider| provider.id == provider_id)
            .ok_or_else(|| format!("未知 provider：{provider_id}"))?;
        let api_key = self.api_key_for(provider_id)?;
        let adapter = build_adapter(provider, &api_key)?;
        let started = Instant::now();
        let request = ChatRequest::new(provider.model.clone(), vec![ChatMessage::user("ping")])
            .with_max_tokens(provider.max_output_tokens.min(16));
        let result = adapter.complete(request);
        let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        Ok(match result {
            Ok(_) => ProviderTestView {
                ok: true,
                latency_ms,
                model: provider.model.clone(),
                error: None,
            },
            Err(err) => ProviderTestView {
                ok: false,
                latency_ms,
                model: provider.model.clone(),
                error: Some(err.to_string()),
            },
        })
    }

    /// Session used by commands that do not carry one (partner consult,
    /// memory writes). Set by every successful `projection_open`.
    pub(crate) fn current_session_id(&self) -> Option<String> {
        lock(&self.current_session).clone()
    }

    /// Workspace key for the current session (project/workspace memory scope).
    pub(crate) fn current_workspace_key(&self) -> Option<String> {
        let settings = self.settings_snapshot();
        let session = self.current_session_id();
        let workspace = self.effective_workspace(&settings, session.as_deref().unwrap_or(""));
        if workspace.trim().is_empty() {
            None
        } else {
            Some(crate::state::workspace_key(&workspace))
        }
    }

    /// Built-in partner profiles bound to the active provider model.
    pub(crate) fn partner_registry(&self) -> PartnerRegistry {
        let settings = self.settings_snapshot();
        let model = settings
            .active_provider
            .as_deref()
            .and_then(|active| {
                settings
                    .providers
                    .iter()
                    .find(|provider| provider.id == active)
            })
            .map(|provider| provider.model.clone())
            .unwrap_or_default();
        builtin_partner_registry(&model)
    }

    /// Broker for `session_id`, rebuilt when settings/secrets change.
    fn partner_broker(&self, session_id: &str) -> Result<PartnerBroker, String> {
        let settings = self.settings_snapshot();
        let provider = active_provider(&settings)?;
        let api_key = self.api_key_for(&provider.id)?;
        let epoch = self.settings_epoch();
        {
            let brokers = lock(&self.partner_brokers);
            if let Some((cached_epoch, broker)) = brokers.get(session_id) {
                if *cached_epoch == epoch {
                    return Ok(broker.clone());
                }
            }
        }
        let adapter = build_adapter(provider, &api_key)?;
        let caller = Arc::new(LlmPartnerCaller::new(adapter, session_id));
        let broker = PartnerBroker::new(caller, 2);
        lock(&self.partner_brokers).insert(session_id.to_owned(), (epoch, broker.clone()));
        Ok(broker)
    }

    /// Runs one manual consult against the current session.
    ///
    /// Every envelope is appended as a `partner/consulted` event so the panel
    /// can be rebuilt by [`Self::partner_panels`].
    pub(crate) fn consult_partners(
        &self,
        question: &str,
        quorum: Quorum,
        verbosity: ProjectionVerbosity,
        partner_ids: Option<Vec<String>>,
    ) -> Result<ConsultPanel, String> {
        if question.trim().is_empty() {
            return Err("咨询问题不能为空".to_owned());
        }
        let session_id = self
            .current_session_id()
            .ok_or_else(|| "请先打开一个会话再咨询伙伴".to_owned())?;
        let registry = self.partner_registry();
        let profiles: Vec<PartnerProfile> = match partner_ids {
            Some(ids) if !ids.is_empty() => {
                let mut selected = Vec::new();
                for id in ids {
                    let profile = registry
                        .get(&id)
                        .ok_or_else(|| format!("未知伙伴：{id}"))?
                        .clone();
                    if !profile.enabled {
                        return Err(format!("伙伴 `{id}` 已停用"));
                    }
                    selected.push(profile);
                }
                selected
            }
            _ => registry.select(&[], ""),
        };
        if profiles.is_empty() {
            return Err("没有启用的伙伴".to_owned());
        }

        let events = {
            let store = lock(&self.store);
            store.read_all(&session_id).map_err(|err| err.to_string())?
        };
        let decision_point_id = format!("manual:{}", uuid::Uuid::now_v7());
        let anchor_seq = events.last().map(|event| event.seq);
        let goal = latest_user_text(&events).unwrap_or_else(|| question.trim().to_owned());
        let mut point = DecisionPoint::new(decision_point_id.clone(), goal, question.trim());
        if let Some(anchor_seq) = anchor_seq {
            point = point.with_anchor_seq(anchor_seq);
        }
        let projection = project(&events, &point, verbosity, ProjectionBudget::default());
        let digest = projection.projection_hash.clone();
        let mut request = ConsultRequest::new(
            decision_point_id.clone(),
            profiles[0].id.clone(),
            question.trim(),
            SnapshotRef {
                id: format!("projection:{digest}"),
                digest,
            },
        );
        request.scope.profile_digest = witcode_engine::profile_digest(&profiles);
        request.deadline_ms = profiles
            .iter()
            .map(|profile| profile.deadline_ms)
            .max()
            .unwrap_or(60_000)
            .max(1);
        request.budget = witcode_core::partner::ConsultBudget {
            max_tokens: profiles
                .iter()
                .map(|profile| profile.max_tokens)
                .sum::<u64>()
                .max(1),
            max_usd: profiles
                .iter()
                .map(|profile| profile.max_usd)
                .sum::<f64>()
                .max(0.01),
        };

        let broker = self.partner_broker(&session_id)?;
        let panel = broker.consult(request, &profiles, &projection, quorum);
        for envelope in &panel.envelopes {
            let payload = json!({
                "panel_id": &decision_point_id,
                "decision_point_id": &decision_point_id,
                "question": question,
                "quorum": { "kind": panel.quorum.kind.as_str(), "min": panel.quorum.min },
                "quorum_met": panel.quorum_met,
                "partner_id": &envelope.partner_id,
                "profile_id": &envelope.profile_id,
                "status": envelope.status.as_str(),
                "verdict": envelope.result.as_ref().map(|result| result.verdict.as_str()),
                "transport": envelope.transport.as_str(),
                "attempt": envelope.attempt,
                "envelope": envelope,
            });
            self.append_audit_event(&session_id, "partner/consulted", payload)?;
        }
        Ok(panel)
    }

    /// Rebuilds consult panels from `partner/consulted` events.
    pub(crate) fn partner_panels(&self, session_id: &str) -> Result<Vec<ConsultPanel>, String> {
        let events = {
            let store = lock(&self.store);
            store.read_all(session_id).map_err(|err| err.to_string())?
        };
        let mut order: Vec<String> = Vec::new();
        let mut groups: std::collections::HashMap<String, (Quorum, Vec<ConsultEnvelope>)> =
            std::collections::HashMap::new();
        for event in events
            .iter()
            .filter(|event| event.kind == "partner/consulted")
        {
            let Some(panel_id) = event.payload.get("panel_id").and_then(Value::as_str) else {
                continue;
            };
            let Some(envelope) = event
                .payload
                .get("envelope")
                .and_then(|value| serde_json::from_value::<ConsultEnvelope>(value.clone()).ok())
            else {
                continue;
            };
            let quorum = event
                .payload
                .get("quorum")
                .and_then(parse_quorum)
                .unwrap_or_default();
            let entry = groups.entry(panel_id.to_owned()).or_insert_with(|| {
                order.push(panel_id.to_owned());
                (quorum, Vec::new())
            });
            entry.1.push(envelope);
        }
        Ok(order
            .into_iter()
            .filter_map(|panel_id| groups.remove(&panel_id))
            .map(|(quorum, envelopes)| evaluate_quorum(quorum, &envelopes))
            .collect())
    }

    /// Appends an audit event without requiring an open projection hub.
    pub(crate) fn append_audit_event(
        &self,
        session_id: &str,
        kind: &str,
        payload: Value,
    ) -> Result<Event, String> {
        let event = Event::new_session(session_id, kind, payload).map_err(|err| err.to_string())?;
        let stored = self.append(event)?;
        self.apply_and_broadcast(session_id, stored.clone())?;
        Ok(stored)
    }
}

fn latest_user_text(events: &[Event]) -> Option<String> {
    events.iter().rev().find_map(|event| {
        if event.kind != "message/user" {
            return None;
        }
        event
            .payload
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    })
}

fn parse_quorum(value: &Value) -> Option<Quorum> {
    let kind = match value.get("kind").and_then(Value::as_str)? {
        "any" => QuorumKind::Any,
        "majority" => QuorumKind::Majority,
        "all" => QuorumKind::All,
        _ => return None,
    };
    let min = value
        .get("min")
        .and_then(Value::as_u64)
        .and_then(|min| u32::try_from(min).ok())
        .unwrap_or(0);
    Some(Quorum { kind, min })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn active_provider(settings: &Settings) -> Result<&ProviderConfig, String> {
    let active = settings
        .active_provider
        .as_deref()
        .ok_or_else(|| "尚未选择 active provider：请在设置中选择一个 provider".to_owned())?;
    settings
        .providers
        .iter()
        .find(|provider| provider.id == active)
        .ok_or_else(|| format!("active provider `{active}` 不在 provider 列表中"))
}

fn build_adapter(
    provider: &ProviderConfig,
    api_key: &str,
) -> Result<Arc<dyn witcode_llm::ModelAdapter>, String> {
    let capabilities = AdapterCapabilities {
        streaming: true,
        tool_calls: true,
        vision: false,
        context_window: provider.context_window,
        max_input_tokens: provider.max_input_tokens.max(1),
        max_output_tokens: provider.max_output_tokens.max(1),
        usage_semantics: match provider.protocol {
            ProviderProtocol::Anthropic => "anthropic.messages.v1".to_owned(),
            ProviderProtocol::OpenAiCompatible => "openai.chat.v1".to_owned(),
        },
        cost_table: PriceTable {
            version: provider.pricing.version.clone(),
            input_per_mtok: provider.pricing.input_per_mtok,
            cached_input_per_mtok: provider.pricing.cached_input_per_mtok,
            cache_write_per_mtok: provider.pricing.cache_write_per_mtok,
            output_per_mtok: provider.pricing.output_per_mtok,
            currency: provider.pricing.currency.clone(),
        },
    };
    let config = LlmConfig {
        id: provider.id.clone(),
        base_url: normalize_base_url(&provider.base_url),
        model: provider.model.clone(),
        capabilities,
        retry_policy: RetryPolicy::default(),
        timeout: Duration::from_secs(provider.request_timeout_secs.max(1)),
        stream_idle_timeout: Duration::from_secs(provider.stream_idle_timeout_secs.max(1)),
    };
    let tokens = Arc::new(StaticToken::new(api_key));
    let sleeper = Arc::new(SystemSleeper);
    match provider.protocol {
        ProviderProtocol::OpenAiCompatible => {
            let adapter = OpenAiCompatibleAdapter::new(config, tokens, sleeper)
                .map_err(|err| format!("创建 OpenAI 兼容适配器失败：{err}"))?;
            Ok(Arc::new(adapter))
        }
        ProviderProtocol::Anthropic => {
            let adapter = AnthropicAdapter::new(config, tokens, sleeper)
                .map_err(|err| format!("创建 Anthropic 适配器失败：{err}"))?;
            Ok(Arc::new(adapter))
        }
    }
}

fn default_workspace() -> String {
    std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_default()
}

/// Strips a trailing `/v1` from a configured base URL.
///
/// Both adapters append their own `/v1/...` path, so a user who copies the
/// common `https://host/v1` form must not end up requesting `/v1/v1/...`.
/// Only the final segment is removed; paths such as `/api/v1` keep their
/// prefix. A bare `/v1` becomes empty, which fails when the adapter builds or
/// issues the request instead of silently calling the wrong host.
pub(crate) fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    match trimmed.strip_suffix("/v1") {
        Some(prefix) => prefix.to_owned(),
        None => trimmed.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct RecordingNotifier {
        tx: Mutex<Option<mpsc::Sender<Value>>>,
        payloads: Mutex<Vec<Value>>,
    }

    impl RecordingNotifier {
        fn new() -> (Arc<Self>, mpsc::Receiver<Value>) {
            let (tx, rx) = mpsc::channel();
            (
                Arc::new(Self {
                    tx: Mutex::new(Some(tx)),
                    payloads: Mutex::new(Vec::new()),
                }),
                rx,
            )
        }
    }

    impl ApprovalNotifier for RecordingNotifier {
        fn notify(&self, payload: &Value) -> Result<(), String> {
            self.payloads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(payload.clone());
            if let Some(tx) = self
                .tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
            {
                let _ = tx.send(payload.clone());
            }
            Ok(())
        }
    }

    fn tool_request(name: &str, args: Value) -> ApprovalRequest {
        ApprovalRequest::new(
            "main",
            "corr-test",
            ApprovalSubject::ToolCall {
                call_id: "call-1".to_owned(),
                tool_name: name.to_owned(),
                args_summary: args.to_string(),
            },
            "测试审批",
        )
    }

    #[test]
    fn approval_payload_maps_write_file_to_edit() {
        let request = tool_request(
            "write_file",
            json!({"path": "src/a.ts", "content": "one\ntwo"}),
        );
        let payload = approval_payload("session-1", &request);
        assert_eq!(payload["kind"], "edit");
        assert_eq!(payload["session_id"], "session-1");
        assert_eq!(payload["edit"]["path"], "src/a.ts");
        let diff = payload["edit"]["diff"].as_str().unwrap();
        assert!(diff.contains("+++ b/src/a.ts"));
        assert!(diff.contains("+one"));
        assert_eq!(payload["actions"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn approval_payload_maps_shell_to_command_and_delete_to_critical() {
        let shell = tool_request(
            "shell_exec",
            json!({"argv": ["npm", "test"], "cwd": "C:/work"}),
        );
        let payload = approval_payload("s", &shell);
        assert_eq!(payload["kind"], "command");
        assert_eq!(payload["command"]["argv"][0], "npm");
        assert_eq!(payload["risk_level"], "high");

        let delete = tool_request("delete_files", json!({"paths": ["a", "b"]}));
        let payload = approval_payload("s", &delete);
        assert_eq!(payload["kind"], "delete");
        assert_eq!(payload["risk_level"], "critical");
        assert_eq!(payload["delete"]["paths"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn approval_payload_falls_back_to_mcp_for_unknown_tools() {
        let request = tool_request("mcp_search", json!({"query": "rust"}));
        let payload = approval_payload("s", &request);
        assert_eq!(payload["kind"], "mcp");
        assert_eq!(payload["mcp"]["tool_name"], "mcp_search");
        assert_eq!(payload["mcp"]["args"]["query"], "rust");
    }

    #[test]
    fn pending_summaries_are_shallow_and_cleared_after_answer() {
        let bridge = Arc::new(ApprovalBridge::new());
        let (notifier, rx) = RecordingNotifier::new();
        *bridge
            .notifier
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(notifier);

        let answerer = UiAnswerer::new(Arc::clone(&bridge), "s1");
        let request = tool_request(
            "write_file",
            json!({"path": "C:/secret/plan.md", "content": "private"}),
        );
        let waiter = {
            let request = request.clone();
            std::thread::spawn(move || answerer.answer(&request, 2_000))
        };
        let _ = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("prompt emitted");

        let summaries = bridge.pending_summaries();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0]["id"], "corr-test");
        assert_eq!(summaries[0]["sessionId"], "s1");
        assert_eq!(summaries[0]["kind"], "edit");
        assert_eq!(summaries[0]["waiting"], true);
        let text = summaries[0].to_string();
        assert!(!text.contains("secret"), "path leaked: {text}");
        assert!(!text.contains("private"), "content leaked: {text}");

        bridge
            .answer(
                "corr-test",
                ApprovalDecision::Denied {
                    rejection: "no".to_owned(),
                },
            )
            .expect("answer accepted");
        let _ = waiter.join().expect("answerer thread");
        assert!(bridge.pending_summaries().is_empty());
    }

    #[test]
    fn answerer_waits_for_correlated_answer() {
        let bridge = Arc::new(ApprovalBridge::new());
        let (notifier, rx) = RecordingNotifier::new();
        *bridge
            .notifier
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(notifier);

        let answerer = UiAnswerer::new(Arc::clone(&bridge), "s1");
        let request = tool_request("write_file", json!({"path": "a", "content": "x"}));
        let waiter = {
            let answerer = answerer;
            let request = request.clone();
            std::thread::spawn(move || answerer.answer(&request, 2_000))
        };

        let payload = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("prompt emitted");
        assert_eq!(payload["correlation_id"], "corr-test");
        bridge
            .answer("corr-test", ApprovalDecision::Approved)
            .expect("answer accepted");
        assert_eq!(
            waiter.join().expect("answerer thread"),
            AnswererResponse::Decision(ApprovalDecision::Approved)
        );
    }

    #[test]
    fn cancel_session_wakes_pending_answerer_as_cancelled() {
        let bridge = Arc::new(ApprovalBridge::new());
        let (notifier, rx) = RecordingNotifier::new();
        *bridge
            .notifier
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(notifier);

        let answerer = UiAnswerer::new(Arc::clone(&bridge), "s1");
        let request = tool_request("shell_exec", json!({"argv": ["ls"]}));
        let waiter = {
            let request = request.clone();
            std::thread::spawn(move || answerer.answer(&request, 5_000))
        };

        let _ = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("prompt emitted");
        bridge.cancel_session("s1");
        assert_eq!(
            waiter.join().expect("answerer thread"),
            AnswererResponse::Cancelled
        );
        assert!(bridge
            .answer("corr-test", ApprovalDecision::Approved)
            .is_err());
    }

    #[test]
    fn answer_without_notifier_fails_closed() {
        let bridge = Arc::new(ApprovalBridge::new());
        let answerer = UiAnswerer::new(bridge, "s1");
        let request = tool_request("write_file", json!({"path": "a", "content": "x"}));
        assert_eq!(
            answerer.answer(&request, 100),
            AnswererResponse::Unavailable
        );
    }

    #[test]
    fn base_url_v1_suffix_is_stripped_once() {
        assert_eq!(
            normalize_base_url("https://a.kybll.io/v1"),
            "https://a.kybll.io"
        );
        assert_eq!(
            normalize_base_url("https://a.kybll.io/v1/"),
            "https://a.kybll.io"
        );
        assert_eq!(
            normalize_base_url(" https://a.kybll.io/v1 "),
            "https://a.kybll.io"
        );
        assert_eq!(
            normalize_base_url("https://host/openai/v1"),
            "https://host/openai"
        );
    }

    #[test]
    fn base_url_without_v1_is_unchanged() {
        assert_eq!(
            normalize_base_url("https://a.kybll.io"),
            "https://a.kybll.io"
        );
        assert_eq!(
            normalize_base_url("https://a.kybll.io/"),
            "https://a.kybll.io"
        );
        assert_eq!(normalize_base_url("https://host/api"), "https://host/api");
        // Only the final segment is special; `v10` is untouched.
        assert_eq!(normalize_base_url("https://host/v10"), "https://host/v10");
    }

    #[test]
    fn workspace_key_matches_the_tool_and_engine_derivation() {
        let root = std::env::temp_dir().join(format!("witcode-p14-key-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let pipeline = witcode_tools::FilePipeline::new(&root).expect("pipeline");
        let configured = format!("{}/", root.display());
        assert_eq!(
            crate::state::workspace_key(&configured),
            witcode_tools::memory::workspace_key(pipeline.workspace_root())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn engine_workspace_prefers_configured_settings_root() {
        let root = std::env::temp_dir().join(format!("witcode-h1-ws-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let state = DesktopState::new(&root).unwrap();

        let old_workspace = root.join("boot-cwd");
        let configured = root.join("repo");
        std::fs::create_dir_all(&old_workspace).unwrap();
        std::fs::create_dir_all(&configured).unwrap();

        let snapshot = state
            .open_session(None, Some(old_workspace.display().to_string()))
            .unwrap();
        let session_id = snapshot.state["session_id"].as_str().unwrap().to_owned();

        let mut settings = state.settings_snapshot();
        settings.workspace_root = Some(configured.display().to_string());
        state
            .settings_store
            .save(&settings)
            .expect("workspace setting saves");
        *state
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings.clone();

        // The recorded event is stable, but the engine root follows the
        // explicit user setting (this is what fixes files landing in the
        // process cwd).
        let events = state
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .read_all(&session_id)
            .unwrap();
        let recorded = events
            .iter()
            .find(|event| event.kind == "session/created")
            .and_then(|event| event.payload.get("workspace_path"))
            .and_then(Value::as_str)
            .unwrap();
        assert_eq!(recorded, old_workspace.display().to_string());

        assert_eq!(
            state.effective_workspace(&settings, &session_id),
            configured.display().to_string()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn host_log_persists_and_updates_projection() {
        let root = std::env::temp_dir().join(format!("witcode-h1-log-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let state = DesktopState::new(&root).unwrap();
        let snapshot = state.open_session(None, None).unwrap();
        let session_id = snapshot.state["session_id"].as_str().unwrap().to_owned();

        let log = HostSessionLog::new(state.clone());
        let event = Event::new_session(
            &session_id,
            "message/user",
            json!({ "text": "hello from engine" }),
        )
        .unwrap();
        let stored = log.append(&session_id, event).unwrap();
        assert_eq!(stored.seq, 2);

        let events = log.read_all(&session_id).unwrap();
        assert_eq!(events.len(), 2);
        let snapshot = state.snapshot(&session_id).unwrap();
        assert_eq!(
            snapshot.state["messages"][0]["content"],
            "hello from engine"
        );
        assert_eq!(snapshot.rev, 1);

        // A mismatched session id is rejected instead of writing to the wrong
        // log.
        let wrong = Event::new_session(&session_id, "message/user", json!({"text": "x"})).unwrap();
        assert!(log
            .append("0199c0f0-0000-7000-8000-0000000000aa", wrong)
            .is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn adapter_uses_provider_pricing_for_usage_cost() {
        let provider = ProviderConfig {
            id: "p1".to_owned(),
            display_name: "Priced".to_owned(),
            protocol: ProviderProtocol::OpenAiCompatible,
            base_url: "http://127.0.0.1:9".to_owned(),
            model: "test-model".to_owned(),
            context_window: 8_192,
            max_input_tokens: 8_192,
            max_output_tokens: 1_024,
            cost_class: "standard".to_owned(),
            request_timeout_secs: 5,
            stream_idle_timeout_secs: 5,
            pricing: witcode_core::settings::PricingConfig {
                input_per_mtok: 3.0,
                cached_input_per_mtok: 0.3,
                cache_write_per_mtok: 3.75,
                output_per_mtok: 15.0,
                currency: "USD".to_owned(),
                version: "user-v1".to_owned(),
            },
            embedding_model: None,
        };
        let adapter = build_adapter(&provider, "sk-test-only").expect("adapter builds");
        let table = &adapter.capabilities().cost_table;
        assert_eq!(table.input_per_mtok, 3.0);
        assert_eq!(table.cached_input_per_mtok, 0.3);
        assert_eq!(table.cache_write_per_mtok, 3.75);
        assert_eq!(table.output_per_mtok, 15.0);
        assert_eq!(table.currency, "USD");
        assert_eq!(table.version, "user-v1");
    }

    #[test]
    fn engine_needs_active_provider_unlocked_secrets_and_a_key() {
        let root = std::env::temp_dir().join(format!("witcode-h1-host-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let state = DesktopState::new(&root).unwrap();
        let snapshot = state.open_session(None, None).unwrap();
        let session_id = snapshot.state["session_id"].as_str().unwrap().to_owned();

        let err = state
            .ensure_engine(&session_id)
            .err()
            .expect("engine must fail");
        assert!(err.contains("active provider"));

        let mut settings = Settings::default();
        settings.providers.push(ProviderConfig {
            id: "p1".to_owned(),
            display_name: "Local".to_owned(),
            protocol: ProviderProtocol::OpenAiCompatible,
            base_url: "http://127.0.0.1:9".to_owned(),
            model: "test-model".to_owned(),
            context_window: 8_192,
            max_input_tokens: 8_192,
            max_output_tokens: 1_024,
            cost_class: "standard".to_owned(),
            request_timeout_secs: 5,
            stream_idle_timeout_secs: 5,
            pricing: Default::default(),
            embedding_model: None,
        });
        settings.active_provider = Some("p1".to_owned());
        state.settings_store.save(&settings).unwrap();
        *state
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;

        let err = state
            .ensure_engine(&session_id)
            .err()
            .expect("engine must fail");
        assert!(err.contains("密钥库未解锁"), "{err}");

        let mut session = state.secrets_store.initialize("password-123").unwrap();
        session.set("p1", "sk-test-only").unwrap();
        session.save(&state.secrets_store).unwrap();
        *state
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(session);

        let engine = state.ensure_engine(&session_id).expect("engine builds");
        assert!(!engine.is_running(&session_id));

        // Locking clears the cached engine and the in-memory session.
        state
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        state.invalidate_engines();
        let err = state
            .ensure_engine(&session_id)
            .err()
            .expect("engine must fail");
        assert!(err.contains("密钥库未解锁"), "{err}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn partner_panels_are_rebuilt_from_consulted_events() {
        use witcode_core::partner::{
            synthetic_usage, ConsultEnvelope, PartnerConsultResult, PartnerVerdict, SnapshotRef,
        };

        let root =
            std::env::temp_dir().join(format!("witcode-p14-panels-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let state = DesktopState::new(&root).unwrap();
        let snapshot = state.open_session(None, None).unwrap();
        let session_id = snapshot.state["session_id"].as_str().unwrap().to_owned();

        let profile = PartnerProfile::new("architect", "Architect", "model");
        let request = ConsultRequest::new(
            "dp-1",
            "architect",
            "ship it?",
            SnapshotRef {
                id: "snap".to_owned(),
                digest: "sha256:digest".to_owned(),
            },
        );
        let success = ConsultEnvelope::ok(
            request.clone(),
            &profile,
            PartnerConsultResult::new(PartnerVerdict::Approve, "ship"),
            synthetic_usage(&profile),
        );
        let timeout = ConsultEnvelope::synthetic(
            request,
            &profile,
            witcode_core::partner::ConsultStatus::Timeout,
            vec!["deadline".to_owned()],
        );
        for envelope in [success, timeout] {
            state
                .append_audit_event(
                    &session_id,
                    "partner/consulted",
                    json!({
                        "panel_id": "dp-1",
                        "quorum": { "kind": "any", "min": 1 },
                        "envelope": envelope,
                    }),
                )
                .expect("consult event");
        }

        let panels = state.partner_panels(&session_id).expect("panels");
        assert_eq!(panels.len(), 1);
        assert_eq!(panels[0].decision_point_id, "dp-1");
        assert_eq!(panels[0].envelopes.len(), 2);
        assert!(panels[0].quorum_met);
        assert_eq!(
            panels[0].synthesis.as_ref().expect("synthesis").verdict,
            PartnerVerdict::Approve
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}

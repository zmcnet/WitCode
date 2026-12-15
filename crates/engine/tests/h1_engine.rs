//! H1-D engine integration tests (decision 0014 §5, §7).
//!
//! The engine is driven with a scripted in-process `ModelAdapter` and a memory
//! `SessionLog`; no network and no real model are involved. The approval
//! service is real (`ApprovalService`) with a fixed answerer, and tools are the
//! real built-ins running against a temporary workspace.
//!
//! Covered:
//! - text turn event order and payloads (`turn/started` → `message/assistant`
//!   → `usage/recorded` → `turn/completed`);
//! - denied tool approval feeds `已拒绝，不要重试` back to the next model round;
//! - approved tool approval really writes a workspace file;
//! - cancellation during a turn yields `turn/aborted {reason:"user"}`;
//! - a tiny budget stops before the model call with `budget/action` +
//!   `turn/aborted {reason:"budget"}`;
//! - `max_steps` terminates a looping tool-call script;
//! - re-entrant `run_turn` is rejected with `TurnInProgress`;
//! - `usage/recorded` parses as a full P13 `UsageRecord`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use witcode_core::approval::audit::MemoryAuditSink;
use witcode_core::approval::service::ApprovalService;
use witcode_core::approval::types::{
    AnswererResponse, ApprovalAnswerer, ApprovalDecision, ApprovalPolicy, ApprovalRequest,
};
use witcode_core::budget::{AgentKind, BudgetLimits, Operation, UsageRecord, UsageSource};
use witcode_core::context::ContextPolicy;
use witcode_core::events::Event;
use witcode_engine::{Engine, EngineConfig, EngineError, SessionLog, TurnTermination};
use witcode_llm::adapter::ModelAdapter;
use witcode_llm::types::{
    AdapterCapabilities, ChatRequest, ChatResponse, LlmError, LlmErrorKind, PriceTable, Role,
    StreamEvent, ToolCall, Usage,
};
use witcode_tools::ToolRegistry;

const SESSION: &str = "session-h1";
const SYSTEM_PROMPT: &str = "You are the H1 test system prompt.";

// ---------------------------------------------------------------------------
// Temporary workspace (no extra dev-dependencies)
// ---------------------------------------------------------------------------

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempWorkspace {
    path: PathBuf,
}

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "witcode-h1-engine-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp workspace");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn artifacts_root(&self) -> PathBuf {
        let path = self.path.join(".artifacts");
        std::fs::create_dir_all(&path).expect("create artifacts directory");
        path
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.path.join(name), content).expect("write workspace fixture");
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path.join(name)).expect("read workspace file")
    }

    fn exists(&self, name: &str) -> bool {
        self.path.join(name).exists()
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------
// Memory session log
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MemoryLog {
    events: Mutex<HashMap<String, Vec<Event>>>,
    seqs: Mutex<HashMap<String, u64>>,
}

impl MemoryLog {
    fn events(&self, session_id: &str) -> Vec<Event> {
        self.events
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    fn kinds(&self, session_id: &str) -> Vec<String> {
        self.events(session_id)
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    fn of_kind(&self, session_id: &str, kind: &str) -> Vec<Event> {
        self.events(session_id)
            .into_iter()
            .filter(|event| event.kind == kind)
            .collect()
    }
}

impl SessionLog for MemoryLog {
    fn append(&self, session_id: &str, mut event: Event) -> Result<Event, EngineError> {
        let seq = {
            let mut seqs = self.seqs.lock().unwrap();
            let next = seqs.entry(session_id.to_owned()).or_insert(0);
            *next += 1;
            *next
        };
        event.seq = seq;
        self.events
            .lock()
            .unwrap()
            .entry(session_id.to_owned())
            .or_default()
            .push(event.clone());
        Ok(event)
    }

    fn read_all(&self, session_id: &str) -> Result<Vec<Event>, EngineError> {
        Ok(self.events(session_id))
    }
}

fn seed_user(log: &MemoryLog, text: &str) {
    let event = Event::new_session(SESSION, "message/user", json!({ "text": text }))
        .expect("build message/user event");
    log.append(SESSION, event).expect("append message/user");
}

// ---------------------------------------------------------------------------
// Model adapter fixtures
// ---------------------------------------------------------------------------

fn price_table() -> PriceTable {
    PriceTable {
        version: "h1-v1".to_owned(),
        input_per_mtok: 3.0,
        cached_input_per_mtok: 0.3,
        cache_write_per_mtok: 3.75,
        output_per_mtok: 15.0,
        currency: "USD".to_owned(),
    }
}

fn caps() -> AdapterCapabilities {
    AdapterCapabilities {
        streaming: true,
        tool_calls: true,
        vision: false,
        context_window: 128_000,
        max_input_tokens: 120_000,
        max_output_tokens: 8_192,
        usage_semantics: "h1.fake.v1".to_owned(),
        cost_table: price_table(),
    }
}

fn usage() -> Usage {
    Usage {
        input_tokens: 100,
        cached_input_tokens: 10,
        cache_write_input_tokens: 5,
        output_tokens: 20,
        reasoning_tokens: 0,
        semantics: "h1.fake.v1".to_owned(),
    }
}

fn text_response(text: &str) -> ChatResponse {
    ChatResponse {
        text: text.to_owned(),
        tool_calls: Vec::new(),
        finish_reason: Some("end_turn".to_owned()),
        usage: Some(usage()),
    }
}

fn tool_response(call_id: &str, name: &str, args: Value) -> ChatResponse {
    ChatResponse {
        text: String::new(),
        tool_calls: vec![ToolCall::new(call_id, name, args.to_string())],
        finish_reason: Some("tool_use".to_owned()),
        usage: Some(usage()),
    }
}

enum ScriptStep {
    Reply(ChatResponse),
    Fail(LlmError),
}

struct ScriptedAdapter {
    caps: AdapterCapabilities,
    script: Mutex<VecDeque<ScriptStep>>,
    requests: Mutex<Vec<ChatRequest>>,
    calls: AtomicUsize,
}

impl ScriptedAdapter {
    fn new(script: Vec<ScriptStep>) -> Arc<Self> {
        Arc::new(Self {
            caps: caps(),
            script: Mutex::new(script.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl ModelAdapter for ScriptedAdapter {
    fn id(&self) -> &str {
        "h1-scripted"
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.caps
    }

    fn complete(&self, request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.requests.lock().unwrap().push(request);
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.script.lock().unwrap().pop_front() {
            Some(ScriptStep::Reply(response)) => Ok(response),
            Some(ScriptStep::Fail(error)) => Err(error),
            None => Err(LlmError::not_implemented(
                "scripted adapter has no response left",
            )),
        }
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        Err(LlmError::not_implemented(
            "scripted adapter is non-streaming",
        ))
    }
}

type Gate = (Mutex<bool>, Condvar);

/// Adapter that signals when `complete` is entered and then blocks until the
/// test releases the gate (bounded wait so a broken engine fails instead of
/// hanging the suite forever).
struct BlockingAdapter {
    caps: AdapterCapabilities,
    response: ChatResponse,
    entered: Mutex<mpsc::Sender<()>>,
    gate: Arc<Gate>,
    calls: AtomicUsize,
}

impl BlockingAdapter {
    fn new(response: ChatResponse) -> (Arc<Self>, mpsc::Receiver<()>, Arc<Gate>) {
        let (tx, rx) = mpsc::channel();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let adapter = Arc::new(Self {
            caps: caps(),
            response,
            entered: Mutex::new(tx),
            gate: Arc::clone(&gate),
            calls: AtomicUsize::new(0),
        });
        (adapter, rx, gate)
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ModelAdapter for BlockingAdapter {
    fn id(&self) -> &str {
        "h1-blocking"
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.caps
    }

    fn complete(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.entered.lock().unwrap().send(());
        let (lock, condvar) = &*self.gate;
        let mut released = lock.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !*released {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, _) = condvar
                .wait_timeout(released, remaining)
                .expect("wait for release");
            released = guard;
        }
        Ok(self.response.clone())
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        Err(LlmError::not_implemented(
            "blocking adapter is non-streaming",
        ))
    }
}

fn release(gate: &Arc<Gate>) {
    let (lock, condvar) = &**gate;
    let mut released = lock.lock().unwrap();
    *released = true;
    condvar.notify_all();
}

// ---------------------------------------------------------------------------
// Approval fixtures
// ---------------------------------------------------------------------------

struct FixedAnswerer {
    id: &'static str,
    response: AnswererResponse,
}

impl FixedAnswerer {
    fn new(id: &'static str, response: AnswererResponse) -> Arc<Self> {
        Arc::new(Self { id, response })
    }

    fn approve() -> Arc<Self> {
        Self::new(
            "fixed-approve",
            AnswererResponse::Decision(ApprovalDecision::Approved),
        )
    }

    fn deny(reason: &str) -> Arc<Self> {
        Self::new(
            "fixed-deny",
            AnswererResponse::Decision(ApprovalDecision::Denied {
                rejection: reason.to_owned(),
            }),
        )
    }
}

impl ApprovalAnswerer for FixedAnswerer {
    fn id(&self) -> &str {
        self.id
    }

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.response.clone()
    }
}

// ---------------------------------------------------------------------------
// Engine fixture
// ---------------------------------------------------------------------------

fn build_engine(
    workspace: &TempWorkspace,
    log: Arc<MemoryLog>,
    adapter: Arc<dyn ModelAdapter>,
    answerers: Vec<Arc<dyn ApprovalAnswerer>>,
    budget_limits: BudgetLimits,
    max_steps: u32,
) -> Engine {
    let audit = Arc::new(MemoryAuditSink::new());
    let approval = Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        answerers,
        audit,
    ));
    let config = EngineConfig {
        workspace_root: workspace.path().to_path_buf(),
        artifacts_root: workspace.artifacts_root(),
        log,
        registry: Arc::new(ToolRegistry::with_builtins()),
        adapter,
        model: "h1-model".to_owned(),
        system_prompt: SYSTEM_PROMPT.to_owned(),
        approval,
        context_policy: ContextPolicy::default(),
        budget_limits,
        max_steps,
        sandbox: None,
        memory: None,
        stream_sink: None,
    };
    Engine::new(config).expect("engine builds")
}

// ---------------------------------------------------------------------------
// Assertion helpers
// ---------------------------------------------------------------------------

fn assert_single_turn_envelope(log: &MemoryLog) {
    let events = log.events(SESSION);
    let started = events
        .iter()
        .filter(|event| event.kind == "turn/started")
        .count();
    assert_eq!(started, 1, "exactly one turn/started per run_turn");
    let terminals = events
        .iter()
        .filter(|event| event.kind == "turn/completed" || event.kind == "turn/aborted")
        .count();
    assert_eq!(
        terminals,
        1,
        "exactly one terminal event per run_turn, kinds: {:?}",
        log.kinds(SESSION)
    );
}

fn single_event(log: &MemoryLog, kind: &str) -> Event {
    let events = log.of_kind(SESSION, kind);
    assert_eq!(events.len(), 1, "expected exactly one `{kind}` event");
    events.into_iter().next().expect("event")
}

fn string_field<'a>(payload: &'a Value, field: &str) -> &'a str {
    payload
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("payload field `{field}` is missing or not a string: {payload}"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn text_turn_emits_started_assistant_usage_and_completed() {
    let workspace = TempWorkspace::new("text");
    let log = Arc::new(MemoryLog::default());
    let adapter = ScriptedAdapter::new(vec![ScriptStep::Reply(text_response("Hello from H1"))]);
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        Vec::new(),
        BudgetLimits::default(),
        8,
    );
    seed_user(&log, "hello");

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert!(matches!(outcome.termination, TurnTermination::Completed));
    assert_eq!(outcome.text, "Hello from H1");
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.tool_calls, 0);
    assert_eq!(outcome.usage.input_tokens, 100);
    assert_eq!(outcome.usage.output_tokens, 20);

    assert_eq!(
        log.kinds(SESSION),
        vec![
            "message/user",
            "turn/started",
            "message/assistant",
            "usage/recorded",
            "turn/completed"
        ],
        "a plain text turn must emit exactly this ordered sequence"
    );
    assert_single_turn_envelope(&log);

    let started = single_event(&log, "turn/started");
    assert_eq!(
        string_field(&started.payload, "turn_id"),
        outcome.turn_id.as_str()
    );

    let assistant = single_event(&log, "message/assistant");
    assert_eq!(assistant.payload["text"], json!("Hello from H1"));
    assert_eq!(
        assistant.payload["tool_calls"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0),
        0
    );

    let usage_event = single_event(&log, "usage/recorded");
    let record: UsageRecord = serde_json::from_value(usage_event.payload.clone())
        .expect("usage/recorded payload is a full P13 UsageRecord");
    assert_eq!(record.session_id, SESSION);
    assert_eq!(record.turn_id, outcome.turn_id);
    assert!(!record.agent_id.is_empty());
    assert_eq!(record.agent_kind, AgentKind::Main);
    assert_eq!(record.model, "h1-model");
    assert_eq!(record.operation, Operation::Chat);
    assert_eq!(record.usage.input_tokens, 100);
    assert_eq!(record.usage.output_tokens, 20);
    assert_eq!(record.usage_semantics, "h1.fake.v1");
    assert_eq!(record.source, UsageSource::Provider);
    assert!(record.cost.total > 0.0, "provider usage must be costed");
    assert_eq!(record.price_table_version, "h1-v1");
    assert!(!record.provider.is_empty());
    assert!(!record.profile_id.is_empty());

    let completed = single_event(&log, "turn/completed");
    assert_eq!(
        string_field(&completed.payload, "turn_id"),
        outcome.turn_id.as_str()
    );
    assert_eq!(completed.payload["stop"], json!("completed"));

    let requests = adapter.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].model, "h1-model");
    assert_eq!(requests[0].messages.len(), 2);
    assert_eq!(requests[0].messages[0].role, Role::System);
    assert_eq!(
        requests[0].messages[0].content.as_deref(),
        Some(SYSTEM_PROMPT)
    );
    assert_eq!(requests[0].messages[1].role, Role::User);
    assert_eq!(requests[0].messages[1].content.as_deref(), Some("hello"));
}

#[test]
fn denied_tool_approval_is_fed_back_to_the_next_model_round() {
    let workspace = TempWorkspace::new("denied");
    let log = Arc::new(MemoryLog::default());
    let adapter = ScriptedAdapter::new(vec![
        ScriptStep::Reply(tool_response(
            "call-1",
            "write_file",
            json!({ "path": "denied.txt", "content": "nope" }),
        )),
        ScriptStep::Reply(text_response("understood")),
    ]);
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        vec![FixedAnswerer::deny("用户拒绝写入")],
        BudgetLimits::default(),
        8,
    );
    seed_user(&log, "write denied.txt");

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert!(matches!(outcome.termination, TurnTermination::Completed));
    assert_eq!(outcome.text, "understood");
    assert_eq!(adapter.calls(), 2, "the denied tool must not stop the loop");
    assert!(
        !workspace.exists("denied.txt"),
        "a denied write must not touch the workspace"
    );
    assert_single_turn_envelope(&log);

    let calls = log.of_kind(SESSION, "tool/call");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].payload["call_id"], json!("call-1"));
    assert_eq!(calls[0].payload["name"], json!("write_file"));
    assert_eq!(calls[0].payload["args"]["path"], json!("denied.txt"));

    let results = log.of_kind(SESSION, "message/tool");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].payload["call_id"], json!("call-1"));
    assert_eq!(results[0].payload["name"], json!("write_file"));
    assert!(results[0].payload["status"].is_string());
    let body = string_field(&results[0].payload, "body");
    assert!(
        body.contains("已拒绝，不要重试"),
        "denial body must carry the mandatory copy, got: {body}"
    );
    assert!(
        body.contains("用户拒绝写入"),
        "denial body must carry the rejection reason, got: {body}"
    );

    let second_round = &adapter.requests()[1];
    let tool_message = second_round
        .messages
        .iter()
        .find(|message| {
            message.role == Role::Tool && message.tool_call_id.as_deref() == Some("call-1")
        })
        .expect("next round must contain the tool result");
    let content = tool_message.content.as_deref().unwrap_or_default();
    assert!(
        content.contains("已拒绝，不要重试"),
        "next round tool message must carry the denial, got: {content}"
    );
}

#[test]
fn approved_tool_really_writes_the_workspace_file() {
    let workspace = TempWorkspace::new("approved");
    let log = Arc::new(MemoryLog::default());
    let adapter = ScriptedAdapter::new(vec![
        ScriptStep::Reply(tool_response(
            "call-w",
            "write_file",
            json!({ "path": "out.txt", "content": "hello from h1" }),
        )),
        ScriptStep::Reply(text_response("done")),
    ]);
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        vec![FixedAnswerer::approve()],
        BudgetLimits::default(),
        8,
    );
    seed_user(&log, "write out.txt");

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert!(matches!(outcome.termination, TurnTermination::Completed));
    assert_eq!(outcome.text, "done");
    assert!(outcome.tool_calls >= 1);
    assert_eq!(
        workspace.read("out.txt"),
        "hello from h1",
        "approved write must create the file with the requested content"
    );
    assert_single_turn_envelope(&log);

    let results = log.of_kind(SESSION, "message/tool");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].payload["call_id"], json!("call-w"));
    assert_eq!(results[0].payload["status"], json!("ok"));
    let body = string_field(&results[0].payload, "body");
    assert!(
        body.contains("out.txt") || body.contains("hello from h1"),
        "tool observation must describe the write, got: {body}"
    );

    let second_round = &adapter.requests()[1];
    let tool_message = second_round
        .messages
        .iter()
        .find(|message| {
            message.role == Role::Tool && message.tool_call_id.as_deref() == Some("call-w")
        })
        .expect("next round must contain the tool result");
    let content = tool_message.content.as_deref().unwrap_or_default();
    assert!(
        content.contains("out.txt") || content.contains("hello from h1"),
        "next round tool message must carry the observation, got: {content}"
    );
}

#[test]
fn cancel_during_turn_aborts_with_user_reason() {
    let workspace = TempWorkspace::new("cancel");
    workspace.write("seed.txt", "seed");
    let log = Arc::new(MemoryLog::default());
    let (adapter, entered, gate) = BlockingAdapter::new(tool_response(
        "call-cancel",
        "read_file",
        json!({ "path": "seed.txt" }),
    ));
    let engine = Arc::new(build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        Vec::new(),
        BudgetLimits::default(),
        8,
    ));
    seed_user(&log, "read seed.txt");

    let (done_tx, done_rx) = mpsc::channel();
    let runner = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || {
            let _ = done_tx.send(engine.run_turn(SESSION));
        })
    };

    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("model call must start");
    assert!(
        engine.is_running(SESSION),
        "engine reports the running turn"
    );
    assert!(engine.cancel(SESSION), "cancel signals the running turn");
    release(&gate);

    let outcome = done_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("cancelled turn must finish")
        .expect("run_turn returns an outcome");
    runner.join().expect("runner thread");

    assert!(matches!(outcome.termination, TurnTermination::Cancelled));
    assert!(!engine.is_running(SESSION));
    assert_single_turn_envelope(&log);

    let kinds = log.kinds(SESSION);
    assert!(
        kinds.iter().any(|kind| kind == "turn/aborted"),
        "cancellation must emit turn/aborted, kinds: {kinds:?}"
    );
    assert!(
        !kinds.iter().any(|kind| kind == "turn/completed"),
        "cancelled turn must not report completion"
    );
    let aborted = single_event(&log, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("user"));
    assert_eq!(adapter.calls(), 1);

    assert!(
        !engine.cancel(SESSION),
        "cancel is a no-op when no turn is running"
    );
}

#[test]
fn tiny_budget_stops_before_the_model_call() {
    let workspace = TempWorkspace::new("budget");
    let log = Arc::new(MemoryLog::default());
    let adapter = ScriptedAdapter::new(vec![ScriptStep::Reply(text_response("should not run"))]);
    let limits = BudgetLimits {
        session_usd: Some(1.0e-9),
        session_tokens: Some(1),
        ..BudgetLimits::default()
    };
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        Vec::new(),
        limits,
        8,
    );
    seed_user(&log, "hello");

    let outcome = engine.run_turn(SESSION).expect("turn terminates");

    assert!(matches!(outcome.termination, TurnTermination::BudgetStop));
    assert_eq!(outcome.text, "");
    assert_eq!(
        adapter.calls(),
        0,
        "the budget must be checked before the model call"
    );
    assert_single_turn_envelope(&log);

    let actions = log.of_kind(SESSION, "budget/action");
    assert_eq!(actions.len(), 1, "exactly one budget/action event");
    assert_eq!(
        actions[0].payload["action"],
        json!("stop"),
        "payload must carry the serialized BudgetAction"
    );

    let aborted = single_event(&log, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("budget"));
    assert!(
        !log.kinds(SESSION)
            .iter()
            .any(|kind| kind == "turn/completed"),
        "a budget stop must not report completion"
    );
}

#[test]
fn max_steps_terminates_a_looping_tool_script() {
    let workspace = TempWorkspace::new("max-steps");
    workspace.write("seed.txt", "seed");
    let log = Arc::new(MemoryLog::default());
    let adapter = ScriptedAdapter::new(vec![
        ScriptStep::Reply(tool_response(
            "call-1",
            "read_file",
            json!({ "path": "seed.txt" }),
        )),
        ScriptStep::Reply(tool_response(
            "call-2",
            "read_file",
            json!({ "path": "seed.txt" }),
        )),
        ScriptStep::Reply(tool_response(
            "call-3",
            "read_file",
            json!({ "path": "seed.txt" }),
        )),
    ]);
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        vec![FixedAnswerer::approve()],
        BudgetLimits::default(),
        3,
    );
    seed_user(&log, "loop");

    let outcome = engine.run_turn(SESSION).expect("turn terminates");

    assert!(matches!(outcome.termination, TurnTermination::MaxSteps));
    assert_eq!(outcome.steps, 3);
    assert_eq!(adapter.calls(), 3, "max_steps caps model calls");
    assert_single_turn_envelope(&log);
    assert_eq!(
        log.of_kind(SESSION, "message/assistant").len(),
        3,
        "one assistant message per step"
    );
    assert_eq!(log.of_kind(SESSION, "tool/call").len(), 3);

    let completed = single_event(&log, "turn/completed");
    assert_eq!(completed.payload["stop"], json!("max_steps"));
}

#[test]
fn reentrant_turn_is_rejected_with_turn_in_progress() {
    let workspace = TempWorkspace::new("reentrant");
    let log = Arc::new(MemoryLog::default());
    let (adapter, entered, gate) = BlockingAdapter::new(text_response("after release"));
    let engine = Arc::new(build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        Vec::new(),
        BudgetLimits::default(),
        8,
    ));
    seed_user(&log, "first");

    let (done_tx, done_rx) = mpsc::channel();
    let runner = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || {
            let _ = done_tx.send(engine.run_turn(SESSION));
        })
    };

    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("first turn must start");
    assert!(engine.is_running(SESSION));

    let error = engine
        .run_turn(SESSION)
        .expect_err("a second concurrent turn must be rejected");
    assert!(
        matches!(error, EngineError::TurnInProgress),
        "expected TurnInProgress, got {error:?}"
    );

    release(&gate);
    let outcome = done_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("first turn must finish")
        .expect("first turn succeeds");
    runner.join().expect("runner thread");

    assert!(matches!(outcome.termination, TurnTermination::Completed));
    assert_eq!(adapter.calls(), 1);
    assert!(!engine.is_running(SESSION));
}

#[test]
fn model_error_aborts_the_turn_with_a_terminal_event() {
    let workspace = TempWorkspace::new("model-error");
    let log = Arc::new(MemoryLog::default());
    let adapter = ScriptedAdapter::new(vec![ScriptStep::Fail(LlmError::new(
        LlmErrorKind::Authentication,
        "provider rejected the key",
    ))]);
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        Vec::new(),
        BudgetLimits::default(),
        8,
    );
    seed_user(&log, "hello");

    let outcome = engine.run_turn(SESSION).expect("turn terminates");

    assert!(matches!(outcome.termination, TurnTermination::ModelError));
    assert_single_turn_envelope(&log);
    let aborted = single_event(&log, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("model_error"));
    assert!(
        aborted.payload["error"].is_string(),
        "aborted payload must explain the model error: {}",
        aborted.payload
    );
    assert!(
        !log.kinds(SESSION)
            .iter()
            .any(|kind| kind == "turn/completed"),
        "a model error must not report completion"
    );
}

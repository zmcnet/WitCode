//! Engine module tests: scripted adapter + in-memory session log.

use std::collections::VecDeque;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::{json, Value};
use tempfile::TempDir;

use witcode_core::approval::{
    AnswererResponse, ApprovalAnswerer, ApprovalDecision, ApprovalPolicy, ApprovalRequest,
    ApprovalService, MemoryAuditSink, REJECTION_PREFIX,
};
use witcode_core::budget::BudgetLimits;
use witcode_core::context::policy::MESSAGE_OVERHEAD_TOKENS;
use witcode_core::context::{estimate_messages_tokens, estimate_text_tokens, ContextPolicy};
use witcode_core::events::Event;
use witcode_core::memory::{
    Embedder, HashedEmbedder, HASHED_DIMENSIONS, HASHED_MODEL, HASHED_VERSION,
};
use witcode_core::session::derive::ModelMessage;
use witcode_llm::usage::compute_cost;
use witcode_llm::{
    AdapterCapabilities, ChatRequest, ChatResponse, LlmError, ModelAdapter, PriceTable, Role,
    StreamEvent, ToolCall as LlmToolCall, Usage as LlmUsage,
};
use witcode_tools::ToolRegistry;

use crate::engine::ensure_rejection_prefix;

use super::*;

const SESSION: &str = "0199c0f0-0000-7000-8000-0000000000bb";
const SYSTEM_PROMPT: &str = "You are a test agent.";

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct MemoryLog {
    events: Mutex<Vec<Event>>,
    next_seq: AtomicU64,
}

impl MemoryLog {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            next_seq: AtomicU64::new(1),
        }
    }

    fn push(&self, session_id: &str, event: Event) {
        SessionLog::append(self, session_id, event).expect("in-memory append");
    }

    fn events(&self) -> Vec<Event> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn count(&self, kind: &str) -> usize {
        self.events()
            .iter()
            .filter(|event| event.kind == kind)
            .count()
    }
}

impl SessionLog for MemoryLog {
    fn append(&self, _session_id: &str, event: Event) -> Result<Event, EngineError> {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let stored = event.with_seq(seq);
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(stored.clone());
        Ok(stored)
    }

    fn read_all(&self, _session_id: &str) -> Result<Vec<Event>, EngineError> {
        Ok(self.events())
    }
}

struct ScriptedAdapter {
    capabilities: AdapterCapabilities,
    responses: Mutex<VecDeque<Result<ChatResponse, LlmError>>>,
    requests: Mutex<Vec<ChatRequest>>,
    calls: AtomicUsize,
}

impl ScriptedAdapter {
    fn new(responses: Vec<ChatResponse>) -> Arc<Self> {
        Self::with_results(responses.into_iter().map(Ok).collect())
    }

    fn new_with_capabilities(
        capabilities: AdapterCapabilities,
        responses: Vec<ChatResponse>,
    ) -> Arc<Self> {
        Self::with_capabilities(capabilities, responses.into_iter().map(Ok).collect())
    }

    fn with_results(responses: Vec<Result<ChatResponse, LlmError>>) -> Arc<Self> {
        Self::with_capabilities(fake_capabilities(), responses)
    }

    fn with_capabilities(
        capabilities: AdapterCapabilities,
        responses: Vec<Result<ChatResponse, LlmError>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            capabilities,
            responses: Mutex::new(VecDeque::from(responses)),
            requests: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl ModelAdapter for ScriptedAdapter {
    fn id(&self) -> &str {
        "fake"
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.capabilities
    }

    fn complete(&self, request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request);
        self.responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .unwrap_or_else(|| Err(LlmError::not_implemented("no scripted response")))
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        Err(LlmError::not_implemented(
            "streaming is not used by the engine",
        ))
    }
}

struct GateAdapter {
    capabilities: AdapterCapabilities,
    entered: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
    calls: AtomicUsize,
}

impl GateAdapter {
    fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let adapter = Arc::new(Self {
            capabilities: fake_capabilities(),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
            calls: AtomicUsize::new(0),
        });
        (adapter, entered_rx, release_tx)
    }
}

impl ModelAdapter for GateAdapter {
    fn id(&self) -> &str {
        "gate"
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.capabilities
    }

    fn complete(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self
            .entered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .send(());
        let _ = self
            .release
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .recv_timeout(Duration::from_secs(5));
        Ok(text_response("released", None))
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        Err(LlmError::not_implemented(
            "streaming is not used by the engine",
        ))
    }
}

struct FixedAnswerer(AnswererResponse);

impl ApprovalAnswerer for FixedAnswerer {
    fn id(&self) -> &str {
        "fixed-answerer"
    }

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.0.clone()
    }
}

fn fake_capabilities() -> AdapterCapabilities {
    AdapterCapabilities {
        streaming: true,
        tool_calls: true,
        vision: false,
        context_window: 128_000,
        max_input_tokens: 128_000,
        max_output_tokens: 8_192,
        usage_semantics: "fake.v1".to_owned(),
        cost_table: PriceTable {
            version: "test".to_owned(),
            input_per_mtok: 1.0,
            cached_input_per_mtok: 0.5,
            cache_write_per_mtok: 2.0,
            output_per_mtok: 2.0,
            currency: "USD".to_owned(),
        },
    }
}

fn sample_usage() -> LlmUsage {
    LlmUsage {
        input_tokens: 100,
        cached_input_tokens: 20,
        cache_write_input_tokens: 0,
        output_tokens: 10,
        reasoning_tokens: 0,
        semantics: "fake.v1".to_owned(),
    }
}

fn invalid_capabilities() -> AdapterCapabilities {
    let mut capabilities = fake_capabilities();
    capabilities.cost_table = PriceTable::default();
    capabilities
}

fn expected_input_estimate(user_text: &str) -> u64 {
    let messages = vec![ModelMessage {
        role: "user".to_owned(),
        content: user_text.to_owned(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }];
    estimate_messages_tokens(&messages)
        .saturating_add(estimate_text_tokens(SYSTEM_PROMPT))
        .saturating_add(MESSAGE_OVERHEAD_TOKENS)
}

fn text_response(text: &str, usage: Option<LlmUsage>) -> ChatResponse {
    ChatResponse {
        text: text.to_owned(),
        tool_calls: Vec::new(),
        finish_reason: Some("stop".to_owned()),
        usage,
    }
}

fn tool_response(call_id: &str, name: &str, args: Value, usage: Option<LlmUsage>) -> ChatResponse {
    ChatResponse {
        text: String::new(),
        tool_calls: vec![LlmToolCall::new(call_id, name, args.to_string())],
        finish_reason: Some("tool_calls".to_owned()),
        usage,
    }
}

fn approval_service(response: AnswererResponse) -> Arc<ApprovalService> {
    Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![Arc::new(FixedAnswerer(response))],
        Arc::new(MemoryAuditSink::new()),
    ))
}

fn build_engine(
    dir: &TempDir,
    log: Arc<MemoryLog>,
    adapter: Arc<dyn ModelAdapter>,
    approval: Arc<ApprovalService>,
    max_steps: u32,
    budget_limits: BudgetLimits,
) -> Engine {
    build_engine_with_memory(dir, log, adapter, approval, max_steps, budget_limits, None)
}

#[allow(clippy::too_many_arguments)]
fn build_engine_with_memory(
    dir: &TempDir,
    log: Arc<MemoryLog>,
    adapter: Arc<dyn ModelAdapter>,
    approval: Arc<ApprovalService>,
    max_steps: u32,
    budget_limits: BudgetLimits,
    memory: Option<Arc<crate::memory::MemoryRuntime>>,
) -> Engine {
    let log: Arc<dyn SessionLog> = log;
    Engine::new(EngineConfig {
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: dir.path().join("artifacts"),
        log,
        registry: Arc::new(ToolRegistry::with_builtins()),
        adapter,
        model: "fake-model".to_owned(),
        system_prompt: SYSTEM_PROMPT.to_owned(),
        approval,
        context_policy: ContextPolicy::default(),
        budget_limits,
        max_steps,
        sandbox: None,
        memory,
        stream_sink: None,
    })
    .expect("engine")
}

fn seed_user(log: &MemoryLog, text: &str) {
    let event =
        Event::new_session(SESSION, "message/user", json!({ "text": text })).expect("user event");
    log.push(SESSION, event);
}

fn event_of<'a>(events: &'a [Event], kind: &str) -> &'a Event {
    events
        .iter()
        .find(|event| event.kind == kind)
        .unwrap_or_else(|| panic!("missing event kind {kind}: {events:#?}"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn text_turn_completes_and_records_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "hello");
    let adapter = ScriptedAdapter::new(vec![text_response("hi there", Some(sample_usage()))]);
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        4,
        BudgetLimits::default(),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.text, "hi there");
    assert_eq!(outcome.tool_calls, 0);
    assert_eq!(outcome.usage.input_tokens, 100);
    assert_eq!(outcome.usage.cached_input_tokens, 20);
    assert_eq!(outcome.usage.output_tokens, 10);

    let events = log.events();
    let started = event_of(&events, "turn/started");
    assert_eq!(started.turn_id.as_deref(), Some(outcome.turn_id.as_str()));
    assert_eq!(started.payload["turn_id"], json!(outcome.turn_id));

    let assistant = event_of(&events, "message/assistant");
    assert_eq!(assistant.payload["text"], json!("hi there"));
    assert_eq!(assistant.payload["tool_calls"], json!([]));

    let usage = event_of(&events, "usage/recorded");
    assert_eq!(usage.payload["agent_id"], json!("main"));
    assert_eq!(usage.payload["agent_kind"], json!("main"));
    assert_eq!(usage.payload["operation"], json!("chat"));
    assert_eq!(usage.payload["profile_id"], json!("default"));
    assert_eq!(usage.payload["source"], json!("provider"));
    assert_eq!(usage.payload["usage_semantics"], json!("fake.v1"));
    let total = usage.payload["cost"]["total"].as_f64().expect("cost total");
    assert!(
        (total - 0.000_11).abs() < 1e-12,
        "unexpected cost total {total}"
    );

    let completed = event_of(&events, "turn/completed");
    assert_eq!(completed.payload["stop"], json!("completed"));
    assert_eq!(completed.payload["turn_id"], json!(outcome.turn_id));

    let terminals = events
        .iter()
        .filter(|event| event.kind == "turn/completed" || event.kind == "turn/aborted")
        .count();
    assert_eq!(terminals, 1, "exactly one terminal event per turn");

    let requests = adapter.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].model, "fake-model");
    assert_eq!(requests[0].messages[0].role, Role::System);
    assert_eq!(
        requests[0].messages[0].content.as_deref(),
        Some("You are a test agent.")
    );
    assert_eq!(requests[0].messages[1].role, Role::User);
    assert_eq!(requests[0].messages[1].content.as_deref(), Some("hello"));
    assert_eq!(requests[0].max_tokens, Some(8_192));
}

#[test]
fn denied_tool_call_is_fed_back_and_turn_continues() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "write a file");
    let adapter = ScriptedAdapter::new(vec![
        tool_response(
            "call-1",
            "write_file",
            json!({ "path": "out.txt", "content": "body" }),
            Some(sample_usage()),
        ),
        text_response("done", Some(sample_usage())),
    ]);
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Decision(ApprovalDecision::Denied {
            rejection: "不要写".to_owned(),
        })),
        4,
        BudgetLimits::default(),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(outcome.text, "done");
    assert_eq!(outcome.usage.input_tokens, 200);
    assert_eq!(outcome.usage.output_tokens, 20);
    assert!(!dir.path().join("out.txt").exists());

    let events = log.events();
    assert_eq!(
        event_of(&events, "tool/call").payload["name"],
        json!("write_file")
    );
    let tool_message = event_of(&events, "message/tool");
    assert_eq!(tool_message.payload["status"], json!("error"));
    let body = tool_message.payload["body"]
        .as_str()
        .expect("tool body string");
    assert!(
        body.contains(REJECTION_PREFIX),
        "denial must carry the fixed prefix: {body}"
    );
    assert_eq!(adapter.calls(), 2);
    assert_eq!(log.count("usage/recorded"), 2);

    let requests = adapter.requests();
    let messages = &requests[1].messages;
    let last = messages.last().expect("second request has messages");
    assert_eq!(last.role, Role::Tool);
    assert_eq!(last.tool_call_id.as_deref(), Some("call-1"));
    assert!(last
        .content
        .as_deref()
        .is_some_and(|content| content.contains(REJECTION_PREFIX)));
}

#[test]
fn approved_tool_call_writes_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "write a file");
    let adapter = ScriptedAdapter::new(vec![
        tool_response(
            "call-2",
            "write_file",
            json!({ "path": "out.txt", "content": "hello" }),
            None,
        ),
        text_response("done", None),
    ]);
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Decision(ApprovalDecision::Approved)),
        4,
        BudgetLimits::default(),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).expect("written file"),
        "hello"
    );

    let events = log.events();
    let tool_message = event_of(&events, "message/tool");
    assert_eq!(tool_message.payload["status"], json!("ok"));
    assert_eq!(tool_message.payload["call_id"], json!("call-2"));
}

#[test]
fn approval_abort_stops_the_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "write a file");
    let adapter = ScriptedAdapter::new(vec![tool_response(
        "call-3",
        "write_file",
        json!({ "path": "out.txt", "content": "hello" }),
        None,
    )]);
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Decision(ApprovalDecision::Abort)),
        4,
        BudgetLimits::default(),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::ToolAbort);
    assert_eq!(log.count("message/tool"), 0);
    assert_eq!(log.count("turn/completed"), 0);
    let events = log.events();
    let aborted = event_of(&events, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("approval_abort"));
    assert!(!dir.path().join("out.txt").exists());
}

#[test]
fn cancel_stops_after_the_model_call() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "hello");
    let (adapter, entered, release) = GateAdapter::new();
    let engine = Arc::new(build_engine(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        4,
        BudgetLimits::default(),
    ));

    let runner = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.run_turn(SESSION))
    };
    entered
        .recv_timeout(Duration::from_secs(2))
        .expect("adapter entered");
    assert!(engine.is_running(SESSION));
    assert!(engine.cancel(SESSION));
    release.send(()).expect("release adapter");

    let outcome = runner.join().expect("turn thread").expect("turn");
    assert_eq!(outcome.termination, TurnTermination::Cancelled);
    assert!(!engine.is_running(SESSION));

    let events = log.events();
    let aborted = event_of(&events, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("user"));
    assert_eq!(log.count("turn/completed"), 0);
}

#[test]
fn budget_stop_prevents_the_model_call() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "hello");
    let adapter = ScriptedAdapter::new(vec![text_response("never", None)]);
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        4,
        BudgetLimits::default().with_session_tokens(1),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::BudgetStop);
    assert_eq!(adapter.calls(), 0);

    let events = log.events();
    let action = event_of(&events, "budget/action");
    assert_eq!(action.payload["action"], json!("stop"));
    let aborted = event_of(&events, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("budget"));
    assert_eq!(log.count("message/assistant"), 0);
}

#[test]
fn max_steps_terminates_after_the_last_tool_batch() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("a.txt"), "alpha").expect("fixture file");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "read the file");
    let adapter = ScriptedAdapter::new(vec![
        tool_response("call-a", "read_file", json!({ "path": "a.txt" }), None),
        tool_response("call-b", "read_file", json!({ "path": "a.txt" }), None),
    ]);
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        2,
        BudgetLimits::default(),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::MaxSteps);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.tool_calls, 2);
    assert_eq!(adapter.calls(), 2);
    assert_eq!(log.count("message/tool"), 2);
    let completed = log
        .events()
        .into_iter()
        .filter(|event| event.kind == "turn/completed")
        .collect::<Vec<_>>();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].payload["stop"], json!("max_steps"));
}

#[test]
fn reentrant_turn_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "hello");
    let (adapter, entered, release) = GateAdapter::new();
    let engine = Arc::new(build_engine(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        4,
        BudgetLimits::default(),
    ));

    let runner = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.run_turn(SESSION))
    };
    entered
        .recv_timeout(Duration::from_secs(2))
        .expect("adapter entered");

    let error = engine.run_turn(SESSION).expect_err("reentrant turn");
    assert!(matches!(error, EngineError::TurnInProgress));

    assert!(engine.cancel(SESSION));
    release.send(()).expect("release adapter");
    let outcome = runner.join().expect("turn thread").expect("turn");
    assert_eq!(outcome.termination, TurnTermination::Cancelled);
}

#[test]
fn model_error_writes_a_sanitized_terminal_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "hello");
    let adapter = ScriptedAdapter::with_results(vec![Err(LlmError::timeout(
        "upstream timed out\nwith a second line",
    ))]);
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        4,
        BudgetLimits::default(),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::ModelError);
    let events = log.events();
    let aborted = event_of(&events, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("model_error"));
    let error = aborted.payload["error"].as_str().expect("error text");
    assert!(error.contains("timeout"));
    assert!(!error.contains('\n'), "error text must be flattened");
    assert_eq!(log.count("turn/completed"), 0);
}

#[test]
fn invalid_configuration_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    let adapter = ScriptedAdapter::new(Vec::new());
    let log_trait: Arc<dyn SessionLog> = log;
    let error = match Engine::new(EngineConfig {
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: dir.path().join("artifacts"),
        log: log_trait,
        registry: Arc::new(ToolRegistry::with_builtins()),
        adapter,
        model: "fake-model".to_owned(),
        system_prompt: String::new(),
        approval: approval_service(AnswererResponse::Unavailable),
        context_policy: ContextPolicy::default(),
        budget_limits: BudgetLimits::default(),
        max_steps: 0,
        sandbox: None,
        memory: None,
        stream_sink: None,
    }) {
        Ok(_) => panic!("max_steps 0 must be rejected"),
        Err(error) => error,
    };

    assert!(matches!(error, EngineError::InvalidConfig(_)));
}

#[test]
fn cancel_without_a_running_turn_returns_false() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    let adapter = ScriptedAdapter::new(Vec::new());
    let engine = build_engine(
        &dir,
        log,
        adapter,
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
    );
    assert!(!engine.cancel("unknown-session"));
    assert!(!engine.is_running("unknown-session"));
}

#[test]
fn invalid_cost_table_stops_the_first_turn_before_the_model_call() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "hello");
    let adapter = ScriptedAdapter::new_with_capabilities(
        invalid_capabilities(),
        vec![text_response("never", None)],
    );
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        4,
        BudgetLimits::default(),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");

    assert_eq!(outcome.termination, TurnTermination::BudgetStop);
    assert_eq!(outcome.steps, 1);
    assert_eq!(adapter.calls(), 0);

    let events = log.events();
    let action = event_of(&events, "budget/action");
    assert_eq!(action.payload["action"], json!("stop"));
    let reason = action.payload["reason"].as_str().expect("stop reason");
    assert!(reason.contains("cost table"), "unexpected reason: {reason}");
    let aborted = event_of(&events, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("budget"));
    assert_eq!(log.count("message/assistant"), 0);
}

#[test]
fn missing_provider_usage_is_recorded_as_estimated_spend() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "hello");
    let capabilities = fake_capabilities();
    let estimated_input = expected_input_estimate("hello");
    let output_tokens = u64::from(capabilities.max_output_tokens);
    let estimated = LlmUsage {
        input_tokens: estimated_input,
        output_tokens,
        ..LlmUsage::default()
    };
    let estimated_cost = compute_cost(&estimated, &capabilities.cost_table)
        .expect("valid test cost table")
        .total;
    assert!(estimated_cost > 0.0);
    let limits = BudgetLimits::default().with_session_usd(estimated_cost * 1.5);
    let adapter = ScriptedAdapter::new_with_capabilities(
        capabilities,
        vec![
            text_response("estimated reply", None),
            text_response("must not be requested", None),
        ],
    );
    let engine = build_engine(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        4,
        limits,
    );

    let first = engine.run_turn(SESSION).expect("first turn");

    assert_eq!(first.termination, TurnTermination::Completed);
    assert_eq!(first.usage.input_tokens, estimated_input);
    assert_eq!(first.usage.output_tokens, output_tokens);
    let events = log.events();
    let recorded = event_of(&events, "usage/recorded");
    assert_eq!(recorded.payload["source"], json!("estimated"));
    assert_eq!(
        recorded.payload["usage"]["input_tokens"],
        json!(estimated_input)
    );
    assert_eq!(
        recorded.payload["usage"]["output_tokens"],
        json!(output_tokens)
    );
    let recorded_cost = recorded.payload["cost"]["total"]
        .as_f64()
        .expect("recorded cost");
    assert!(recorded_cost > 0.0);

    // The estimated record must feed the budget guard: the same estimate on
    // the next turn crosses the hard stop tier.
    let second = engine.run_turn(SESSION).expect("second turn");
    assert_eq!(second.termination, TurnTermination::BudgetStop);
    assert_eq!(adapter.calls(), 1, "the second model call must be blocked");
}

#[test]
fn rejection_prefix_is_defensively_ensured_once() {
    assert_eq!(
        ensure_rejection_prefix("理由"),
        format!("{REJECTION_PREFIX}：理由")
    );
    let already_prefixed = format!("{REJECTION_PREFIX}：已经带前缀");
    assert_eq!(ensure_rejection_prefix(&already_prefixed), already_prefixed);
    assert_eq!(ensure_rejection_prefix(""), format!("{REJECTION_PREFIX}："));
}

// ---------------------------------------------------------------------------
// P14 memory integration
// ---------------------------------------------------------------------------

fn memory_runtime(dir: &TempDir) -> Arc<crate::memory::MemoryRuntime> {
    Arc::new(crate::memory::MemoryRuntime::open(dir.path().join("memory")).expect("memory runtime"))
}

fn put_memory(runtime: &crate::memory::MemoryRuntime, content: &str) -> String {
    use witcode_core::memory::{MemoryDurability, MemoryKind, MemoryRecord, MemoryScope};
    let record = MemoryRecord::new(
        MemoryScope::User,
        MemoryKind::Fact,
        content,
        0.5,
        MemoryDurability::Long,
    );
    runtime
        .with_store(|store| store.put(record))
        .expect("memory put")
        .memory_id
}

fn set_memory_policy(
    runtime: &crate::memory::MemoryRuntime,
    auto_extract: witcode_core::memory::MemoryAutoExtract,
    require_review: bool,
) {
    let mut policy = runtime.policy();
    policy.auto_extract = auto_extract;
    policy.require_review = require_review;
    runtime.set_policy(policy).expect("policy");
}

#[test]
fn memory_recall_is_injected_after_the_stable_system_prompt() {
    use witcode_core::memory::MemoryAutoExtract;
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    let user_text = "always run cargo fmt before committing";
    seed_user(&log, user_text);
    let runtime = memory_runtime(&dir);
    let memory_id = put_memory(&runtime, user_text);
    set_memory_policy(&runtime, MemoryAutoExtract::Off, false);
    let adapter = ScriptedAdapter::new(vec![text_response("done", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(runtime),
    );

    let outcome = engine.run_turn(SESSION).expect("turn");
    assert_eq!(outcome.termination, TurnTermination::Completed);

    let requests = adapter.requests();
    let messages = &requests[0].messages;
    assert_eq!(messages.len(), 3, "system + memory + user");
    assert_eq!(messages[0].content.as_deref(), Some(SYSTEM_PROMPT));
    let injected = messages[1]
        .content
        .as_deref()
        .expect("memory system message");
    assert!(
        injected.contains(&format!("[memory:{memory_id}]")),
        "{injected}"
    );
    assert!(injected.contains(user_text));

    let events = log.events();
    let retrieved = event_of(&events, "memory/retrieved");
    assert_eq!(retrieved.payload["memory_ids"][0], json!(memory_id));
    let injected_event = event_of(&events, "memory/injected");
    assert_eq!(injected_event.payload["memory_ids"][0], json!(memory_id));
    assert!(injected_event.payload["tokens_estimated"].as_u64().unwrap() > 0);
}

#[test]
fn incognito_turns_never_recall_inject_extract_or_write() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "always run cargo fmt before committing");
    let runtime = memory_runtime(&dir);
    put_memory(&runtime, "always run cargo fmt before committing");
    set_memory_policy(
        &runtime,
        witcode_core::memory::MemoryAutoExtract::Ask,
        false,
    );
    runtime.set_incognito(SESSION, true);
    let adapter = ScriptedAdapter::new(vec![text_response("noted", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(Arc::clone(&runtime)),
    );

    engine.run_turn(SESSION).expect("turn");

    let requests = adapter.requests();
    assert_eq!(requests[0].messages.len(), 2, "no injected memory system");
    let events = log.events();
    assert!(!events.iter().any(|event| event.kind == "memory/retrieved"));
    assert!(!events.iter().any(|event| event.kind == "memory/injected"));
    assert!(!events.iter().any(|event| event.kind == "memory/extracted"));
    assert!(!events.iter().any(|event| event.kind == "memory/confirmed"));
    let policy = event_of(&events, "memory/policy");
    assert_eq!(policy.payload["action"], json!("incognito"));
    assert_eq!(policy.payload["incognito"], json!(true));
    assert!(runtime.with_store(|store| store.list_candidates().len()) == 0);
}

/// Hashed-quality embedder that reports one degraded call.
struct FallbackEmbedder {
    inner: HashedEmbedder,
    pending: AtomicBool,
}

impl FallbackEmbedder {
    fn new() -> Self {
        Self {
            inner: HashedEmbedder::new(),
            pending: AtomicBool::new(false),
        }
    }
}

impl Embedder for FallbackEmbedder {
    fn model(&self) -> &str {
        HASHED_MODEL
    }

    fn version(&self) -> &str {
        HASHED_VERSION
    }

    fn dimensions(&self) -> usize {
        HASHED_DIMENSIONS
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        self.pending.store(true, Ordering::SeqCst);
        self.inner.embed(text)
    }

    fn take_fallback_event(&self) -> Option<String> {
        self.pending
            .swap(false, Ordering::SeqCst)
            .then(|| crate::memory::EMBEDDING_FALLBACK_REASON.to_owned())
    }
}

#[test]
fn embedding_fallback_is_audited_without_blocking_the_turn() {
    use witcode_core::memory::MemoryAutoExtract;
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    let user_text = "always run cargo fmt before committing";
    seed_user(&log, user_text);
    let runtime = memory_runtime(&dir);
    put_memory(&runtime, user_text);
    set_memory_policy(&runtime, MemoryAutoExtract::Off, false);
    runtime.set_embedder(Box::new(FallbackEmbedder::new()));
    let adapter = ScriptedAdapter::new(vec![text_response("done", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(Arc::clone(&runtime)),
    );

    let outcome = engine.run_turn(SESSION).expect("fallback must not abort");
    assert_eq!(outcome.termination, TurnTermination::Completed);

    let events = log.events();
    let policy = event_of(&events, "memory/policy");
    assert_eq!(policy.payload["action"], json!("embedding_fallback"));
    assert_eq!(
        policy.payload["fallback"],
        json!(crate::memory::EMBEDDING_FALLBACK_REASON)
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "memory/policy")
            .count(),
        1,
        "the fallback reason is written once"
    );
}

#[test]
fn ask_extraction_persists_a_candidate_and_audit_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "always run cargo fmt before committing");
    let runtime = memory_runtime(&dir);
    set_memory_policy(
        &runtime,
        witcode_core::memory::MemoryAutoExtract::Ask,
        false,
    );
    let adapter = ScriptedAdapter::new(vec![text_response("noted", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(Arc::clone(&runtime)),
    );

    engine.run_turn(SESSION).expect("turn");

    let candidates = runtime.with_store(|store| store.list_candidates().to_vec());
    assert_eq!(candidates.len(), 1, "one deterministic candidate");
    assert!(candidates[0].record.content.contains("cargo fmt"));
    let events = log.events();
    let extracted = event_of(&events, "memory/extracted");
    assert_eq!(
        extracted.payload["candidate_id"],
        json!(candidates[0].candidate_id)
    );
    assert!(!events.iter().any(|event| event.kind == "memory/confirmed"));
}

#[test]
fn auto_extraction_writes_active_records_and_audits_confirmation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "always run cargo fmt before committing");
    let runtime = memory_runtime(&dir);
    set_memory_policy(
        &runtime,
        witcode_core::memory::MemoryAutoExtract::Auto,
        false,
    );
    let adapter = ScriptedAdapter::new(vec![text_response("noted", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(Arc::clone(&runtime)),
    );

    engine.run_turn(SESSION).expect("turn");

    assert_eq!(
        runtime.with_store(|store| store.list_candidates().len()),
        0,
        "auto mode must not leave review candidates"
    );
    let active = runtime.with_store(|store| {
        store
            .list(witcode_core::memory::MemoryFilter::default())
            .len()
    });
    assert_eq!(active, 1);
    let events = log.events();
    let confirmed = event_of(&events, "memory/confirmed");
    assert_eq!(confirmed.payload["mode"], json!("auto"));
}

#[test]
fn require_review_degrades_auto_to_candidates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "always run cargo fmt before committing");
    let runtime = memory_runtime(&dir);
    set_memory_policy(
        &runtime,
        witcode_core::memory::MemoryAutoExtract::Auto,
        true,
    );
    let adapter = ScriptedAdapter::new(vec![text_response("noted", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(Arc::clone(&runtime)),
    );

    engine.run_turn(SESSION).expect("turn");

    assert_eq!(runtime.with_store(|store| store.list_candidates().len()), 1);
    assert!(!log
        .events()
        .iter()
        .any(|event| event.kind == "memory/confirmed"));
}

#[test]
fn off_extraction_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "always run cargo fmt before committing");
    let runtime = memory_runtime(&dir);
    set_memory_policy(
        &runtime,
        witcode_core::memory::MemoryAutoExtract::Off,
        false,
    );
    let adapter = ScriptedAdapter::new(vec![text_response("noted", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(Arc::clone(&runtime)),
    );

    engine.run_turn(SESSION).expect("turn");

    assert_eq!(runtime.with_store(|store| store.list_candidates().len()), 0);
    let events = log.events();
    assert!(!events.iter().any(|event| event.kind == "memory/extracted"));
    assert!(!events.iter().any(|event| event.kind == "memory/confirmed"));
}

#[test]
fn incognito_default_suppresses_memory_without_a_session_flag() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "always run cargo fmt before committing");
    let runtime = memory_runtime(&dir);
    put_memory(&runtime, "always run cargo fmt before committing");
    let mut policy = runtime.policy();
    policy.auto_extract = witcode_core::memory::MemoryAutoExtract::Ask;
    policy.incognito_default = true;
    runtime.set_policy(policy).expect("policy");
    let adapter = ScriptedAdapter::new(vec![text_response("noted", Some(sample_usage()))]);
    let engine = build_engine_with_memory(
        &dir,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        1,
        BudgetLimits::default(),
        Some(Arc::clone(&runtime)),
    );

    engine.run_turn(SESSION).expect("turn");

    assert_eq!(adapter.requests()[0].messages.len(), 2);
    let events = log.events();
    assert!(!events.iter().any(|event| event.kind == "memory/retrieved"));
    assert!(!events.iter().any(|event| event.kind == "memory/extracted"));
    assert_eq!(runtime.with_store(|store| store.list_candidates().len()), 0);
}

struct AlwaysAskRecorder {
    seen: Mutex<Vec<bool>>,
}

impl ApprovalAnswerer for AlwaysAskRecorder {
    fn id(&self) -> &str {
        "always-ask-recorder"
    }

    fn answer(&self, request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request.always_ask);
        AnswererResponse::Unavailable
    }
}

#[test]
fn memory_write_is_always_asked_and_denied_without_storing() {
    use witcode_core::approval::MemoryAuditSink;
    use witcode_tools::{MemoryWriteTool, ToolRegistry};

    let dir = tempfile::tempdir().expect("tempdir");
    let log = Arc::new(MemoryLog::new());
    seed_user(&log, "remember that we always use small commits");
    let runtime = memory_runtime(&dir);
    let recorder = Arc::new(AlwaysAskRecorder {
        seen: Mutex::new(Vec::new()),
    });
    let approval = Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![recorder.clone()],
        Arc::new(MemoryAuditSink::new()),
    ));
    let mut registry = ToolRegistry::with_builtins();
    registry
        .register(Arc::new(MemoryWriteTool::new(Arc::new(
            crate::memory::RuntimeMemorySink::new(Arc::clone(&runtime)),
        ))))
        .expect("register memory_write");
    let adapter = ScriptedAdapter::new(vec![
        tool_response(
            "call-1",
            "memory_write",
            json!({
                "content": "always use small commits",
                "scope": "user",
                "kind": "convention"
            }),
            Some(sample_usage()),
        ),
        text_response("done", Some(sample_usage())),
    ]);
    let log_dyn: Arc<dyn SessionLog> = log.clone();
    let engine = Engine::new(EngineConfig {
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: dir.path().join("artifacts"),
        log: log_dyn,
        registry: Arc::new(registry),
        adapter,
        model: "fake-model".to_owned(),
        system_prompt: SYSTEM_PROMPT.to_owned(),
        approval,
        context_policy: ContextPolicy::default(),
        budget_limits: BudgetLimits::default(),
        max_steps: 2,
        sandbox: None,
        memory: Some(runtime.clone()),
        stream_sink: None,
    })
    .expect("engine");

    let outcome = engine.run_turn(SESSION).expect("turn");
    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(*recorder.seen.lock().unwrap(), vec![true]);
    assert_eq!(
        runtime.with_store(|store| store
            .list(witcode_core::memory::MemoryFilter::default())
            .len()),
        0,
        "denied memory_write must not store anything"
    );
    let events = log.events();
    let tool_event = event_of(&events, "message/tool");
    assert_eq!(tool_event.payload["status"], json!("error"));
    assert!(tool_event.payload["body"]
        .as_str()
        .unwrap_or_default()
        .contains(REJECTION_PREFIX));
}

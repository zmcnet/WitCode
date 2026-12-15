//! P20 / S1 streaming contract tests (decision 0022).
//!
//! A scripted streaming adapter drives the real `Engine`; a recording sink and
//! an in-memory session log observe both channels. No network, no async, no new
//! dependencies.
//!
//! Covered:
//! - text deltas arrive in order, concatenate to the final assistant text and
//!   the log still gets exactly one `message/assistant`;
//! - provider usage from `StreamEvent::Usage` reaches `usage/recorded`;
//! - tool-call fragments reassemble into one `tool/call` and execute;
//! - cancellation mid-stream ends with one `turn/aborted {reason:"user"}`, no
//!   assistant message and `on_stream_end("cancelled")`;
//! - an in-stream error becomes a sanitized `turn/aborted {reason:"model_error"}`
//!   plus `on_stream_end("error")`;
//! - a `NotImplemented` handshake falls back to `complete()` without any sink
//!   traffic, and a non-streaming adapter never calls `stream()`;
//! - streaming deltas never appear in the session log.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use witcode_core::approval::audit::MemoryAuditSink;
use witcode_core::approval::service::ApprovalService;
use witcode_core::approval::types::{
    AnswererResponse, ApprovalAnswerer, ApprovalDecision, ApprovalPolicy, ApprovalRequest,
};
use witcode_core::budget::BudgetLimits;
use witcode_core::context::ContextPolicy;
use witcode_core::events::Event;
use witcode_engine::{Engine, EngineConfig, EngineError, SessionLog, StreamSink, TurnTermination};
use witcode_llm::adapter::ModelAdapter;
use witcode_llm::types::{
    AdapterCapabilities, ChatRequest, ChatResponse, LlmError, PriceTable, StreamEvent, Usage,
};
use witcode_tools::ToolRegistry;

const SESSION: &str = "session-p20";
const SYSTEM_PROMPT: &str = "You are the P20 test system prompt.";

// ---------------------------------------------------------------------------
// Temporary workspace
// ---------------------------------------------------------------------------

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempWorkspace {
    path: PathBuf,
}

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "witcode-p20-stream-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp workspace");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.path.join(name), content).expect("write workspace fixture");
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
// Recording sink
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum SinkCall {
    Text {
        turn_id: String,
        step: u32,
        delta: String,
    },
    ToolArgs {
        turn_id: String,
        step: u32,
        index: u32,
        name: Option<String>,
        delta: String,
    },
    End {
        turn_id: String,
        reason: String,
    },
}

#[derive(Default)]
struct RecordingSink {
    calls: Mutex<Vec<SinkCall>>,
    session_ids: Mutex<Vec<String>>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn calls(&self) -> Vec<SinkCall> {
        self.calls.lock().unwrap().clone()
    }

    fn text(&self) -> String {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                SinkCall::Text { delta, .. } => Some(delta),
                _ => None,
            })
            .collect()
    }

    fn ends(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                SinkCall::End { reason, .. } => Some(reason),
                _ => None,
            })
            .collect()
    }

    fn session_ids(&self) -> Vec<String> {
        self.session_ids.lock().unwrap().clone()
    }
}

impl StreamSink for RecordingSink {
    fn on_text_delta(&self, session_id: &str, turn_id: &str, step: u32, delta: &str) {
        self.session_ids.lock().unwrap().push(session_id.to_owned());
        self.calls.lock().unwrap().push(SinkCall::Text {
            turn_id: turn_id.to_owned(),
            step,
            delta: delta.to_owned(),
        });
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
        self.session_ids.lock().unwrap().push(session_id.to_owned());
        self.calls.lock().unwrap().push(SinkCall::ToolArgs {
            turn_id: turn_id.to_owned(),
            step,
            index,
            name: name.map(str::to_owned),
            delta: delta.to_owned(),
        });
    }

    fn on_stream_end(&self, session_id: &str, turn_id: &str, reason: &str) {
        self.session_ids.lock().unwrap().push(session_id.to_owned());
        self.calls.lock().unwrap().push(SinkCall::End {
            turn_id: turn_id.to_owned(),
            reason: reason.to_owned(),
        });
    }
}

// ---------------------------------------------------------------------------
// Streaming adapter fixtures
// ---------------------------------------------------------------------------

fn price_table() -> PriceTable {
    PriceTable {
        version: "p20-v1".to_owned(),
        input_per_mtok: 3.0,
        cached_input_per_mtok: 0.3,
        cache_write_per_mtok: 3.75,
        output_per_mtok: 15.0,
        currency: "USD".to_owned(),
    }
}

fn caps(streaming: bool) -> AdapterCapabilities {
    AdapterCapabilities {
        streaming,
        tool_calls: true,
        vision: false,
        context_window: 128_000,
        max_input_tokens: 120_000,
        max_output_tokens: 8_192,
        usage_semantics: "p20.fake.v1".to_owned(),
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
        semantics: "p20.fake.v1".to_owned(),
    }
}

fn text_response(text: &str) -> ChatResponse {
    ChatResponse {
        text: text.to_owned(),
        tool_calls: Vec::new(),
        finish_reason: Some("stop".to_owned()),
        usage: Some(usage()),
    }
}

fn text_delta(text: &str) -> Result<StreamEvent, LlmError> {
    Ok(StreamEvent::TextDelta {
        text: text.to_owned(),
    })
}

fn tool_delta(
    index: u32,
    id: Option<&str>,
    name: Option<&str>,
    arguments: &str,
) -> Result<StreamEvent, LlmError> {
    Ok(StreamEvent::ToolCallDelta {
        index,
        id: id.map(str::to_owned),
        name: name.map(str::to_owned),
        arguments_delta: arguments.to_owned(),
    })
}

fn done(finish_reason: &str) -> Result<StreamEvent, LlmError> {
    Ok(StreamEvent::Done {
        finish_reason: Some(finish_reason.to_owned()),
    })
}

/// Adapter whose `stream()` returns one scripted iterator per call and whose
/// `complete()` returns a fixed fallback (or a scripted error).
struct StreamingAdapter {
    caps: AdapterCapabilities,
    streams: Mutex<VecDeque<Vec<Result<StreamEvent, LlmError>>>>,
    handshake: Mutex<VecDeque<Result<(), LlmError>>>,
    completes: Mutex<VecDeque<Result<ChatResponse, LlmError>>>,
    stream_calls: AtomicUsize,
    complete_calls: AtomicUsize,
    stream_requests: Mutex<Vec<ChatRequest>>,
    /// Runs after each `next()` so a test can flip the engine cancel flag.
    on_next: Mutex<Option<NextCallback>>,
}

impl StreamingAdapter {
    fn new(
        caps: AdapterCapabilities,
        streams: Vec<Vec<Result<StreamEvent, LlmError>>>,
        completes: Vec<Result<ChatResponse, LlmError>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            caps,
            streams: Mutex::new(streams.into()),
            handshake: Mutex::new(VecDeque::new()),
            completes: Mutex::new(completes.into()),
            stream_calls: AtomicUsize::new(0),
            complete_calls: AtomicUsize::new(0),
            stream_requests: Mutex::new(Vec::new()),
            on_next: Mutex::new(None),
        })
    }

    fn with_handshake_error(error: LlmError) -> Arc<Self> {
        let adapter = Self::new(caps(true), Vec::new(), vec![Ok(text_response("fallback"))]);
        adapter.handshake.lock().unwrap().push_back(Err(error));
        adapter
    }

    fn stream_calls(&self) -> usize {
        self.stream_calls.load(Ordering::SeqCst)
    }

    fn complete_calls(&self) -> usize {
        self.complete_calls.load(Ordering::SeqCst)
    }

    fn stream_requests(&self) -> Vec<ChatRequest> {
        self.stream_requests.lock().unwrap().clone()
    }

    fn set_on_next(&self, callback: impl FnMut(usize) + Send + 'static) {
        *self.on_next.lock().unwrap() = Some(Box::new(callback));
    }
}

type NextCallback = Box<dyn FnMut(usize) + Send>;

/// Iterator wrapper that invokes a test callback before each item.
struct ScriptedStream {
    events: VecDeque<Result<StreamEvent, LlmError>>,
    on_next: Option<NextCallback>,
    seen: usize,
}

impl Iterator for ScriptedStream {
    type Item = Result<StreamEvent, LlmError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.seen += 1;
        if let Some(callback) = self.on_next.as_mut() {
            callback(self.seen);
        }
        self.events.pop_front()
    }
}

impl ModelAdapter for StreamingAdapter {
    fn id(&self) -> &str {
        "p20-streaming"
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.caps
    }

    fn complete(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.complete_calls.fetch_add(1, Ordering::SeqCst);
        self.completes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(LlmError::not_implemented("no scripted completion")))
    }

    fn stream(
        &self,
        request: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        self.stream_calls.fetch_add(1, Ordering::SeqCst);
        self.stream_requests.lock().unwrap().push(request);
        if let Some(handshake) = self.handshake.lock().unwrap().pop_front() {
            handshake?;
        }
        let events = self
            .streams
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| vec![Err(LlmError::not_implemented("no scripted stream"))]);
        let on_next = self.on_next.lock().unwrap().take();
        Ok(Box::new(ScriptedStream {
            events: events.into(),
            on_next,
            seen: 0,
        }))
    }
}

// ---------------------------------------------------------------------------
// Approval fixtures
// ---------------------------------------------------------------------------

struct FixedAnswerer {
    response: AnswererResponse,
}

impl FixedAnswerer {
    fn new(response: AnswererResponse) -> Arc<Self> {
        Arc::new(Self { response })
    }
}

impl ApprovalAnswerer for FixedAnswerer {
    fn id(&self) -> &str {
        "p20-fixed"
    }

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.response.clone()
    }
}

fn approval_service(response: AnswererResponse) -> Arc<ApprovalService> {
    Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![FixedAnswerer::new(response)],
        Arc::new(MemoryAuditSink::new()),
    ))
}

// ---------------------------------------------------------------------------
// Engine fixture
// ---------------------------------------------------------------------------

fn build_engine(
    workspace: &TempWorkspace,
    log: Arc<MemoryLog>,
    adapter: Arc<dyn ModelAdapter>,
    approval: Arc<ApprovalService>,
    sink: Option<Arc<dyn StreamSink>>,
    max_steps: u32,
) -> Engine {
    Engine::new(EngineConfig {
        workspace_root: workspace.path().to_path_buf(),
        artifacts_root: workspace.path().join(".artifacts"),
        log,
        registry: Arc::new(ToolRegistry::with_builtins()),
        adapter,
        model: "p20-model".to_owned(),
        system_prompt: SYSTEM_PROMPT.to_owned(),
        approval,
        context_policy: ContextPolicy::default(),
        budget_limits: BudgetLimits::default(),
        max_steps,
        sandbox: None,
        memory: None,
        stream_sink: sink,
    })
    .expect("engine builds")
}

fn single_event(log: &MemoryLog, kind: &str) -> Event {
    let events = log.of_kind(SESSION, kind);
    assert_eq!(events.len(), 1, "expected exactly one `{kind}` event");
    events.into_iter().next().expect("event")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn text_deltas_stream_in_order_and_leave_one_assistant_message() {
    let workspace = TempWorkspace::new("text");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "hello");
    let chunks = ["Hel", "lo, ", "streaming", " world", "!"];
    let adapter = StreamingAdapter::new(
        caps(true),
        vec![chunks
            .iter()
            .map(|chunk| text_delta(chunk))
            .chain([Ok(StreamEvent::Usage(usage())), done("stop")])
            .collect()],
        Vec::new(),
    );
    let sink = RecordingSink::new();
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.text, "Hello, streaming world!");
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.usage.input_tokens, 100);
    assert_eq!(outcome.usage.output_tokens, 20);
    assert_eq!(adapter.stream_calls(), 1, "streaming path is used");
    assert_eq!(adapter.complete_calls(), 0);
    // The stream request is marked streaming for third-party adapters.
    assert!(adapter.stream_requests()[0].stream);

    assert_eq!(sink.text(), "Hello, streaming world!");
    assert_eq!(sink.ends(), vec!["completed".to_owned()]);
    let turn_id = outcome.turn_id.clone();
    for call in sink.calls() {
        match call {
            SinkCall::Text {
                turn_id: seen,
                step,
                ..
            }
            | SinkCall::ToolArgs {
                turn_id: seen,
                step,
                ..
            } => {
                assert_eq!(seen, turn_id);
                assert_eq!(step, 1);
            }
            SinkCall::End {
                turn_id: seen,
                reason,
            } => {
                assert_eq!(seen, turn_id);
                assert_eq!(reason, "completed");
            }
        }
    }
    assert_eq!(
        sink.session_ids(),
        vec![SESSION.to_owned(); sink.calls().len()],
        "every sink callback carries the real session id"
    );

    let assistant = single_event(&log, "message/assistant");
    assert_eq!(assistant.payload["text"], json!("Hello, streaming world!"));
    let usage_event = single_event(&log, "usage/recorded");
    assert_eq!(usage_event.payload["source"], json!("provider"));
    assert_eq!(usage_event.payload["usage"]["input_tokens"], json!(100));
    assert_eq!(
        single_event(&log, "turn/completed").payload["stop"],
        json!("completed")
    );

    // Deltas never reach the log: the event kinds are exactly the pre-P20 set.
    let kinds = log.kinds(SESSION);
    for forbidden in [
        "agent/text_delta",
        "text_delta",
        "stream/delta",
        "stream/delta_text",
    ] {
        assert!(
            !kinds.iter().any(|kind| kind == forbidden),
            "streaming delta leaked into the log: {kinds:?}"
        );
    }
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| kind.as_str() == "message/assistant")
            .count(),
        1
    );
}

#[test]
fn tool_call_fragments_reassemble_and_execute() {
    let workspace = TempWorkspace::new("tool");
    workspace.write("notes.txt", "alpha\nbeta\n");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "read notes");
    let adapter = StreamingAdapter::new(
        caps(true),
        vec![
            vec![
                tool_delta(0, Some("call-1"), Some("read_file"), ""),
                tool_delta(0, None, None, "{\"path\":"),
                tool_delta(0, None, None, "\"notes.txt\"}"),
                Ok(StreamEvent::Usage(usage())),
                done("tool_calls"),
            ],
            vec![text_delta("done"), done("stop")],
        ],
        Vec::new(),
    );
    let sink = RecordingSink::new();
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(outcome.steps, 2);

    let call = single_event(&log, "tool/call");
    assert_eq!(call.payload["call_id"], json!("call-1"));
    assert_eq!(call.payload["name"], json!("read_file"));
    assert_eq!(call.payload["args"]["path"], json!("notes.txt"));
    let tool_message = single_event(&log, "message/tool");
    assert_eq!(tool_message.payload["status"], json!("ok"));
    assert!(tool_message.payload["body"]
        .as_str()
        .unwrap_or_default()
        .contains("alpha"));

    let tool_calls: Vec<SinkCall> = sink
        .calls()
        .into_iter()
        .filter(|call| matches!(call, SinkCall::ToolArgs { .. }))
        .collect();
    assert_eq!(tool_calls.len(), 3, "each fragment is forwarded once");
    let joined: String = tool_calls
        .iter()
        .filter_map(|call| match call {
            SinkCall::ToolArgs { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(joined, "{\"path\":\"notes.txt\"}");
    assert!(matches!(
        &tool_calls[0],
        SinkCall::ToolArgs {
            index: 0,
            name: Some(name),
            ..
        } if name == "read_file"
    ));
    assert_eq!(
        sink.ends(),
        vec!["completed".to_owned(), "completed".to_owned()],
        "one stream end per streamed step"
    );
    // The accumulator produced a complete ToolCall, not raw fragments.
    let requests = adapter.stream_requests();
    assert_eq!(requests.len(), 2);
}

#[test]
fn cancellation_mid_stream_aborts_without_assistant_message() {
    let workspace = TempWorkspace::new("cancel");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "write an essay");
    let adapter = StreamingAdapter::new(
        caps(true),
        vec![vec![
            text_delta("first part "),
            text_delta("second part "),
            text_delta("never reached"),
            done("stop"),
        ]],
        Vec::new(),
    );
    let sink = RecordingSink::new();
    let engine = Arc::new(build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    ));

    // Cancel right before the third provider event is handed to the engine.
    let engine_for_cancel = Arc::clone(&engine);
    adapter.set_on_next(move |seen| {
        if seen == 3 {
            assert!(engine_for_cancel.cancel(SESSION));
        }
    });

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert_eq!(outcome.termination, TurnTermination::Cancelled);
    let aborted = single_event(&log, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("user"));
    assert_eq!(log.of_kind(SESSION, "turn/aborted").len(), 1);
    assert_eq!(log.of_kind(SESSION, "message/assistant").len(), 0);
    assert_eq!(log.of_kind(SESSION, "turn/completed").len(), 0);
    assert_eq!(sink.ends(), vec!["cancelled".to_owned()]);
    assert!(!sink.text().contains("never reached"));
}

#[test]
fn in_stream_error_is_sanitized_model_error() {
    let workspace = TempWorkspace::new("error");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "hello");
    let adapter = StreamingAdapter::new(
        caps(true),
        vec![vec![
            text_delta("partial "),
            Err(LlmError::timeout("upstream timed out\nwith a second line")),
        ]],
        Vec::new(),
    );
    let sink = RecordingSink::new();
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn settles");

    assert_eq!(outcome.termination, TurnTermination::ModelError);
    let aborted = single_event(&log, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("model_error"));
    let error = aborted.payload["error"].as_str().expect("error text");
    assert!(error.contains("timeout"), "{error}");
    assert!(
        !error.contains('\n'),
        "error text must be flattened: {error}"
    );
    assert_eq!(log.of_kind(SESSION, "message/assistant").len(), 0);
    assert_eq!(sink.ends(), vec!["error".to_owned()]);
}

#[test]
fn handshake_not_implemented_falls_back_to_complete_without_sink_events() {
    let workspace = TempWorkspace::new("fallback");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "hello");
    let adapter =
        StreamingAdapter::with_handshake_error(LlmError::not_implemented("adapter has no stream"));
    let sink = RecordingSink::new();
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.text, "fallback");
    assert_eq!(adapter.stream_calls(), 1);
    assert_eq!(adapter.complete_calls(), 1);
    assert!(
        sink.calls().is_empty(),
        "nothing streamed, so the sink must stay silent: {:?}",
        sink.calls()
    );
    assert_eq!(
        single_event(&log, "message/assistant").payload["text"],
        json!("fallback")
    );
}

#[test]
fn handshake_error_emits_one_stream_end_error_and_aborts() {
    let workspace = TempWorkspace::new("handshake-error");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "hello");
    let adapter =
        StreamingAdapter::with_handshake_error(LlmError::timeout("handshake timed out\nline two"));
    let sink = RecordingSink::new();
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn settles");

    assert_eq!(outcome.termination, TurnTermination::ModelError);
    assert_eq!(adapter.stream_calls(), 1);
    assert_eq!(
        adapter.complete_calls(),
        0,
        "no fallback for non-NotImplemented"
    );
    let aborted = single_event(&log, "turn/aborted");
    assert_eq!(aborted.payload["reason"], json!("model_error"));
    let error = aborted.payload["error"].as_str().expect("error text");
    assert!(
        !error.contains('\n'),
        "error text must be flattened: {error}"
    );
    assert_eq!(sink.ends(), vec!["error".to_owned()]);
    assert_eq!(log.of_kind(SESSION, "message/assistant").len(), 0);
}

#[test]
fn non_streaming_capabilities_never_call_stream() {
    let workspace = TempWorkspace::new("caps");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "hello");
    let adapter = StreamingAdapter::new(
        caps(false),
        vec![vec![text_delta("never")]],
        vec![Ok(text_response("complete answer"))],
    );
    let sink = RecordingSink::new();
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.text, "complete answer");
    assert_eq!(adapter.stream_calls(), 0);
    assert_eq!(adapter.complete_calls(), 1);
    assert!(sink.calls().is_empty());
}

#[test]
fn absent_sink_keeps_the_complete_path() {
    let workspace = TempWorkspace::new("no-sink");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "hello");
    let adapter = StreamingAdapter::new(
        caps(true),
        vec![vec![text_delta("never")]],
        vec![Ok(text_response("complete answer"))],
    );
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter.clone(),
        approval_service(AnswererResponse::Unavailable),
        None,
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.text, "complete answer");
    assert_eq!(adapter.stream_calls(), 0);
    assert_eq!(adapter.complete_calls(), 1);
}

/// Iterator whose first `next()` blocks until the test releases it, mimicking
/// a provider that emits nothing while the user cancels.
struct BlockingIterator {
    entered: Option<mpsc::Sender<()>>,
    release: mpsc::Receiver<()>,
    exited: mpsc::Sender<()>,
}

impl Iterator for BlockingIterator {
    type Item = Result<StreamEvent, LlmError>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
            // The release timeout only keeps a broken test from hanging the
            // process forever; the test releases explicitly after cancelling.
            let _ = self.release.recv_timeout(Duration::from_secs(30));
            return Some(done("stop"));
        }
        None
    }
}

impl Drop for BlockingIterator {
    fn drop(&mut self) {
        let _ = self.exited.send(());
    }
}

/// Adapter whose stream iterator blocks in `next()` until the test releases
/// it, so cancellation can be observed while the provider is silent.
struct BlockingStreamAdapter {
    caps: AdapterCapabilities,
    entered: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
    exited: mpsc::Sender<()>,
}

impl BlockingStreamAdapter {
    fn new() -> (
        Arc<Self>,
        mpsc::Receiver<()>,
        mpsc::Sender<()>,
        mpsc::Receiver<()>,
    ) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (exited_tx, exited_rx) = mpsc::channel();
        (
            Arc::new(Self {
                caps: caps(true),
                entered: Mutex::new(Some(entered_tx)),
                release: Mutex::new(Some(release_rx)),
                exited: exited_tx,
            }),
            entered_rx,
            release_tx,
            exited_rx,
        )
    }
}

impl ModelAdapter for BlockingStreamAdapter {
    fn id(&self) -> &str {
        "p20-blocking"
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.caps
    }

    fn complete(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        Err(LlmError::not_implemented("blocking adapter is stream-only"))
    }

    fn stream(
        &self,
        _request: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        let release = self
            .release
            .lock()
            .unwrap()
            .take()
            .expect("blocking stream used once");
        Ok(Box::new(BlockingIterator {
            entered: self.entered.lock().unwrap().take(),
            release,
            exited: self.exited.clone(),
        }))
    }
}

#[test]
fn cancel_from_another_thread_while_the_stream_blocks() {
    let workspace = TempWorkspace::new("blocking-cancel");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "hello");
    let (adapter, entered, release, exited) = BlockingStreamAdapter::new();
    let sink = RecordingSink::new();
    let engine = Arc::new(build_engine(
        &workspace,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    ));

    let (done_tx, done_rx) = mpsc::channel();
    let runner = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || {
            let result = engine.run_turn(SESSION);
            let _ = done_tx.send(());
            result
        })
    };
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("stream iterator is blocked in next()");
    let cancelled_at = Instant::now();
    assert!(engine.cancel(SESSION));

    // Cancellation must return without waiting for the provider to release
    // the iterator (the adapter would happily stay silent for 30 seconds).
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("cancellation must interrupt the blocked stream promptly");
    let elapsed = cancelled_at.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "cancellation took too long: {elapsed:?}"
    );

    let outcome = runner
        .join()
        .expect("turn thread")
        .expect("turn settles after cancellation");
    assert_eq!(outcome.termination, TurnTermination::Cancelled);
    assert_eq!(
        single_event(&log, "turn/aborted").payload["reason"],
        json!("user")
    );
    assert_eq!(sink.ends(), vec!["cancelled".to_owned()]);
    assert!(
        sink.text().is_empty(),
        "no provider event was delivered before cancellation: {:?}",
        sink.calls()
    );
    assert_eq!(log.of_kind(SESSION, "message/assistant").len(), 0);

    // Release the blocked provider iterator so the detached pump thread can
    // exit before the test process ends.
    release.send(()).expect("release blocking stream");
    exited
        .recv_timeout(Duration::from_secs(2))
        .expect("stream pump exits after the provider is released");
}

#[test]
fn streamed_tool_calls_still_require_approval() {
    let workspace = TempWorkspace::new("approval");
    workspace.write("target.txt", "old\n");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "edit target");
    let adapter = StreamingAdapter::new(
        caps(true),
        vec![
            vec![
                tool_delta(0, Some("call-w"), Some("write_file"), ""),
                tool_delta(
                    0,
                    None,
                    None,
                    "{\"path\":\"target.txt\",\"content\":\"new\\n\"}",
                ),
                done("tool_calls"),
            ],
            vec![text_delta("finished"), done("stop")],
        ],
        Vec::new(),
    );
    let sink = RecordingSink::new();
    let audit = Arc::new(MemoryAuditSink::new());
    let approval = Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![FixedAnswerer::new(AnswererResponse::Decision(
            ApprovalDecision::Denied {
                rejection: "not now".to_owned(),
            },
        ))],
        audit.clone(),
    ));
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter,
        approval,
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn completes");

    assert_eq!(outcome.termination, TurnTermination::Completed);
    // A denied write never touches the file.
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("target.txt")).unwrap(),
        "old\n"
    );
    let tool_message = single_event(&log, "message/tool");
    assert_eq!(tool_message.payload["status"], json!("error"));
    assert!(tool_message.payload["body"]
        .as_str()
        .unwrap_or_default()
        .contains(witcode_core::approval::REJECTION_PREFIX));
    assert!(
        audit.len() >= 2,
        "streamed tool calls go through the approval audit sink"
    );
}

#[test]
fn stream_end_is_reported_once_per_step_with_the_turn_id() {
    let workspace = TempWorkspace::new("ends");
    workspace.write("notes.txt", "alpha\n");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "read then answer");
    // Step 1 streams a tool call, step 2 streams the final text: two streamed
    // steps, hence exactly two ends, both carrying the same turn id.
    let adapter = StreamingAdapter::new(
        caps(true),
        vec![
            vec![
                tool_delta(
                    0,
                    Some("call-1"),
                    Some("read_file"),
                    "{\"path\":\"notes.txt\"}",
                ),
                done("tool_calls"),
            ],
            vec![text_delta("done"), done("stop")],
        ],
        Vec::new(),
    );
    let sink = RecordingSink::new();
    let engine = build_engine(
        &workspace,
        Arc::clone(&log),
        adapter,
        approval_service(AnswererResponse::Unavailable),
        Some(sink.clone()),
        4,
    );

    let outcome = engine.run_turn(SESSION).expect("turn completes");
    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.steps, 2);

    let ends: Vec<SinkCall> = sink
        .calls()
        .into_iter()
        .filter(|call| matches!(call, SinkCall::End { .. }))
        .collect();
    assert_eq!(ends.len(), 2, "one end per streamed step");
    for call in &ends {
        assert!(matches!(
            call,
            SinkCall::End { turn_id, reason }
                if turn_id == &outcome.turn_id && reason == "completed"
        ));
    }
    let text_steps: Vec<u32> = sink
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            SinkCall::Text { step, .. } => Some(step),
            _ => None,
        })
        .collect();
    assert_eq!(text_steps, vec![2], "tool-only step 1 streams no text");
}

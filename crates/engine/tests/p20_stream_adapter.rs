//! P20 / S1 end-to-end streaming against the real OpenAI-compatible adapter.
//!
//! A minimal `std::net::TcpListener` SSE mock on `127.0.0.1:0` stands in for
//! the provider. The real `OpenAiCompatibleAdapter` posts to it, parses the
//! SSE frames and feeds `StreamEvent`s into the real `Engine`; a recording
//! sink and an in-memory session log observe both channels.
//!
//! No external network, no proxy, no async and no extra dependencies.
//!
//! Covered:
//! - single-step text stream: ordered text deltas reach the sink, exactly one
//!   `message/assistant` and one `usage/recorded` (provider usage, not an
//!   estimate) are logged, no delta kinds enter the log, and the request body
//!   carries `"stream": true`;
//! - single-step text + tool-call stream: tool argument fragments are
//!   forwarded to the sink in order, reassemble into one `read_file` call
//!   that executes without approval, and the assistant event matches the SSE
//!   script.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use witcode_core::approval::audit::MemoryAuditSink;
use witcode_core::approval::service::ApprovalService;
use witcode_core::approval::types::{
    AnswererResponse, ApprovalAnswerer, ApprovalPolicy, ApprovalRequest,
};
use witcode_core::budget::BudgetLimits;
use witcode_core::context::ContextPolicy;
use witcode_core::events::Event;
use witcode_engine::{Engine, EngineConfig, EngineError, SessionLog, StreamSink, TurnTermination};
use witcode_llm::adapter::ModelAdapter;
use witcode_llm::types::PriceTable;
use witcode_llm::{
    AdapterCapabilities, Config as LlmConfig, OpenAiCompatibleAdapter, RetryPolicy, StaticToken,
    SystemSleeper,
};
use witcode_tools::ToolRegistry;

const SESSION: &str = "session-p20-adapter";
const MODEL: &str = "p20-model";
const SYSTEM_PROMPT: &str = "You are the P20 adapter test system prompt.";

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
            "witcode-p20-adapter-{label}-{}-{unique}",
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
// Minimal HTTP/SSE mock (std only, local loopback)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RecordedRequest {
    request_line: String,
    headers: Vec<String>,
    body: Value,
}

struct SseMock {
    addr: SocketAddr,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    join: Option<JoinHandle<()>>,
}

impl SseMock {
    fn start(script: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local SSE mock");
        let addr = listener.local_addr().expect("mock local addr");
        listener
            .set_nonblocking(true)
            .expect("non-blocking mock listener");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_thread = Arc::clone(&recorded);
        let join = thread::spawn(move || {
            // Bounded accept keeps a broken test from hanging on join.
            let deadline = Instant::now() + Duration::from_secs(5);
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break Some(stream),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            break None;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break None,
                }
            };
            let Some(mut stream) = stream else {
                return;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

            match read_request(&mut stream) {
                Ok(request) => recorded_thread.lock().unwrap().push(request),
                Err(_) => return,
            }
            let mut response = String::from(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/event-stream\r\n\
                 Cache-Control: no-cache\r\n\
                 Connection: close\r\n\
                 \r\n",
            );
            response.push_str(&script);
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(Shutdown::Write);
        });
        Self {
            addr,
            recorded,
            join: Some(join),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.recorded.lock().unwrap().clone()
    }

    fn finish(&mut self) {
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for SseMock {
    fn drop(&mut self) {
        self.finish();
    }
}

fn read_request(stream: &mut TcpStream) -> io::Result<RecordedRequest> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
        headers.push(line.trim_end().to_owned());
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;
    Ok(RecordedRequest {
        request_line: request_line.trim_end().to_owned(),
        headers,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    })
}

// ---------------------------------------------------------------------------
// SSE script helpers
// ---------------------------------------------------------------------------

fn sse_data(value: &Value) -> String {
    format!("data: {value}\n\n")
}

fn sse_done() -> String {
    "data: [DONE]\n\n".to_owned()
}

fn chunk(delta: Value, finish_reason: Option<&str>) -> Value {
    json!({
        "id": "chatcmpl-p20-adapter",
        "object": "chat.completion.chunk",
        "created": 1_700_000_000u64,
        "model": MODEL,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    })
}

fn usage_chunk(input: u64, output: u64, cached: u64, reasoning: u64) -> Value {
    json!({
        "id": "chatcmpl-p20-adapter",
        "object": "chat.completion.chunk",
        "created": 1_700_000_000u64,
        "model": MODEL,
        "choices": [],
        "usage": {
            "prompt_tokens": input,
            "completion_tokens": output,
            "total_tokens": input + output,
            "prompt_tokens_details": { "cached_tokens": cached },
            "completion_tokens_details": { "reasoning_tokens": reasoning },
        }
    })
}

fn text_sse_script() -> String {
    [
        sse_data(&chunk(json!({ "role": "assistant" }), None)),
        sse_data(&chunk(json!({ "content": "Hello" }), None)),
        sse_data(&chunk(json!({ "content": ", real " }), None)),
        sse_data(&chunk(json!({ "content": "adapter!" }), None)),
        sse_data(&chunk(json!({}), Some("stop"))),
        sse_data(&usage_chunk(42, 9, 4, 1)),
        sse_done(),
    ]
    .concat()
}

fn tool_call_sse_script() -> String {
    [
        sse_data(&chunk(json!({ "role": "assistant" }), None)),
        sse_data(&chunk(json!({ "content": "Checking " }), None)),
        sse_data(&chunk(json!({ "content": "notes now." }), None)),
        sse_data(&chunk(
            json!({
                "tool_calls": [{
                    "index": 0,
                    "id": "call-read-1",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": "" }
                }]
            }),
            None,
        )),
        sse_data(&chunk(
            json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "{\"path\":" } }] }),
            None,
        )),
        sse_data(&chunk(
            json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "\"notes.txt\"}" } }] }),
            None,
        )),
        sse_data(&chunk(json!({}), Some("tool_calls"))),
        sse_data(&usage_chunk(64, 12, 8, 2)),
        sse_done(),
    ]
    .concat()
}

// ---------------------------------------------------------------------------
// Real adapter and engine fixtures
// ---------------------------------------------------------------------------

fn price_table() -> PriceTable {
    PriceTable {
        version: "p20-adapter-v1".to_owned(),
        input_per_mtok: 1.0,
        cached_input_per_mtok: 0.25,
        cache_write_per_mtok: 1.25,
        output_per_mtok: 2.0,
        currency: "USD".to_owned(),
    }
}

fn real_adapter(base_url: String) -> Arc<dyn ModelAdapter> {
    let capabilities = AdapterCapabilities {
        streaming: true,
        tool_calls: true,
        vision: false,
        context_window: 128_000,
        max_input_tokens: 120_000,
        max_output_tokens: 4_096,
        usage_semantics: "openai.chat.v1".to_owned(),
        cost_table: price_table(),
    };
    let config = LlmConfig {
        id: "p20-openai-compatible".to_owned(),
        base_url,
        model: MODEL.to_owned(),
        capabilities,
        retry_policy: RetryPolicy::default(),
        timeout: Duration::from_secs(5),
        stream_idle_timeout: Duration::from_secs(5),
    };
    let adapter = OpenAiCompatibleAdapter::new(
        config,
        Arc::new(StaticToken::new("p20-test-key")),
        Arc::new(SystemSleeper),
    )
    .expect("real OpenAiCompatibleAdapter builds");
    Arc::new(adapter)
}

struct FixedAnswerer {
    response: AnswererResponse,
}

impl ApprovalAnswerer for FixedAnswerer {
    fn id(&self) -> &str {
        "p20-adapter-fixed"
    }

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.response.clone()
    }
}

fn approval_service() -> Arc<ApprovalService> {
    Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![Arc::new(FixedAnswerer {
            response: AnswererResponse::Unavailable,
        })],
        Arc::new(MemoryAuditSink::new()),
    ))
}

fn build_engine(
    workspace: &TempWorkspace,
    log: Arc<MemoryLog>,
    adapter: Arc<dyn ModelAdapter>,
    sink: Arc<RecordingSink>,
    max_steps: u32,
) -> Engine {
    Engine::new(EngineConfig {
        workspace_root: workspace.path().to_path_buf(),
        artifacts_root: workspace.path().join(".artifacts"),
        log,
        registry: Arc::new(ToolRegistry::with_builtins()),
        adapter,
        model: MODEL.to_owned(),
        system_prompt: SYSTEM_PROMPT.to_owned(),
        approval: approval_service(),
        context_policy: ContextPolicy::default(),
        budget_limits: BudgetLimits::default(),
        max_steps,
        sandbox: None,
        memory: None,
        stream_sink: Some(sink),
    })
    .expect("engine builds")
}

fn single_event(log: &MemoryLog, kind: &str) -> Event {
    let events = log.of_kind(SESSION, kind);
    assert_eq!(events.len(), 1, "expected exactly one `{kind}` event");
    events.into_iter().next().expect("event")
}

fn assert_no_stream_deltas_in_log(log: &MemoryLog) {
    let kinds = log.kinds(SESSION);
    for kind in &kinds {
        assert!(
            !kind.contains("delta") && !kind.starts_with("stream/"),
            "streaming delta leaked into the log: {kinds:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn real_adapter_text_stream_end_to_end() {
    let workspace = TempWorkspace::new("text");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "say hello");
    let sink = RecordingSink::new();
    let mut mock = SseMock::start(text_sse_script());
    let adapter = real_adapter(mock.base_url());
    let engine = build_engine(&workspace, Arc::clone(&log), adapter, Arc::clone(&sink), 4);

    let outcome = engine.run_turn(SESSION).expect("turn completes");
    mock.finish();

    assert_eq!(outcome.termination, TurnTermination::Completed);
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.text, "Hello, real adapter!");
    assert_eq!(outcome.usage.input_tokens, 42);
    assert_eq!(outcome.usage.output_tokens, 9);

    let calls = sink.calls();
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, SinkCall::Text { .. })),
        "the real adapter stream produced no text deltas: {calls:?}"
    );
    assert_eq!(sink.text(), "Hello, real adapter!");
    for call in &calls {
        match call {
            SinkCall::Text { turn_id, step, .. } => {
                assert_eq!(turn_id, &outcome.turn_id);
                assert_eq!(*step, 1);
            }
            SinkCall::End { turn_id, reason } => {
                assert_eq!(turn_id, &outcome.turn_id);
                assert_eq!(reason, "completed");
            }
            other => panic!("unexpected tool-args sink call in a text-only stream: {other:?}"),
        }
    }
    assert_eq!(sink.ends(), vec!["completed".to_owned()]);
    assert_eq!(sink.session_ids(), vec![SESSION.to_owned(); calls.len()]);

    let assistant = single_event(&log, "message/assistant");
    assert_eq!(assistant.payload["text"], json!("Hello, real adapter!"));
    assert_eq!(assistant.payload["tool_calls"], json!([]));
    let usage_event = single_event(&log, "usage/recorded");
    assert_eq!(
        usage_event.payload["source"],
        json!("provider"),
        "usage must come from the stream, not the fallback estimate"
    );
    assert_eq!(usage_event.payload["usage"]["input_tokens"], json!(42));
    assert_eq!(
        usage_event.payload["usage"]["cached_input_tokens"],
        json!(4)
    );
    assert_eq!(
        usage_event.payload["usage"]["cache_write_input_tokens"],
        json!(0)
    );
    assert_eq!(usage_event.payload["usage"]["output_tokens"], json!(9));
    assert_eq!(usage_event.payload["usage"]["reasoning_tokens"], json!(1));
    assert_eq!(
        usage_event.payload["usage_semantics"],
        json!("openai.chat.v1")
    );
    assert_eq!(
        single_event(&log, "turn/completed").payload["stop"],
        json!("completed")
    );
    assert_no_stream_deltas_in_log(&log);

    let requests = mock.requests();
    assert_eq!(requests.len(), 1, "one model call");
    assert_eq!(
        requests[0].request_line,
        "POST /v1/chat/completions HTTP/1.1"
    );
    assert_eq!(requests[0].body["stream"], json!(true));
    assert_eq!(
        requests[0].body["stream_options"]["include_usage"],
        json!(true)
    );
    assert_eq!(requests[0].body["model"], json!(MODEL));
    assert!(
        requests[0]
            .headers
            .iter()
            .any(|header| header.eq_ignore_ascii_case("authorization: Bearer p20-test-key")),
        "missing bearer auth header: {:?}",
        requests[0].headers
    );
}

#[test]
fn real_adapter_streams_text_and_tool_call_fragments_end_to_end() {
    let workspace = TempWorkspace::new("tool");
    workspace.write("notes.txt", "alpha\nbeta\n");
    let log = Arc::new(MemoryLog::default());
    seed_user(&log, "read notes");
    let sink = RecordingSink::new();
    let mut mock = SseMock::start(tool_call_sse_script());
    let adapter = real_adapter(mock.base_url());
    // One streamed step (`max_steps = 1`): the step's assistant message holds
    // both the streamed text and the reassembled tool call, the read-only tool
    // executes, then the step limit ends the turn. This keeps exactly one
    // `message/assistant` and one stream end while exercising tool fragments.
    let engine = build_engine(&workspace, Arc::clone(&log), adapter, Arc::clone(&sink), 1);

    let outcome = engine.run_turn(SESSION).expect("turn settles at max steps");
    mock.finish();

    assert_eq!(outcome.termination, TurnTermination::MaxSteps);
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(outcome.text, "Checking notes now.");

    let calls = sink.calls();
    assert_eq!(sink.text(), "Checking notes now.");
    let tool_args: Vec<&SinkCall> = calls
        .iter()
        .filter(|call| matches!(call, SinkCall::ToolArgs { .. }))
        .collect();
    assert_eq!(
        tool_args.len(),
        3,
        "each tool-call fragment is forwarded once: {tool_args:?}"
    );
    let joined: String = tool_args
        .iter()
        .filter_map(|call| match call {
            SinkCall::ToolArgs { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(joined, "{\"path\":\"notes.txt\"}");
    assert!(matches!(
        tool_args[0],
        SinkCall::ToolArgs {
            turn_id,
            step: 1,
            index: 0,
            name: Some(name),
            delta,
        } if turn_id == &outcome.turn_id && name == "read_file" && delta.is_empty()
    ));
    for call in &calls {
        match call {
            SinkCall::Text { turn_id, step, .. } | SinkCall::ToolArgs { turn_id, step, .. } => {
                assert_eq!(turn_id, &outcome.turn_id);
                assert_eq!(*step, 1);
            }
            SinkCall::End { turn_id, reason } => {
                assert_eq!(turn_id, &outcome.turn_id);
                assert_eq!(reason, "completed");
            }
        }
    }
    assert_eq!(sink.ends(), vec!["completed".to_owned()]);
    assert_eq!(sink.session_ids(), vec![SESSION.to_owned(); calls.len()]);

    let assistant = single_event(&log, "message/assistant");
    assert_eq!(assistant.payload["text"], json!("Checking notes now."));
    assert_eq!(
        assistant.payload["tool_calls"],
        json!([{
            "call_id": "call-read-1",
            "name": "read_file",
            "args": { "path": "notes.txt" }
        }])
    );
    let tool_call = single_event(&log, "tool/call");
    assert_eq!(tool_call.payload["call_id"], json!("call-read-1"));
    assert_eq!(tool_call.payload["name"], json!("read_file"));
    let tool_message = single_event(&log, "message/tool");
    assert_eq!(tool_message.payload["status"], json!("ok"));
    assert!(tool_message.payload["body"]
        .as_str()
        .unwrap_or_default()
        .contains("alpha"));

    let usage_event = single_event(&log, "usage/recorded");
    assert_eq!(usage_event.payload["source"], json!("provider"));
    assert_eq!(usage_event.payload["usage"]["input_tokens"], json!(64));
    assert_eq!(
        usage_event.payload["usage"]["cached_input_tokens"],
        json!(8)
    );
    assert_eq!(usage_event.payload["usage"]["output_tokens"], json!(12));
    assert_eq!(usage_event.payload["usage"]["reasoning_tokens"], json!(2));
    assert_no_stream_deltas_in_log(&log);

    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].request_line,
        "POST /v1/chat/completions HTTP/1.1"
    );
    assert_eq!(requests[0].body["stream"], json!(true));
    assert_eq!(requests[0].body["model"], json!(MODEL));
    assert!(
        requests[0].body["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty()),
        "engine tool schemas should be sent with the streaming request"
    );
}

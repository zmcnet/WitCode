//! Draft P6-C tests. Helper sections are ready; adapter construction and
//! `ToolSchema` construction are marked TODO(A) and filled once types land.

use std::io::{self, Read};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::{json, Value};
use tiny_http::{Header, Response, Server, StatusCode};

use witcode_llm::adapter::{Config, OpenAiCompatibleAdapter};
use witcode_llm::retry::{RecordingSleeper, RetryPolicy, TokenSource};
use witcode_llm::types::{
    AdapterCapabilities, ChatMessage, ChatRequest, LlmError, PriceTable, StreamEvent, ToolCall,
    ToolSchema, Usage,
};

// ---------------------------------------------------------------------------
// Test serialization: one mock server + adapter at a time.
// ---------------------------------------------------------------------------

fn serial_guard() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Mock server
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RecordedRequest {
    url: String,
    authorization: Option<String>,
    body: Value,
}

type Handler = Arc<dyn Fn(&RecordedRequest, usize) -> Reply + Send + Sync>;

/// The only route the mock exposes (decision 0006 §1).
const CHAT_PATH: &str = "/v1/chat/completions";

struct MockServer {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start(handler: Handler) -> Self {
        let server = Server::http(("127.0.0.1", 0)).expect("bind mock server");
        let addr = server
            .server_addr()
            .to_ip()
            .expect("mock server must bind an ip address");
        let hits = Arc::new(AtomicUsize::new(0));
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let join = {
            let hits = Arc::clone(&hits);
            let recorded = Arc::clone(&recorded);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match server.recv_timeout(Duration::from_millis(10)) {
                        Ok(Some(mut request)) => {
                            let hit = hits.fetch_add(1, Ordering::SeqCst);
                            if request.url() != CHAT_PATH
                                || !matches!(request.method(), tiny_http::Method::Post)
                            {
                                let _ = request.respond(Response::empty(StatusCode(404)));
                                continue;
                            }
                            let record = read_request(&mut request);
                            let reply = handler(&record, hit);
                            recorded.lock().unwrap().push(record);
                            respond(request, reply);
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                }
            })
        };

        Self {
            addr,
            hits,
            recorded,
            stop,
            join: Some(join),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.recorded.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn read_request(request: &mut tiny_http::Request) -> RecordedRequest {
    let url = request.url().to_owned();
    let authorization = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Authorization"))
        .map(|header| header.value.as_str().to_owned());
    let mut raw = String::new();
    let _ = request.as_reader().read_to_string(&mut raw);
    let body = serde_json::from_str(&raw).unwrap_or(Value::Null);
    RecordedRequest {
        url,
        authorization,
        body,
    }
}

fn respond(request: tiny_http::Request, reply: Reply) {
    match reply {
        Reply::Json { status, body } => {
            let response = Response::from_string(body)
                .with_status_code(StatusCode(status))
                .with_header(
                    Header::from_bytes("Content-Type", "application/json")
                        .expect("valid content type header"),
                );
            let _ = request.respond(response);
        }
        Reply::Sse(script) => {
            let response = Response::new(
                StatusCode(200),
                vec![
                    Header::from_bytes("Content-Type", "text/event-stream")
                        .expect("valid content type header"),
                    Header::from_bytes("Cache-Control", "no-cache").expect("valid cache header"),
                ],
                ScriptedReader::new(script),
                None,
                None,
            );
            let _ = request.respond(response);
        }
    }
}

enum Reply {
    Json { status: u16, body: String },
    Sse(SseScript),
}

struct SseScript {
    frames: Vec<Vec<u8>>,
}

impl SseScript {
    fn normal(frames: Vec<Vec<u8>>) -> Self {
        Self { frames }
    }
}

struct ScriptedReader {
    frames: std::collections::VecDeque<Vec<u8>>,
    current: Vec<u8>,
    pos: usize,
    done: bool,
}

impl ScriptedReader {
    fn new(script: SseScript) -> Self {
        Self {
            frames: script.frames.into_iter().collect(),
            current: Vec::new(),
            pos: 0,
            done: false,
        }
    }
}

impl Read for ScriptedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.done {
            return Ok(0);
        }
        loop {
            if self.pos < self.current.len() {
                let n = buf.len().min(self.current.len() - self.pos);
                buf[..n].copy_from_slice(&self.current[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if let Some(frame) = self.frames.pop_front() {
                self.current = frame;
                self.pos = 0;
                continue;
            }
            self.done = true;
            return Ok(0);
        }
    }
}

fn sse_frame(value: Value) -> Vec<u8> {
    format!("data: {value}\n\n").into_bytes()
}

fn sse_done() -> Vec<u8> {
    b"data: [DONE]\n\n".to_vec()
}

fn chunk(delta: Value, finish_reason: Option<&str>) -> Value {
    json!({
        "id": "chatcmpl-mock",
        "object": "chat.completion.chunk",
        "created": 1_700_000_000u64,
        "model": "mock-model",
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    })
}

fn usage_chunk() -> Value {
    json!({
        "id": "chatcmpl-mock",
        "object": "chat.completion.chunk",
        "created": 1_700_000_000u64,
        "model": "mock-model",
        "choices": [],
        "usage": {
            "prompt_tokens": 12,
            "completion_tokens": 7,
            "total_tokens": 19,
            "prompt_tokens_details": { "cached_tokens": 2 },
            "completion_tokens_details": { "reasoning_tokens": 1 }
        }
    })
}

fn normal_sse_script() -> SseScript {
    SseScript::normal(vec![
        sse_frame(chunk(json!({ "role": "assistant" }), None)),
        sse_frame(chunk(json!({ "content": "Hel" }), None)),
        sse_frame(chunk(json!({ "content": "lo" }), None)),
        sse_frame(chunk(
            json!({
                "tool_calls": [{
                    "index": 0,
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": "" }
                }]
            }),
            None,
        )),
        sse_frame(chunk(
            json!({
                "tool_calls": [{
                    "index": 1,
                    "id": "call_2",
                    "type": "function",
                    "function": { "name": "write_file", "arguments": "" }
                }]
            }),
            None,
        )),
        sse_frame(chunk(
            json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "{\"path\":" } }] }),
            None,
        )),
        sse_frame(chunk(
            json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "\"a.txt\"}" } }] }),
            None,
        )),
        sse_frame(chunk(
            json!({ "tool_calls": [{ "index": 1, "function": { "arguments": "{\"path\":" } }] }),
            None,
        )),
        sse_frame(chunk(
            json!({ "tool_calls": [{ "index": 1, "function": { "arguments": "\"b.txt\"}" } }] }),
            None,
        )),
        sse_frame(chunk(json!({}), Some("tool_calls"))),
        sse_frame(usage_chunk()),
        sse_done(),
    ])
}

fn complete_json() -> Value {
    json!({
        "id": "chatcmpl-mock",
        "object": "chat.completion",
        "created": 1_700_000_000u64,
        "model": "mock-model",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "Hello from complete",
                "tool_calls": [{
                    "id": "call_c1",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": "{\"path\":\"c.txt\"}" }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {
            "prompt_tokens": 9,
            "completion_tokens": 4,
            "total_tokens": 13,
            "prompt_tokens_details": { "cached_tokens": 1 },
            "completion_tokens_details": { "reasoning_tokens": 0 }
        }
    })
}

fn json_reply(status: u16, value: Value) -> Reply {
    Reply::Json {
        status,
        body: value.to_string(),
    }
}

fn error_reply(status: u16, message: &str, code: &str) -> Reply {
    json_reply(
        status,
        json!({
            "error": {
                "message": message,
                "type": if status == 401 { "authentication_error" } else { "rate_limit_error" },
                "code": code,
            }
        }),
    )
}

// ---------------------------------------------------------------------------
// Adapter fixtures
// ---------------------------------------------------------------------------

fn price_table() -> PriceTable {
    PriceTable {
        version: "v1".into(),
        input_per_mtok: 3.0,
        cached_input_per_mtok: 0.3,
        cache_write_per_mtok: 3.75,
        output_per_mtok: 15.0,
        currency: "USD".into(),
    }
}

fn caps() -> AdapterCapabilities {
    AdapterCapabilities {
        streaming: true,
        tool_calls: true,
        vision: false,
        context_window: 128_000,
        max_input_tokens: 128_000,
        max_output_tokens: 8_192,
        usage_semantics: "openai.chat.v1".into(),
        cost_table: price_table(),
    }
}

fn chat_request(stream: bool, tools: Vec<ToolSchema>) -> ChatRequest {
    ChatRequest {
        model: "mock-model".into(),
        messages: vec![
            ChatMessage::system("You are a test."),
            ChatMessage::user("hello"),
        ],
        tools,
        temperature: Some(0.0),
        max_tokens: Some(256),
        stream,
    }
}

fn tool_schema() -> ToolSchema {
    ToolSchema::new(
        "read_file",
        "Read a file",
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        }),
    )
}

struct RecordingTokens {
    current: Mutex<String>,
    refreshes: AtomicUsize,
}

impl RecordingTokens {
    fn new(initial: &str) -> Self {
        Self {
            current: Mutex::new(initial.to_owned()),
            refreshes: AtomicUsize::new(0),
        }
    }

    fn refreshes(&self) -> usize {
        self.refreshes.load(Ordering::SeqCst)
    }
}

impl TokenSource for RecordingTokens {
    fn token(&self) -> Result<String, LlmError> {
        Ok(self.current.lock().unwrap().clone())
    }

    fn refresh(&self) -> Result<String, LlmError> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        let mut current = self.current.lock().unwrap();
        *current = "refreshed-token".to_owned();
        Ok(current.clone())
    }
}

fn mock_adapter(
    server: &MockServer,
    tokens: Arc<RecordingTokens>,
    sleeper: Arc<RecordingSleeper>,
    policy: RetryPolicy,
) -> OpenAiCompatibleAdapter {
    // TODO(A): adapt to the actual `Config` / constructor signature.
    let config = Config {
        id: "mock".into(),
        base_url: server.base_url(),
        model: "mock-model".into(),
        capabilities: caps(),
        retry_policy: policy,
        timeout: Duration::from_secs(5),
        stream_idle_timeout: Duration::from_secs(5),
    };
    OpenAiCompatibleAdapter::new(config, tokens, sleeper).expect("build mock adapter")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn streams_text_tool_calls_usage_and_done() {
    let _guard = serial_guard();
    let server = MockServer::start(Arc::new(|_request, _hit| Reply::Sse(normal_sse_script())));
    let tokens = Arc::new(RecordingTokens::new("test-token"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = mock_adapter(
        &server,
        Arc::clone(&tokens),
        Arc::clone(&sleeper),
        RetryPolicy::default(),
    );

    let events = adapter
        .stream(chat_request(true, vec![tool_schema()]))
        .expect("stream opens")
        .collect::<Result<Vec<_>, _>>()
        .expect("stream completes");

    let text: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello");

    let mut calls: Vec<ToolCall> = Vec::new();
    for event in &events {
        if let StreamEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments_delta,
        } = event
        {
            let idx = *index as usize;
            while calls.len() <= idx {
                calls.push(ToolCall {
                    id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                });
            }
            let call = &mut calls[idx];
            if let Some(id) = id {
                call.id = id.clone();
            }
            if let Some(name) = name {
                call.name = name.clone();
            }
            call.arguments.push_str(arguments_delta.as_str());
        }
    }
    assert_eq!(
        calls,
        vec![
            ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: "{\"path\":\"a.txt\"}".into(),
            },
            ToolCall {
                id: "call_2".into(),
                name: "write_file".into(),
                arguments: "{\"path\":\"b.txt\"}".into(),
            },
        ]
    );

    let usage_events: Vec<&Usage> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Usage(usage) => Some(usage),
            _ => None,
        })
        .collect();
    assert_eq!(usage_events.len(), 1, "exactly one usage chunk");
    let usage = usage_events[0];
    assert_eq!(usage.input_tokens, 12);
    assert_eq!(usage.cached_input_tokens, 2);
    assert_eq!(usage.cache_write_input_tokens, 0);
    assert_eq!(usage.output_tokens, 7);
    assert_eq!(usage.reasoning_tokens, 1);
    assert_eq!(usage.semantics, "openai.chat.v1");

    let done: Vec<&StreamEvent> = events
        .iter()
        .filter(|event| matches!(event, StreamEvent::Done { .. }))
        .collect();
    assert_eq!(done.len(), 1, "exactly one done event");
    match done[0] {
        StreamEvent::Done { finish_reason } => {
            assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
        }
        other => panic!("unexpected done event: {other:?}"),
    }
    assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));
    assert!(
        events
            .iter()
            .position(|event| matches!(event, StreamEvent::Usage(_)))
            .expect("usage present")
            < events
                .iter()
                .position(|event| matches!(event, StreamEvent::Done { .. }))
                .expect("done present"),
        "usage must arrive before done"
    );

    assert_eq!(server.hits(), 1);
    assert!(sleeper.recorded().is_empty());
    let recorded = server.requests();
    assert_eq!(recorded[0].url, CHAT_PATH);
    assert_eq!(
        recorded[0].authorization.as_deref(),
        Some("Bearer test-token")
    );
}

#[test]
fn refreshes_token_once_after_401() {
    let _guard = serial_guard();
    let server = MockServer::start(Arc::new(|_request, hit| {
        if hit == 0 {
            error_reply(401, "invalid api key", "invalid_api_key")
        } else {
            json_reply(200, complete_json())
        }
    }));
    let tokens = Arc::new(RecordingTokens::new("initial-token"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = mock_adapter(
        &server,
        Arc::clone(&tokens),
        Arc::clone(&sleeper),
        RetryPolicy::default(),
    );

    let response = adapter
        .complete(chat_request(false, Vec::new()))
        .expect("refresh then succeed");

    assert_eq!(response.text, "Hello from complete");
    assert_eq!(tokens.refreshes(), 1, "401 refreshes exactly once");
    assert_eq!(server.hits(), 2, "one 401 plus one retry");
    assert!(sleeper.recorded().is_empty(), "401 retry does not back off");

    let recorded = server.requests();
    assert_eq!(
        recorded[0].authorization.as_deref(),
        Some("Bearer initial-token")
    );
    assert_eq!(
        recorded[1].authorization.as_deref(),
        Some("Bearer refreshed-token")
    );
}

#[test]
fn retries_429_with_backoff_then_succeeds() {
    let _guard = serial_guard();
    let server = MockServer::start(Arc::new(|_request, hit| {
        if hit < 2 {
            error_reply(429, "rate limited", "rate_limit_exceeded")
        } else {
            json_reply(200, complete_json())
        }
    }));
    let tokens = Arc::new(RecordingTokens::new("test-token"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = mock_adapter(
        &server,
        Arc::clone(&tokens),
        Arc::clone(&sleeper),
        RetryPolicy::default(),
    );

    let response = adapter
        .complete(chat_request(false, Vec::new()))
        .expect("third attempt succeeds");

    assert_eq!(response.text, "Hello from complete");
    assert_eq!(server.hits(), 3, "two 429s plus success");
    assert_eq!(sleeper.recorded(), vec![500, 1_138]);
}

#[test]
fn mid_stream_close_is_not_retried() {
    let _guard = serial_guard();
    // tiny_http keeps the accepted socket alive for keep-alive even when the
    // handler aborts the response body, so a transport-level RST is not
    // reachable from a handler. The closest reproducible shape is a response
    // body that ends right after the text delta, before `[DONE]` or any
    // finish_reason: the SSE stream is closed mid-conversation, which the
    // adapter must report as a non-retryable transport error (0006 §5/§6).
    let server = MockServer::start(Arc::new(|_request, _hit| {
        Reply::Sse(SseScript::normal(vec![
            sse_frame(chunk(json!({ "role": "assistant" }), None)),
            sse_frame(chunk(json!({ "content": "Hel" }), None)),
        ]))
    }));
    let tokens = Arc::new(RecordingTokens::new("test-token"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = mock_adapter(
        &server,
        Arc::clone(&tokens),
        Arc::clone(&sleeper),
        RetryPolicy::default(),
    );

    let items: Vec<Result<StreamEvent, LlmError>> = adapter
        .stream(chat_request(true, Vec::new()))
        .expect("stream opens")
        .collect();

    let delta_pos = items
        .iter()
        .position(|item| {
            matches!(
                item,
                Ok(StreamEvent::TextDelta { text }) if text.as_str() == "Hel"
            )
        })
        .expect("stream must surface the flushed text delta");
    let (error_pos, retryable) = items
        .iter()
        .enumerate()
        .find_map(|(index, item)| match item {
            Err(error) => Some((index, error.retryable)),
            Ok(StreamEvent::Error { retryable, .. }) => Some((index, *retryable)),
            Ok(_) => None,
        })
        .expect("closed stream must end with an error");
    assert!(delta_pos < error_pos, "error must follow the text delta");
    assert!(!retryable, "mid-stream failure is not retryable");
    assert_eq!(server.hits(), 1, "no retry after content was emitted");
    assert!(sleeper.recorded().is_empty());
}

#[test]
fn complete_returns_json_message_and_usage() {
    let _guard = serial_guard();
    let server = MockServer::start(Arc::new(|_request, _hit| json_reply(200, complete_json())));
    let tokens = Arc::new(RecordingTokens::new("test-token"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = mock_adapter(
        &server,
        Arc::clone(&tokens),
        Arc::clone(&sleeper),
        RetryPolicy::default(),
    );

    let response = adapter
        .complete(chat_request(false, Vec::new()))
        .expect("complete succeeds");

    assert_eq!(response.text, "Hello from complete");
    assert_eq!(response.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(
        response.tool_calls,
        vec![ToolCall {
            id: "call_c1".into(),
            name: "read_file".into(),
            arguments: "{\"path\":\"c.txt\"}".into(),
        }]
    );
    let usage = response.usage.expect("usage present");
    assert_eq!(usage.input_tokens, 9);
    assert_eq!(usage.cached_input_tokens, 1);
    assert_eq!(usage.output_tokens, 4);
    assert_eq!(usage.reasoning_tokens, 0);
    assert_eq!(usage.semantics, "openai.chat.v1");
}

#[test]
fn request_bodies_use_openai_shape() {
    let _guard = serial_guard();
    let server = MockServer::start(Arc::new(|request, _hit| {
        if request.body["stream"] == json!(true) {
            Reply::Sse(normal_sse_script())
        } else {
            json_reply(200, complete_json())
        }
    }));
    let tokens = Arc::new(RecordingTokens::new("test-token"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = mock_adapter(
        &server,
        Arc::clone(&tokens),
        Arc::clone(&sleeper),
        RetryPolicy::default(),
    );

    adapter
        .complete(chat_request(false, vec![tool_schema()]))
        .expect("complete succeeds");
    adapter
        .stream(chat_request(true, vec![tool_schema()]))
        .expect("stream opens")
        .collect::<Result<Vec<_>, _>>()
        .expect("stream completes");

    let recorded = server.requests();
    assert_eq!(recorded.len(), 2);

    for (index, request) in recorded.iter().enumerate() {
        assert_eq!(request.url, CHAT_PATH, "request {index}");
        assert_eq!(
            request.authorization.as_deref(),
            Some("Bearer test-token"),
            "request {index}"
        );
        let body = &request.body;
        assert_eq!(body["model"], "mock-model", "request {index}");
        assert_eq!(
            body["messages"].as_array().map(Vec::len),
            Some(2),
            "request {index}"
        );
        assert_eq!(body["messages"][0]["role"], "system", "request {index}");
        assert_eq!(
            body["messages"][0]["content"], "You are a test.",
            "request {index}"
        );
        assert_eq!(body["messages"][1]["role"], "user", "request {index}");
        assert_eq!(body["messages"][1]["content"], "hello", "request {index}");
        assert_eq!(body["tools"][0]["type"], "function", "request {index}");
        assert_eq!(
            body["tools"][0]["function"]["name"], "read_file",
            "request {index}"
        );
        assert_eq!(
            body["tools"][0]["function"]["description"], "Read a file",
            "request {index}"
        );
        assert_eq!(
            body["tools"][0]["function"]["parameters"]["type"], "object",
            "request {index}"
        );
        assert_eq!(
            body["tools"][0]["function"]["parameters"]["required"][0], "path",
            "request {index}"
        );
        assert_eq!(body["temperature"], json!(0.0), "request {index}");
        assert_eq!(body["max_tokens"], json!(256), "request {index}");
    }
    assert_eq!(recorded[0].body["stream"], json!(false));
    assert_eq!(recorded[1].body["stream"], json!(true));
}

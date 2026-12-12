//! H1-D Anthropic adapter integration tests (decision 0014 §4, §7).
//!
//! Drives `AnthropicAdapter` against a local `tiny_http` mock that only serves
//! `POST /v1/messages`. No network access and no real credentials are used.
//!
//! Covered:
//! - `complete()` text + `tool_use` + usage mapping;
//! - SSE aggregation (`message_start` / `content_block_*` / `message_delta` /
//!   `message_stop`);
//! - request wire shape (top-level `system`, tool results merged into one user
//!   message, `input_schema`, required `max_tokens`);
//! - 401 is not retried; 429/5xx are retried through `RetryRunner`;
//! - error text never echoes the API key.

use std::io::{self, Read};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};
use tiny_http::{Header, Response, Server, StatusCode};

use witcode_llm::adapter::{Config, ModelAdapter};
use witcode_llm::anthropic::AnthropicAdapter;
use witcode_llm::retry::{RecordingSleeper, RetryPolicy, TokenSource};
use witcode_llm::types::{
    AdapterCapabilities, ChatMessage, ChatRequest, LlmError, LlmErrorKind, PriceTable, StreamEvent,
    ToolCall, ToolSchema, Usage,
};

// ---------------------------------------------------------------------------
// Mock `POST /v1/messages` server
// ---------------------------------------------------------------------------

const MESSAGES_PATH: &str = "/v1/messages";

#[derive(Clone, Debug)]
struct RecordedRequest {
    url: String,
    x_api_key: Option<String>,
    anthropic_version: Option<String>,
    authorization: Option<String>,
    body: Value,
}

type Handler = Arc<dyn Fn(&RecordedRequest, usize) -> Reply + Send + Sync>;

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
                            if request.url() != MESSAGES_PATH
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

fn header_value(request: &tiny_http::Request, name: &'static str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .map(|header| header.value.as_str().to_owned())
}

fn read_request(request: &mut tiny_http::Request) -> RecordedRequest {
    let url = request.url().to_owned();
    let x_api_key = header_value(request, "x-api-key");
    let anthropic_version = header_value(request, "anthropic-version");
    let authorization = header_value(request, "Authorization");
    let mut raw = String::new();
    let _ = request.as_reader().read_to_string(&mut raw);
    let body = serde_json::from_str(&raw).unwrap_or(Value::Null);
    RecordedRequest {
        url,
        x_api_key,
        anthropic_version,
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

/// One Anthropic SSE frame: an `event:` line plus one `data:` JSON line.
fn sse_event(name: &str, value: Value) -> Vec<u8> {
    format!("event: {name}\ndata: {value}\n\n").into_bytes()
}

fn json_reply(status: u16, value: Value) -> Reply {
    Reply::Json {
        status,
        body: value.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Adapter fixtures
// ---------------------------------------------------------------------------

fn price_table() -> PriceTable {
    PriceTable {
        version: "anthropic-h1".into(),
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
        context_window: 200_000,
        max_input_tokens: 180_000,
        max_output_tokens: 8_192,
        usage_semantics: "anthropic.messages.v1".into(),
        cost_table: price_table(),
    }
}

struct StaticTokens {
    token: String,
    refreshes: AtomicUsize,
}

impl StaticTokens {
    fn new(token: &str) -> Self {
        Self {
            token: token.to_owned(),
            refreshes: AtomicUsize::new(0),
        }
    }

    fn refreshes(&self) -> usize {
        self.refreshes.load(Ordering::SeqCst)
    }
}

impl TokenSource for StaticTokens {
    fn token(&self) -> Result<String, LlmError> {
        Ok(self.token.clone())
    }

    fn refresh(&self) -> Result<String, LlmError> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        Ok(self.token.clone())
    }
}

fn adapter(
    server: &MockServer,
    tokens: Arc<StaticTokens>,
    sleeper: Arc<RecordingSleeper>,
) -> AnthropicAdapter {
    let config = Config {
        id: "anthropic-mock".into(),
        base_url: server.base_url(),
        model: "claude-mock".into(),
        capabilities: caps(),
        retry_policy: RetryPolicy::default(),
        timeout: Duration::from_secs(5),
        stream_idle_timeout: Duration::from_secs(5),
    };
    AnthropicAdapter::new(config, tokens, sleeper).expect("build anthropic adapter")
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

fn complete_request() -> ChatRequest {
    ChatRequest::new(
        "claude-test",
        vec![
            ChatMessage::system("You are terse."),
            ChatMessage::user("hello"),
        ],
    )
    .with_tools(vec![tool_schema()])
    .with_max_tokens(256)
}

/// `complete()` response with two text blocks and one `tool_use` block.
fn complete_message() -> Value {
    json!({
        "id": "msg_mock_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-mock",
        "content": [
            { "type": "text", "text": "Hello " },
            { "type": "text", "text": "world" },
            {
                "type": "tool_use",
                "id": "toolu_1",
                "name": "read_file",
                "input": { "path": "a.txt" }
            }
        ],
        "stop_reason": "tool_use",
        "stop_sequence": null,
        "usage": {
            "input_tokens": 10,
            "output_tokens": 5,
            "cache_creation_input_tokens": 2,
            "cache_read_input_tokens": 3
        }
    })
}

/// A normal SSE conversation that emits text, then a streamed tool call.
fn normal_sse_script() -> SseScript {
    SseScript {
        frames: vec![
            sse_event(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": "msg_mock_2",
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-mock",
                        "content": [],
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": {
                            "input_tokens": 25,
                            "output_tokens": 1,
                            "cache_creation_input_tokens": 5,
                            "cache_read_input_tokens": 10
                        }
                    }
                }),
            ),
            sse_event(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": { "type": "text", "text": "" }
                }),
            ),
            sse_event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "text_delta", "text": "Hel" }
                }),
            ),
            sse_event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "text_delta", "text": "lo" }
                }),
            ),
            sse_event(
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": 0 }),
            ),
            sse_event(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 1,
                    "content_block": {
                        "type": "tool_use",
                        "id": "toolu_stream",
                        "name": "read_file",
                        "input": {}
                    }
                }),
            ),
            sse_event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 1,
                    "delta": { "type": "input_json_delta", "partial_json": "{\"path\":" }
                }),
            ),
            sse_event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 1,
                    "delta": { "type": "input_json_delta", "partial_json": "\"a.txt\"}" }
                }),
            ),
            sse_event(
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": 1 }),
            ),
            sse_event("ping", json!({ "type": "ping" })),
            sse_event(
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": { "stop_reason": "tool_use", "stop_sequence": null },
                    "usage": { "output_tokens": 15 }
                }),
            ),
            sse_event("message_stop", json!({ "type": "message_stop" })),
        ],
    }
}

fn error_reply(status: u16, error_type: &str, message: &str) -> Reply {
    json_reply(
        status,
        json!({
            "type": "error",
            "error": { "type": error_type, "message": message }
        }),
    )
}

fn assert_key_not_leaked(error: &LlmError, token: &str) {
    assert!(
        !error.message.contains(token),
        "error message leaked the API key: {}",
        error.message
    );
    let debug = format!("{error:?}");
    assert!(
        !debug.contains(token),
        "error Debug leaked the API key: {debug}"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn complete_maps_text_tool_use_and_usage() {
    let server = MockServer::start(Arc::new(|_request, _hit| {
        json_reply(200, complete_message())
    }));
    let tokens = Arc::new(StaticTokens::new("sk-ant-h1-test"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    assert_eq!(adapter.id(), "anthropic-mock");

    let response = adapter
        .complete(complete_request())
        .expect("complete succeeds");

    assert_eq!(response.text, "Hello world");
    assert_eq!(response.finish_reason.as_deref(), Some("tool_use"));
    assert_eq!(response.tool_calls.len(), 1);
    let call = &response.tool_calls[0];
    assert_eq!(call.id, "toolu_1");
    assert_eq!(call.name, "read_file");
    let args: Value = serde_json::from_str(&call.arguments).expect("tool arguments are JSON");
    assert_eq!(args, json!({ "path": "a.txt" }));

    let usage = response.usage.expect("usage present");
    assert_eq!(usage.input_tokens, 10);
    assert_eq!(usage.output_tokens, 5);
    assert_eq!(usage.cache_write_input_tokens, 2);
    assert_eq!(usage.cached_input_tokens, 3);
    assert_eq!(usage.semantics, "anthropic.messages.v1");

    assert_eq!(server.hits(), 1);
    assert!(sleeper.recorded().is_empty());

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    let request = &recorded[0];
    assert_eq!(request.url, MESSAGES_PATH);
    assert_eq!(request.x_api_key.as_deref(), Some("sk-ant-h1-test"));
    assert_eq!(request.anthropic_version.as_deref(), Some("2023-06-01"));
    assert!(
        request.authorization.is_none(),
        "Anthropic adapter must not send an Authorization header"
    );
    assert_eq!(request.body["model"], json!("claude-test"));
    assert_eq!(request.body["max_tokens"], json!(256));
    assert_eq!(
        request.body["system"],
        json!("You are terse."),
        "system messages must be lifted to the top-level `system` string"
    );
    assert_eq!(request.body["messages"].as_array().map(Vec::len), Some(1));
    assert_eq!(request.body["messages"][0]["role"], json!("user"));
    assert_eq!(
        request.body["messages"][0]["content"][0],
        json!({ "type": "text", "text": "hello" })
    );
    assert_eq!(request.body["tools"][0]["name"], json!("read_file"));
    assert_eq!(
        request.body["tools"][0]["input_schema"]["required"][0],
        json!("path")
    );
    assert!(
        request.body["tools"][0].get("function").is_none(),
        "Anthropic tools use a flat `input_schema`, not OpenAI `function`"
    );
}

#[test]
fn stream_aggregates_text_tool_call_usage_and_done() {
    let server = MockServer::start(Arc::new(|_request, _hit| Reply::Sse(normal_sse_script())));
    let tokens = Arc::new(StaticTokens::new("sk-ant-h1-test"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    let events = adapter
        .stream(complete_request())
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
                calls.push(ToolCall::default());
            }
            let call = &mut calls[idx];
            if let Some(id) = id {
                call.id = id.clone();
            }
            if let Some(name) = name {
                call.name = name.clone();
            }
            call.arguments.push_str(arguments_delta);
        }
    }
    assert_eq!(calls.len(), 1, "exactly one tool call block");
    assert_eq!(calls[0].id, "toolu_stream");
    assert_eq!(calls[0].name, "read_file");
    let args: Value =
        serde_json::from_str(&calls[0].arguments).expect("streamed tool arguments are JSON");
    assert_eq!(args, json!({ "path": "a.txt" }));

    let usages: Vec<&Usage> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Usage(usage) => Some(usage),
            _ => None,
        })
        .collect();
    let usage = usages.last().expect("at least one usage event");
    assert_eq!(usage.input_tokens, 25);
    assert_eq!(usage.cached_input_tokens, 10);
    assert_eq!(usage.cache_write_input_tokens, 5);
    assert_eq!(usage.output_tokens, 15);
    assert_eq!(usage.semantics, "anthropic.messages.v1");

    let done: Vec<&StreamEvent> = events
        .iter()
        .filter(|event| matches!(event, StreamEvent::Done { .. }))
        .collect();
    assert_eq!(done.len(), 1, "exactly one done event");
    match done[0] {
        StreamEvent::Done { finish_reason } => {
            assert_eq!(finish_reason.as_deref(), Some("tool_use"));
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
}

#[test]
fn consecutive_tool_results_are_merged_into_one_user_message() {
    let server = MockServer::start(Arc::new(|_request, _hit| {
        json_reply(200, complete_message())
    }));
    let tokens = Arc::new(StaticTokens::new("sk-ant-h1-test"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    let mut assistant = ChatMessage::assistant("let me look");
    assistant.tool_calls = vec![
        ToolCall::new("call_1", "read_file", "{\"path\":\"a.txt\"}"),
        ToolCall::new("call_2", "glob", "{\"pattern\":\"*.rs\"}"),
    ];
    let request = ChatRequest::new(
        "claude-test",
        vec![
            ChatMessage::system("sys one"),
            ChatMessage::system("sys two"),
            ChatMessage::user("hi"),
            assistant,
            ChatMessage::tool("call_1", "file a"),
            ChatMessage::tool("call_2", "two files"),
            ChatMessage::user("next"),
        ],
    );

    adapter.complete(request).expect("complete succeeds");

    let recorded = server.requests();
    let body = &recorded[0].body;

    let system = body["system"]
        .as_str()
        .expect("system must be a top-level string");
    let first = system
        .find("sys one")
        .expect("system contains first message");
    let second = system
        .find("sys two")
        .expect("system contains second message");
    assert!(first < second, "system order must be preserved: {system}");

    let messages = body["messages"]
        .as_array()
        .expect("messages must be an array");
    assert_eq!(
        messages.len(),
        4,
        "tools merged; systems lifted: {messages:?}"
    );
    for message in messages {
        assert_ne!(
            message["role"], "system",
            "system messages must not appear in `messages`"
        );
        assert_ne!(
            message["role"], "tool",
            "tool results must be encoded as user tool_result blocks"
        );
    }

    assert_eq!(messages[0]["role"], json!("user"));
    assert_eq!(
        messages[0]["content"],
        json!([{ "type": "text", "text": "hi" }])
    );

    assert_eq!(messages[1]["role"], json!("assistant"));
    let assistant_blocks = messages[1]["content"]
        .as_array()
        .expect("assistant content must be block array");
    assert_eq!(assistant_blocks.len(), 3, "text + two tool_use blocks");
    assert_eq!(
        assistant_blocks[0],
        json!({ "type": "text", "text": "let me look" })
    );
    assert_eq!(assistant_blocks[1]["type"], json!("tool_use"));
    assert_eq!(assistant_blocks[1]["id"], json!("call_1"));
    assert_eq!(assistant_blocks[1]["name"], json!("read_file"));
    assert_eq!(assistant_blocks[1]["input"], json!({ "path": "a.txt" }));
    assert_eq!(assistant_blocks[2]["id"], json!("call_2"));
    assert_eq!(assistant_blocks[2]["name"], json!("glob"));

    assert_eq!(messages[2]["role"], json!("user"));
    let results = messages[2]["content"]
        .as_array()
        .expect("tool results must be a block array");
    assert_eq!(results.len(), 2, "both results live in one user message");
    assert_eq!(
        results[0],
        json!({ "type": "tool_result", "tool_use_id": "call_1", "content": "file a" })
    );
    assert_eq!(
        results[1],
        json!({ "type": "tool_result", "tool_use_id": "call_2", "content": "two files" })
    );

    assert_eq!(messages[3]["role"], json!("user"));
    assert_eq!(
        messages[3]["content"],
        json!([{ "type": "text", "text": "next" }])
    );
}

#[test]
fn unauthorized_is_not_retried_and_redacts_the_key() {
    const TOKEN: &str = "sk-ant-super-secret-token";
    let server = MockServer::start(Arc::new(|_request, _hit| {
        error_reply(
            401,
            "authentication_error",
            &format!("invalid x-api-key {TOKEN}"),
        )
    }));
    let tokens = Arc::new(StaticTokens::new(TOKEN));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    let error = adapter
        .complete(complete_request())
        .expect_err("401 must fail");

    assert_eq!(error.kind, LlmErrorKind::Authentication);
    assert_eq!(error.status, Some(401));
    assert!(!error.retryable, "401 must not be retryable");
    assert_eq!(server.hits(), 1, "401 must not be retried");
    assert!(sleeper.recorded().is_empty(), "401 must not back off/retry");
    assert_eq!(
        tokens.refreshes(),
        0,
        "Anthropic 401 must not attempt a token refresh"
    );
    assert_key_not_leaked(&error, TOKEN);
}

#[test]
fn rate_limit_is_retried_once_then_succeeds() {
    let server = MockServer::start(Arc::new(|_request, hit| {
        if hit == 0 {
            error_reply(429, "rate_limit_error", "slow down")
        } else {
            json_reply(200, complete_message())
        }
    }));
    let tokens = Arc::new(StaticTokens::new("sk-ant-h1-test"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    let response = adapter
        .complete(complete_request())
        .expect("retry succeeds");

    assert_eq!(response.text, "Hello world");
    assert_eq!(server.hits(), 2, "one 429 plus one retry");
    assert_eq!(sleeper.recorded(), vec![500], "one backoff before retry");
}

#[test]
fn server_error_is_retried_then_succeeds() {
    let server = MockServer::start(Arc::new(|_request, hit| {
        if hit == 0 {
            error_reply(500, "api_error", "internal error")
        } else {
            json_reply(200, complete_message())
        }
    }));
    let tokens = Arc::new(StaticTokens::new("sk-ant-h1-test"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    let response = adapter
        .complete(complete_request())
        .expect("retry succeeds");

    assert_eq!(response.text, "Hello world");
    assert_eq!(server.hits(), 2, "one 500 plus one retry");
    assert_eq!(sleeper.recorded(), vec![500]);
}

#[test]
fn bad_request_is_not_retried() {
    let server = MockServer::start(Arc::new(|_request, _hit| {
        error_reply(400, "invalid_request_error", "max_tokens: required")
    }));
    let tokens = Arc::new(StaticTokens::new("sk-ant-h1-test"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    let error = adapter
        .complete(complete_request())
        .expect_err("400 must fail");

    assert_eq!(error.status, Some(400));
    assert!(!error.retryable, "client errors are not retryable");
    assert_ne!(error.kind, LlmErrorKind::Authentication);
    assert_eq!(server.hits(), 1);
    assert!(sleeper.recorded().is_empty());
}

#[test]
fn overloaded_error_is_retryable() {
    let server = MockServer::start(Arc::new(|_request, hit| {
        if hit == 0 {
            // Anthropic reports overload as 529; it must be treated as a
            // retryable 5xx even though it is outside the usual 500..=599 set
            // if a provider returns it with 200.
            error_reply(529, "overloaded_error", "overloaded")
        } else {
            json_reply(200, complete_message())
        }
    }));
    let tokens = Arc::new(StaticTokens::new("sk-ant-h1-test"));
    let sleeper = Arc::new(RecordingSleeper::new());
    let adapter = adapter(&server, Arc::clone(&tokens), Arc::clone(&sleeper));

    let response = adapter
        .complete(complete_request())
        .expect("overloaded retry succeeds");

    assert_eq!(response.text, "Hello world");
    assert_eq!(server.hits(), 2);
    assert_eq!(sleeper.recorded(), vec![500]);
}

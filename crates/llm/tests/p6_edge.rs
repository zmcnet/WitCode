//! P6-D 边界测试：适配器能力校验、SSE 解析边界、重试策略、用量与成本、鉴权泄漏。
//!
//! 契约：`data/decisions/0006-p6-llm-adapter-contract.md` §4–§8。
//! 仅使用 `witcode-llm` 的公开 API；不访问真实网络。

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tiny_http::{Response, Server, StatusCode};

use witcode_llm::adapter::{
    AdapterRegistry, Config, ModelAdapter, MountError, OpenAiCompatibleAdapter,
};
use witcode_llm::retry::{
    backoff_ms, decide_retry, should_retry_request, should_retry_stream, RecordingSleeper,
    RetryDecision, RetryFailure, RetryPolicy, RetryRunner, StaticToken, SystemSleeper,
};
use witcode_llm::sse::{parse_chunk, parse_line, ChunkOutcome, SseLine, ToolCallAccumulator};
use witcode_llm::types::{
    AdapterCapabilities, ChatMessage, ChatRequest, ChatResponse, LlmError, LlmErrorKind,
    PriceTable, StreamEvent, ToolCall, Usage,
};
use witcode_llm::usage::{billable_input_tokens, compute_cost, round_cost, COST_DECIMALS};

// ---------------------------------------------------------------------------
// 测试用适配器
// ---------------------------------------------------------------------------

struct FakeAdapter {
    id: String,
    caps: AdapterCapabilities,
}

impl FakeAdapter {
    fn make_arc(id: &str, caps: AdapterCapabilities) -> Arc<dyn ModelAdapter> {
        Arc::new(Self {
            id: id.to_string(),
            caps,
        })
    }
}

impl ModelAdapter for FakeAdapter {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.caps
    }

    fn complete(&self, _req: ChatRequest) -> Result<ChatResponse, LlmError> {
        Err(LlmError::NotImplemented("fake".into()))
    }

    fn stream(
        &self,
        _req: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        Err(LlmError::NotImplemented("fake".into()))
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

// ---------------------------------------------------------------------------
// §4 注册表：能力缺失 fail-closed、重复 id、合法注册
// ---------------------------------------------------------------------------

#[test]
fn registry_rejects_zero_context_window() {
    let mut registry = AdapterRegistry::new();
    let mut c = caps();
    c.context_window = 0;
    let err = registry
        .register(FakeAdapter::make_arc("a", c))
        .expect_err("context_window=0 must fail mount");
    assert!(
        matches!(err, MountError::MissingCapabilities { .. }),
        "unexpected error: {err:?}"
    );
    assert!(format!("{err:?}").contains("context_window"));
}

#[test]
fn registry_rejects_zero_max_output_tokens() {
    let mut registry = AdapterRegistry::new();
    let mut c = caps();
    c.max_output_tokens = 0;
    let err = registry
        .register(FakeAdapter::make_arc("a", c))
        .expect_err("max_output_tokens=0 must fail mount");
    assert!(
        matches!(err, MountError::MissingCapabilities { .. }),
        "unexpected error: {err:?}"
    );
    assert!(format!("{err:?}").contains("max_output_tokens"));
}

#[test]
fn registry_rejects_empty_usage_semantics() {
    let mut registry = AdapterRegistry::new();
    let mut c = caps();
    c.usage_semantics = String::new();
    let err = registry
        .register(FakeAdapter::make_arc("a", c))
        .expect_err("empty usage_semantics must fail mount");
    assert!(
        matches!(err, MountError::MissingCapabilities { .. }),
        "unexpected error: {err:?}"
    );
    assert!(format!("{err:?}").contains("usage_semantics"));
}

#[test]
fn registry_rejects_empty_cost_table_version() {
    let mut registry = AdapterRegistry::new();
    let mut c = caps();
    c.cost_table.version = String::new();
    let err = registry
        .register(FakeAdapter::make_arc("a", c))
        .expect_err("empty cost table version must fail mount");
    assert!(
        matches!(err, MountError::MissingCapabilities { .. }),
        "unexpected error: {err:?}"
    );
    assert!(format!("{err:?}").contains("version"));
}

#[test]
fn registry_rejects_empty_adapter_id() {
    let mut registry = AdapterRegistry::new();
    let err = registry
        .register(FakeAdapter::make_arc("", caps()))
        .expect_err("empty adapter id must fail mount");
    assert!(
        matches!(err, MountError::MissingCapabilities { .. }),
        "unexpected error: {err:?}"
    );
}

#[test]
fn registry_rejects_duplicate_adapter_id() {
    let mut registry = AdapterRegistry::new();
    registry
        .register(FakeAdapter::make_arc("dup", caps()))
        .expect("first registration should succeed");
    let err = registry
        .register(FakeAdapter::make_arc("dup", caps()))
        .expect_err("duplicate id must fail");
    assert!(
        matches!(err, MountError::DuplicateAdapter { .. }),
        "unexpected error: {err:?}"
    );
}

#[test]
fn registry_accepts_valid_adapter_and_get_returns_it() {
    let mut registry = AdapterRegistry::new();
    registry
        .register(FakeAdapter::make_arc("ok", caps()))
        .expect("valid adapter should mount");
    let got = registry
        .get("ok")
        .expect("registered adapter must be visible");
    assert_eq!(got.id(), "ok");
    assert_eq!(got.capabilities().context_window, 128_000);
    assert!(registry.get("missing").is_none());
}

// ---------------------------------------------------------------------------
// §6 SSE 解析：空 data、注释、未知字段、[DONE] 前后垃圾、非法/截断 JSON、
// tool_calls 分片累积、usage 缺失
// ---------------------------------------------------------------------------

const SEMANTICS: &str = "openai.chat.v1";

/// 模拟适配器的 SSE 消费循环：未知行忽略，`[DONE]` 后不再解析任何内容。
fn consume_sse(lines: &[&str]) -> Vec<Result<ChunkOutcome, LlmError>> {
    let mut outcomes = Vec::new();
    for line in lines {
        match parse_line(line) {
            SseLine::Comment | SseLine::Empty | SseLine::Ignored => {}
            SseLine::Done => {
                outcomes.push(Ok(ChunkOutcome {
                    done: true,
                    ..ChunkOutcome::default()
                }));
                break;
            }
            SseLine::Data(payload) => match parse_chunk(&payload, SEMANTICS) {
                Ok(outcome) => {
                    let done = outcome.done;
                    outcomes.push(Ok(outcome));
                    if done {
                        break;
                    }
                }
                Err(error) => {
                    outcomes.push(Err(error));
                    break;
                }
            },
        }
    }
    outcomes
}

#[test]
fn sse_ignores_empty_data_comments_and_unknown_fields() {
    assert_eq!(parse_line(""), SseLine::Empty);
    assert_eq!(parse_line("data:"), SseLine::Empty);
    assert_eq!(parse_line("data:   "), SseLine::Empty);
    assert_eq!(parse_line(": keep-alive"), SseLine::Comment);
    assert_eq!(parse_line("event: message"), SseLine::Ignored);
    assert_eq!(parse_line("id: 42"), SseLine::Ignored);
    assert_eq!(parse_line("retry: 1000"), SseLine::Ignored);
    assert_eq!(parse_line("no-colon-garbage"), SseLine::Ignored);

    for payload in ["", "   ", "{}", r#"{"choices":[],"vendor_ext":{"x":1}}"#] {
        let outcome = parse_chunk(payload, SEMANTICS).expect("non-event payload is not an error");
        assert!(
            outcome.is_empty(),
            "payload {payload:?} produced {outcome:?}"
        );
        assert!(!outcome.done);
    }
}

#[test]
fn done_terminates_and_garbage_before_and_after_is_ignored() {
    let lines = [
        "garbage before data",
        ": keep-alive",
        "event: message",
        "id: 7",
        r#"data: {"choices":[{"index":0,"delta":{"content":"hi"}}]}"#,
        "data: [DONE]",
        r#"data: {"choices":[{"index":0,"delta":{"content":"late"}}]}"#,
        "garbage after done",
    ];
    let outcomes = consume_sse(&lines);
    assert_eq!(outcomes.len(), 2, "only text delta + done: {outcomes:?}");
    assert_eq!(
        outcomes[0]
            .as_ref()
            .expect("text chunk")
            .text_delta
            .as_deref(),
        Some("hi")
    );
    assert!(outcomes[1].as_ref().expect("done").done);
    assert!(
        !outcomes.iter().any(|outcome| matches!(
            outcome,
            Ok(chunk) if chunk.text_delta.as_deref() == Some("late")
        )),
        "content after [DONE] must not be parsed"
    );
}

#[test]
fn complete_invalid_json_is_fatal_but_truncated_json_is_retryable() {
    for payload in ["not-json", "{oops}", "[1,2,3]", "null", "42"] {
        let error = parse_chunk(payload, SEMANTICS).expect_err("invalid JSON must fail");
        assert_eq!(error.kind, LlmErrorKind::Parse, "payload {payload:?}");
        assert!(!error.retryable, "payload {payload:?} must not retry");
    }

    for truncated in [
        r#"{"choices":[{"index":0,"delta":{"content":"hel"#,
        r#"{"choices":[{"index":0,"delta":{"content":"hello"#,
        // 半行结尾：字符串已闭合但对象/数组未闭合。
        r#"{"choices":[{"index":0,"delta":{"content":"hi"}}"#,
    ] {
        let error = parse_chunk(truncated, SEMANTICS).expect_err("truncated JSON must fail");
        assert_eq!(error.kind, LlmErrorKind::Parse, "payload {truncated:?}");
        assert!(error.retryable, "payload {truncated:?} must be retryable");
    }
}

#[test]
fn tool_call_arguments_fragments_accumulate_by_index() {
    let chunks = [
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_file","arguments":""}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_2","type":"function","function":{"name":"grep","arguments":"{\"q\":"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"function":{"arguments":"\"x\"}"}}]}}]}"#,
    ];

    let mut accumulator = ToolCallAccumulator::new();
    for chunk in chunks {
        let outcome = parse_chunk(chunk, SEMANTICS).expect("valid tool call chunk");
        assert_eq!(outcome.tool_call_deltas.len(), 1);
        accumulator.apply_chunk(&outcome);
    }

    assert_eq!(accumulator.len(), 2);
    assert_eq!(
        accumulator.finish(),
        vec![
            ToolCall::new("call_1", "read_file", r#"{"path":"a.txt"}"#),
            ToolCall::new("call_2", "grep", r#"{"q":"x"}"#),
        ]
    );
}

#[test]
fn missing_usage_is_none_and_not_estimated() {
    let text = parse_chunk(
        r#"{"choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":"stop"}]}"#,
        SEMANTICS,
    )
    .expect("valid text chunk");
    assert!(text.usage.is_none(), "usage must stay None when absent");
    assert_eq!(text.finish_reason.as_deref(), Some("stop"));

    let empty = parse_chunk(r#"{"choices":[]}"#, SEMANTICS).expect("valid empty chunk");
    assert!(empty.usage.is_none());

    let usage_chunk = parse_chunk(
        r#"{"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":4,"total_tokens":13,"prompt_tokens_details":{"cached_tokens":1},"completion_tokens_details":{"reasoning_tokens":2}}}"#,
        SEMANTICS,
    )
    .expect("valid usage chunk");
    let usage = usage_chunk.usage.expect("usage must be present");
    assert_eq!(usage.input_tokens, 9);
    assert_eq!(usage.cached_input_tokens, 1);
    assert_eq!(usage.output_tokens, 4);
    assert_eq!(usage.reasoning_tokens, 2);
    assert_eq!(usage.semantics, SEMANTICS);
}

// ---------------------------------------------------------------------------
// §4/§5 请求构造：Authorization 不落错误信息（provider 回显 token 也必须脱敏）
// ---------------------------------------------------------------------------

#[test]
fn authorization_token_is_redacted_from_error_text() {
    const TOKEN: &str = "sk-live-super-secret-token-123";

    // 单次 400：不可重试，确保只发一次请求；响应体故意回显 token。
    let server = Server::http(("127.0.0.1", 0)).expect("bind one-shot server");
    let addr = server
        .server_addr()
        .to_ip()
        .expect("server must bind an ip address");
    let join = thread::spawn(move || {
        if let Ok(Some(request)) = server.recv_timeout(Duration::from_secs(5)) {
            let body = format!(r#"{{"error":{{"message":"bad key {TOKEN}"}}}}"#);
            let response = Response::from_string(body).with_status_code(StatusCode(400));
            let _ = request.respond(response);
        }
    });

    let config = Config {
        id: "leak-check".into(),
        base_url: format!("http://{addr}"),
        model: "test-model".into(),
        capabilities: caps(),
        retry_policy: RetryPolicy {
            max_request_attempts: 1,
            ..RetryPolicy::default()
        },
        timeout: Duration::from_secs(5),
        stream_idle_timeout: Duration::from_secs(5),
    };
    let adapter = OpenAiCompatibleAdapter::new(
        config,
        Arc::new(StaticToken::new(TOKEN)),
        Arc::new(SystemSleeper),
    )
    .expect("build adapter");

    let request = ChatRequest::new("test-model", vec![ChatMessage::user("hello")]);
    let error = adapter
        .complete(request)
        .expect_err("400 must fail the request");

    assert_eq!(error.status, Some(400));
    let debug = format!("{error:?}");
    let display = error.to_string();
    assert!(
        !debug.contains(TOKEN),
        "Debug leaked Authorization: {debug}"
    );
    assert!(
        !display.contains(TOKEN),
        "Display leaked Authorization: {display}"
    );
    assert!(
        !debug.contains("sk-live"),
        "Debug leaked token prefix: {debug}"
    );
    assert!(
        !display.contains("sk-live"),
        "Display leaked token prefix: {display}"
    );
    assert!(
        display.contains("[redacted]"),
        "echoed token should be redacted, got: {display}"
    );

    join.join().expect("server thread");
}

// ---------------------------------------------------------------------------
// 用量测试辅助
// ---------------------------------------------------------------------------

fn usage(input: u64, cached: u64, cache_write: u64, output: u64, reasoning: u64) -> Usage {
    Usage {
        input_tokens: input,
        cached_input_tokens: cached,
        cache_write_input_tokens: cache_write,
        output_tokens: output,
        reasoning_tokens: reasoning,
        semantics: "openai.chat.v1".into(),
    }
}

// ---------------------------------------------------------------------------
// §5 重试：退避上限/抖动确定性、尝试预算、流已发内容、401 刷新失败、400 不重试
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct TestFailure {
    status: Option<u16>,
    retryable: bool,
}

impl TestFailure {
    fn status(status: u16) -> Self {
        Self {
            status: Some(status),
            retryable: matches!(status, 408 | 425 | 429 | 500..=599),
        }
    }

    fn fatal() -> Self {
        Self {
            status: None,
            retryable: false,
        }
    }
}

impl RetryFailure for TestFailure {
    fn status(&self) -> Option<u16> {
        self.status
    }

    fn is_retryable(&self) -> bool {
        self.retryable
    }
}

#[test]
fn backoff_is_deterministic_and_capped() {
    let policy = RetryPolicy::default();

    // 契约公式：min(base*2^n, max) + (n*7919) % (delay/4 + 1)。
    assert_eq!(backoff_ms(&policy, 0), 500);
    assert_eq!(backoff_ms(&policy, 1), 1_138);
    assert_eq!(backoff_ms(&policy, 2), 2_307);
    assert_eq!(backoff_ms(&policy, 3), 4_734);

    // 同样的重试序号必须得到同样的延迟（不依赖时钟/随机源）。
    for index in 0..32 {
        assert_eq!(backoff_ms(&policy, index), backoff_ms(&policy, index));
    }

    // 指数增长封顶后，抖动窗口不超过 max_delay/4 + 1。
    for index in 10..64 {
        let delay = backoff_ms(&policy, index);
        assert!(
            delay >= policy.max_delay_ms,
            "capped delay {delay} below max_delay at index {index}"
        );
        assert!(
            delay <= policy.max_delay_ms + policy.max_delay_ms / 4 + 1,
            "delay {delay} exceeds jitter window at index {index}"
        );
    }

    // 极端重试序号不得溢出/回绕。
    assert_eq!(backoff_ms(&policy, u32::MAX), backoff_ms(&policy, 63));
    assert!(backoff_ms(&policy, u32::MAX) >= policy.max_delay_ms);
}

#[test]
fn request_attempts_are_exhausted_and_stop_sleeping() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::new();
    let runner = RetryRunner::for_request(&policy, &sleeper);
    let mut attempts = 0;

    let error = runner
        .run(None, |_attempt| {
            attempts += 1;
            Err::<(), _>(TestFailure::status(503))
        })
        .expect_err("always failing request must eventually stop");

    assert_eq!(attempts, policy.max_request_attempts);
    assert_eq!(error, TestFailure::status(503));
    // 最后一次失败后不再退避。
    assert_eq!(sleeper.calls() as u32, policy.max_request_attempts - 1);
    assert_eq!(
        sleeper.recorded(),
        vec![
            backoff_ms(&policy, 0),
            backoff_ms(&policy, 1),
            backoff_ms(&policy, 2)
        ]
    );
    assert!(!should_retry_request(
        attempts,
        &TestFailure::status(429),
        &policy
    ));
}

#[test]
fn stream_retry_is_forbidden_once_content_was_emitted() {
    let policy = RetryPolicy::default();

    assert!(should_retry_stream(1, false, &policy));
    assert!(should_retry_stream(
        policy.max_stream_attempts - 1,
        false,
        &policy
    ));
    assert!(!should_retry_stream(
        policy.max_stream_attempts,
        false,
        &policy
    ));
    assert!(!should_retry_stream(1, true, &policy));

    // 模拟流循环：首个 TextDelta 发出后即使再次失败也不得重试。
    let mut attempts = 0;
    loop {
        attempts += 1;
        if !should_retry_stream(attempts, true, &policy) {
            break;
        }
    }
    assert_eq!(attempts, 1);

    // 未发出任何内容时，预算内允许重试。
    let mut attempts = 0;
    loop {
        attempts += 1;
        if !should_retry_stream(attempts, false, &policy) {
            break;
        }
    }
    assert_eq!(attempts, policy.max_stream_attempts);
}

#[test]
fn refresh_failure_on_401_terminates_without_further_attempts() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::new();
    let runner = RetryRunner::for_request(&policy, &sleeper);
    let mut attempts = 0;
    let mut refresh_calls = 0;

    let error = runner
        .run(
            Some(&mut || {
                refresh_calls += 1;
                Err(TestFailure::fatal())
            }),
            |_attempt| {
                attempts += 1;
                Err::<(), _>(TestFailure::status(401))
            },
        )
        .expect_err("refresh failure must be terminal");

    assert_eq!(attempts, 1);
    assert_eq!(refresh_calls, 1);
    assert_eq!(error, TestFailure::fatal());
    assert!(
        sleeper.recorded().is_empty(),
        "401 refresh does not backoff"
    );
}

#[test]
fn non_429_client_error_is_not_retried() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::new();
    let runner = RetryRunner::for_request(&policy, &sleeper);
    let mut attempts = 0;

    let error = runner
        .run(None, |_attempt| {
            attempts += 1;
            Err::<(), _>(TestFailure::status(400))
        })
        .expect_err("400 is fatal");

    assert_eq!(attempts, 1);
    assert_eq!(error, TestFailure::status(400));
    assert!(sleeper.recorded().is_empty());
    assert_eq!(
        decide_retry(
            &TestFailure::status(400),
            1,
            false,
            policy.request_attempts(),
            &policy
        ),
        RetryDecision::Fatal
    );
    assert_eq!(
        decide_retry(
            &TestFailure::status(401),
            1,
            true,
            policy.request_attempts(),
            &policy
        ),
        RetryDecision::Fatal,
        "401 may only refresh once"
    );
}

// ---------------------------------------------------------------------------
// §7 用量与成本：可计费输入非负、reasoning 不重复、金额四舍五入稳定
// ---------------------------------------------------------------------------

#[test]
fn cached_input_above_input_never_yields_negative_billable_input() {
    let table = price_table();
    let over_cached = usage(100, 500, 0, 0, 0);

    assert_eq!(billable_input_tokens(&over_cached), 0);
    let cost = compute_cost(&over_cached, &table).expect("valid price table");
    assert_eq!(cost.input, 0.0);
    assert!(cost.total >= 0.0);
    // 缓存部分按 input 封顶：500 -> 100 tokens，100 * 0.3 / 1e6。
    assert_eq!(cost.cached_input, 0.000_03);
    assert_eq!(cost.total, 0.000_03);

    let at_limit = usage(500, 500, 0, 0, 0);
    assert_eq!(billable_input_tokens(&at_limit), 0);
    assert_eq!(compute_cost(&at_limit, &table).expect("valid").input, 0.0);
}

#[test]
fn reasoning_tokens_are_not_billed_twice() {
    let table = price_table();
    let without_reasoning = usage(0, 0, 0, 100_000, 0);
    let with_reasoning = usage(0, 0, 0, 100_000, 80_000);

    let plain = compute_cost(&without_reasoning, &table).expect("valid");
    let reasoned = compute_cost(&with_reasoning, &table).expect("valid");

    assert_eq!(plain.output, reasoned.output);
    assert_eq!(plain.total, reasoned.total);
    // output 100_000 * 15 / 1e6。
    assert_eq!(reasoned.output, 1.5);
}

#[test]
fn cost_rounding_is_stable_across_repeated_computations() {
    let table = PriceTable {
        version: "v1".into(),
        input_per_mtok: 2.5,
        cached_input_per_mtok: 0.25,
        cache_write_per_mtok: 3.125,
        output_per_mtok: 12.5,
        currency: "USD".into(),
    };
    let sample = usage(3, 1, 2, 7, 5);

    let first = compute_cost(&sample, &table).expect("valid");
    for _ in 0..100 {
        assert_eq!(compute_cost(&sample, &table).expect("valid"), first);
    }

    // 各分部与总分都保留 6 位小数；总分为舍入后分部之和。
    let sum = round_cost(first.input + first.cached_input + first.cache_write + first.output);
    assert_eq!(first.total, sum);
    for value in [
        first.input,
        first.cached_input,
        first.cache_write,
        first.output,
        first.total,
    ] {
        assert_eq!(
            value,
            round_cost(value),
            "value {value} is not rounded to {COST_DECIMALS} decimals"
        );
    }

    // 1 token * $2.5/Mtok = 0.0000025 -> 0.000003（远离零的半入）。
    let single = compute_cost(&usage(1, 0, 0, 0, 0), &table).expect("valid");
    assert_eq!(single.input, 0.000_003);
    assert_eq!(single.total, 0.000_003);
}

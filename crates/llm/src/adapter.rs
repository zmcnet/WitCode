//! 适配器 trait、注册表与 OpenAI 兼容 HTTP 适配器（decision 0006 §4–§6）。
//!
//! 注册是挂载前唯一的校验关口：缺能力声明即 fail-closed，不允许静默降级。
//! SSE 行解析与工具调用累积由 [`crate::sse`] 完成；本模块只负责 HTTP 传输、
//! 状态码映射、重试接线与事件队列。

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::retry::{RetryPolicy, RetryRunner, Sleeper, TokenSource};
use crate::sse::{
    parse_chunk, parse_line, usage_from_json, ChunkOutcome, SseLine, ToolCallAccumulator,
};
use crate::types::{
    AdapterCapabilities, ChatMessage, ChatRequest, ChatResponse, LlmError, LlmErrorKind,
    StreamEvent, ToolCall,
};

pub use crate::types::MountError;

/// 单个 provider 适配器。
///
/// 实现必须 `Send + Sync`，且不读环境变量获取密钥；凭证由 `TokenSource`
/// 注入（decision 0006 §4–§5）。
pub trait ModelAdapter: Send + Sync {
    /// 适配器 id；注册表主键，必须非空且在表内唯一。
    fn id(&self) -> &str;

    /// 能力声明；注册时被校验。
    fn capabilities(&self) -> &AdapterCapabilities;

    /// 非流式补全。
    fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError>;

    /// 流式补全；返回逐事件迭代器。
    fn stream(
        &self,
        req: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError>;
}

/// 按 id 索引的适配器注册表。
///
/// 校验规则（decision 0006 §4）：id 非空、`context_window > 0`、
/// `max_input_tokens > 0`、`max_output_tokens > 0`、`usage_semantics` 非空、
/// `cost_table.version` 非空；重复 id 拒绝注册。
#[derive(Default)]
pub struct AdapterRegistry {
    adapters: HashMap<String, Arc<dyn ModelAdapter>>,
}

impl AdapterRegistry {
    /// 创建空注册表。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 校验并注册适配器。
    ///
    /// # Errors
    ///
    /// - [`MountError::MissingCapabilities`]：id 为空或任一能力字段缺失；
    /// - [`MountError::DuplicateAdapter`]：同 id 已注册。
    pub fn register(&mut self, adapter: Arc<dyn ModelAdapter>) -> Result<(), MountError> {
        let id = adapter.id().to_owned();
        if id.trim().is_empty() {
            return Err(MountError::MissingCapabilities {
                adapter: id,
                missing: vec!["id".to_owned()],
            });
        }
        validate_capabilities(&id, adapter.capabilities())?;
        if self.adapters.contains_key(&id) {
            return Err(MountError::DuplicateAdapter { adapter: id });
        }
        self.adapters.insert(id, adapter);
        Ok(())
    }

    /// 按 id 取适配器；未注册返回 `None`。
    #[must_use]
    pub fn get(&self, id: &str) -> Option<Arc<dyn ModelAdapter>> {
        self.adapters.get(id).cloned()
    }

    /// 已注册 id，按字典序排序（确定性输出）。
    #[must_use]
    pub fn ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.adapters.keys().map(String::as_str).collect();
        ids.sort_unstable();
        ids
    }

    /// 已注册适配器数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    /// 注册表是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }
}

/// 校验能力声明；所有缺失字段名一次性收集进错误，便于诊断。
fn validate_capabilities(adapter: &str, caps: &AdapterCapabilities) -> Result<(), MountError> {
    let mut missing = Vec::new();
    if caps.context_window == 0 {
        missing.push("context_window");
    }
    if caps.max_input_tokens == 0 {
        missing.push("max_input_tokens");
    }
    if caps.max_output_tokens == 0 {
        missing.push("max_output_tokens");
    }
    if caps.usage_semantics.trim().is_empty() {
        missing.push("usage_semantics");
    }
    if caps.cost_table.version.trim().is_empty() {
        missing.push("cost_table.version");
    }
    if missing.is_empty() {
        return Ok(());
    }
    Err(MountError::MissingCapabilities {
        adapter: adapter.to_owned(),
        missing: missing.into_iter().map(str::to_owned).collect(),
    })
}

// ---------------------------------------------------------------------------
// OpenAI 兼容 HTTP 适配器（decision 0006 §4–§6）
// ---------------------------------------------------------------------------

/// 错误信息中保留的 provider 响应体字符数上限。
const MAX_ERROR_BODY_CHARS: usize = 512;

/// OpenAI 兼容适配器配置。
#[derive(Debug, Clone)]
pub struct Config {
    /// 适配器 id；注册表主键。
    pub id: String,
    /// provider 根地址（不含 `/v1/chat/completions`）。
    pub base_url: String,
    /// 默认模型名；请求 `model` 为空时使用。
    pub model: String,
    /// 能力声明；注册时校验。
    pub capabilities: AdapterCapabilities,
    /// 重试策略。
    pub retry_policy: RetryPolicy,
    /// 非流式请求超时。
    pub timeout: Duration,
    /// 流式请求的读空闲超时。
    pub stream_idle_timeout: Duration,
}

/// OpenAI 兼容的同步 HTTP 适配器。
///
/// 凭证只通过 [`TokenSource`] 注入；错误信息中不会出现 token。
/// 流式请求在发出任何内容后不再重试（fail-closed）。
pub struct OpenAiCompatibleAdapter {
    config: Config,
    tokens: Arc<dyn TokenSource>,
    sleeper: Arc<dyn Sleeper>,
    client: reqwest::blocking::Client,
}

impl OpenAiCompatibleAdapter {
    /// 按配置构造适配器。
    ///
    /// # Errors
    ///
    /// HTTP 客户端构建失败时返回 [`LlmErrorKind::Transport`]。
    pub fn new(
        config: Config,
        tokens: Arc<dyn TokenSource>,
        sleeper: Arc<dyn Sleeper>,
    ) -> Result<Self, LlmError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|err| LlmError::transport(format!("client build: {err}")))?;
        Ok(Self {
            config,
            tokens,
            sleeper,
            client,
        })
    }

    fn endpoint(&self) -> String {
        format!(
            "{}/v1/chat/completions",
            self.config.base_url.trim_end_matches('/')
        )
    }

    fn model<'a>(&'a self, req: &'a ChatRequest) -> &'a str {
        if req.model.is_empty() {
            &self.config.model
        } else {
            &req.model
        }
    }

    fn body(&self, req: &ChatRequest, stream: bool) -> Value {
        let messages: Vec<Value> = req.messages.iter().map(message_json).collect();
        let mut body = json!({
            "model": self.model(req),
            "messages": messages,
            "stream": stream,
        });

        if stream {
            // 让 provider 在流的末尾额外发送 usage chunk。
            body["stream_options"] = json!({ "include_usage": true });
        }
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        },
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }
        if let Some(temperature) = req.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(max_tokens) = req.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        body
    }

    fn map_status(&self, status: u16, body: &str, token: &str) -> LlmError {
        let redacted = if token.is_empty() {
            body.to_owned()
        } else {
            body.replace(token, "[redacted]")
        };
        let mut message: String = redacted.chars().take(MAX_ERROR_BODY_CHARS).collect();
        if redacted.chars().count() > MAX_ERROR_BODY_CHARS {
            message.push_str("...");
        }
        LlmError::from_status(
            status,
            format!("provider returned HTTP {status}: {message}"),
        )
    }

    fn parse_response(&self, value: Value) -> Result<ChatResponse, LlmError> {
        let wire: WireResponse = serde_json::from_value(value)
            .map_err(|err| LlmError::parse(format!("invalid completion response: {err}"), false))?;
        let choice = wire
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| LlmError::parse("completion response contains no choices", false))?;
        let message = choice.message.unwrap_or_default();
        let tool_calls = message
            .tool_calls
            .into_iter()
            .map(|call| ToolCall::new(call.id, call.function.name, call.function.arguments))
            .collect();
        Ok(ChatResponse {
            text: message.content.unwrap_or_default(),
            tool_calls,
            finish_reason: choice.finish_reason,
            usage: wire
                .usage
                .map(|usage| usage_from_json(&usage, &self.config.capabilities.usage_semantics)),
        })
    }
}

impl OpenAiCompatibleAdapter {
    /// 非流式补全；等价于 [`ModelAdapter::complete`]。
    ///
    /// 固有方法便于调用方在不导入 trait 时直接使用。
    ///
    /// # Errors
    ///
    /// 传输、超时、鉴权、限流与解析错误，分类见 [`LlmError`]。
    pub fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError> {
        <Self as ModelAdapter>::complete(self, req)
    }

    /// 流式补全；等价于 [`ModelAdapter::stream`]。
    ///
    /// # Errors
    ///
    /// 握手阶段的传输、超时、鉴权、限流错误；进入迭代器后的错误以事件形式返回。
    pub fn stream(
        &self,
        req: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        <Self as ModelAdapter>::stream(self, req)
    }
}

impl ModelAdapter for OpenAiCompatibleAdapter {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.config.capabilities
    }

    fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError> {
        let url = self.endpoint();
        let body = self.body(&req, false);
        let runner = RetryRunner::for_request(&self.config.retry_policy, self.sleeper.as_ref());
        let mut refresh = || -> Result<(), LlmError> { self.tokens.refresh().map(|_| ()) };

        let outcome = runner.run(
            Some(&mut refresh as &mut dyn FnMut() -> Result<(), LlmError>),
            |_attempt| {
                let token = self.tokens.token()?;
                let response = self
                    .client
                    .post(&url)
                    .bearer_auth(&token)
                    .json(&body)
                    .send()
                    .map_err(|err| transport_error(&err))?;
                let status = response.status().as_u16();
                let text = response.text().map_err(|err| transport_error(&err))?;
                if !(200..300).contains(&status) {
                    return Err(self.map_status(status, &text, &token));
                }
                let value: Value = serde_json::from_str(&text).map_err(|err| {
                    LlmError::parse(format!("invalid completion JSON: {err}"), false)
                })?;
                self.parse_response(value)
            },
        )?;
        Ok(outcome.value)
    }

    fn stream(
        &self,
        req: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        let url = self.endpoint();
        let body = self.body(&req, true);
        let runner = RetryRunner::for_stream(&self.config.retry_policy, self.sleeper.as_ref());
        let mut refresh = || -> Result<(), LlmError> { self.tokens.refresh().map(|_| ()) };

        let outcome = runner.run(
            Some(&mut refresh as &mut dyn FnMut() -> Result<(), LlmError>),
            |_attempt| {
                let token = self.tokens.token()?;
                let response = self
                    .client
                    .post(&url)
                    .timeout(self.config.stream_idle_timeout)
                    .bearer_auth(&token)
                    .json(&body)
                    .send()
                    .map_err(|err| transport_error(&err))?;
                let status = response.status().as_u16();
                if !(200..300).contains(&status) {
                    let text = response.text().unwrap_or_default();
                    return Err(self.map_status(status, &text, &token));
                }
                Ok(response)
            },
        )?;

        Ok(Box::new(OpenAiStream {
            reader: BufReader::new(outcome.value),
            accum: ToolCallAccumulator::new(),
            semantics: self.config.capabilities.usage_semantics.clone(),
            finish: None,
            done: false,
            queue: VecDeque::new(),
            emitted: false,
        }))
    }
}

/// 流式事件迭代器；读取或解析失败一律不可重试。
struct OpenAiStream {
    reader: BufReader<reqwest::blocking::Response>,
    accum: ToolCallAccumulator,
    semantics: String,
    finish: Option<String>,
    done: bool,
    queue: VecDeque<Result<StreamEvent, LlmError>>,
    emitted: bool,
}

impl OpenAiStream {
    fn enqueue(&mut self, outcome: ChunkOutcome) {
        if let Some(text) = outcome.text_delta {
            self.emitted = true;
            self.queue.push_back(Ok(StreamEvent::TextDelta { text }));
        }
        for delta in outcome.tool_call_deltas {
            self.emitted = true;
            self.accum.apply(&delta);
            self.queue.push_back(Ok(StreamEvent::ToolCallDelta {
                index: delta.index,
                id: delta.id,
                name: delta.name,
                arguments_delta: delta.arguments_delta,
            }));
        }
        if let Some(usage) = outcome.usage {
            self.queue.push_back(Ok(StreamEvent::Usage(usage)));
        }
        if outcome.finish_reason.is_some() {
            self.finish = outcome.finish_reason;
        }
        if outcome.done {
            self.done = true;
            self.queue.push_back(Ok(StreamEvent::Done {
                finish_reason: self.finish.take(),
            }));
        }
    }
}

impl Iterator for OpenAiStream {
    type Item = Result<StreamEvent, LlmError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.queue.pop_front() {
                return Some(item);
            }
            if self.done {
                return None;
            }

            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => {
                    self.done = true;
                    return Some(match self.finish.take() {
                        Some(finish_reason) => Ok(StreamEvent::Done {
                            finish_reason: Some(finish_reason),
                        }),
                        None => Err(stream_error(
                            LlmErrorKind::Transport,
                            "stream ended before completion",
                        )),
                    });
                }
                Ok(_) => match parse_line(&line) {
                    SseLine::Data(payload) => match parse_chunk(&payload, &self.semantics) {
                        Ok(outcome) => self.enqueue(outcome),
                        Err(error) => {
                            self.done = true;
                            return Some(Err(LlmError {
                                retryable: false,
                                ..error
                            }));
                        }
                    },
                    SseLine::Done => {
                        self.done = true;
                        return Some(Ok(StreamEvent::Done {
                            finish_reason: self.finish.take(),
                        }));
                    }
                    SseLine::Comment | SseLine::Empty | SseLine::Ignored => {}
                },
                Err(error) => {
                    self.done = true;
                    let kind = if error.kind() == std::io::ErrorKind::TimedOut {
                        LlmErrorKind::Timeout
                    } else {
                        LlmErrorKind::Transport
                    };
                    return Some(Err(stream_error(
                        kind,
                        format!("stream read failed: {error}"),
                    )));
                }
            }
        }
    }
}

fn message_json(message: &ChatMessage) -> Value {
    let mut value = json!({ "role": message.role });
    value["content"] = match &message.content {
        Some(content) => json!(content),
        None => Value::Null,
    };
    if !message.tool_calls.is_empty() {
        let tool_calls: Vec<Value> = message
            .tool_calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments,
                    },
                })
            })
            .collect();
        value["tool_calls"] = Value::Array(tool_calls);
    }
    if let Some(tool_call_id) = &message.tool_call_id {
        value["tool_call_id"] = json!(tool_call_id);
    }
    value
}

fn transport_error(error: &reqwest::Error) -> LlmError {
    if error.is_timeout() {
        LlmError::timeout(format!("request timed out: {error}"))
    } else {
        LlmError::transport(format!("transport error: {error}"))
    }
}

fn stream_error(kind: LlmErrorKind, message: impl Into<String>) -> LlmError {
    LlmError {
        kind,
        retryable: false,
        status: None,
        message: message.into(),
    }
}

// ---------------------------------------------------------------------------
// 非流式响应线格式（只取 P6 需要的字段，其余忽略）
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct WireResponse {
    #[serde(default)]
    choices: Vec<WireChoice>,
    #[serde(default)]
    usage: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct WireChoice {
    #[serde(default)]
    message: Option<WireMessage>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WireMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<WireToolCall>,
}

#[derive(Debug, Deserialize)]
struct WireToolCall {
    #[serde(default)]
    id: String,
    #[serde(default)]
    function: WireFunction,
}

#[derive(Debug, Default, Deserialize)]
struct WireFunction {
    #[serde(default)]
    name: String,
    #[serde(default)]
    arguments: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PriceTable;

    struct FakeAdapter {
        id: String,
        caps: AdapterCapabilities,
    }

    impl FakeAdapter {
        fn make(id: &str, caps: AdapterCapabilities) -> Arc<dyn ModelAdapter> {
            Arc::new(Self {
                id: id.to_owned(),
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
            Err(LlmError::not_implemented("fake"))
        }

        fn stream(
            &self,
            _req: ChatRequest,
        ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError>
        {
            Err(LlmError::not_implemented("fake"))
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
            usage_semantics: "openai.chat.v1".to_owned(),
            cost_table: PriceTable {
                version: "v1".to_owned(),
                input_per_mtok: 3.0,
                cached_input_per_mtok: 0.3,
                cache_write_per_mtok: 3.75,
                output_per_mtok: 15.0,
                currency: "USD".to_owned(),
            },
        }
    }

    fn assert_missing(err: MountError, field: &str) {
        match err {
            MountError::MissingCapabilities { missing, .. } => {
                assert!(
                    missing.iter().any(|item| item == field),
                    "missing list {missing:?} does not contain {field}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn registers_valid_adapter_and_exposes_it() {
        let mut registry = AdapterRegistry::new();
        registry
            .register(FakeAdapter::make("ok", caps()))
            .expect("valid adapter should mount");
        assert_eq!(registry.len(), 1);
        assert!(!registry.is_empty());
        assert_eq!(registry.ids(), vec!["ok"]);

        let adapter = registry
            .get("ok")
            .expect("registered adapter must be visible");
        assert_eq!(adapter.id(), "ok");
        assert_eq!(adapter.capabilities().context_window, 128_000);
        assert!(registry.get("missing").is_none());
    }

    #[test]
    fn rejects_zero_context_window() {
        let mut registry = AdapterRegistry::new();
        let mut c = caps();
        c.context_window = 0;
        let err = registry
            .register(FakeAdapter::make("a", c))
            .expect_err("zero context_window must fail");
        assert_missing(err, "context_window");
    }

    #[test]
    fn rejects_zero_max_input_tokens() {
        let mut registry = AdapterRegistry::new();
        let mut c = caps();
        c.max_input_tokens = 0;
        let err = registry
            .register(FakeAdapter::make("a", c))
            .expect_err("zero max_input_tokens must fail");
        assert_missing(err, "max_input_tokens");
    }

    #[test]
    fn rejects_zero_max_output_tokens() {
        let mut registry = AdapterRegistry::new();
        let mut c = caps();
        c.max_output_tokens = 0;
        let err = registry
            .register(FakeAdapter::make("a", c))
            .expect_err("zero max_output_tokens must fail");
        assert_missing(err, "max_output_tokens");
    }

    #[test]
    fn rejects_empty_usage_semantics() {
        let mut registry = AdapterRegistry::new();
        let mut c = caps();
        c.usage_semantics = String::new();
        let err = registry
            .register(FakeAdapter::make("a", c))
            .expect_err("empty usage_semantics must fail");
        assert_missing(err, "usage_semantics");
    }

    #[test]
    fn rejects_empty_cost_table_version() {
        let mut registry = AdapterRegistry::new();
        let mut c = caps();
        c.cost_table.version = String::new();
        let err = registry
            .register(FakeAdapter::make("a", c))
            .expect_err("empty cost table version must fail");
        assert_missing(err, "cost_table.version");
    }

    #[test]
    fn rejects_empty_adapter_id() {
        let mut registry = AdapterRegistry::new();
        let err = registry
            .register(FakeAdapter::make("", caps()))
            .expect_err("empty adapter id must fail");
        assert_missing(err, "id");
    }

    #[test]
    fn rejects_duplicate_adapter_id() {
        let mut registry = AdapterRegistry::new();
        registry
            .register(FakeAdapter::make("dup", caps()))
            .expect("first registration should succeed");
        let err = registry
            .register(FakeAdapter::make("dup", caps()))
            .expect_err("duplicate id must fail");
        assert!(
            matches!(err, MountError::DuplicateAdapter { ref adapter } if adapter == "dup"),
            "unexpected error: {err:?}"
        );
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn collects_all_missing_fields_in_one_error() {
        let mut registry = AdapterRegistry::new();
        let c = AdapterCapabilities {
            streaming: false,
            tool_calls: false,
            vision: false,
            context_window: 0,
            max_input_tokens: 0,
            max_output_tokens: 0,
            usage_semantics: String::new(),
            cost_table: PriceTable::default(),
        };
        let err = registry
            .register(FakeAdapter::make("a", c))
            .expect_err("all-missing adapter must fail");
        match err {
            MountError::MissingCapabilities { missing, .. } => {
                for field in [
                    "context_window",
                    "max_input_tokens",
                    "max_output_tokens",
                    "usage_semantics",
                    "cost_table.version",
                ] {
                    assert!(missing.iter().any(|item| item == field), "missing {field}");
                }
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(registry.len(), 0);
    }
}

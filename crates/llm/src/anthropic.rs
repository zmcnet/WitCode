//! Anthropic Messages adapter (decision 0014 §4; adapter contract 0006 §4–§6).
//!
//! Endpoint `{base_url}/v1/messages` with `x-api-key` and
//! `anthropic-version: 2023-06-01`. No `Authorization` header is sent.
//!
//! Request mapping:
//! - every [`Role::System`] message is merged, in order, into the top-level
//!   `system` string;
//! - assistant text becomes a `text` block, tool calls become `tool_use`
//!   blocks (`input` is the parsed `arguments` JSON object);
//! - consecutive [`Role::Tool`] messages are merged, in order, into one user
//!   message of `tool_result` blocks;
//! - `tools` become `{name, description, input_schema}` and `max_tokens` is
//!   always present (default: `capabilities.max_output_tokens`).
//!
//! Response mapping: `text` blocks are concatenated, `tool_use` blocks become
//! [`ToolCall`]s, `stop_reason` is passed through, and usage maps
//! `cache_creation_input_tokens -> cache_write_input_tokens`,
//! `cache_read_input_tokens -> cached_input_tokens`, with
//! `semantics = "anthropic.messages.v1"`.
//!
//! Retry wiring: 429/5xx/timeouts are retried by [`RetryRunner`]; 401 is
//! *not* retried (the runner is given no refresh closure), matching decision
//! 0014 §4. 400/422 surface as [`LlmErrorKind::HttpStatus`] with
//! `retryable = false` — the frozen [`LlmErrorKind`] enum has no separate
//! `InvalidRequest` variant. Error bodies are truncated and the active token is
//! replaced with `[redacted]`.
//!
//! The adapter is synchronous (blocking `reqwest`) and reads credentials only
//! through [`TokenSource`].

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::adapter::{Config, ModelAdapter};
use crate::retry::{RetryRunner, Sleeper, TokenSource};
use crate::sse::{parse_line, SseLine};
use crate::types::{
    AdapterCapabilities, ChatMessage, ChatRequest, ChatResponse, LlmError, LlmErrorKind, Role,
    StreamEvent, ToolCall, Usage,
};

/// Anthropic Messages API version header value.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Usage semantics identifier for Anthropic Messages v1.
pub const USAGE_SEMANTICS: &str = "anthropic.messages.v1";

const MESSAGES_PATH: &str = "/v1/messages";

/// Maximum number of provider body characters kept in an error message.
const MAX_ERROR_BODY_CHARS: usize = 512;

/// Anthropic Messages adapter.
pub struct AnthropicAdapter {
    config: Config,
    tokens: Arc<dyn TokenSource>,
    sleeper: Arc<dyn Sleeper>,
    client: reqwest::blocking::Client,
}

impl AnthropicAdapter {
    /// Builds an adapter from P6 [`Config`].
    ///
    /// Capabilities are validated fail-closed: Anthropic requires both
    /// streaming and tool-call support. `usage_semantics` is forced to
    /// [`USAGE_SEMANTICS`] because it is a property of the wire protocol.
    ///
    /// # Errors
    ///
    /// [`LlmErrorKind::Configuration`] for an empty id/base URL or missing
    /// streaming/tool-call capabilities; [`LlmErrorKind::Transport`] when the
    /// HTTP client cannot be built.
    pub fn new(
        mut config: Config,
        tokens: Arc<dyn TokenSource>,
        sleeper: Arc<dyn Sleeper>,
    ) -> Result<Self, LlmError> {
        if config.id.trim().is_empty() {
            return Err(LlmError::configuration(
                "anthropic adapter requires a non-empty id",
            ));
        }
        if config.base_url.trim().is_empty() {
            return Err(LlmError::configuration(
                "anthropic adapter requires a non-empty base_url",
            ));
        }
        if !config.capabilities.streaming || !config.capabilities.tool_calls {
            return Err(LlmError::configuration(
                "anthropic adapter requires streaming and tool_calls capabilities",
            ));
        }
        config.capabilities.usage_semantics = USAGE_SEMANTICS.to_owned();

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

    /// Non-streaming completion; equivalent to [`ModelAdapter::complete`].
    ///
    /// # Errors
    ///
    /// Transport, timeout, auth, rate-limit and parse errors.
    pub fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError> {
        <Self as ModelAdapter>::complete(self, req)
    }

    /// Streaming completion; equivalent to [`ModelAdapter::stream`].
    ///
    /// # Errors
    ///
    /// Handshake-stage transport, timeout, auth and rate-limit errors. Errors
    /// after the handshake are yielded by the returned iterator.
    pub fn stream(
        &self,
        req: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        <Self as ModelAdapter>::stream(self, req)
    }

    fn endpoint(&self) -> String {
        format!(
            "{}{MESSAGES_PATH}",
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

    fn request_body(&self, req: &ChatRequest, stream: bool) -> Result<Value, LlmError> {
        let (system, messages) = map_messages(&req.messages)?;
        let model = self.model(req);
        if model.trim().is_empty() {
            return Err(LlmError::configuration(
                "anthropic request requires a non-empty model",
            ));
        }

        let max_tokens = req
            .max_tokens
            .unwrap_or(self.config.capabilities.max_output_tokens);
        if max_tokens == 0 {
            return Err(LlmError::configuration(
                "anthropic max_tokens must be greater than zero",
            ));
        }

        let mut body = Map::new();
        body.insert("model".to_owned(), json!(model));
        body.insert("max_tokens".to_owned(), json!(max_tokens));
        body.insert("stream".to_owned(), json!(stream));
        body.insert("messages".to_owned(), Value::Array(messages));
        if let Some(system) = system {
            body.insert("system".to_owned(), json!(system));
        }
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "input_schema": tool.parameters,
                    })
                })
                .collect();
            body.insert("tools".to_owned(), Value::Array(tools));
        }
        if let Some(temperature) = req.temperature {
            body.insert("temperature".to_owned(), json!(temperature));
        }

        Ok(Value::Object(body))
    }

    fn parse_response(&self, value: Value) -> Result<ChatResponse, LlmError> {
        let content = value
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                LlmError::parse("invalid Anthropic response: missing content array", false)
            })?;

        let mut text = String::new();
        let mut tool_calls = Vec::new();
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(part) = block.get("text").and_then(Value::as_str) {
                        text.push_str(part);
                    }
                }
                Some("tool_use") => {
                    let id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| {
                            LlmError::parse("tool_use block is missing its id", false)
                        })?;
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .ok_or_else(|| {
                            LlmError::parse("tool_use block is missing its name", false)
                        })?;
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    let arguments = serde_json::to_string(&input).map_err(|err| {
                        LlmError::parse(format!("tool_use input is not serializable: {err}"), false)
                    })?;
                    tool_calls.push(ToolCall::new(id, name, arguments));
                }
                _ => {}
            }
        }

        Ok(ChatResponse {
            text,
            tool_calls,
            finish_reason: value
                .get("stop_reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
            usage: value
                .get("usage")
                .filter(|usage| usage.is_object())
                .map(|usage| usage_from_json(usage, &self.config.capabilities.usage_semantics)),
        })
    }

    fn post(
        &self,
        url: &str,
        body: &Value,
        token: &str,
        timeout: Option<Duration>,
    ) -> Result<reqwest::blocking::Response, LlmError> {
        let api_key = reqwest::header::HeaderValue::from_str(token).map_err(|_| {
            LlmError::configuration("provider token is not a valid HTTP header value")
        })?;
        let mut builder = self
            .client
            .post(url)
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .json(body);
        if let Some(timeout) = timeout {
            builder = builder.timeout(timeout);
        }
        builder.send().map_err(|err| transport_error(&err))
    }

    fn map_status(&self, status: u16, body: &str, token: &str) -> LlmError {
        let redacted = if token.is_empty() {
            body.to_owned()
        } else {
            body.replace(token, "[redacted]")
        };
        let message = truncate_message(&redacted);
        LlmError::from_status(
            status,
            format!("anthropic returned HTTP {status}: {message}"),
        )
    }
}

impl fmt::Debug for AnthropicAdapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the credential source.
        f.debug_struct("AnthropicAdapter")
            .field("id", &self.config.id)
            .field("base_url", &self.config.base_url)
            .field("model", &self.config.model)
            .finish_non_exhaustive()
    }
}

impl ModelAdapter for AnthropicAdapter {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn capabilities(&self) -> &AdapterCapabilities {
        &self.config.capabilities
    }

    fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError> {
        let url = self.endpoint();
        let body = self.request_body(&req, false)?;
        let runner = RetryRunner::for_request(&self.config.retry_policy, self.sleeper.as_ref());

        // No refresh closure: a 401 is terminal (decision 0014 §4), while
        // 429/5xx/timeouts still go through the retry policy.
        let outcome = runner.run(None, |_attempt| {
            let token = self.tokens.token()?;
            let response = self.post(&url, &body, &token, None)?;
            let status = response.status().as_u16();
            let text = response.text().map_err(|err| transport_error(&err))?;
            if !(200..300).contains(&status) {
                return Err(self.map_status(status, &text, &token));
            }
            let value: Value = serde_json::from_str(&text).map_err(|err| {
                LlmError::parse(format!("invalid Anthropic response JSON: {err}"), false)
            })?;
            self.parse_response(value)
        })?;

        Ok(outcome.value)
    }

    fn stream(
        &self,
        req: ChatRequest,
    ) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError> {
        let url = self.endpoint();
        let body = self.request_body(&req, true)?;
        let runner = RetryRunner::for_stream(&self.config.retry_policy, self.sleeper.as_ref());

        let outcome = runner.run(None, |_attempt| {
            let token = self.tokens.token()?;
            let response = self.post(&url, &body, &token, Some(self.config.stream_idle_timeout))?;
            let status = response.status().as_u16();
            if !(200..300).contains(&status) {
                let text = response.text().unwrap_or_default();
                return Err(self.map_status(status, &text, &token));
            }
            Ok(response)
        })?;

        Ok(Box::new(AnthropicStream {
            reader: BufReader::new(outcome.value),
            state: StreamState::new(self.config.capabilities.usage_semantics.clone()),
        }))
    }
}

/// Merges system prompts and maps messages to the Messages API shape.
fn map_messages(messages: &[ChatMessage]) -> Result<(Option<String>, Vec<Value>), LlmError> {
    let mut system_parts = Vec::new();
    let mut mapped = Vec::new();
    let mut index = 0;

    while index < messages.len() {
        let message = &messages[index];
        match message.role {
            Role::System => {
                if let Some(content) = message.content.as_deref() {
                    if !content.trim().is_empty() {
                        system_parts.push(content.to_owned());
                    }
                }
                index += 1;
            }
            Role::User => {
                if let Some(content) = message.content.as_deref().filter(|text| !text.is_empty()) {
                    mapped.push(json!({
                        "role": "user",
                        "content": [{ "type": "text", "text": content }],
                    }));
                }
                index += 1;
            }
            Role::Assistant => {
                let blocks = assistant_blocks(message)?;
                if !blocks.is_empty() {
                    mapped.push(json!({ "role": "assistant", "content": blocks }));
                }
                index += 1;
            }
            Role::Tool => {
                let mut blocks = Vec::new();
                while index < messages.len() && messages[index].role == Role::Tool {
                    let tool = &messages[index];
                    let call_id = tool
                        .tool_call_id
                        .as_deref()
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| {
                            LlmError::configuration("tool message is missing tool_call_id")
                        })?;
                    blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": call_id,
                        "content": tool.content.as_deref().unwrap_or(""),
                    }));
                    index += 1;
                }
                mapped.push(json!({ "role": "user", "content": blocks }));
            }
        }
    }

    if mapped.is_empty() {
        return Err(LlmError::configuration(
            "anthropic request requires at least one non-system message",
        ));
    }

    let system = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n\n"))
    };
    Ok((system, mapped))
}

fn assistant_blocks(message: &ChatMessage) -> Result<Vec<Value>, LlmError> {
    let mut blocks = Vec::new();
    if let Some(content) = message.content.as_deref().filter(|text| !text.is_empty()) {
        blocks.push(json!({ "type": "text", "text": content }));
    }
    for call in &message.tool_calls {
        if call.id.is_empty() || call.name.is_empty() {
            return Err(LlmError::configuration(
                "assistant tool call is missing its id or name",
            ));
        }
        let input = parse_tool_arguments(&call.arguments)?;
        blocks.push(json!({
            "type": "tool_use",
            "id": call.id,
            "name": call.name,
            "input": input,
        }));
    }
    Ok(blocks)
}

fn parse_tool_arguments(arguments: &str) -> Result<Value, LlmError> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    let value: Value = serde_json::from_str(arguments)
        .map_err(|_| LlmError::parse("tool call arguments are not valid JSON", false))?;
    if !value.is_object() {
        return Err(LlmError::parse(
            "tool call arguments must be a JSON object",
            false,
        ));
    }
    Ok(value)
}

/// Maps Anthropic usage fields onto the P6 [`Usage`] contract.
fn usage_from_json(value: &Value, semantics: &str) -> Usage {
    let field = |name: &str| value.get(name).and_then(Value::as_u64).unwrap_or(0);
    Usage {
        input_tokens: field("input_tokens"),
        cached_input_tokens: field("cache_read_input_tokens"),
        cache_write_input_tokens: field("cache_creation_input_tokens"),
        output_tokens: field("output_tokens"),
        reasoning_tokens: 0,
        semantics: semantics.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// SSE state machine
// ---------------------------------------------------------------------------

#[derive(Default)]
struct UsageAccumulator {
    input_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
    output_tokens: u64,
    seen: bool,
}

impl UsageAccumulator {
    fn merge(&mut self, value: &Value) {
        let mut any = false;
        if let Some(value) = value.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = value;
            any = true;
        }
        if let Some(value) = value.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cached_input_tokens = value;
            any = true;
        }
        if let Some(value) = value
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
        {
            self.cache_write_input_tokens = value;
            any = true;
        }
        if let Some(value) = value.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = value;
            any = true;
        }
        self.seen |= any;
    }

    fn to_usage(&self, semantics: &str) -> Option<Usage> {
        self.seen.then(|| Usage {
            input_tokens: self.input_tokens,
            cached_input_tokens: self.cached_input_tokens,
            cache_write_input_tokens: self.cache_write_input_tokens,
            output_tokens: self.output_tokens,
            reasoning_tokens: 0,
            semantics: semantics.to_owned(),
        })
    }
}

struct ToolBlock {
    sequence: u32,
    initial_input: Value,
    partial_json: String,
}

/// Protocol state for one streamed message.
///
/// Kept separate from the HTTP reader so request/event mapping can be unit
/// tested without a server.
struct StreamState {
    semantics: String,
    queue: VecDeque<Result<StreamEvent, LlmError>>,
    tools: BTreeMap<u32, ToolBlock>,
    next_tool_index: u32,
    usage: UsageAccumulator,
    finish_reason: Option<String>,
    done: bool,
    emitted: bool,
}

impl StreamState {
    fn new(semantics: String) -> Self {
        Self {
            semantics,
            queue: VecDeque::new(),
            tools: BTreeMap::new(),
            next_tool_index: 0,
            usage: UsageAccumulator::default(),
            finish_reason: None,
            done: false,
            emitted: false,
        }
    }

    fn feed_data(&mut self, data: &str) -> Result<(), LlmError> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.finish_stream();
            return Ok(());
        }

        let value: Value = serde_json::from_str(data).map_err(|err| {
            let retryable = err.is_eof() && !self.emitted;
            LlmError::parse(format!("invalid Anthropic SSE event: {err}"), retryable)
        })?;

        match value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "message_start" => {
                if let Some(usage) = value
                    .pointer("/message/usage")
                    .filter(|usage| usage.is_object())
                {
                    self.usage.merge(usage);
                }
            }
            "content_block_start" => self.content_block_start(&value)?,
            "content_block_delta" => self.content_block_delta(&value),
            "content_block_stop" => self.content_block_stop(&value),
            "message_delta" => {
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.finish_reason = Some(reason.to_owned());
                }
                if let Some(usage) = value.get("usage").filter(|usage| usage.is_object()) {
                    self.usage.merge(usage);
                }
            }
            "message_stop" => self.finish_stream(),
            "ping" => {}
            "error" => {
                let error = value.get("error");
                let error_type = error
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let message = error
                    .map(stream_error_message)
                    .unwrap_or_else(|| "unknown provider error".to_owned());
                let retryable = error_type == "overloaded_error" && !self.emitted;
                self.done = true;
                return Err(LlmError {
                    kind: LlmErrorKind::Other,
                    retryable,
                    status: None,
                    message: format!("provider stream error: {}", truncate_message(&message)),
                });
            }
            _ => {}
        }

        Ok(())
    }

    fn content_block_start(&mut self, value: &Value) -> Result<(), LlmError> {
        let index = content_index(value);
        let block = value.get("content_block").unwrap_or(&Value::Null);
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    if !text.is_empty() {
                        self.push_text(text);
                    }
                }
            }
            Some("tool_use") => {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| {
                        LlmError::parse("tool_use content block is missing its id", false)
                    })?;
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| {
                        LlmError::parse("tool_use content block is missing its name", false)
                    })?;
                let initial_input = block.get("input").cloned().unwrap_or_else(|| json!({}));

                let sequence = self.next_tool_index;
                self.next_tool_index = self.next_tool_index.saturating_add(1);
                self.tools.insert(
                    index,
                    ToolBlock {
                        sequence,
                        initial_input,
                        partial_json: String::new(),
                    },
                );
                self.emitted = true;
                self.queue.push_back(Ok(StreamEvent::ToolCallDelta {
                    index: sequence,
                    id: Some(id.to_owned()),
                    name: Some(name.to_owned()),
                    arguments_delta: String::new(),
                }));
            }
            _ => {}
        }
        Ok(())
    }

    fn content_block_delta(&mut self, value: &Value) {
        let index = content_index(value);
        let delta = value.get("delta").unwrap_or(&Value::Null);
        match delta.get("type").and_then(Value::as_str) {
            Some("text_delta") => {
                if let Some(text) = delta.get("text").and_then(Value::as_str) {
                    if !text.is_empty() {
                        self.push_text(text);
                    }
                }
            }
            Some("input_json_delta") => {
                let Some(tool) = self.tools.get_mut(&index) else {
                    return;
                };
                let partial = delta
                    .get("partial_json")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if partial.is_empty() {
                    return;
                }
                tool.partial_json.push_str(partial);
                let sequence = tool.sequence;
                self.emitted = true;
                self.queue.push_back(Ok(StreamEvent::ToolCallDelta {
                    index: sequence,
                    id: None,
                    name: None,
                    arguments_delta: partial.to_owned(),
                }));
            }
            _ => {}
        }
    }

    fn content_block_stop(&mut self, value: &Value) {
        let index = content_index(value);
        let Some(tool) = self.tools.remove(&index) else {
            return;
        };
        if tool.partial_json.is_empty() {
            self.emitted = true;
            self.queue.push_back(Ok(StreamEvent::ToolCallDelta {
                index: tool.sequence,
                id: None,
                name: None,
                arguments_delta: initial_arguments(&tool.initial_input),
            }));
        }
    }

    fn push_text(&mut self, text: &str) {
        self.emitted = true;
        self.queue.push_back(Ok(StreamEvent::TextDelta {
            text: text.to_owned(),
        }));
    }

    fn finish_stream(&mut self) {
        if self.done {
            return;
        }
        if let Some(usage) = self.usage.to_usage(&self.semantics) {
            self.queue.push_back(Ok(StreamEvent::Usage(usage)));
        }
        self.queue.push_back(Ok(StreamEvent::Done {
            finish_reason: self.finish_reason.take(),
        }));
        self.done = true;
    }
}

fn content_index(value: &Value) -> u32 {
    value
        .get("index")
        .and_then(Value::as_u64)
        .map(|index| u32::try_from(index).unwrap_or(u32::MAX))
        .unwrap_or(0)
}

fn initial_arguments(input: &Value) -> String {
    if input.is_null() {
        return "{}".to_owned();
    }
    serde_json::to_string(input).unwrap_or_else(|_| "{}".to_owned())
}

fn stream_error_message(error: &Value) -> String {
    if let Some(message) = error.get("message").and_then(Value::as_str) {
        message.to_owned()
    } else if let Some(message) = error.as_str() {
        message.to_owned()
    } else {
        "unknown provider error".to_owned()
    }
}

struct AnthropicStream {
    reader: BufReader<reqwest::blocking::Response>,
    state: StreamState,
}

impl Iterator for AnthropicStream {
    type Item = Result<StreamEvent, LlmError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.state.queue.pop_front() {
                return Some(item);
            }
            if self.state.done {
                return None;
            }

            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => {
                    self.state.done = true;
                    return Some(Err(stream_error(
                        LlmErrorKind::Transport,
                        "stream ended before message_stop",
                    )));
                }
                Ok(_) => match parse_line(&line) {
                    SseLine::Data(payload) => {
                        if let Err(error) = self.state.feed_data(&payload) {
                            self.state.done = true;
                            let retryable = error.retryable && !self.state.emitted;
                            return Some(Err(LlmError { retryable, ..error }));
                        }
                    }
                    SseLine::Done => self.state.finish_stream(),
                    SseLine::Comment | SseLine::Empty | SseLine::Ignored => {}
                },
                Err(error) => {
                    self.state.done = true;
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

fn truncate_message(message: &str) -> String {
    let mut truncated: String = message.chars().take(MAX_ERROR_BODY_CHARS).collect();
    if message.chars().count() > MAX_ERROR_BODY_CHARS {
        truncated.push_str("...");
    }
    truncated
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

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use tiny_http::{Header, Response, Server, StatusCode};

    use super::*;
    use crate::adapter::ModelAdapter;
    use crate::retry::{RecordingSleeper, RetryPolicy, StaticToken};
    use crate::types::{PriceTable, ToolSchema};

    // -----------------------------------------------------------------------
    // Fixtures
    // -----------------------------------------------------------------------

    fn caps() -> AdapterCapabilities {
        AdapterCapabilities {
            streaming: true,
            tool_calls: true,
            vision: false,
            context_window: 200_000,
            max_input_tokens: 200_000,
            max_output_tokens: 4_096,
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

    fn config(base_url: &str) -> Config {
        Config {
            id: "anthropic".to_owned(),
            base_url: base_url.to_owned(),
            model: "claude-sonnet-4".to_owned(),
            capabilities: caps(),
            retry_policy: RetryPolicy::default(),
            timeout: Duration::from_secs(5),
            stream_idle_timeout: Duration::from_secs(5),
        }
    }

    fn build_adapter(base_url: &str) -> AnthropicAdapter {
        AnthropicAdapter::new(
            config(base_url),
            Arc::new(StaticToken::new("test-key")),
            Arc::new(RecordingSleeper::new()),
        )
        .expect("build adapter")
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

    fn assistant_with_call(text: &str, id: &str, name: &str, arguments: &str) -> ChatMessage {
        ChatMessage {
            role: Role::Assistant,
            content: Some(text.to_owned()),
            tool_calls: vec![ToolCall::new(id, name, arguments)],
            tool_call_id: None,
        }
    }

    fn response_json() -> String {
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4",
            "content": [
                { "type": "text", "text": "Hi" },
                { "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "path": "a.txt" } }
            ],
            "stop_reason": "tool_use",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 5,
                "cache_creation_input_tokens": 2,
                "cache_read_input_tokens": 3
            }
        })
        .to_string()
    }

    // -----------------------------------------------------------------------
    // Request mapping
    // -----------------------------------------------------------------------

    #[test]
    fn request_body_merges_system_tool_use_and_tool_results() {
        let adapter = build_adapter("http://127.0.0.1:9");
        let request = ChatRequest::new(
            "claude-sonnet-4",
            vec![
                ChatMessage::system("first system"),
                ChatMessage::user("hello"),
                assistant_with_call("checking", "toolu_1", "read_file", r#"{"path":"a.txt"}"#),
                ChatMessage::tool("toolu_1", "file contents"),
                ChatMessage::tool("toolu_2", "other contents"),
                ChatMessage::system("second system"),
            ],
        )
        .with_tools(vec![tool_schema()])
        .with_temperature(0.2)
        .with_max_tokens(512);

        let body = adapter.request_body(&request, false).expect("body");

        assert_eq!(body["model"], json!("claude-sonnet-4"));
        assert_eq!(body["max_tokens"], json!(512));
        assert!(
            (body["temperature"].as_f64().expect("temperature") - 0.2).abs() < 1e-6,
            "temperature should round-trip approximately"
        );
        assert_eq!(body["stream"], json!(false));
        assert_eq!(body["system"], json!("first system\n\nsecond system"));

        let messages = body["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 3);
        assert_eq!(
            messages[0],
            json!({"role": "user", "content": [{"type": "text", "text": "hello"}]})
        );
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_eq!(
            messages[1]["content"][0],
            json!({"type": "text", "text": "checking"})
        );
        assert_eq!(
            messages[1]["content"][1],
            json!({
                "type": "tool_use",
                "id": "toolu_1",
                "name": "read_file",
                "input": {"path": "a.txt"}
            })
        );
        assert_eq!(
            messages[2],
            json!({
                "role": "user",
                "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": "file contents"},
                    {"type": "tool_result", "tool_use_id": "toolu_2", "content": "other contents"}
                ]
            })
        );

        assert_eq!(body["tools"][0]["name"], json!("read_file"));
        assert_eq!(body["tools"][0]["description"], json!("Read a file"));
        assert_eq!(body["tools"][0]["input_schema"]["type"], json!("object"));
    }

    #[test]
    fn request_body_defaults_max_tokens_to_capabilities() {
        let adapter = build_adapter("http://127.0.0.1:9");
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]);
        let body = adapter.request_body(&request, true).expect("body");
        assert_eq!(body["max_tokens"], json!(4_096));
        assert_eq!(body["stream"], json!(true));
        assert!(body.get("tools").is_none());
        assert!(body.get("system").is_none());
    }

    #[test]
    fn empty_tool_arguments_map_to_an_empty_object() {
        let adapter = build_adapter("http://127.0.0.1:9");
        let request = ChatRequest::new(
            "m",
            vec![
                ChatMessage::user("hi"),
                assistant_with_call("", "toolu_1", "no_args", ""),
            ],
        );
        let body = adapter.request_body(&request, false).expect("body");
        assert_eq!(
            body["messages"][1]["content"][0],
            json!({"type": "tool_use", "id": "toolu_1", "name": "no_args", "input": {}})
        );
    }

    #[test]
    fn invalid_tool_arguments_are_rejected_without_echoing_them() {
        let adapter = build_adapter("http://127.0.0.1:9");
        for arguments in ["not json", "[]", "42"] {
            let request = ChatRequest::new(
                "m",
                vec![
                    ChatMessage::user("hi"),
                    assistant_with_call("", "toolu_1", "read_file", arguments),
                ],
            );
            let error = adapter
                .request_body(&request, false)
                .expect_err("invalid arguments must fail");
            assert_eq!(error.kind, LlmErrorKind::Parse);
            assert!(!error.retryable);
            assert!(!error.message.contains(arguments));
        }
    }

    #[test]
    fn tool_message_without_call_id_is_rejected() {
        let adapter = build_adapter("http://127.0.0.1:9");
        let request = ChatRequest::new(
            "m",
            vec![
                ChatMessage::user("hi"),
                ChatMessage {
                    role: Role::Tool,
                    content: Some("result".to_owned()),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ],
        );
        let error = adapter
            .request_body(&request, false)
            .expect_err("missing id must fail");
        assert_eq!(error.kind, LlmErrorKind::Configuration);
    }

    #[test]
    fn system_only_requests_are_rejected() {
        let adapter = build_adapter("http://127.0.0.1:9");
        let request = ChatRequest::new("m", vec![ChatMessage::system("only system")]);
        assert_eq!(
            adapter.request_body(&request, false).unwrap_err().kind,
            LlmErrorKind::Configuration
        );
    }

    #[test]
    fn missing_model_is_rejected() {
        let mut config = config("http://127.0.0.1:9");
        config.model = String::new();
        let adapter = AnthropicAdapter::new(
            config,
            Arc::new(StaticToken::new("test-key")),
            Arc::new(RecordingSleeper::new()),
        )
        .expect("adapter builds");
        let request = ChatRequest::new("", vec![ChatMessage::user("hi")]);
        assert_eq!(
            adapter.request_body(&request, false).unwrap_err().kind,
            LlmErrorKind::Configuration
        );
    }

    #[test]
    fn constructor_requires_streaming_and_tool_capabilities() {
        let mut no_streaming = config("http://127.0.0.1:9");
        no_streaming.capabilities.streaming = false;
        assert_eq!(
            AnthropicAdapter::new(
                no_streaming,
                Arc::new(StaticToken::new("k")),
                Arc::new(RecordingSleeper::new()),
            )
            .unwrap_err()
            .kind,
            LlmErrorKind::Configuration
        );

        let mut no_tools = config("http://127.0.0.1:9");
        no_tools.capabilities.tool_calls = false;
        assert_eq!(
            AnthropicAdapter::new(
                no_tools,
                Arc::new(StaticToken::new("k")),
                Arc::new(RecordingSleeper::new()),
            )
            .unwrap_err()
            .kind,
            LlmErrorKind::Configuration
        );

        let mut no_base_url = config("http://127.0.0.1:9");
        no_base_url.base_url = String::new();
        assert!(AnthropicAdapter::new(
            no_base_url,
            Arc::new(StaticToken::new("k")),
            Arc::new(RecordingSleeper::new()),
        )
        .is_err());
    }

    #[test]
    fn constructor_forces_anthropic_usage_semantics() {
        let adapter = build_adapter("http://127.0.0.1:9");
        assert_eq!(adapter.capabilities().usage_semantics, USAGE_SEMANTICS);
        assert_eq!(adapter.id(), "anthropic");
    }

    // -----------------------------------------------------------------------
    // Response mapping
    // -----------------------------------------------------------------------

    #[test]
    fn non_stream_response_maps_content_tools_stop_and_usage() {
        let adapter = build_adapter("http://127.0.0.1:9");
        let response = adapter
            .parse_response(json!({
                "content": [
                    {"type": "text", "text": "Hello "},
                    {"type": "thinking", "thinking": "ignored"},
                    {"type": "text", "text": "world"},
                    {"type": "tool_use", "id": "toolu_1", "name": "read_file",
                     "input": {"path": "a.txt", "limit": 2}}
                ],
                "stop_reason": "tool_use",
                "usage": {
                    "input_tokens": 120,
                    "output_tokens": 45,
                    "cache_creation_input_tokens": 30,
                    "cache_read_input_tokens": 12
                }
            }))
            .expect("parse response");

        assert_eq!(response.text, "Hello world");
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(response.tool_calls[0].id, "toolu_1");
        assert_eq!(response.tool_calls[0].name, "read_file");
        assert_eq!(
            serde_json::from_str::<Value>(&response.tool_calls[0].arguments).unwrap(),
            json!({"path": "a.txt", "limit": 2})
        );
        assert_eq!(response.finish_reason.as_deref(), Some("tool_use"));
        assert_eq!(
            response.usage,
            Some(Usage {
                input_tokens: 120,
                cached_input_tokens: 12,
                cache_write_input_tokens: 30,
                output_tokens: 45,
                reasoning_tokens: 0,
                semantics: USAGE_SEMANTICS.to_owned(),
            })
        );
    }

    #[test]
    fn response_without_content_is_rejected() {
        let adapter = build_adapter("http://127.0.0.1:9");
        let error = adapter
            .parse_response(json!({"stop_reason": "end_turn"}))
            .expect_err("missing content");
        assert_eq!(error.kind, LlmErrorKind::Parse);
    }

    #[test]
    fn usage_defaults_missing_cache_fields_to_zero() {
        let usage = usage_from_json(&json!({"input_tokens": 7}), USAGE_SEMANTICS);
        assert_eq!(
            usage,
            Usage {
                input_tokens: 7,
                cached_input_tokens: 0,
                cache_write_input_tokens: 0,
                output_tokens: 0,
                reasoning_tokens: 0,
                semantics: USAGE_SEMANTICS.to_owned(),
            }
        );
    }

    // -----------------------------------------------------------------------
    // Stream state machine (no IO)
    // -----------------------------------------------------------------------

    fn feed(state: &mut StreamState, value: Value) {
        state
            .feed_data(&value.to_string())
            .expect("event should parse");
    }

    fn drain(state: &mut StreamState) -> Vec<StreamEvent> {
        state
            .queue
            .drain(..)
            .map(|event| event.expect("event should succeed"))
            .collect()
    }

    #[test]
    fn stream_state_aggregates_text_tool_usage_and_done() {
        let mut state = StreamState::new(USAGE_SEMANTICS.to_owned());
        feed(
            &mut state,
            json!({"type": "message_start", "message": {"usage": {
                "input_tokens": 25, "output_tokens": 1,
                "cache_creation_input_tokens": 5, "cache_read_input_tokens": 7
            }}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": ""}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "Hel"}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "lo"}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_stop", "index": 0}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_start", "index": 1,
                   "content_block": {"type": "tool_use", "id": "toolu_1",
                                     "name": "read_file", "input": {}}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "input_json_delta", "partial_json": "{\"path\":"}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "input_json_delta", "partial_json": "\"a.txt\"}"}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_stop", "index": 1}),
        );
        feed(&mut state, json!({"type": "ping"}));
        feed(&mut state, json!({"type": "future_event", "payload": true}));
        feed(
            &mut state,
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                   "usage": {"output_tokens": 15}}),
        );
        feed(&mut state, json!({"type": "message_stop"}));

        let events = drain(&mut state);
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta {
                    text: "Hel".to_owned()
                },
                StreamEvent::TextDelta {
                    text: "lo".to_owned()
                },
                StreamEvent::ToolCallDelta {
                    index: 0,
                    id: Some("toolu_1".to_owned()),
                    name: Some("read_file".to_owned()),
                    arguments_delta: String::new(),
                },
                StreamEvent::ToolCallDelta {
                    index: 0,
                    id: None,
                    name: None,
                    arguments_delta: "{\"path\":".to_owned(),
                },
                StreamEvent::ToolCallDelta {
                    index: 0,
                    id: None,
                    name: None,
                    arguments_delta: "\"a.txt\"}".to_owned(),
                },
                StreamEvent::Usage(Usage {
                    input_tokens: 25,
                    cached_input_tokens: 7,
                    cache_write_input_tokens: 5,
                    output_tokens: 15,
                    reasoning_tokens: 0,
                    semantics: USAGE_SEMANTICS.to_owned(),
                }),
                StreamEvent::Done {
                    finish_reason: Some("tool_use".to_owned()),
                },
            ]
        );

        let arguments: String = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolCallDelta {
                    index: 0,
                    arguments_delta,
                    ..
                } => Some(arguments_delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(arguments, "{\"path\":\"a.txt\"}");
    }

    #[test]
    fn stream_state_completes_a_no_argument_tool_with_an_empty_object() {
        let mut state = StreamState::new(USAGE_SEMANTICS.to_owned());
        feed(
            &mut state,
            json!({"type": "content_block_start", "index": 2,
                   "content_block": {"type": "tool_use", "id": "toolu_9",
                                     "name": "list_dir", "input": {}}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_stop", "index": 2}),
        );
        feed(&mut state, json!({"type": "message_stop"}));

        let events = drain(&mut state);
        assert_eq!(
            events,
            vec![
                StreamEvent::ToolCallDelta {
                    index: 0,
                    id: Some("toolu_9".to_owned()),
                    name: Some("list_dir".to_owned()),
                    arguments_delta: String::new(),
                },
                StreamEvent::ToolCallDelta {
                    index: 0,
                    id: None,
                    name: None,
                    arguments_delta: "{}".to_owned(),
                },
                StreamEvent::Done {
                    finish_reason: None
                },
            ]
        );
    }

    #[test]
    fn stream_state_ignores_orphan_deltas_and_empty_text() {
        let mut state = StreamState::new(USAGE_SEMANTICS.to_owned());
        feed(
            &mut state,
            json!({"type": "content_block_delta", "index": 5,
                   "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
        );
        feed(
            &mut state,
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": ""}}),
        );
        assert!(drain(&mut state).is_empty());
    }

    #[test]
    fn stream_error_events_are_classified() {
        let mut state = StreamState::new(USAGE_SEMANTICS.to_owned());
        let error = state
            .feed_data(
                &json!({"type": "error", "error": {
                    "type": "overloaded_error", "message": "Overloaded"
                }})
                .to_string(),
            )
            .expect_err("overloaded must fail");
        assert_eq!(error.kind, LlmErrorKind::Other);
        assert!(error.retryable);
        assert!(error.message.contains("Overloaded"));

        let mut state = StreamState::new(USAGE_SEMANTICS.to_owned());
        let error = state
            .feed_data(
                &json!({"type": "error", "error": {
                    "type": "invalid_request_error", "message": "bad"
                }})
                .to_string(),
            )
            .expect_err("invalid request must fail");
        assert!(!error.retryable);
    }

    // -----------------------------------------------------------------------
    // HTTP integration (tiny_http)
    // -----------------------------------------------------------------------

    #[derive(Clone)]
    struct RecordedRequest {
        path: String,
        headers: Vec<(String, String)>,
        body: Value,
    }

    type Handler = Arc<dyn Fn(usize) -> (u16, String) + Send + Sync>;

    struct MockServer {
        addr: SocketAddr,
        hits: Arc<AtomicUsize>,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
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
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));

            let join = {
                let hits = Arc::clone(&hits);
                let requests = Arc::clone(&requests);
                let stop = Arc::clone(&stop);
                thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        match server.recv_timeout(Duration::from_millis(10)) {
                            Ok(Some(mut request)) => {
                                let hit = hits.fetch_add(1, Ordering::SeqCst);
                                let path = request.url().to_owned();
                                let headers = request
                                    .headers()
                                    .iter()
                                    .map(|header| {
                                        (
                                            header.field.as_str().as_str().to_ascii_lowercase(),
                                            header.value.as_str().to_owned(),
                                        )
                                    })
                                    .collect();
                                let mut raw = String::new();
                                let _ = request.as_reader().read_to_string(&mut raw);
                                let body = serde_json::from_str(&raw).unwrap_or(Value::Null);
                                requests.lock().expect("lock").push(RecordedRequest {
                                    path,
                                    headers,
                                    body,
                                });

                                let (status, payload) = handler(hit);
                                let response = Response::from_string(payload)
                                    .with_status_code(StatusCode(status))
                                    .with_header(
                                        Header::from_bytes("Content-Type", "application/json")
                                            .expect("valid content type"),
                                    );
                                let _ = request.respond(response);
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
                requests,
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
            self.requests.lock().expect("lock").clone()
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

    fn header<'a>(request: &'a RecordedRequest, name: &str) -> Option<&'a str> {
        request
            .headers
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn complete_posts_to_the_messages_endpoint_with_anthropic_headers() {
        let server = MockServer::start(Arc::new(|_hit| (200, response_json())));
        let adapter = build_adapter(&server.base_url());

        let response = adapter
            .complete(ChatRequest::new(
                "claude-sonnet-4",
                vec![ChatMessage::user("hi")],
            ))
            .expect("complete");

        assert_eq!(response.text, "Hi");
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(server.hits(), 1);

        let requests = server.requests();
        let request = &requests[0];
        assert_eq!(request.path, "/v1/messages");
        assert_eq!(header(request, "x-api-key"), Some("test-key"));
        assert_eq!(
            header(request, "anthropic-version"),
            Some(ANTHROPIC_VERSION)
        );
        assert!(header(request, "authorization").is_none());
        assert_eq!(request.body["model"], json!("claude-sonnet-4"));
        assert_eq!(request.body["stream"], json!(false));
        assert_eq!(request.body["max_tokens"], json!(4_096));
    }

    #[test]
    fn complete_maps_401_to_authentication_without_retrying() {
        let server = MockServer::start(Arc::new(|_hit| {
            (
                401,
                json!({"type": "error", "error": {
                    "type": "authentication_error", "message": "bad key test-key"
                }})
                .to_string(),
            )
        }));
        let sleeper = Arc::new(RecordingSleeper::new());
        let adapter = AnthropicAdapter::new(
            config(&server.base_url()),
            Arc::new(StaticToken::new("test-key")),
            Arc::clone(&sleeper) as Arc<dyn Sleeper>,
        )
        .expect("adapter");

        let error = adapter
            .complete(ChatRequest::new("m", vec![ChatMessage::user("hi")]))
            .expect_err("401 must fail");
        assert_eq!(error.kind, LlmErrorKind::Authentication);
        assert_eq!(error.status, Some(401));
        assert!(!error.retryable);
        assert!(error.message.contains("[redacted]"));
        assert!(!error.message.contains("test-key"));
        assert_eq!(server.hits(), 1);
        assert!(sleeper.recorded().is_empty());
    }

    #[test]
    fn complete_retries_429_then_succeeds() {
        let server = MockServer::start(Arc::new(|hit| {
            if hit == 0 {
                (
                    429,
                    json!({"type": "error", "error": {"message": "slow down"}}).to_string(),
                )
            } else {
                (200, response_json())
            }
        }));
        let sleeper = Arc::new(RecordingSleeper::new());
        let adapter = AnthropicAdapter::new(
            config(&server.base_url()),
            Arc::new(StaticToken::new("test-key")),
            Arc::clone(&sleeper) as Arc<dyn Sleeper>,
        )
        .expect("adapter");

        let response = adapter
            .complete(ChatRequest::new("m", vec![ChatMessage::user("hi")]))
            .expect("429 is retried");
        assert_eq!(response.text, "Hi");
        assert_eq!(server.hits(), 2);
        assert_eq!(sleeper.recorded(), vec![500]);
    }

    fn sse_script() -> String {
        let frames = [
            format!(
                "event: message_start\ndata: {}\n\n",
                json!({"type": "message_start", "message": {"usage": {
                    "input_tokens": 25, "output_tokens": 1,
                    "cache_creation_input_tokens": 5, "cache_read_input_tokens": 7
                }}})
            ),
            ": keep-alive\n\n".to_owned(),
            format!(
                "event: content_block_start\ndata: {}\n\n",
                json!({"type": "content_block_start", "index": 0,
                       "content_block": {"type": "text", "text": ""}})
            ),
            format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type": "content_block_delta", "index": 0,
                       "delta": {"type": "text_delta", "text": "Hel"}})
            ),
            format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type": "content_block_delta", "index": 0,
                       "delta": {"type": "text_delta", "text": "lo"}})
            ),
            format!(
                "event: content_block_stop\ndata: {}\n\n",
                json!({"type": "content_block_stop", "index": 0})
            ),
            format!(
                "event: content_block_start\ndata: {}\n\n",
                json!({"type": "content_block_start", "index": 1,
                       "content_block": {"type": "tool_use", "id": "toolu_1",
                                         "name": "read_file", "input": {}}})
            ),
            format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type": "content_block_delta", "index": 1,
                       "delta": {"type": "input_json_delta", "partial_json": "{\"path\":"}})
            ),
            format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type": "content_block_delta", "index": 1,
                       "delta": {"type": "input_json_delta", "partial_json": "\"a.txt\"}"}})
            ),
            format!(
                "event: content_block_stop\ndata: {}\n\n",
                json!({"type": "content_block_stop", "index": 1})
            ),
            format!(
                "event: message_delta\ndata: {}\n\n",
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                       "usage": {"output_tokens": 15}})
            ),
            format!(
                "event: message_stop\ndata: {}\n\n",
                json!({"type": "message_stop"})
            ),
        ];
        frames.concat()
    }

    #[test]
    fn stream_reads_sse_and_aggregates_events() {
        let script = sse_script();
        let server = MockServer::start(Arc::new(move |_hit| (200, script.clone())));
        let adapter = build_adapter(&server.base_url());

        let events = adapter
            .stream(ChatRequest::new("m", vec![ChatMessage::user("hi")]))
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

        let arguments: String = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolCallDelta {
                    arguments_delta, ..
                } => Some(arguments_delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(arguments, "{\"path\":\"a.txt\"}");

        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::Usage(Usage {
                input_tokens: 25,
                cached_input_tokens: 7,
                cache_write_input_tokens: 5,
                output_tokens: 15,
                semantics,
                ..
            }) if semantics == USAGE_SEMANTICS
        )));
        assert_eq!(
            events.last(),
            Some(&StreamEvent::Done {
                finish_reason: Some("tool_use".to_owned())
            })
        );

        let request = &server.requests()[0];
        assert_eq!(request.path, "/v1/messages");
        assert_eq!(request.body["stream"], json!(true));
    }

    #[test]
    fn stream_retries_429_before_content() {
        let script = format!(
            "event: message_start\ndata: {}\n\n\
             event: content_block_start\ndata: {}\n\n\
             event: content_block_delta\ndata: {}\n\n\
             event: content_block_stop\ndata: {}\n\n\
             event: message_delta\ndata: {}\n\n\
             event: message_stop\ndata: {}\n\n",
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 3}}}),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "hi"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                   "usage": {"output_tokens": 2}}),
            json!({"type": "message_stop"}),
        );
        let server = MockServer::start(Arc::new(move |hit| {
            if hit == 0 {
                (
                    429,
                    json!({"type": "error", "error": {"message": "slow"}}).to_string(),
                )
            } else {
                (200, script.clone())
            }
        }));
        let sleeper = Arc::new(RecordingSleeper::new());
        let adapter = AnthropicAdapter::new(
            config(&server.base_url()),
            Arc::new(StaticToken::new("test-key")),
            Arc::clone(&sleeper) as Arc<dyn Sleeper>,
        )
        .expect("adapter");

        let events = adapter
            .stream(ChatRequest::new("m", vec![ChatMessage::user("hi")]))
            .expect("stream opens after retry")
            .collect::<Result<Vec<_>, _>>()
            .expect("stream completes");

        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta {
                    text: "hi".to_owned()
                },
                StreamEvent::Usage(Usage {
                    input_tokens: 3,
                    cached_input_tokens: 0,
                    cache_write_input_tokens: 0,
                    output_tokens: 2,
                    reasoning_tokens: 0,
                    semantics: USAGE_SEMANTICS.to_owned(),
                }),
                StreamEvent::Done {
                    finish_reason: Some("end_turn".to_owned()),
                },
            ]
        );
        assert_eq!(server.hits(), 2);
        assert_eq!(sleeper.recorded(), vec![500]);
    }
}

//! OpenAI 兼容 SSE 解析（decision 0006 §6）。
//!
//! 本模块只把 SSE 文本行与 `data:` JSON 块转换成内部事件数据，不发起任何
//! IO、不读取凭证。传输、握手与重试由 [`crate::adapter`] 负责。
//!
//! P6 仅支持 OpenAI Chat Completions 的常规形状：一个事件一行 `data:`，
//! 每行是一个完整 JSON 对象。SSE 规范中的多行 `data:` 合并不在本阶段范围内
//! （OpenAI 兼容 provider 不产生该形状）。

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::types::{LlmError, LlmErrorKind, ToolCall, Usage};

/// 一行 SSE 的分类（decision 0006 §6）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseLine {
    /// `data:` 行携带的原始负载（不含 `data:` 前缀）。
    Data(String),
    /// `data: [DONE]` 终止标记。
    Done,
    /// 以 `:` 开头的注释行（keep-alive）。
    Comment,
    /// 空行（事件分隔符）。
    Empty,
    /// 其他字段（`event:` / `id:` / `retry:` 等）或无法识别的行。
    Ignored,
}

/// 分类一行 SSE 文本。
///
/// 行尾的 `\r` / `\n` 会被忽略，便于同时处理 CRLF 与 LF；`data:` 后至多
/// 一个前导空格按 SSE 规范剥离（负载本身不做 trim）。
#[must_use]
pub fn parse_line(line: &str) -> SseLine {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.is_empty() {
        return SseLine::Empty;
    }
    if line.starts_with(':') {
        return SseLine::Comment;
    }
    let Some((field, value)) = line.split_once(':') else {
        return SseLine::Ignored;
    };
    if field != "data" {
        return SseLine::Ignored;
    }
    let value = value.strip_prefix(' ').unwrap_or(value);
    if value.trim().is_empty() {
        return SseLine::Empty;
    }
    if value.trim() == "[DONE]" {
        SseLine::Done
    } else {
        SseLine::Data(value.to_owned())
    }
}

/// 单个工具调用分片（decision 0006 §6）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCallDelta {
    /// 工具调用序号；同一序号的分片属于同一个调用。
    pub index: u32,
    /// 首次分片携带的调用 id。
    pub id: Option<String>,
    /// 首次分片携带的工具名。
    pub name: Option<String>,
    /// 参数 JSON 文本增量。
    pub arguments_delta: String,
}

/// 一个 `data:` JSON 块解析后的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChunkOutcome {
    /// 是否为 `[DONE]` 终止标记。
    pub done: bool,
    /// 文本增量；空串不产生事件。
    pub text_delta: Option<String>,
    /// 工具调用增量。
    pub tool_call_deltas: Vec<ToolCallDelta>,
    /// provider 的结束原因（通常只在最后一个内容块出现）。
    pub finish_reason: Option<String>,
    /// 顶层用量；provider 未返回时为 `None`，不估算。
    pub usage: Option<Usage>,
}

impl ChunkOutcome {
    /// 是否没有任何可发布的内容（不含 `[DONE]`）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text_delta.is_none()
            && self.tool_call_deltas.is_empty()
            && self.finish_reason.is_none()
            && self.usage.is_none()
    }
}

/// 解析一个 `data:` 负载。
///
/// `[DONE]`、空负载返回空结果（`done` 为 `true` / 全空）；完整但非法 JSON
/// 返回不可重试 [`LlmErrorKind::Parse`]；JSON 在流截断处结束时
/// （[`serde_json::Error::is_eof`]）返回可重试解析错误，供上层在未发出内容
/// 前重连。
///
/// # Errors
///
/// - 非法或截断 JSON；
/// - provider 在流内返回 `{"error": ...}` 对象。
pub fn parse_chunk(data: &str, usage_semantics: &str) -> Result<ChunkOutcome, LlmError> {
    let data = data.trim();
    if data.is_empty() {
        return Ok(ChunkOutcome::default());
    }
    if data == "[DONE]" {
        return Ok(ChunkOutcome {
            done: true,
            ..ChunkOutcome::default()
        });
    }

    let chunk: WireChunk = serde_json::from_str(data).map_err(|err| {
        let retryable = err.is_eof();
        LlmError::parse(format!("invalid SSE chunk: {err}"), retryable)
    })?;

    if let Some(error) = chunk.error {
        return Err(LlmError::new(
            LlmErrorKind::Other,
            format!("provider stream error: {}", error_message(&error)),
        ));
    }

    let mut outcome = ChunkOutcome::default();
    if let Some(choice) = chunk.choices.into_iter().next() {
        if let Some(content) = choice.delta.content {
            if !content.is_empty() {
                outcome.text_delta = Some(content);
            }
        }
        outcome.finish_reason = choice.finish_reason;
        outcome
            .tool_call_deltas
            .extend(choice.delta.tool_calls.into_iter().map(ToolCallDelta::from));
    }
    if let Some(usage) = chunk.usage {
        outcome.usage = Some(usage_from_json(&usage, usage_semantics));
    }
    Ok(outcome)
}

/// 从 OpenAI 兼容的 `usage` JSON 对象提取用量（decision 0006 §7）。
///
/// `input_tokens` 取 `prompt_tokens`（含缓存命中）；缓存命中取
/// `prompt_tokens_details.cached_tokens`，推理 token 取
/// `completion_tokens_details.reasoning_tokens`。OpenAI Chat Completions
/// 不区分缓存写入，`cache_write_input_tokens` 恒为 0。缺失字段按 0 处理，
/// 不做估算。
#[must_use]
pub fn usage_from_json(value: &Value, usage_semantics: &str) -> Usage {
    let field = |name: &str| value.get(name).and_then(Value::as_u64).unwrap_or(0);
    Usage {
        input_tokens: field("prompt_tokens"),
        cached_input_tokens: value
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cache_write_input_tokens: 0,
        output_tokens: field("completion_tokens"),
        reasoning_tokens: value
            .pointer("/completion_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        semantics: usage_semantics.to_owned(),
    }
}

/// 按 `index` 累积流式工具调用分片（decision 0006 §6）。
///
/// id / name 取首个非空值（后续分片重复或为空时不覆盖），`arguments`
/// 字符串按到达顺序拼接。`finish` 按 index 升序返回完整调用。
#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    calls: BTreeMap<u32, ToolCall>,
}

impl ToolCallAccumulator {
    /// 创建空累积器。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 合并一个分片。
    pub fn apply(&mut self, delta: &ToolCallDelta) {
        let call = self.calls.entry(delta.index).or_default();
        if call.id.is_empty() {
            if let Some(id) = delta.id.as_deref().filter(|id| !id.is_empty()) {
                call.id = id.to_owned();
            }
        }
        if call.name.is_empty() {
            if let Some(name) = delta.name.as_deref().filter(|name| !name.is_empty()) {
                call.name = name.to_owned();
            }
        }
        call.arguments.push_str(&delta.arguments_delta);
    }

    /// 合并一个解析结果中的全部工具调用分片。
    pub fn apply_chunk(&mut self, outcome: &ChunkOutcome) {
        for delta in &outcome.tool_call_deltas {
            self.apply(delta);
        }
    }

    /// 是否尚未收到任何分片。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// 已出现的工具调用数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.calls.len()
    }

    /// 取出累积完成的调用，按 index 升序排列。
    #[must_use]
    pub fn finish(self) -> Vec<ToolCall> {
        self.calls.into_values().collect()
    }
}

// ---------------------------------------------------------------------------
// provider 线格式（只取 P6 需要的字段，其余忽略）
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct WireChunk {
    #[serde(default)]
    choices: Vec<WireChoice>,
    #[serde(default)]
    usage: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct WireChoice {
    #[serde(default)]
    delta: WireDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WireDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<WireToolCall>,
}

#[derive(Debug, Deserialize)]
struct WireToolCall {
    #[serde(default)]
    index: u32,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<WireFunction>,
}

#[derive(Debug, Deserialize)]
struct WireFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

impl From<WireToolCall> for ToolCallDelta {
    fn from(call: WireToolCall) -> Self {
        let function = call.function;
        Self {
            index: call.index,
            id: call.id,
            name: function.as_ref().and_then(|function| function.name.clone()),
            arguments_delta: function
                .and_then(|function| function.arguments)
                .unwrap_or_default(),
        }
    }
}

fn error_message(value: &Value) -> String {
    if let Some(message) = value.get("message").and_then(Value::as_str) {
        message.to_owned()
    } else if let Some(message) = value.as_str() {
        message.to_owned()
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SEMANTICS: &str = "openai.chat.v1";

    #[test]
    fn line_classification_handles_control_and_unknown_lines() {
        assert_eq!(parse_line(""), SseLine::Empty);
        assert_eq!(parse_line("   "), SseLine::Ignored);
        assert_eq!(parse_line(": keep-alive"), SseLine::Comment);
        assert_eq!(parse_line("event: message"), SseLine::Ignored);
        assert_eq!(parse_line("id: 42"), SseLine::Ignored);
        assert_eq!(parse_line("retry: 1000"), SseLine::Ignored);
        assert_eq!(parse_line("data: [DONE]"), SseLine::Done);
        assert_eq!(parse_line("data:[DONE]"), SseLine::Done);
        assert_eq!(parse_line("data: [DONE]\r\n"), SseLine::Done);
        assert_eq!(
            parse_line("data: {\"choices\":[]}\r\n"),
            SseLine::Data("{\"choices\":[]}".to_owned())
        );
        assert_eq!(parse_line("data:   "), SseLine::Empty);
        assert_eq!(
            parse_line("data: {\"a\": 1}"),
            SseLine::Data("{\"a\": 1}".to_owned())
        );
    }

    #[test]
    fn text_chunk_extracts_content_and_finish_reason() {
        let outcome = parse_chunk(
            r#"{"id":"x","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":"Hel"},"finish_reason":null}]}"#,
            SEMANTICS,
        )
        .expect("valid chunk");
        assert_eq!(outcome.text_delta.as_deref(), Some("Hel"));
        assert_eq!(outcome.finish_reason, None);
        assert!(outcome.tool_call_deltas.is_empty());
        assert!(outcome.usage.is_none());

        let final_chunk = parse_chunk(
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
            SEMANTICS,
        )
        .expect("valid chunk");
        assert_eq!(final_chunk.finish_reason.as_deref(), Some("stop"));
        assert!(final_chunk.text_delta.is_none());
    }

    #[test]
    fn tool_call_fragments_accumulate_by_index() {
        let chunks = [
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_file","arguments":""}}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":"}}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_2","type":"function","function":{"name":"list_dir","arguments":"{}"}}]}}]}"#,
        ];
        let mut accumulator = ToolCallAccumulator::new();
        for chunk in chunks {
            let outcome = parse_chunk(chunk, SEMANTICS).expect("valid chunk");
            accumulator.apply_chunk(&outcome);
        }
        assert_eq!(accumulator.len(), 2);
        assert_eq!(
            accumulator.finish(),
            vec![
                ToolCall::new("call_1", "read_file", "{\"path\":\"a.txt\"}"),
                ToolCall::new("call_2", "list_dir", "{}"),
            ]
        );
    }

    #[test]
    fn tool_call_id_and_name_keep_first_non_empty_value() {
        let mut accumulator = ToolCallAccumulator::new();
        accumulator.apply(&ToolCallDelta {
            index: 3,
            id: Some(String::new()),
            name: Some(String::new()),
            arguments_delta: "{".to_owned(),
        });
        accumulator.apply(&ToolCallDelta {
            index: 3,
            id: Some("call_first".to_owned()),
            name: Some("grep".to_owned()),
            arguments_delta: "\"q\":1".to_owned(),
        });
        accumulator.apply(&ToolCallDelta {
            index: 3,
            id: Some("call_second".to_owned()),
            name: Some("other".to_owned()),
            arguments_delta: "}".to_owned(),
        });
        assert_eq!(
            accumulator.finish(),
            vec![ToolCall::new("call_first", "grep", "{\"q\":1}")]
        );
    }

    #[test]
    fn usage_is_extracted_from_openai_details() {
        let outcome = parse_chunk(
            r#"{"choices":[],"usage":{"prompt_tokens":120,"completion_tokens":45,"total_tokens":165,"prompt_tokens_details":{"cached_tokens":30},"completion_tokens_details":{"reasoning_tokens":10}}}"#,
            SEMANTICS,
        )
        .expect("valid usage chunk");
        assert_eq!(
            outcome.usage,
            Some(Usage {
                input_tokens: 120,
                cached_input_tokens: 30,
                cache_write_input_tokens: 0,
                output_tokens: 45,
                reasoning_tokens: 10,
                semantics: SEMANTICS.to_owned(),
            })
        );
        assert!(outcome.text_delta.is_none());
        assert!(outcome.finish_reason.is_none());
    }

    #[test]
    fn usage_from_json_defaults_missing_fields_to_zero() {
        let usage = usage_from_json(&json!({"prompt_tokens": 7}), SEMANTICS);
        assert_eq!(usage.input_tokens, 7);
        assert_eq!(usage.cached_input_tokens, 0);
        assert_eq!(usage.cache_write_input_tokens, 0);
        assert_eq!(usage.output_tokens, 0);
        assert_eq!(usage.reasoning_tokens, 0);
        assert_eq!(usage.semantics, SEMANTICS);
    }

    #[test]
    fn done_empty_and_comment_payloads_are_non_events() {
        let done = parse_chunk("[DONE]", SEMANTICS).expect("done is not an error");
        assert!(done.done);
        assert!(done.is_empty());

        let empty = parse_chunk("   ", SEMANTICS).expect("empty payload");
        assert_eq!(empty, ChunkOutcome::default());
        assert!(empty.is_empty());

        let no_fields = parse_chunk("{}", SEMANTICS).expect("object without known fields");
        assert_eq!(no_fields, ChunkOutcome::default());
        assert!(no_fields.is_empty());
    }

    #[test]
    fn truncated_json_is_retryable_parse_error() {
        let err = parse_chunk(r#"{"choices":[{"delta":{"content":"hel"#, SEMANTICS)
            .expect_err("truncated chunk must fail");
        assert_eq!(err.kind, LlmErrorKind::Parse);
        assert!(err.retryable);
    }

    #[test]
    fn complete_invalid_json_is_not_retryable() {
        for payload in ["not-json", "{oops}", "[1,2,3]", "null"] {
            let err = parse_chunk(payload, SEMANTICS).expect_err("invalid chunk must fail");
            assert_eq!(err.kind, LlmErrorKind::Parse, "payload {payload}");
            assert!(!err.retryable, "payload {payload}");
        }
    }

    #[test]
    fn provider_error_chunk_is_reported() {
        let err = parse_chunk(
            r#"{"error":{"message":"rate limited","type":"rate_limit"}}"#,
            SEMANTICS,
        )
        .expect_err("provider error must fail");
        assert_eq!(err.kind, LlmErrorKind::Other);
        assert!(!err.retryable);
        assert!(err.message.contains("rate limited"));
    }
}

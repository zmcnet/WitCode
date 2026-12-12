//! JSON-RPC 2.0 信封与 stdio 按行 framing（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! 客户端只生成单调递增的数字 id；服务端响应必须回显同一 id。stdio
//! framing 是一行一个 JSON 文档（`\n` 结尾，容忍 `\r\n`）；空行跳过。
//! 服务端主动发来的通知（无 id、有 method）在等待响应时被忽略；服务端
//! 主动发起的请求（有 id、有 method）暂不支持，按协议错误 fail-closed。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::McpError;

/// JSON-RPC 版本字符串。
pub const JSONRPC_VERSION: &str = "2.0";

/// 解析错误。
pub const PARSE_ERROR: i64 = -32700;
/// 非法请求。
pub const INVALID_REQUEST: i64 = -32600;
/// 方法不存在。
pub const METHOD_NOT_FOUND: i64 = -32601;
/// 参数非法。
pub const INVALID_PARAMS: i64 = -32602;
/// 服务端内部错误。
pub const INTERNAL_ERROR: i64 = -32603;

/// JSON-RPC 标准错误码分类；`-32000..=-32099` 为服务端自定义错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonRpcErrorKind {
    /// `-32700`。
    ParseError,
    /// `-32600`。
    InvalidRequest,
    /// `-32601`。
    MethodNotFound,
    /// `-32602`。
    InvalidParams,
    /// `-32603`。
    InternalError,
    /// `-32000..=-32099`。
    ServerError,
    /// 其它错误码。
    Unknown,
}

/// 把数字错误码映射到闭集分类。
pub const fn classify_code(code: i64) -> JsonRpcErrorKind {
    match code {
        PARSE_ERROR => JsonRpcErrorKind::ParseError,
        INVALID_REQUEST => JsonRpcErrorKind::InvalidRequest,
        METHOD_NOT_FOUND => JsonRpcErrorKind::MethodNotFound,
        INVALID_PARAMS => JsonRpcErrorKind::InvalidParams,
        INTERNAL_ERROR => JsonRpcErrorKind::InternalError,
        -32099..=-32000 => JsonRpcErrorKind::ServerError,
        _ => JsonRpcErrorKind::Unknown,
    }
}

/// JSON-RPC 错误对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    /// 错误码。
    pub code: i64,
    /// 错误消息。
    pub message: String,
    /// 可选结构化数据。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl JsonRpcError {
    /// 构造错误对象。
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
            extra: BTreeMap::new(),
        }
    }

    /// 闭集分类。
    pub const fn kind(&self) -> JsonRpcErrorKind {
        classify_code(self.code)
    }
}

/// JSON-RPC 请求（客户端 → 服务端）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    /// 固定为 `2.0`。
    pub jsonrpc: String,
    /// 单调递增的请求 id。
    pub id: u64,
    /// 方法名。
    pub method: String,
    /// 参数；`null` 时省略。
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl JsonRpcRequest {
    /// 构造请求。
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            method: method.into(),
            params,
            extra: BTreeMap::new(),
        }
    }
}

/// JSON-RPC 通知（无 id、无响应）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    /// 固定为 `2.0`。
    pub jsonrpc: String,
    /// 方法名。
    pub method: String,
    /// 参数；`null` 时省略。
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl JsonRpcNotification {
    /// 构造通知。
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            method: method.into(),
            params,
            extra: BTreeMap::new(),
        }
    }
}

/// JSON-RPC 响应（服务端 → 客户端）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    /// 固定为 `2.0`。
    pub jsonrpc: String,
    /// 回显的请求 id；通知响应可以为空，但本客户端不消费通知响应。
    #[serde(default)]
    pub id: Option<Value>,
    /// 成功结果。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// 错误对象。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl JsonRpcResponse {
    /// 构造成功响应。
    pub fn success(id: u64, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: Some(Value::from(id)),
            result: Some(result),
            error: None,
            extra: BTreeMap::new(),
        }
    }

    /// 构造错误响应。
    pub fn failure(id: u64, error: JsonRpcError) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: Some(Value::from(id)),
            result: None,
            error: Some(error),
            extra: BTreeMap::new(),
        }
    }
}

/// 把 JSON-RPC 错误映射为 [`McpError`]；`-32601` 保留为可匹配的分类。
pub fn map_rpc_error(method: &str, error: JsonRpcError) -> McpError {
    if error.code == METHOD_NOT_FOUND {
        McpError::MethodNotFound {
            method: method.to_string(),
        }
    } else {
        McpError::Rpc {
            code: error.code,
            message: error.message,
            data: error.data,
        }
    }
}

/// 编码一条 stdio framing 消息（JSON + `\n`）。
pub fn encode_line<T: Serialize>(message: &T) -> Result<Vec<u8>, McpError> {
    let mut encoded = serde_json::to_vec(message)?;
    encoded.push(b'\n');
    Ok(encoded)
}

/// 解码一行 stdio framing。
///
/// - 空行返回 [`McpError::Protocol`]（调用方应跳过空行后再调用）；
/// - 服务端通知（有 `method`、无 `id`）返回 `Ok(None)`；
/// - 服务端主动请求（有 `method`、有 `id`）返回协议错误；
/// - 响应必须是合法 JSON-RPC 2.0 且 result/error 二选一。
pub fn decode_line(line: &str) -> Result<Option<JsonRpcResponse>, McpError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(McpError::Protocol("empty JSON-RPC line".to_string()));
    }

    let value: Value = serde_json::from_str(trimmed)?;
    if value.get("method").is_some() {
        if value.get("id").is_none() {
            return Ok(None);
        }
        return Err(McpError::Protocol(
            "server-initiated JSON-RPC requests are not supported".to_string(),
        ));
    }

    let response: JsonRpcResponse = serde_json::from_value(value)?;
    validate_response(&response)?;
    Ok(Some(response))
}

/// 校验响应信封：版本、id 存在、result/error 恰好一个。
pub fn validate_response(response: &JsonRpcResponse) -> Result<(), McpError> {
    if response.jsonrpc != JSONRPC_VERSION {
        return Err(McpError::Protocol(format!(
            "unsupported JSON-RPC version {:?}; expected {:?}",
            response.jsonrpc, JSONRPC_VERSION
        )));
    }
    if response.id.is_none() {
        return Err(McpError::Protocol(
            "JSON-RPC response is missing an id".to_string(),
        ));
    }
    match (&response.result, &response.error) {
        (Some(_), None) | (None, Some(_)) => Ok(()),
        (Some(_), Some(_)) => Err(McpError::Protocol(
            "JSON-RPC response contains both result and error".to_string(),
        )),
        (None, None) => Err(McpError::Protocol(
            "JSON-RPC response contains neither result nor error".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn error_codes_classify_into_the_closed_set() {
        assert_eq!(classify_code(-32700), JsonRpcErrorKind::ParseError);
        assert_eq!(classify_code(-32600), JsonRpcErrorKind::InvalidRequest);
        assert_eq!(classify_code(-32601), JsonRpcErrorKind::MethodNotFound);
        assert_eq!(classify_code(-32602), JsonRpcErrorKind::InvalidParams);
        assert_eq!(classify_code(-32603), JsonRpcErrorKind::InternalError);
        assert_eq!(classify_code(-32001), JsonRpcErrorKind::ServerError);
        assert_eq!(classify_code(42), JsonRpcErrorKind::Unknown);
    }

    #[test]
    fn line_encoding_appends_a_newline_and_round_trips() {
        let request = JsonRpcRequest::new(7, "tools/list", json!({}));
        let line = encode_line(&request).expect("encode");
        assert_eq!(line.last(), Some(&b'\n'));

        let text = std::str::from_utf8(&line).expect("utf8");
        let decoded: Value = serde_json::from_str(text.trim()).expect("json");
        assert_eq!(decoded["id"], json!(7));
        assert_eq!(decoded["method"], json!("tools/list"));
        assert_eq!(decoded["jsonrpc"], json!("2.0"));
    }

    #[test]
    fn server_notifications_are_ignored_while_waiting() {
        let line = json!({"jsonrpc": "2.0", "method": "notifications/message"}).to_string();
        assert_eq!(decode_line(&line).expect("decode"), None);
    }

    #[test]
    fn server_requests_are_rejected() {
        let line =
            json!({"jsonrpc": "2.0", "id": 1, "method": "sampling/createMessage"}).to_string();
        let error = decode_line(&line).expect_err("server request must fail");
        assert!(matches!(error, McpError::Protocol(_)));
    }

    #[test]
    fn response_must_have_exactly_one_payload() {
        let both = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {},
            "error": {"code": -32603, "message": "boom"}
        })
        .to_string();
        assert!(matches!(
            decode_line(&both).expect_err("both payloads must fail"),
            McpError::Protocol(_)
        ));

        let neither = json!({"jsonrpc": "2.0", "id": 1}).to_string();
        assert!(matches!(
            decode_line(&neither).expect_err("missing payload must fail"),
            McpError::Protocol(_)
        ));
    }

    #[test]
    fn method_not_found_maps_to_a_typed_error() {
        let error = map_rpc_error("tools/list", JsonRpcError::new(METHOD_NOT_FOUND, "missing"));
        assert!(matches!(
            error,
            McpError::MethodNotFound { ref method } if method == "tools/list"
        ));

        let error = map_rpc_error("tools/list", JsonRpcError::new(INVALID_PARAMS, "bad"));
        assert!(matches!(
            error,
            McpError::Rpc {
                code: INVALID_PARAMS,
                ..
            }
        ));
    }
}

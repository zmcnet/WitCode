//! MCP 传输层：stdio 行 framing 与 HTTP POST（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! - [`McpTransport`] 是客户端唯一依赖的传输抽象；测试用内存 duplex
//!   transport 实现它，不需要真实进程。
//! - [`LineTransport`] 实现 stdio 的一行一个 JSON 文档 framing，包装任意
//!   `BufRead + Write`（真实宿主会把子进程 stdin/stdout 接进来）。
//! - [`HttpTransport`] 是 Streamable HTTP 的最小实现：每个 JSON-RPC 请求
//!   一次 `application/json` POST，响应体是单个 JSON-RPC 响应。
//!
//! 超时由 transport 自己执行：HTTP 交给 reqwest；内存 transport 用
//! `recv_timeout`；stdio 管道在标准库中没有可中断的读超时，宿主必须在
//! 进程层设置 deadline（本模块不伪造超时）。

use std::io::{BufRead, Write};
use std::time::Duration;

use super::error::McpError;
use super::jsonrpc::{
    decode_line, encode_line, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
};
use super::types::validate_http_url;

/// 传输抽象：一次请求/响应往返 + 单向通知。
///
/// `timeout` 由调用方给出；传输实现必须尽力在超时后返回
/// [`McpError::Timeout`]，无法中断的实现（stdio 管道）应在文档中说明。
pub trait McpTransport: Send {
    /// 发送请求并等待回显同一 id 的响应。
    fn roundtrip(
        &mut self,
        request: &JsonRpcRequest,
        timeout: Duration,
    ) -> Result<JsonRpcResponse, McpError>;

    /// 发送通知（无响应）。
    fn notify(
        &mut self,
        notification: &JsonRpcNotification,
        timeout: Duration,
    ) -> Result<(), McpError>;
}

/// stdio 行 framing transport。
///
/// 读取时跳过空行与服务端通知；服务端主动请求会返回协议错误。
#[derive(Debug)]
pub struct LineTransport<R, W> {
    reader: R,
    writer: W,
}

impl<R, W> LineTransport<R, W> {
    /// 包装已有的读写端；不启动进程。
    pub fn new(reader: R, writer: W) -> Self {
        Self { reader, writer }
    }

    /// 取回底层读写端。
    pub fn into_inner(self) -> (R, W) {
        (self.reader, self.writer)
    }
}

/// stdio transport 的别名：宿主把子进程 stdin/stdout 接给 [`LineTransport`]。
pub type StdioTransport<R, W> = LineTransport<R, W>;

impl<R, W> McpTransport for LineTransport<R, W>
where
    R: BufRead + Send,
    W: Write + Send,
{
    fn roundtrip(
        &mut self,
        request: &JsonRpcRequest,
        _timeout: Duration,
    ) -> Result<JsonRpcResponse, McpError> {
        let encoded = encode_line(request)?;
        self.writer.write_all(&encoded)?;
        self.writer.flush()?;

        loop {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line)?;
            if read == 0 {
                return Err(McpError::TransportClosed);
            }
            if line.trim().is_empty() {
                continue;
            }
            if let Some(response) = decode_line(&line)? {
                return Ok(response);
            }
        }
    }

    fn notify(
        &mut self,
        notification: &JsonRpcNotification,
        _timeout: Duration,
    ) -> Result<(), McpError> {
        let encoded = encode_line(notification)?;
        self.writer.write_all(&encoded)?;
        self.writer.flush()?;
        Ok(())
    }
}

/// Streamable HTTP 的最小 transport：JSON-RPC 消息作为独立 POST。
#[derive(Clone)]
pub struct HttpTransport {
    url: String,
    client: reqwest::blocking::Client,
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpTransport")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl HttpTransport {
    /// 构造 HTTP transport；只接受 http/https 且不内嵌凭据的 URL。
    pub fn new(url: impl Into<String>) -> Result<Self, McpError> {
        let url = url.into();
        validate_http_url(&url)?;
        let client = reqwest::blocking::Client::builder()
            .build()
            .map_err(|error| McpError::Http(error.to_string()))?;
        Ok(Self { url, client })
    }

    /// 目标 URL。
    pub fn url(&self) -> &str {
        &self.url
    }

    fn post(&self, body: &[u8], operation: &str, timeout: Duration) -> Result<Vec<u8>, McpError> {
        let response = self
            .client
            .post(&self.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/json")
            .timeout(timeout)
            .body(body.to_vec())
            .send()
            .map_err(|error| map_reqwest_error(error, operation, timeout))?;

        let status = response.status();
        if !status.is_success() {
            return Err(McpError::HttpStatus {
                status: status.as_u16(),
                url: sanitized_url(&self.url),
            });
        }

        response
            .bytes()
            .map(|bytes| bytes.to_vec())
            .map_err(|error| map_reqwest_error(error, operation, timeout))
    }
}

impl McpTransport for HttpTransport {
    fn roundtrip(
        &mut self,
        request: &JsonRpcRequest,
        timeout: Duration,
    ) -> Result<JsonRpcResponse, McpError> {
        let encoded = encode_line(request)?;
        let body = self.post(&encoded, &request.method, timeout)?;
        let text = String::from_utf8(body)
            .map_err(|error| McpError::Protocol(format!("HTTP body is not UTF-8: {error}")))?;
        match decode_line(&text)? {
            Some(response) => Ok(response),
            None => Err(McpError::Protocol(
                "HTTP response was a notification, expected a response".to_string(),
            )),
        }
    }

    fn notify(
        &mut self,
        notification: &JsonRpcNotification,
        timeout: Duration,
    ) -> Result<(), McpError> {
        let encoded = encode_line(notification)?;
        let _ = self.post(&encoded, "notification", timeout)?;
        Ok(())
    }
}

fn map_reqwest_error(error: reqwest::Error, operation: &str, timeout: Duration) -> McpError {
    if error.is_timeout() {
        McpError::Timeout {
            operation: operation.to_string(),
            timeout_ms: timeout_millis(timeout),
        }
    } else {
        // Drop the URL so a query-string token cannot reach error logs/audit.
        McpError::Http(error.without_url().to_string())
    }
}

/// 错误/日志中只保留 URL 的 scheme/authority/path，丢弃 query 与 fragment。
fn sanitized_url(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).to_string()
}

/// `Duration` → 毫秒（饱和到 `u64::MAX`）。
pub fn timeout_millis(timeout: Duration) -> u64 {
    u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor};
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::mcp::jsonrpc::JsonRpcResponse;

    #[test]
    fn line_transport_writes_one_line_and_reads_a_response() {
        let request = JsonRpcRequest::new(1, "tools/list", json!({}));
        let response = JsonRpcResponse::success(1, json!({"tools": []}));
        let mut encoded = serde_json::to_vec(&response).expect("encode response");
        encoded.push(b'\n');

        let mut writer = Vec::new();
        let reader = BufReader::new(Cursor::new(encoded));
        let mut transport = LineTransport::new(reader, &mut writer);

        let received = transport
            .roundtrip(&request, Duration::from_secs(1))
            .expect("roundtrip");
        assert_eq!(received, response);

        let written = String::from_utf8(writer).expect("utf8");
        assert!(written.ends_with('\n'));
        assert_eq!(written.lines().count(), 1);
        let sent: serde_json::Value = serde_json::from_str(written.trim()).expect("json");
        assert_eq!(sent["method"], json!("tools/list"));
    }

    #[test]
    fn line_transport_skips_notifications_before_the_response() {
        let request = JsonRpcRequest::new(1, "tools/list", json!({}));
        let notification = json!({"jsonrpc": "2.0", "method": "notifications/progress"});
        let response = json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": []}});
        let mut input = String::new();
        input.push_str(&notification.to_string());
        input.push('\n');
        input.push('\n');
        input.push_str(&response.to_string());
        input.push('\n');

        let mut writer = Vec::new();
        let reader = BufReader::new(Cursor::new(input.into_bytes()));
        let mut transport = LineTransport::new(reader, &mut writer);

        let received = transport
            .roundtrip(&request, Duration::from_secs(1))
            .expect("roundtrip");
        assert_eq!(received.id, Some(json!(1)));
    }

    #[test]
    fn line_transport_reports_closed_pipes() {
        let request = JsonRpcRequest::new(1, "tools/list", json!({}));
        let mut writer = Vec::new();
        let reader = BufReader::new(Cursor::new(Vec::new()));
        let mut transport = LineTransport::new(reader, &mut writer);

        let error = transport
            .roundtrip(&request, Duration::from_secs(1))
            .expect_err("closed pipe must fail");
        assert!(matches!(error, McpError::TransportClosed));
    }

    #[test]
    fn http_transport_rejects_invalid_urls_before_building_the_client() {
        for url in ["file:///tmp/mcp", "http://user:pass@example.com/mcp"] {
            assert!(
                HttpTransport::new(url).is_err(),
                "url {url:?} must be rejected"
            );
        }
    }

    #[test]
    fn timeout_millis_saturates_instead_of_wrapping() {
        assert_eq!(timeout_millis(Duration::from_millis(250)), 250);
    }

    #[test]
    fn error_urls_drop_query_and_fragment() {
        assert_eq!(
            sanitized_url("https://example.com/mcp?token=secret#frag"),
            "https://example.com/mcp"
        );
    }
}

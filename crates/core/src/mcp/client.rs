//! MCP 客户端：initialize / initialized / tools/list / tools/call（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! 客户端只负责 JSON-RPC 语义：id 单调递增、响应 id 回显校验、错误码映射、
//! 协商版本记录与超时传递。它不 spawn 进程、不读 env 值、不做审批；stdio
//! 启动由宿主经 `ExecutionWorld` 完成后再把管道接给 [`LineTransport`]。
//!
//! 取消（cancellation）本阶段不实现；每次请求由传输层超时兜底。

use std::time::Duration;

use serde_json::{json, Value};

use super::error::McpError;
use super::jsonrpc::{map_rpc_error, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse};
use super::transport::McpTransport;
use super::types::{
    InitializeResult, McpCallToolResult, McpClientInfo, McpListToolsResult, MCP_PROTOCOL_VERSION,
};

/// 默认单次请求超时。
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// MCP 客户端。
#[derive(Debug)]
pub struct McpClient<T> {
    transport: T,
    next_id: u64,
    timeout: Duration,
    negotiated: Option<InitializeResult>,
    ready: bool,
}

impl<T: McpTransport> McpClient<T> {
    /// 构造客户端；尚未 initialize。
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            next_id: 0,
            timeout: DEFAULT_REQUEST_TIMEOUT,
            negotiated: None,
            ready: false,
        }
    }

    /// 覆盖单次请求超时。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 当前超时。
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// 协商后的 `initialize` 结果。
    pub fn negotiated(&self) -> Option<&InitializeResult> {
        self.negotiated.as_ref()
    }

    /// 协商后的协议版本。
    pub fn negotiated_version(&self) -> Option<&str> {
        self.negotiated
            .as_ref()
            .map(|result| result.protocol_version.as_str())
    }

    /// 是否已完成 `initialize` + `notifications/initialized`。
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    /// 底层传输引用。
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// 底层传输可变引用。
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// 发送 `initialize`；记录服务端协商版本。重复调用返回协议错误。
    pub fn initialize(&mut self, client_info: McpClientInfo) -> Result<InitializeResult, McpError> {
        if self.negotiated.is_some() {
            return Err(McpError::Protocol(
                "mcp client is already initialized".to_string(),
            ));
        }

        let params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": client_info.name,
                "version": client_info.version,
            },
        });
        let result = self.request("initialize", params)?;
        let initialized: InitializeResult = serde_json::from_value(result)?;
        if initialized.protocol_version.trim().is_empty() {
            return Err(McpError::Protocol(
                "initialize result is missing protocolVersion".to_string(),
            ));
        }
        self.negotiated = Some(initialized.clone());
        Ok(initialized)
    }

    /// 发送 `notifications/initialized`；之后才允许 `tools/list` / `tools/call`。
    pub fn notifications_initialized(&mut self) -> Result<(), McpError> {
        if self.negotiated.is_none() {
            return Err(McpError::Protocol(
                "initialize must be called before notifications/initialized".to_string(),
            ));
        }
        if self.ready {
            return Err(McpError::Protocol(
                "notifications/initialized was already sent".to_string(),
            ));
        }
        let notification = JsonRpcNotification::new("notifications/initialized", Value::Null);
        self.transport.notify(&notification, self.timeout)?;
        self.ready = true;
        Ok(())
    }

    /// `tools/list` 一页；调用方按 `next_cursor` 决定是否继续。
    pub fn list_tools_page(&mut self) -> Result<McpListToolsResult, McpError> {
        self.require_ready("tools/list")?;
        let result = self.request("tools/list", json!({}))?;
        serde_json::from_value(result).map_err(McpError::Json)
    }

    /// `tools/list` 第一页的工具列表。
    pub fn list_tools(&mut self) -> Result<Vec<super::types::McpTool>, McpError> {
        Ok(self.list_tools_page()?.tools)
    }

    /// `tools/call`；`isError=true` 是工具结果而非协议错误。
    pub fn call_tool(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> Result<McpCallToolResult, McpError> {
        self.require_ready("tools/call")?;
        if name.trim().is_empty() {
            return Err(McpError::InvalidToolName {
                name: name.to_string(),
            });
        }
        let result = self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        )?;
        serde_json::from_value(result).map_err(McpError::Json)
    }

    fn require_ready(&self, method: &str) -> Result<(), McpError> {
        if self.ready {
            Ok(())
        } else {
            Err(McpError::Protocol(format!(
                "{method} requires initialize and notifications/initialized first"
            )))
        }
    }

    fn allocate_id(&mut self) -> Result<u64, McpError> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| McpError::Protocol("JSON-RPC request id overflow".to_string()))?;
        Ok(self.next_id)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.allocate_id()?;
        let request = JsonRpcRequest::new(id, method, params);
        let response = self.transport.roundtrip(&request, self.timeout)?;
        take_result(method, id, response)
    }
}

fn take_result(
    method: &str,
    expected_id: u64,
    response: JsonRpcResponse,
) -> Result<Value, McpError> {
    if response.jsonrpc != super::jsonrpc::JSONRPC_VERSION {
        return Err(McpError::Protocol(format!(
            "unsupported JSON-RPC version {:?}",
            response.jsonrpc
        )));
    }
    if response.id != Some(Value::from(expected_id)) {
        return Err(McpError::Protocol(format!(
            "JSON-RPC response id mismatch: expected {expected_id}, got {:?}",
            response.id
        )));
    }

    match (response.result, response.error) {
        (Some(_), Some(error)) => Err(McpError::Protocol(format!(
            "JSON-RPC response contains both result and error ({})",
            error.code
        ))),
        (None, Some(error)) => Err(map_rpc_error(method, error)),
        (Some(result), None) => Ok(result),
        (None, None) => Err(McpError::Protocol(
            "JSON-RPC response contains neither result nor error".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::mcp::jsonrpc::{JsonRpcError, JsonRpcErrorKind, METHOD_NOT_FOUND};

    /// 最小内存 transport：按脚本返回响应，并记录请求/通知。
    struct ScriptedTransport {
        responses: VecDeque<Result<JsonRpcResponse, McpError>>,
        requests: Vec<(u64, String)>,
        notifications: Vec<String>,
    }

    impl ScriptedTransport {
        fn new(responses: Vec<Result<JsonRpcResponse, McpError>>) -> Self {
            Self {
                responses: responses.into(),
                requests: Vec::new(),
                notifications: Vec::new(),
            }
        }
    }

    impl McpTransport for ScriptedTransport {
        fn roundtrip(
            &mut self,
            request: &JsonRpcRequest,
            _timeout: Duration,
        ) -> Result<JsonRpcResponse, McpError> {
            self.requests.push((request.id, request.method.clone()));
            self.responses
                .pop_front()
                .unwrap_or(Err(McpError::TransportClosed))
        }

        fn notify(
            &mut self,
            notification: &JsonRpcNotification,
            _timeout: Duration,
        ) -> Result<(), McpError> {
            self.notifications.push(notification.method.clone());
            Ok(())
        }
    }

    fn client_info() -> McpClientInfo {
        McpClientInfo {
            name: "witcode-test".to_string(),
            version: "0.1.0".to_string(),
        }
    }

    fn init_response(id: u64) -> JsonRpcResponse {
        JsonRpcResponse::success(
            id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock", "version": "1.0.0"}
            }),
        )
    }

    #[test]
    fn initialize_records_the_negotiated_version_and_ids_are_monotonic() {
        let transport = ScriptedTransport::new(vec![Ok(init_response(1))]);
        let mut client = McpClient::new(transport).with_timeout(Duration::from_millis(50));

        let initialized = client.initialize(client_info()).expect("initialize");
        assert_eq!(initialized.protocol_version, "2024-11-05");
        assert_eq!(client.negotiated_version(), Some("2024-11-05"));

        client
            .notifications_initialized()
            .expect("initialized notification");
        assert!(client.is_ready());
        assert_eq!(client.transport().requests, [(1, "initialize".to_string())]);
        assert_eq!(
            client.transport().notifications,
            ["notifications/initialized".to_string()]
        );
    }

    #[test]
    fn tools_list_and_call_require_the_ready_handshake() {
        let mut client = McpClient::new(ScriptedTransport::new(Vec::new()));

        let error = client.list_tools().expect_err("must require initialize");
        assert!(matches!(error, McpError::Protocol(_)));

        let initialized = client.initialize(client_info());
        // 没有脚本响应：initialize 失败，但 ready 仍必须是 false。
        assert!(initialized.is_err());
        assert!(!client.is_ready());
    }

    #[test]
    fn list_and_call_round_trip_through_the_transport() {
        let transport = ScriptedTransport::new(vec![
            Ok(init_response(1)),
            Ok(JsonRpcResponse::success(
                2,
                json!({"tools": [{"name": "search", "inputSchema": {"type": "object"}}]}),
            )),
            Ok(JsonRpcResponse::success(
                3,
                json!({"content": [{"type": "text", "text": "ok"}], "isError": false}),
            )),
        ]);
        let mut client = McpClient::new(transport);

        client.initialize(client_info()).expect("initialize");
        client.notifications_initialized().expect("initialized");

        let tools = client.list_tools().expect("tools/list");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "search");

        let result = client
            .call_tool("search", json!({"query": "mcp"}))
            .expect("tools/call");
        assert!(!result.is_error);
        assert_eq!(result.content.len(), 1);

        let requests: Vec<(u64, &str)> = client
            .transport()
            .requests
            .iter()
            .map(|(id, method)| (*id, method.as_str()))
            .collect();
        assert_eq!(
            requests,
            [(1, "initialize"), (2, "tools/list"), (3, "tools/call")]
        );
    }

    #[test]
    fn rpc_errors_map_to_typed_errors() {
        let transport = ScriptedTransport::new(vec![
            Ok(init_response(1)),
            Ok(JsonRpcResponse::failure(
                2,
                JsonRpcError::new(METHOD_NOT_FOUND, "no tools"),
            )),
            Ok(JsonRpcResponse::failure(
                3,
                JsonRpcError::new(-32602, "bad params"),
            )),
        ]);
        let mut client = McpClient::new(transport);
        client.initialize(client_info()).expect("initialize");
        client.notifications_initialized().expect("initialized");

        let error = client.list_tools().expect_err("method not found");
        assert!(matches!(
            error,
            McpError::MethodNotFound { ref method } if method == "tools/list"
        ));
        assert_eq!(error.rpc_code(), Some(METHOD_NOT_FOUND));
        assert_eq!(
            JsonRpcError::new(METHOD_NOT_FOUND, "x").kind(),
            JsonRpcErrorKind::MethodNotFound
        );

        let error = client
            .call_tool("search", json!({}))
            .expect_err("invalid params");
        assert!(matches!(error, McpError::Rpc { code: -32602, .. }));
    }

    #[test]
    fn response_id_mismatch_is_a_protocol_error() {
        let transport = ScriptedTransport::new(vec![
            Ok(init_response(1)),
            Ok(JsonRpcResponse::success(99, json!({"tools": []}))),
        ]);
        let mut client = McpClient::new(transport);
        client.initialize(client_info()).expect("initialize");
        client.notifications_initialized().expect("initialized");

        let error = client.list_tools().expect_err("id mismatch must fail");
        assert!(matches!(error, McpError::Protocol(_)));
    }

    #[test]
    fn transport_errors_and_timeouts_propagate() {
        let transport = ScriptedTransport::new(vec![
            Ok(init_response(1)),
            Err(McpError::Timeout {
                operation: "tools/list".to_string(),
                timeout_ms: 25,
            }),
        ]);
        let mut client = McpClient::new(transport).with_timeout(Duration::from_millis(25));
        client.initialize(client_info()).expect("initialize");
        client.notifications_initialized().expect("initialized");

        let error = client.list_tools().expect_err("timeout");
        assert!(matches!(error, McpError::Timeout { timeout_ms: 25, .. }));
    }

    #[test]
    fn tool_error_results_are_not_protocol_errors() {
        let transport = ScriptedTransport::new(vec![
            Ok(init_response(1)),
            Ok(JsonRpcResponse::success(
                2,
                json!({"content": [{"type": "text", "text": "failed"}], "isError": true}),
            )),
        ]);
        let mut client = McpClient::new(transport);
        client.initialize(client_info()).expect("initialize");
        client.notifications_initialized().expect("initialized");

        let result = client.call_tool("search", json!({})).expect("tool call");
        assert!(result.is_error);
    }
}

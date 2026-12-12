//! MCP 错误类型（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! 错误分类保持稳定：传输/协议/RPC/安装状态分开，调用方（宿主命令层与
//! 审批日志）依赖这些分类做 fail-closed 决策。错误文本不包含 env 值、
//! argv 参数正文或工具参数正文。

use serde_json::Value;
use thiserror::Error;

/// MCP 客户端、传输与安装模型错误。
#[derive(Debug, Error)]
pub enum McpError {
    /// 传输层 I/O 错误（stdio 管道、套接字等）。
    #[error("mcp transport I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON 编解码错误。
    #[error("mcp JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// HTTP 传输层错误（建连、TLS、读取响应失败）。
    #[error("mcp HTTP error: {0}")]
    Http(String),

    /// 服务端返回非 2xx HTTP 状态。
    #[error("mcp HTTP status {status} from {url}")]
    HttpStatus {
        /// HTTP 状态码。
        status: u16,
        /// 请求 URL（不含 token；MCP URL 不承载凭据）。
        url: String,
    },

    /// 请求在传输层超时。
    #[error("mcp request {operation} timed out after {timeout_ms} ms")]
    Timeout {
        /// 发生超时的操作（JSON-RPC method 或 `notification`）。
        operation: String,
        /// 调用方设置的超时毫秒数。
        timeout_ms: u64,
    },

    /// 对端关闭，读不到响应。
    #[error("mcp transport closed")]
    TransportClosed,

    /// JSON-RPC 2.0 协议违约（版本、id、result/error 形状）。
    #[error("mcp protocol error: {0}")]
    Protocol(String),

    /// JSON-RPC 错误对象；`-32601` 单独映射为 [`Self::MethodNotFound`]。
    #[error("mcp server returned error {code}: {message}")]
    Rpc {
        /// JSON-RPC 错误码。
        code: i64,
        /// 服务端错误消息。
        message: String,
        /// 可选结构化错误数据。
        data: Option<Value>,
    },

    /// JSON-RPC `-32601`：方法不存在。
    #[error("mcp method not found: {method}")]
    MethodNotFound {
        /// 发起调用的方法名。
        method: String,
    },

    /// 安装表中没有该 server。
    #[error("mcp server is not installed: {server_id}")]
    NotInstalled {
        /// server id。
        server_id: String,
    },

    /// server 已安装但尚未确认授权，不能启动或投影工具。
    #[error("mcp server {server_id} is pending confirmation")]
    NotConfirmed {
        /// server id。
        server_id: String,
    },

    /// 确认时未授予 `mcp` 权限。
    #[error("mcp server {server_id} requires the mcp grant")]
    GrantRequired {
        /// server id。
        server_id: String,
    },

    /// 同一 server id 重复安装。
    #[error("mcp server is already installed: {server_id}")]
    AlreadyInstalled {
        /// server id。
        server_id: String,
    },

    /// 声明本身不合法（id、name、digest、argv、env key、URL）。
    #[error("invalid mcp declaration: {reason}")]
    InvalidDeclaration {
        /// 人类可读原因；不包含 env 值。
        reason: String,
    },

    /// 服务端返回的工具名不可用于投影。
    #[error("invalid mcp tool name: {name}")]
    InvalidToolName {
        /// 原始工具名。
        name: String,
    },

    /// 投影后的工具名冲突；批次整体拒绝。
    #[error("mcp tool name conflict: {name}")]
    ToolNameConflict {
        /// 投影后的完整名称。
        name: String,
    },

    /// 工具未出现在已投影目录中（被 allowed_tools 过滤或未注册）。
    #[error("mcp tool is not available: {name}")]
    ToolNotAllowed {
        /// 完整投影名或原始工具名。
        name: String,
    },

    /// 宿主能力不可用（例如无 sandbox 时禁止 spawn stdio server）。
    #[error("mcp transport unavailable: {reason}")]
    Unavailable {
        /// 不可用原因。
        reason: String,
    },

    /// 传输类型与调用不匹配。
    #[error("unsupported mcp transport: {kind}")]
    UnsupportedTransport {
        /// 传输类型，例如 `http`。
        kind: String,
    },
}

impl McpError {
    /// JSON-RPC 错误码（如果是 RPC 错误）。
    pub fn rpc_code(&self) -> Option<i64> {
        match self {
            Self::Rpc { code, .. } => Some(*code),
            Self::MethodNotFound { .. } => Some(crate::mcp::jsonrpc::METHOD_NOT_FOUND),
            _ => None,
        }
    }
}

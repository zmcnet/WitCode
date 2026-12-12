//! MCP（Model Context Protocol）客户端与工具投影（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! 模块划分：
//! - [`jsonrpc`]：JSON-RPC 2.0 信封、错误码映射与 stdio 行 framing；
//! - [`types`]：声明、工具、初始化结果与形状校验；
//! - [`transport`]：通信抽象、stdio 行 transport、HTTP POST transport；
//! - [`client`]：initialize / initialized / tools/list / tools/call；
//! - [`projection`]：`mcp:<serverId>:<rawToolName>` 命名空间与风险元数据；
//! - [`install`]：pending → confirm → 可用，以及无 sandbox 时拒绝 stdio 启动。
//!
//! 安全边界：
//! - 本模块不 spawn 进程；stdio 启动只生成计划，由宿主经 `ExecutionWorld` 执行。
//! - env 只保存键名与来源，不保存值。
//! - MCP annotations 只展示，不映射为权限；宿主固定 `Medium` / `Workspace` /
//!   `always_ask=true`。
//! - 投影冲突整批拒绝，不存在部分注册。

pub mod client;
pub mod error;
pub mod install;
pub mod jsonrpc;
pub mod projection;
pub mod transport;
pub mod types;

pub use client::{McpClient, DEFAULT_REQUEST_TIMEOUT};
pub use error::McpError;
pub use install::{
    prepare_stdio_startup, McpGrants, McpInstallRegistry, McpInstallRequest, McpInstallState,
    McpServerRecord, McpStdioStartup,
};
pub use jsonrpc::{
    classify_code, decode_line, encode_line, map_rpc_error, validate_response, JsonRpcError,
    JsonRpcErrorKind, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, JSONRPC_VERSION,
};
pub use projection::{
    exposed_tool_name, output_safety_from_meta, project_server_tools, McpToolCatalog,
    McpToolProjection, MCP_TOOL_PREFIX,
};
pub use transport::{timeout_millis, HttpTransport, LineTransport, McpTransport, StdioTransport};
pub use types::{
    validate_env_key, validate_http_url, validate_raw_tool_name, validate_server_id,
    InitializeResult, McpCallToolResult, McpClientInfo, McpListToolsResult, McpServerDecl,
    McpServerInfo, McpTool, McpTransportDecl, MCP_PROTOCOL_VERSION,
};

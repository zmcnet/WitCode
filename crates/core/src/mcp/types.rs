//! MCP 声明、工具与初始化结果的数据类型（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! 声明层只保存 env **键名**，从不保存 env 值；安装时 [`McpServerDecl::validate`]
//! 拒绝 `KEY=value` 形式的键名，避免把秘密写进声明或安装记录。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::McpError;

/// 客户端请求的 MCP 协议版本；服务端可协商为其它版本，客户端记录实际值。
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// 客户端身份，随 `initialize` 发送。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpClientInfo {
    /// 客户端名称。
    pub name: String,
    /// 客户端版本。
    pub version: String,
}

/// 服务端身份。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerInfo {
    /// 服务端名称。
    pub name: String,
    /// 服务端版本。
    pub version: String,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `initialize` 结果；`protocol_version` 是本次协商记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeResult {
    /// 协商后的协议版本。
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    /// 服务端能力表。
    #[serde(default)]
    pub capabilities: Value,
    /// 服务端身份。
    #[serde(
        default,
        rename = "serverInfo",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_info: Option<McpServerInfo>,
    /// 可选使用说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// MCP server 传输声明。
///
/// `Stdio` 只保存命令、argv 与 env **键名**；进程真正的启动必须由宿主经
/// `ExecutionWorld` 完成，本模块不 spawn。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpTransportDecl {
    /// stdio 传输。
    Stdio {
        /// 可执行文件。
        command: String,
        /// argv。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// 环境变量键名；值在启动时从宿主环境解析。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env_keys: Vec<String>,
    },
    /// Streamable HTTP 传输（本阶段最小实现：JSON POST）。
    Http {
        /// 服务端 URL；只允许 http/https，不内嵌凭据。
        url: String,
    },
}

impl McpTransportDecl {
    /// 传输类型名。
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Stdio { .. } => "stdio",
            Self::Http { .. } => "http",
        }
    }

    /// env 键名列表（Http 为空）。
    pub fn env_keys(&self) -> &[String] {
        match self {
            Self::Stdio { env_keys, .. } => env_keys,
            Self::Http { .. } => &[],
        }
    }
}

/// MCP server 安装声明。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerDecl {
    /// server id；投影名中的稳定段。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 传输声明。
    pub transport: McpTransportDecl,
    /// 允许投影的工具名；空表示不额外过滤（投影服务端返回的全部工具）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// 声明摘要（由安装方对 canonical 声明计算）。
    pub declaration_digest: String,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl McpServerDecl {
    /// 校验声明形状；失败即拒绝安装。
    pub fn validate(&self) -> Result<(), McpError> {
        validate_server_id(&self.id)?;
        if self.name.trim().is_empty() {
            return Err(invalid("server name must not be empty"));
        }
        if self.name.chars().any(|character| character.is_control()) {
            return Err(invalid("server name must not contain control characters"));
        }
        validate_digest(&self.declaration_digest)?;

        for name in &self.allowed_tools {
            validate_raw_tool_name(name)?;
        }

        match &self.transport {
            McpTransportDecl::Stdio {
                command,
                args,
                env_keys,
            } => {
                if command.trim().is_empty() {
                    return Err(invalid("stdio command must not be empty"));
                }
                if command.chars().any(|character| character == '\0') {
                    return Err(invalid("stdio command must not contain NUL"));
                }
                for argument in args {
                    if argument.chars().any(|character| character == '\0') {
                        return Err(invalid("stdio args must not contain NUL"));
                    }
                }
                for key in env_keys {
                    validate_env_key(key)?;
                }
            }
            McpTransportDecl::Http { url } => validate_http_url(url)?,
        }

        Ok(())
    }
}

/// `tools/list` 返回的单个工具（原始 MCP 形状）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpTool {
    /// 原始工具名。
    pub name: String,
    /// 描述。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 输入 JSON Schema（MCP 字段名 `inputSchema`）。
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    /// annotations；仅展示，不映射为宿主权限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
    /// `_meta`；其中 `witcode/outputSafetyMode` 会被投影消费。
    #[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `tools/list` 结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpListToolsResult {
    /// 工具列表。
    #[serde(default)]
    pub tools: Vec<McpTool>,
    /// 分页游标；本阶段客户端只取一页并把游标交给调用方。
    #[serde(
        default,
        rename = "nextCursor",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_cursor: Option<String>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `tools/call` 结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpCallToolResult {
    /// 内容块；保持原始 MCP 形状。
    #[serde(default)]
    pub content: Vec<Value>,
    /// 工具执行错误标记；协议错误走 [`McpError`]，不走该字段。
    #[serde(default, rename = "isError")]
    pub is_error: bool,
    /// 结构化结果（若服务端提供）。
    #[serde(
        default,
        rename = "structuredContent",
        skip_serializing_if = "Option::is_none"
    )]
    pub structured_content: Option<Value>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 校验 server id：`[A-Za-z0-9][A-Za-z0-9._-]{0,63}`，不允许 `:`。
pub fn validate_server_id(id: &str) -> Result<(), McpError> {
    if id.is_empty() || id.len() > 64 {
        return Err(invalid("server id must be 1..=64 bytes"));
    }
    let mut characters = id.chars();
    let Some(first) = characters.next() else {
        return Err(invalid("server id must not be empty"));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(invalid(
            "server id must start with an ASCII letter or digit",
        ));
    }
    if !characters
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
    {
        return Err(invalid(
            "server id may contain only ASCII letters, digits, '.', '_' or '-'",
        ));
    }
    Ok(())
}

/// 校验原始工具名：非空、无控制/空白字符、无 `:`（保证投影名无歧义）、
/// 无花括号（工具声明 signature 使用 `{arguments}` 占位符）。
pub fn validate_raw_tool_name(name: &str) -> Result<(), McpError> {
    if name.is_empty() || name.len() > 128 {
        return Err(McpError::InvalidToolName {
            name: name.to_string(),
        });
    }
    if name.chars().any(|character| {
        matches!(character, ':' | '{' | '}') || character.is_control() || character.is_whitespace()
    }) {
        return Err(McpError::InvalidToolName {
            name: name.to_string(),
        });
    }
    Ok(())
}

/// 校验 env 键名：只接受 `[A-Za-z_][A-Za-z0-9_]*`，拒绝 `KEY=value`。
pub fn validate_env_key(key: &str) -> Result<(), McpError> {
    let mut characters = key.chars();
    let Some(first) = characters.next() else {
        return Err(invalid("env key must not be empty"));
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(invalid(
            "env key must start with an ASCII letter or underscore",
        ));
    }
    if !characters.all(|character| character.is_ascii_alphanumeric() || character == '_') {
        return Err(invalid(
            "env key may contain only ASCII letters, digits and '_'; values are not stored",
        ));
    }
    Ok(())
}

/// 校验 HTTP URL：只允许 http/https、必须有 authority、拒绝内嵌凭据。
pub fn validate_http_url(url: &str) -> Result<(), McpError> {
    if url.is_empty() || url.trim() != url {
        return Err(invalid(
            "http url must be non-empty without surrounding whitespace",
        ));
    }
    if url
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(invalid("http url must not contain whitespace or controls"));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(invalid("http url must include a scheme"));
    };
    if !matches!(scheme, "http" | "https") {
        return Err(invalid("http url scheme must be http or https"));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(invalid("http url must include a host"));
    }
    if authority.contains('@') {
        return Err(invalid("http url must not embed credentials"));
    }
    Ok(())
}

fn validate_digest(digest: &str) -> Result<(), McpError> {
    if digest.trim().is_empty() {
        return Err(invalid("declaration_digest must not be empty"));
    }
    if digest
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(invalid(
            "declaration_digest must not contain whitespace or controls",
        ));
    }
    Ok(())
}

fn invalid(reason: impl Into<String>) -> McpError {
    McpError::InvalidDeclaration {
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn decl(transport: McpTransportDecl) -> McpServerDecl {
        McpServerDecl {
            id: "docs".to_string(),
            name: "Docs".to_string(),
            transport,
            allowed_tools: Vec::new(),
            declaration_digest: "sha256:abc".to_string(),
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn stdio_decl_parses_env_keys_and_never_values() {
        let value = json!({
            "id": "docs",
            "name": "Docs",
            "transport": {
                "type": "stdio",
                "command": "node",
                "args": ["server.js"],
                "env_keys": ["DOCS_TOKEN"]
            },
            "allowed_tools": ["search"],
            "declaration_digest": "sha256:abc"
        });
        let parsed: McpServerDecl = serde_json::from_value(value).expect("decl must parse");
        assert_eq!(parsed.transport.kind(), "stdio");
        assert_eq!(
            parsed.transport.env_keys().first().map(String::as_str),
            Some("DOCS_TOKEN")
        );
        parsed.validate().expect("decl must validate");
    }

    #[test]
    fn env_values_are_rejected_as_keys() {
        let decl = decl(McpTransportDecl::Stdio {
            command: "node".to_string(),
            args: Vec::new(),
            env_keys: vec!["DOCS_TOKEN=secret".to_string()],
        });
        let error = decl.validate().expect_err("embedded value must fail");
        assert!(matches!(error, McpError::InvalidDeclaration { .. }));
    }

    #[test]
    fn http_urls_must_be_http_or_https_without_credentials() {
        let valid = decl(McpTransportDecl::Http {
            url: "http://127.0.0.1:8765/mcp".to_string(),
        });
        valid.validate().expect("http url must validate");

        for url in [
            "file:///tmp/mcp",
            "http://user:pass@example.com/mcp",
            "http://",
            " https://example.com/mcp",
        ] {
            let decl = decl(McpTransportDecl::Http {
                url: url.to_string(),
            });
            assert!(decl.validate().is_err(), "url {url:?} must be rejected");
        }
    }

    #[test]
    fn server_ids_reject_projection_separators() {
        for id in ["", "a:b", "-bad", "bad id", "a/b"] {
            assert!(
                validate_server_id(id).is_err(),
                "server id {id:?} must be rejected"
            );
        }
        validate_server_id("docs.local_1").expect("valid id");
    }

    #[test]
    fn raw_tool_names_reject_colons_whitespace_and_braces() {
        validate_raw_tool_name("search_docs").expect("valid raw name");
        for name in [
            "",
            "a:b",
            "two words",
            "tab\tname",
            "braces{name}",
            "close}brace",
        ] {
            assert!(
                validate_raw_tool_name(name).is_err(),
                "raw name {name:?} must be rejected"
            );
        }
    }
}

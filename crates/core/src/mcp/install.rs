//! MCP 安装确认模型（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! 安装分两步：
//!
//! 1. [`McpInstallRegistry::install`] 校验声明并写入 `Pending` 记录；
//! 2. [`McpInstallRegistry::confirm`] 收到 `mcp` 授权后才变为 `Confirmed`。
//!
//! `Pending` 记录不能投影工具、不能启动 stdio server。stdio 启动只生成
//! [`McpStdioStartup`] 计划；真正的 spawn 必须由宿主经 `ExecutionWorld`
//! 完成，无 sandbox 时本模块返回 [`McpError::Unavailable`]，绝不静默执行。
//!
//! 安装记录保存 `env_keys` 与来源标签（`host-env`），从不保存 env 值。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::McpError;
use super::types::{McpServerDecl, McpTransportDecl};

/// 安装请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpInstallRequest {
    /// server 声明。
    pub decl: McpServerDecl,
}

/// MCP 授权；只有 `mcp=true` 才能确认安装。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpGrants {
    /// 允许该 server 的 MCP 能力。
    pub mcp: bool,
}

/// 安装状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpInstallState {
    /// 已声明、等待用户确认。
    Pending,
    /// 已确认，可以启动/投影。
    Confirmed,
}

/// 安装记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerRecord {
    /// server id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 传输声明；`Stdio` 只含 env 键名。
    pub transport: McpTransportDecl,
    /// 允许投影的工具名。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// 声明摘要。
    pub declaration_digest: String,
    /// 当前状态。
    pub state: McpInstallState,
    /// 已授予的权限；pending 时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<McpGrants>,
    /// env 键名 → 来源标签；本阶段来源固定为 `host-env`。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env_sources: BTreeMap<String, String>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl McpServerRecord {
    /// 未确认时返回 [`McpError::NotConfirmed`]。
    pub fn require_confirmed(&self) -> Result<(), McpError> {
        match self.state {
            McpInstallState::Confirmed => Ok(()),
            McpInstallState::Pending => Err(McpError::NotConfirmed {
                server_id: self.id.clone(),
            }),
        }
    }

    /// 已确认记录的传输声明；pending 记录不能用于启动。
    pub fn startup_transport(&self) -> Result<&McpTransportDecl, McpError> {
        self.require_confirmed()?;
        Ok(&self.transport)
    }
}

/// stdio 启动计划；只描述 argv/env 键名，不包含 env 值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpStdioStartup {
    /// 可执行文件。
    pub command: String,
    /// argv。
    pub args: Vec<String>,
    /// env 键名；启动时由宿主解析值。
    pub env_keys: Vec<String>,
}

/// 生成 stdio 启动计划；无 sandbox 时拒绝，绝不 spawn。
pub fn prepare_stdio_startup(
    record: &McpServerRecord,
    sandbox_available: bool,
) -> Result<McpStdioStartup, McpError> {
    record.require_confirmed()?;

    match &record.transport {
        McpTransportDecl::Stdio {
            command,
            args,
            env_keys,
        } => {
            if !sandbox_available {
                return Err(McpError::Unavailable {
                    reason: "execution world sandbox is unavailable; stdio MCP servers are not \
                             spawned"
                        .to_string(),
                });
            }
            Ok(McpStdioStartup {
                command: command.clone(),
                args: args.clone(),
                env_keys: env_keys.clone(),
            })
        }
        McpTransportDecl::Http { .. } => Err(McpError::UnsupportedTransport {
            kind: "http".to_string(),
        }),
    }
}

/// 安装表；一个会话/宿主持有多个 server。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct McpInstallRegistry {
    servers: BTreeMap<String, McpServerRecord>,
}

impl McpInstallRegistry {
    /// 空安装表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 安装声明，进入 pending；重复 id 拒绝。
    pub fn install(&mut self, request: McpInstallRequest) -> Result<McpServerRecord, McpError> {
        let decl = request.decl;
        decl.validate()?;

        if self.servers.contains_key(&decl.id) {
            return Err(McpError::AlreadyInstalled { server_id: decl.id });
        }

        let env_sources = env_sources(&decl.transport);
        let record = McpServerRecord {
            id: decl.id,
            name: decl.name,
            transport: decl.transport,
            allowed_tools: decl.allowed_tools,
            declaration_digest: decl.declaration_digest,
            state: McpInstallState::Pending,
            grants: None,
            env_sources,
            extra: decl.extra,
        };

        self.servers.insert(record.id.clone(), record.clone());
        Ok(record)
    }

    /// 确认安装；未授予 `mcp` 时保持 pending。
    pub fn confirm(
        &mut self,
        server_id: &str,
        grants: McpGrants,
    ) -> Result<McpServerRecord, McpError> {
        let record = self
            .servers
            .get_mut(server_id)
            .ok_or_else(|| McpError::NotInstalled {
                server_id: server_id.to_string(),
            })?;

        if !grants.mcp {
            return Err(McpError::GrantRequired {
                server_id: server_id.to_string(),
            });
        }

        record.state = McpInstallState::Confirmed;
        record.grants = Some(grants);
        Ok(record.clone())
    }

    /// 移除安装记录；返回被移除的记录。
    pub fn remove(&mut self, server_id: &str) -> Result<McpServerRecord, McpError> {
        self.servers
            .remove(server_id)
            .ok_or_else(|| McpError::NotInstalled {
                server_id: server_id.to_string(),
            })
    }

    /// 查询记录。
    pub fn get(&self, server_id: &str) -> Option<&McpServerRecord> {
        self.servers.get(server_id)
    }

    /// 全部记录，按 id 排序。
    pub fn list(&self) -> Vec<McpServerRecord> {
        self.servers.values().cloned().collect()
    }

    /// 是否已确认。
    pub fn is_confirmed(&self, server_id: &str) -> bool {
        self.servers
            .get(server_id)
            .is_some_and(|record| record.state == McpInstallState::Confirmed)
    }

    /// 已确认记录的传输声明；pending/未知 id 返回对应错误。
    pub fn startup_transport(&self, server_id: &str) -> Result<McpTransportDecl, McpError> {
        let record = self
            .servers
            .get(server_id)
            .ok_or_else(|| McpError::NotInstalled {
                server_id: server_id.to_string(),
            })?;
        record.startup_transport().cloned()
    }
}

fn env_sources(transport: &McpTransportDecl) -> BTreeMap<String, String> {
    transport
        .env_keys()
        .iter()
        .map(|key| (key.clone(), "host-env".to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn decl() -> McpServerDecl {
        serde_json::from_value(json!({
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
        }))
        .expect("decl must parse")
    }

    fn registry_with_pending() -> McpInstallRegistry {
        let mut registry = McpInstallRegistry::new();
        registry
            .install(McpInstallRequest { decl: decl() })
            .expect("install");
        registry
    }

    #[test]
    fn install_is_pending_until_confirmed() {
        let mut registry = registry_with_pending();
        let record = registry.get("docs").expect("record");
        assert_eq!(record.state, McpInstallState::Pending);
        assert!(record.require_confirmed().is_err());
        assert!(prepare_stdio_startup(record, true).is_err());

        let error = registry
            .confirm("docs", McpGrants { mcp: false })
            .expect_err("mcp grant is required");
        assert!(matches!(error, McpError::GrantRequired { .. }));

        let confirmed = registry
            .confirm("docs", McpGrants { mcp: true })
            .expect("confirm");
        assert_eq!(confirmed.state, McpInstallState::Confirmed);
        assert!(registry.is_confirmed("docs"));
        registry
            .startup_transport("docs")
            .expect("confirmed transport");
    }

    #[test]
    fn env_values_are_never_stored_and_only_key_sources_are_kept() {
        let registry = registry_with_pending();
        let record = registry.get("docs").expect("record");
        assert_eq!(
            record.env_sources.get("DOCS_TOKEN").map(String::as_str),
            Some("host-env")
        );
        let encoded = serde_json::to_string(record).expect("serialize");
        assert!(!encoded.contains("secret"));
        assert!(!encoded.contains('='), "record must not contain KEY=value");
    }

    #[test]
    fn duplicate_install_and_unknown_ids_are_rejected() {
        let mut registry = registry_with_pending();
        let error = registry
            .install(McpInstallRequest { decl: decl() })
            .expect_err("duplicate");
        assert!(matches!(error, McpError::AlreadyInstalled { .. }));

        assert!(matches!(
            registry.confirm("ghost", McpGrants { mcp: true }),
            Err(McpError::NotInstalled { .. })
        ));
        assert!(matches!(
            registry.remove("ghost"),
            Err(McpError::NotInstalled { .. })
        ));
    }

    #[test]
    fn remove_deletes_the_record_and_allows_reinstall() {
        let mut registry = registry_with_pending();
        registry.remove("docs").expect("remove");
        assert!(registry.get("docs").is_none());
        registry
            .install(McpInstallRequest { decl: decl() })
            .expect("reinstall");
    }

    #[test]
    fn stdio_startup_fails_closed_without_sandbox() {
        let mut registry = registry_with_pending();
        registry
            .confirm("docs", McpGrants { mcp: true })
            .expect("confirm");
        let record = registry.get("docs").expect("record");

        let error = prepare_stdio_startup(record, false).expect_err("no sandbox");
        assert!(matches!(error, McpError::Unavailable { .. }));

        let startup = prepare_stdio_startup(record, true).expect("startup plan");
        assert_eq!(startup.command, "node");
        assert_eq!(
            startup.env_keys.first().map(String::as_str),
            Some("DOCS_TOKEN")
        );
    }

    #[test]
    fn http_transport_needs_no_stdio_startup() {
        let mut registry = McpInstallRegistry::new();
        let decl: McpServerDecl = serde_json::from_value(json!({
            "id": "web",
            "name": "Web",
            "transport": {"type": "http", "url": "http://127.0.0.1:8765/mcp"},
            "declaration_digest": "sha256:abc"
        }))
        .expect("decl");
        registry
            .install(McpInstallRequest { decl })
            .expect("install");
        registry
            .confirm("web", McpGrants { mcp: true })
            .expect("confirm");
        let record = registry.get("web").expect("record");

        let error = prepare_stdio_startup(record, true).expect_err("http is not stdio");
        assert!(matches!(error, McpError::UnsupportedTransport { .. }));
        assert!(record.env_sources.is_empty());
    }
}

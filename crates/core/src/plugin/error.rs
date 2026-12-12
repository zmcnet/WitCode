//! 插件系统错误类型。
//!
//! 契约来源：`data/decisions/0003-p3-plugin-v0-contract.md` §7。
//! 错误分类必须保持稳定：清单解析/校验失败与版本不兼容是两类，
//! 调用方（加载器、验收脚本）依赖该区分。

use thiserror::Error;

/// 插件加载、校验与卸载错误。
#[derive(Debug, Error)]
pub enum PluginError {
    /// 清单 JSON 语法/类型错误，或全量语义校验失败。
    #[error("invalid plugin manifest: {}", .diagnostics.join("; "))]
    Invalid {
        /// 逐条诊断信息；至少一条。
        diagnostics: Vec<String>,
    },

    /// 插件声明的宿主版本与当前宿主不兼容。
    #[error("plugin requires witcode {required}, but host is {host}")]
    Incompatible {
        /// 清单声明的版本要求原文。
        required: String,
        /// 当前宿主版本。
        host: String,
    },

    /// 贡献点 id 或工具名重复。
    #[error("duplicate {kind} contribution: {id}")]
    DuplicateContribution {
        /// 贡献类型，例如 `tool` / `slot` / `hook` / `tool_name`。
        kind: String,
        /// 重复的 id 或名称。
        id: String,
    },

    /// activationEvents 中出现 v0 不支持的事件。
    #[error("unsupported activation event: {event}")]
    UnsupportedActivationEvent {
        /// 不支持的事件名。
        event: String,
    },

    /// 尝试卸载/查询未加载的插件。
    #[error("plugin not loaded: {plugin_id}")]
    NotLoaded {
        /// 插件 id。
        plugin_id: String,
    },

    /// 尝试加载已加载的插件。
    #[error("plugin already loaded: {plugin_id}")]
    AlreadyLoaded {
        /// 插件 id。
        plugin_id: String,
    },

    /// 文件系统 I/O 错误。
    #[error("plugin I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// 插件 JSON 读写错误（清单解析优先映射为 `Invalid`）。
    #[error("plugin JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

// `std::io::Error` / `serde_json::Error` 不实现 `PartialEq`，但注册表与
// 加载器测试需要按错误变体断言。这里对结构化变体做值比较，对两个不透明
// 错误按错误种类与消息文本比较（只用于测试/诊断，不参与安全判定）。
impl PartialEq for PluginError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Invalid { diagnostics: left }, Self::Invalid { diagnostics: right }) => {
                left == right
            }
            (
                Self::Incompatible {
                    required: left_required,
                    host: left_host,
                },
                Self::Incompatible {
                    required: right_required,
                    host: right_host,
                },
            ) => left_required == right_required && left_host == right_host,
            (
                Self::DuplicateContribution {
                    kind: left_kind,
                    id: left_id,
                },
                Self::DuplicateContribution {
                    kind: right_kind,
                    id: right_id,
                },
            ) => left_kind == right_kind && left_id == right_id,
            (
                Self::UnsupportedActivationEvent { event: left },
                Self::UnsupportedActivationEvent { event: right },
            ) => left == right,
            (Self::NotLoaded { plugin_id: left }, Self::NotLoaded { plugin_id: right }) => {
                left == right
            }
            (Self::AlreadyLoaded { plugin_id: left }, Self::AlreadyLoaded { plugin_id: right }) => {
                left == right
            }
            (Self::Io(left), Self::Io(right)) => {
                left.kind() == right.kind() && left.to_string() == right.to_string()
            }
            (Self::Json(left), Self::Json(right)) => left.to_string() == right.to_string(),
            _ => false,
        }
    }
}

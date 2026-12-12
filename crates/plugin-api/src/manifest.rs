//! 插件清单 v0 的纯数据类型。
//!
//! 契约来源：`data/decisions/0003-p3-plugin-v0-contract.md` §2。
//!
//! 前向兼容规则：所有已知结构都带 `#[serde(flatten)] extra`，未知键在
//! parse → serialize 后原样保留；已知字段类型错误由 serde 直接报错。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `plugin.json` 顶层结构。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// 插件名：`^[a-z0-9][a-z0-9-]{0,63}$`，且必须等于插件目录名。
    pub name: String,
    /// 插件版本：`MAJOR.MINOR.PATCH`。
    pub version: String,
    /// 可选描述。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 扩展层声明；缺失表示纯声明资源包，不激活（v0 允许）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<ExtensionManifest>,
    /// 未知顶层键，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 扩展层 `extension`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtensionManifest {
    /// 宿主引擎版本要求。
    pub engines: EngineRequirement,
    /// 可执行入口，v0 只保留字符串，不加载执行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    /// 激活事件；空数组合法（等价 `onStartup`）。
    #[serde(
        default,
        rename = "activationEvents",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub activation_events: Vec<String>,
    /// 权限申报，v0 只解析保留，P15 才执行授权。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<Value>,
    /// 贡献点声明。
    #[serde(default)]
    pub contributes: Contributions,
    /// 未知 `extension` 键，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `extension.engines`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineRequirement {
    /// 宿主版本要求：`^MAJOR.MINOR.PATCH` 或精确 `MAJOR.MINOR.PATCH`。
    pub witcode: String,
    /// 未知 engines 键，原样保留（前向兼容）。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 贡献点集合。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Contributions {
    /// 工具贡献。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolContribution>,
    /// UI slot 贡献。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_slots: Vec<SlotContribution>,
    /// hook 贡献。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<HookContribution>,
    /// 未知 `contributes` 键，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 工具贡献。v0 只注册声明与元数据，不执行插件代码。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolContribution {
    /// 贡献 id：`<plugin-name>.<local-id>`。
    pub id: String,
    /// 模型可见工具名：`^[a-z][a-z0-9_]*$`，全局唯一。
    pub name: String,
    /// 工具描述。
    pub description: String,
    /// 输入 JSON Schema。
    pub input_schema: Value,
    /// 输出安全级别：`exact|compact|passthrough`。
    pub output_safety: String,
    /// 风险级别：`low|medium|high|critical`。
    pub risk_level: String,
    /// 副作用范围：`none|workspace|git|network|system|session|userInteraction`。
    pub side_effect_scope: String,
    /// 未知工具键，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// UI slot 贡献。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotContribution {
    /// 贡献 id：`<plugin-name>.<local-id>`。
    pub id: String,
    /// 目标 slot，例如 `main.sidebar`。
    pub slot: String,
    /// cardinality，例如 `one` / `many`。
    pub cardinality: String,
    /// 作用域，例如 `session`。
    pub scope: String,
    /// 未知 slot 键，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// hook 贡献。v0 只注册 no-op 订阅，不执行插件代码。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookContribution {
    /// 贡献 id：`<plugin-name>.<local-id>`。
    pub id: String,
    /// 监听事件，例如 `session/created`。
    pub event: String,
    /// 未知 hook 键，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

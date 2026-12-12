//! WitCode 插件作者可见的纯类型包。
//!
//! 本 crate 只依赖 `serde` / `serde_json`，不依赖宿主实现；插件清单
//! v0 契约见 `data/decisions/0003-p3-plugin-v0-contract.md`。
//!
//! v0 只支持声明式插件：清单描述工具、UI slot 与 hook，不执行插件代码。

pub mod manifest;
pub mod version;

pub use manifest::{
    Contributions, EngineRequirement, ExtensionManifest, HookContribution, PluginManifest,
    SlotContribution, ToolContribution,
};
pub use version::{is_compatible, parse_version, Version, VersionError, VersionRange};

/// 当前 crate 名称常量，便于宿主诊断与测试。
pub const CRATE_NAME: &str = "witcode-plugin-api";

//! 插件系统 v0。
//!
//! 契约来源：`data/decisions/0003-p3-plugin-v0-contract.md`。
//!
//! v0 只支持声明式插件：清单描述工具、UI slot 与 hook，不执行插件代码。
//! 加载/卸载、贡献点注册与 effect 回卷由 `loader` / `registry` / `effect`
//! 模块提供（P3-B 接线）。

pub mod audit;
pub mod effect;
pub mod error;
pub mod gateway;
pub mod grants;
pub mod loader;
pub mod manifest;
pub mod registry;
pub mod trust;

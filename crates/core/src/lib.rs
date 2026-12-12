//! WitCode 核心 crate。
//!
//! 提供会话事件日志、投影、审批、沙箱策略、文件流水线、预算、上下文、
//! Profile、插件/MCP、伙伴、记忆与安全存储等领域能力；是宿主无关的业务内核。

pub mod agent_loop;
pub mod agent_runtime;
pub mod approval;
pub mod budget;
pub mod checkpoint;
pub mod context;
pub mod events;
pub mod fs_pipeline;
pub mod mcp;
pub mod memory;
pub mod partner;
pub mod plugin;
pub mod plugin_host;
pub mod plugin_market;
pub mod profile;
pub mod projection;
pub mod recall;
pub mod recovery;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod web;

/// 当前 crate 的占位常量，用于验证 workspace 与测试链路可用。
pub const CRATE_NAME: &str = "witcode-core";

#[cfg(test)]
mod tests {
    use super::CRATE_NAME;

    #[test]
    fn crate_name_is_stable() {
        assert_eq!(CRATE_NAME, "witcode-core");
    }
}

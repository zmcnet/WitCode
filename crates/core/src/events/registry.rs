//! 事件 kind 闭集注册表：kind -> (domain, dispatch mode)。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{BusError, EventDomain, Result};

/// 五种派发模式。
///
/// - `Emit`：观察者，不可修改事件；全部调用后返回第一个错误。
/// - `Waterfall`：中间件，必须调用 `next.run(event)`，否则报错。
/// - `Parallel`：观察者并发执行（`std::thread::scope`），结果按注册顺序汇总。
/// - `Serial`：中间件顺序执行；不调用 `next` 即停止后续。
/// - `Bail`：同 `Serial` 签名；第一个错误终止链，未调用 `next` 视为成功终止。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchMode {
    /// 观察者模式。
    Emit,
    /// 瀑布中间件模式。
    Waterfall,
    /// 并发观察者模式。
    Parallel,
    /// 串行裁决模式。
    Serial,
    /// 遇错即停的串行裁决模式。
    Bail,
}

/// 单个 kind 的注册信息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventKindSpec {
    /// 该 kind 所属的域。
    pub domain: EventDomain,
    /// 该 kind 唯一支持的派发模式。
    pub mode: DispatchMode,
}

/// 事件 kind 注册表（闭集）。
#[derive(Debug, Clone, Default)]
pub struct EventRegistry {
    kinds: BTreeMap<String, EventKindSpec>,
}

/// session 域、Emit 派发的 kind（decision 0002 §2 全部 session 事件）。
const SESSION_EMIT_KINDS: &[&str] = &[
    "session/created",
    "session/resumed",
    "session/closed",
    "turn/started",
    "turn/completed",
    "turn/aborted",
    "step/started",
    "step/completed",
    "step/interrupted",
    "message/user",
    "message/assistant",
    "message/tool",
    "tool/intent",
    "tool/call",
    "tool/result",
    "approval/asked",
    "approval/decided",
    "approval/policy",
    "profile/switching",
    "profile/switched",
    "profile/switch_failed",
    "usage/recorded",
    // P11: restore appends a checkpoint/restored event; the checkpoint manager
    // itself lands separately, but the kind is part of the session closed set.
    "checkpoint/restored",
    // P12: context compaction/recall audit events (decision 0012 §6/§7).
    "context/offloaded",
    "context/cleared",
    "context/compacted",
    "context/recalled",
    "context/cache_break",
    // P13: budget guard actions/reservations and model routing events
    // (decision 0013 §2/§3/§4).
    "budget/reserved",
    "budget/released",
    "budget/settled",
    "budget/exhausted",
    "budget/action",
    "model/downgraded",
    "model/failover",
    // P14: partner consultations and long-term memory audit events
    // (decision 0016 §2/§3).
    "partner/consulted",
    "memory/extracted",
    "memory/confirmed",
    "memory/superseded",
    "memory/forgotten",
    "memory/retrieved",
    "memory/injected",
    "memory/policy",
    // P15: plugin ecosystem, MCP install/confirm and web share lifecycle
    // (decision 0017 §6). All are session-domain Emit events.
    "plugin/installed",
    "plugin/updated",
    "plugin/uninstalled",
    "plugin/enabled",
    "plugin/disabled",
    "plugin/trusted",
    "plugin/consent_required",
    "plugin/audit",
    "plugin/call",
    "plugin/subscribe",
    "mcp/installed",
    "mcp/confirmed",
    "mcp/removed",
    "web/share_started",
    "web/share_stopped",
    // P16: external runtime lifecycle, state arbitration, read-only output,
    // blocked sends and resume outcomes (decision 0018 §6). Session-domain
    // Emit events.
    "runtime/started",
    "runtime/exited",
    "runtime/state-changed",
    "runtime/output",
    "runtime/send_blocked",
    "runtime/resumed",
    "runtime/resume_unavailable",
    // P17: executable plugin host lifecycle, crash isolation and audited logs
    // (decision 0019 §5). Session-domain Emit events.
    "plugin/host_started",
    "plugin/host_crashed",
    "plugin/host_stopped",
    "plugin/host_unavailable",
    "plugin/host_message",
];

/// agent 域、Emit 派发的 kind。
const AGENT_EMIT_KINDS: &[&str] = &["agent/state_changed", "agent/heartbeat", "store/corrupted"];

/// agent 域、Parallel 派发的流式增量 kind。
const AGENT_PARALLEL_KINDS: &[&str] = &["agent/text_delta", "agent/tool_args_delta"];

/// capability 域、Emit 派发的 kind。
const CAPABILITY_EMIT_KINDS: &[&str] = &["capability/mounted", "capability/unmounted"];

impl EventRegistry {
    /// P14: 伙伴咨询事件 kind（session 域，Emit）。
    pub const PARTNER_CONSULTED: &'static str = "partner/consulted";

    /// P14: 自动抽取产生候选。
    pub const MEMORY_EXTRACTED: &'static str = "memory/extracted";
    /// P14: 候选被确认入库。
    pub const MEMORY_CONFIRMED: &'static str = "memory/confirmed";
    /// P14: 新记录取代旧记录。
    pub const MEMORY_SUPERSEDED: &'static str = "memory/superseded";
    /// P14: 记忆被软删除。
    pub const MEMORY_FORGOTTEN: &'static str = "memory/forgotten";
    /// P14: 召回结果（查询审计）。
    pub const MEMORY_RETRIEVED: &'static str = "memory/retrieved";
    /// P14: 注入块写入会话。
    pub const MEMORY_INJECTED: &'static str = "memory/injected";
    /// P14: 记忆策略变更。
    pub const MEMORY_POLICY: &'static str = "memory/policy";

    /// P14: 全部记忆事件 kind。
    pub const MEMORY_KINDS: &'static [&'static str] = &[
        Self::MEMORY_EXTRACTED,
        Self::MEMORY_CONFIRMED,
        Self::MEMORY_SUPERSEDED,
        Self::MEMORY_FORGOTTEN,
        Self::MEMORY_RETRIEVED,
        Self::MEMORY_INJECTED,
        Self::MEMORY_POLICY,
    ];

    /// P14: 全部伙伴事件 kind。
    pub const PARTNER_KINDS: &'static [&'static str] = &[Self::PARTNER_CONSULTED];

    /// P15: 本地插件安装完成。
    pub const PLUGIN_INSTALLED: &'static str = "plugin/installed";
    /// P15: 已安装插件更新。
    pub const PLUGIN_UPDATED: &'static str = "plugin/updated";
    /// P15: 插件卸载。
    pub const PLUGIN_UNINSTALLED: &'static str = "plugin/uninstalled";
    /// P15: 插件启用。
    pub const PLUGIN_ENABLED: &'static str = "plugin/enabled";
    /// P15: 插件禁用。
    pub const PLUGIN_DISABLED: &'static str = "plugin/disabled";
    /// P15: workspace trust 授予。
    pub const PLUGIN_TRUSTED: &'static str = "plugin/trusted";
    /// P15: 清单 consentRevision 高于已确认版本。
    pub const PLUGIN_CONSENT_REQUIRED: &'static str = "plugin/consent_required";
    /// P15: 能力调用审计落盘。
    pub const PLUGIN_AUDIT: &'static str = "plugin/audit";
    /// P15: 插件能力调用。
    pub const PLUGIN_CALL: &'static str = "plugin/call";
    /// P15: 插件能力订阅。
    pub const PLUGIN_SUBSCRIBE: &'static str = "plugin/subscribe";
    /// P15: MCP server 声明安装（待确认）。
    pub const MCP_INSTALLED: &'static str = "mcp/installed";
    /// P15: MCP server 授权确认。
    pub const MCP_CONFIRMED: &'static str = "mcp/confirmed";
    /// P15: MCP server 移除。
    pub const MCP_REMOVED: &'static str = "mcp/removed";
    /// P15: Web 只读分享启动。
    pub const WEB_SHARE_STARTED: &'static str = "web/share_started";
    /// P15: Web 只读分享停止。
    pub const WEB_SHARE_STOPPED: &'static str = "web/share_stopped";

    /// P15: 全部插件事件 kind。
    pub const PLUGIN_KINDS: &'static [&'static str] = &[
        Self::PLUGIN_INSTALLED,
        Self::PLUGIN_UPDATED,
        Self::PLUGIN_UNINSTALLED,
        Self::PLUGIN_ENABLED,
        Self::PLUGIN_DISABLED,
        Self::PLUGIN_TRUSTED,
        Self::PLUGIN_CONSENT_REQUIRED,
        Self::PLUGIN_AUDIT,
        Self::PLUGIN_CALL,
        Self::PLUGIN_SUBSCRIBE,
    ];

    /// P15: 全部 MCP 事件 kind。
    pub const MCP_KINDS: &'static [&'static str] =
        &[Self::MCP_INSTALLED, Self::MCP_CONFIRMED, Self::MCP_REMOVED];

    /// P15: 全部 Web 事件 kind。
    pub const WEB_KINDS: &'static [&'static str] =
        &[Self::WEB_SHARE_STARTED, Self::WEB_SHARE_STOPPED];

    /// P15: 本阶段新增的全部事件 kind。
    pub const P15_KINDS: &'static [&'static str] = &[
        Self::PLUGIN_INSTALLED,
        Self::PLUGIN_UPDATED,
        Self::PLUGIN_UNINSTALLED,
        Self::PLUGIN_ENABLED,
        Self::PLUGIN_DISABLED,
        Self::PLUGIN_TRUSTED,
        Self::PLUGIN_CONSENT_REQUIRED,
        Self::PLUGIN_AUDIT,
        Self::PLUGIN_CALL,
        Self::PLUGIN_SUBSCRIBE,
        Self::MCP_INSTALLED,
        Self::MCP_CONFIRMED,
        Self::MCP_REMOVED,
        Self::WEB_SHARE_STARTED,
        Self::WEB_SHARE_STOPPED,
    ];

    /// P16: 外部运行时启动。
    pub const RUNTIME_STARTED: &'static str = "runtime/started";
    /// P16: 外部运行时退出。
    pub const RUNTIME_EXITED: &'static str = "runtime/exited";
    /// P16: 仲裁后的状态变更。
    pub const RUNTIME_STATE_CHANGED: &'static str = "runtime/state-changed";
    /// P16: 只读输出增量（截断摘要）。
    pub const RUNTIME_OUTPUT: &'static str = "runtime/output";
    /// P16: 发送文本被审批/策略阻止。
    pub const RUNTIME_SEND_BLOCKED: &'static str = "runtime/send_blocked";
    /// P16: 会话成功 resume。
    pub const RUNTIME_RESUMED: &'static str = "runtime/resumed";
    /// P16: resume 不可用（pane 保留）。
    pub const RUNTIME_RESUME_UNAVAILABLE: &'static str = "runtime/resume_unavailable";

    /// P16: 全部运行时事件 kind。
    pub const RUNTIME_KINDS: &'static [&'static str] = &[
        Self::RUNTIME_STARTED,
        Self::RUNTIME_EXITED,
        Self::RUNTIME_STATE_CHANGED,
        Self::RUNTIME_OUTPUT,
        Self::RUNTIME_SEND_BLOCKED,
        Self::RUNTIME_RESUMED,
        Self::RUNTIME_RESUME_UNAVAILABLE,
    ];

    /// P16: 本阶段新增的全部事件 kind。
    pub const P16_KINDS: &'static [&'static str] = Self::RUNTIME_KINDS;

    /// P17: 可执行插件 host 启动并完成 initialize。
    pub const PLUGIN_HOST_STARTED: &'static str = "plugin/host_started";
    /// P17: 可执行插件 host 崩溃（传输结束/协议违规/握手失败）。
    pub const PLUGIN_HOST_CRASHED: &'static str = "plugin/host_crashed";
    /// P17: 可执行插件 host 停止（含强制 kill）。
    pub const PLUGIN_HOST_STOPPED: &'static str = "plugin/host_stopped";
    /// P17: 无可用的沙箱传输；host 未启动且绝不宿主 spawn。
    pub const PLUGIN_HOST_UNAVAILABLE: &'static str = "plugin/host_unavailable";
    /// P17: 插件 log 通知（只进审计，不写会话正文）。
    pub const PLUGIN_HOST_MESSAGE: &'static str = "plugin/host_message";

    /// P17: 全部可执行插件 host 事件 kind。
    pub const PLUGIN_HOST_KINDS: &'static [&'static str] = &[
        Self::PLUGIN_HOST_STARTED,
        Self::PLUGIN_HOST_CRASHED,
        Self::PLUGIN_HOST_STOPPED,
        Self::PLUGIN_HOST_UNAVAILABLE,
        Self::PLUGIN_HOST_MESSAGE,
    ];

    /// P17: 本阶段新增的全部事件 kind。
    pub const P17_KINDS: &'static [&'static str] = Self::PLUGIN_HOST_KINDS;

    /// 构造空的注册表（测试用；生产使用 [`EventRegistry::v1`]）。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 构造 P2 v1 注册表：登记 decision 0002 §2 的全部 kind。
    ///
    /// 默认所有事件使用 `Emit`；流式增量 `agent/text_delta` 与
    /// `agent/tool_args_delta` 使用 `Parallel`。其余派发模式供测试与后续
    /// 阶段通过自定义注册表启用。
    pub fn v1() -> Self {
        let mut registry = Self::default();
        for kind in SESSION_EMIT_KINDS {
            registry.insert(kind, EventDomain::Session, DispatchMode::Emit);
        }
        for kind in AGENT_EMIT_KINDS {
            registry.insert(kind, EventDomain::Agent, DispatchMode::Emit);
        }
        for kind in AGENT_PARALLEL_KINDS {
            registry.insert(kind, EventDomain::Agent, DispatchMode::Parallel);
        }
        for kind in CAPABILITY_EMIT_KINDS {
            registry.insert(kind, EventDomain::Capability, DispatchMode::Emit);
        }
        registry
    }

    /// 登记一个自定义 kind 及其 domain、派发模式。
    ///
    /// 主要供测试注册五种派发模式；重复登记返回
    /// [`BusError::DuplicateKind`]。
    pub fn register(
        &mut self,
        kind: impl Into<String>,
        domain: EventDomain,
        mode: DispatchMode,
    ) -> Result<()> {
        let kind = kind.into();
        if self.kinds.contains_key(&kind) {
            return Err(BusError::DuplicateKind(kind));
        }
        self.kinds.insert(kind, EventKindSpec { domain, mode });
        Ok(())
    }

    /// 链式登记自定义 kind；重复登记会 panic（测试构造器）。
    #[must_use]
    pub fn with_kind(
        mut self,
        kind: impl Into<String>,
        domain: EventDomain,
        mode: DispatchMode,
    ) -> Self {
        self.register(kind, domain, mode)
            .expect("duplicate event kind in test registry");
        self
    }

    /// 查询 kind 注册信息；未注册返回 `None`。
    pub fn spec(&self, kind: &str) -> Option<&EventKindSpec> {
        self.kinds.get(kind)
    }

    /// kind 是否已注册。
    pub fn contains(&self, kind: &str) -> bool {
        self.kinds.contains_key(kind)
    }

    /// 已注册 kind 数量。
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    /// 注册表是否为空。
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// 按字典序迭代全部 `(kind, spec)`。
    pub fn kinds(&self) -> impl Iterator<Item = (&str, &EventKindSpec)> + '_ {
        self.kinds.iter().map(|(kind, spec)| (kind.as_str(), spec))
    }

    /// v1 内部登记：调用方保证 kind 不重复。
    fn insert(&mut self, kind: &str, domain: EventDomain, mode: DispatchMode) {
        self.kinds
            .insert(kind.to_owned(), EventKindSpec { domain, mode });
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    const SESSION_KINDS: &[&str] = &[
        "session/created",
        "session/resumed",
        "session/closed",
        "turn/started",
        "turn/completed",
        "turn/aborted",
        "step/started",
        "step/completed",
        "step/interrupted",
        "message/user",
        "message/assistant",
        "message/tool",
        "tool/intent",
        "tool/call",
        "tool/result",
        "approval/asked",
        "approval/decided",
        "approval/policy",
        "profile/switching",
        "profile/switched",
        "profile/switch_failed",
        "usage/recorded",
        "checkpoint/restored",
        "context/offloaded",
        "context/cleared",
        "context/compacted",
        "context/recalled",
        "context/cache_break",
        "budget/reserved",
        "budget/released",
        "budget/settled",
        "budget/exhausted",
        "budget/action",
        "model/downgraded",
        "model/failover",
        "partner/consulted",
        "memory/extracted",
        "memory/confirmed",
        "memory/superseded",
        "memory/forgotten",
        "memory/retrieved",
        "memory/injected",
        "memory/policy",
        "plugin/installed",
        "plugin/updated",
        "plugin/uninstalled",
        "plugin/enabled",
        "plugin/disabled",
        "plugin/trusted",
        "plugin/consent_required",
        "plugin/audit",
        "plugin/call",
        "plugin/subscribe",
        "mcp/installed",
        "mcp/confirmed",
        "mcp/removed",
        "web/share_started",
        "web/share_stopped",
        "runtime/started",
        "runtime/exited",
        "runtime/state-changed",
        "runtime/output",
        "runtime/send_blocked",
        "runtime/resumed",
        "runtime/resume_unavailable",
        "plugin/host_started",
        "plugin/host_crashed",
        "plugin/host_stopped",
        "plugin/host_unavailable",
        "plugin/host_message",
    ];

    const AGENT_KINDS: &[&str] = &[
        "agent/text_delta",
        "agent/tool_args_delta",
        "agent/state_changed",
        "agent/heartbeat",
        "store/corrupted",
    ];

    const CAPABILITY_KINDS: &[&str] = &["capability/mounted", "capability/unmounted"];

    #[test]
    fn v1_registers_every_contract_kind() {
        let registry = EventRegistry::v1();
        assert_eq!(registry.len(), 77);

        for kind in SESSION_KINDS {
            let spec = registry.spec(kind).expect("session kind registered");
            assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
        }
        for kind in AGENT_KINDS {
            let spec = registry.spec(kind).expect("agent kind registered");
            assert_eq!(spec.domain, EventDomain::Agent, "kind {kind}");
        }
        for kind in CAPABILITY_KINDS {
            let spec = registry.spec(kind).expect("capability kind registered");
            assert_eq!(spec.domain, EventDomain::Capability, "kind {kind}");
        }
    }

    #[test]
    fn v1_binds_streaming_deltas_to_parallel() {
        let registry = EventRegistry::v1();
        assert_eq!(
            registry.spec("agent/text_delta").expect("registered").mode,
            DispatchMode::Parallel
        );
        assert_eq!(
            registry
                .spec("agent/tool_args_delta")
                .expect("registered")
                .mode,
            DispatchMode::Parallel
        );
        for kind in SESSION_KINDS
            .iter()
            .chain(AGENT_KINDS)
            .chain(CAPABILITY_KINDS)
        {
            if *kind == "agent/text_delta" || *kind == "agent/tool_args_delta" {
                continue;
            }
            assert_eq!(
                registry.spec(kind).expect("registered").mode,
                DispatchMode::Emit,
                "kind {kind}"
            );
        }
    }

    #[test]
    fn p14_partner_and_memory_kinds_are_session_emit() {
        let registry = EventRegistry::v1();
        assert_eq!(EventRegistry::MEMORY_KINDS.len(), 7);
        assert_eq!(EventRegistry::PARTNER_KINDS.len(), 1);

        for kind in EventRegistry::PARTNER_KINDS
            .iter()
            .chain(EventRegistry::MEMORY_KINDS)
        {
            let spec = registry.spec(kind).expect("P14 kind registered");
            assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
            assert_eq!(spec.mode, DispatchMode::Emit, "kind {kind}");
        }
    }

    #[test]
    fn p15_plugin_mcp_and_web_kinds_are_session_emit() {
        let registry = EventRegistry::v1();
        assert_eq!(EventRegistry::PLUGIN_KINDS.len(), 10);
        assert_eq!(EventRegistry::MCP_KINDS.len(), 3);
        assert_eq!(EventRegistry::WEB_KINDS.len(), 2);
        assert_eq!(EventRegistry::P15_KINDS.len(), 15);

        for kind in EventRegistry::P15_KINDS {
            let spec = registry.spec(kind).expect("P15 kind registered");
            assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
            assert_eq!(spec.mode, DispatchMode::Emit, "kind {kind}");
        }
        assert_eq!(
            EventRegistry::PLUGIN_CONSENT_REQUIRED,
            "plugin/consent_required"
        );
        assert_eq!(EventRegistry::WEB_SHARE_STARTED, "web/share_started");
    }

    #[test]
    fn p16_runtime_kinds_are_session_emit() {
        let registry = EventRegistry::v1();
        assert_eq!(EventRegistry::RUNTIME_KINDS.len(), 7);
        assert_eq!(EventRegistry::P16_KINDS, EventRegistry::RUNTIME_KINDS);

        for kind in EventRegistry::P16_KINDS {
            let spec = registry.spec(kind).expect("P16 kind registered");
            assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
            assert_eq!(spec.mode, DispatchMode::Emit, "kind {kind}");
        }
        assert_eq!(
            EventRegistry::RUNTIME_STATE_CHANGED,
            "runtime/state-changed"
        );
        assert_eq!(
            EventRegistry::RUNTIME_RESUME_UNAVAILABLE,
            "runtime/resume_unavailable"
        );
    }

    #[test]
    fn p17_plugin_host_kinds_are_session_emit() {
        let registry = EventRegistry::v1();
        assert_eq!(EventRegistry::PLUGIN_HOST_KINDS.len(), 5);
        assert_eq!(EventRegistry::P17_KINDS, EventRegistry::PLUGIN_HOST_KINDS);

        for kind in EventRegistry::P17_KINDS {
            let spec = registry.spec(kind).expect("P17 kind registered");
            assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
            assert_eq!(spec.mode, DispatchMode::Emit, "kind {kind}");
        }
        assert_eq!(EventRegistry::PLUGIN_HOST_STARTED, "plugin/host_started");
        assert_eq!(EventRegistry::PLUGIN_HOST_CRASHED, "plugin/host_crashed");
        assert_eq!(EventRegistry::PLUGIN_HOST_STOPPED, "plugin/host_stopped");
        assert_eq!(
            EventRegistry::PLUGIN_HOST_UNAVAILABLE,
            "plugin/host_unavailable"
        );
        assert_eq!(EventRegistry::PLUGIN_HOST_MESSAGE, "plugin/host_message");
    }

    #[test]
    fn custom_kind_registration_and_duplicate_detection() {
        let mut registry = EventRegistry::empty();
        registry
            .register("test/emit", EventDomain::Agent, DispatchMode::Emit)
            .expect("register");
        assert!(registry.contains("test/emit"));
        assert_eq!(registry.len(), 1);
        assert_eq!(
            registry
                .register("test/emit", EventDomain::Agent, DispatchMode::Emit)
                .expect_err("duplicate"),
            BusError::DuplicateKind("test/emit".to_owned())
        );
        assert!(registry.spec("missing/kind").is_none());
        assert!(!registry.is_empty());
    }
}

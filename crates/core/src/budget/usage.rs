//! 账本记录与成本口径（SPEC §11.1、decision 0013 §1）。
//!
//! 每次模型调用落一条 [`UsageRecord`]；账本 append-only，聚合由查询计算
//! （见 [`super::ledger`]）。本模块只定义数据形状与计算口径，不负责持久化。
//!
//! 计价口径（与 `crates/llm::usage` 保持一致）：
//!
//! - `billable_input = input_tokens - cached_input_tokens`（饱和减法，防负数）；
//! - `reasoning_tokens` 视为已包含在 `output_tokens` 中，不重复计入；
//! - `cache_write_input_tokens` 单独计成本，不从 input 中扣减；
//! - 预算 token 口径为 `input_tokens + output_tokens`：cached input 是 input
//!   的子集，cache write 由 adapter 语义决定，reasoning 已含在 output 中。
//!
//! `crates/llm::types::UsageRecord` 是 P6 的最小版本；宿主负责用 `From` /
//! 手工映射补全本记录，core 不依赖 llm crate。

use std::fmt;

use serde::{Deserialize, Serialize};

/// 代理类型（预算层级按此分账）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    /// 主代理。
    Main,
    /// 伙伴代理。
    Partner,
    /// 子代理。
    Sub,
}

impl AgentKind {
    /// 稳定的字符串标识（事件/日志/展示用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Partner => "partner",
            Self::Sub => "sub",
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 模型调用所属操作（区分执行成本与治理成本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    /// 主循环/普通对话。
    Chat,
    /// 上下文压缩。
    Compact,
    /// 摘要。
    Summarize,
    /// 伙伴咨询。
    PartnerConsult,
    /// 子代理运行。
    SubagentRun,
    /// 记忆抽取。
    MemoryExtract,
    /// 记忆 embedding。
    MemoryEmbed,
}

impl Operation {
    /// 稳定的字符串标识（事件/日志/展示用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Compact => "compact",
            Self::Summarize => "summarize",
            Self::PartnerConsult => "partner_consult",
            Self::SubagentRun => "subagent_run",
            Self::MemoryExtract => "memory_extract",
            Self::MemoryEmbed => "memory_embed",
        }
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 用量来源（provider 计量、估算或两者混合）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// Provider 原生 usage。
    Provider,
    /// 本地估算（计量缺失时按 fail-closed 记账）。
    Estimated,
    /// provider 与估算混合。
    Mixed,
}

impl UsageSource {
    /// 稳定的字符串标识（事件/日志/展示用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Estimated => "estimated",
            Self::Mixed => "mixed",
        }
    }
}

impl fmt::Display for UsageSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 一次模型调用的 token 用量（SPEC §11.1）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// 输入 token 总数（含缓存命中部分）。
    pub input_tokens: u64,
    /// 缓存命中的输入 token。
    pub cached_input_tokens: u64,
    /// 缓存写入的输入 token。
    pub cache_write_input_tokens: u64,
    /// 输出 token（语义上包含 reasoning）。
    pub output_tokens: u64,
    /// reasoning token；若已含在 output 中则不再重复计费。
    pub reasoning_tokens: u64,
}

impl Usage {
    /// 可计费输入：`input_tokens - cached_input_tokens`（饱和减法）。
    #[must_use]
    pub const fn billable_input_tokens(&self) -> u64 {
        self.input_tokens.saturating_sub(self.cached_input_tokens)
    }

    /// 预算 token 口径：`input_tokens + output_tokens`。
    ///
    /// cached input 是 input 的子集；reasoning 已含在 output 中，均不重复相加。
    #[must_use]
    pub const fn budget_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// 一次调用的成本（SPEC §11.1；币种随记录落账）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    /// 可计费输入成本。
    pub input: f64,
    /// 缓存命中输入成本。
    pub cached_input: f64,
    /// 缓存写入成本。
    pub cache_write: f64,
    /// 输出成本。
    pub output: f64,
    /// 总分；预算按此字段累计。
    pub total: f64,
    /// 币种（预算层级按 USD 计）。
    pub currency: String,
}

impl Cost {
    /// 零成本（指定币种）。
    #[must_use]
    pub fn zero(currency: impl Into<String>) -> Self {
        Self {
            currency: currency.into(),
            ..Self::default()
        }
    }

    /// 成本是否可用于预算记账：所有分部有限且非负。
    #[must_use]
    pub fn is_valid(&self) -> bool {
        [
            self.input,
            self.cached_input,
            self.cache_write,
            self.output,
            self.total,
        ]
        .iter()
        .all(|value| value.is_finite() && *value >= 0.0)
    }
}

/// 账本权威记录（decision 0013 §1 全字段）。
///
/// append-only：每次模型调用一条，不允许原地修改；聚合由账本查询计算。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecord {
    /// 记录 id；落账方分配，账本内唯一。
    pub id: String,
    /// 会话 id。
    pub session_id: String,
    /// turn id。
    pub turn_id: String,
    /// step id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    /// agent id。
    pub agent_id: String,
    /// 代理类型。
    pub agent_kind: AgentKind,
    /// 父代理 id（子代理/伙伴）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    /// Engine Profile id。
    pub profile_id: String,
    /// Engine Profile 版本。
    pub profile_version: String,
    /// provider 标识。
    pub provider: String,
    /// 模型名。
    pub model: String,
    /// provider 请求 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// 操作类型。
    pub operation: Operation,
    /// token 用量。
    pub usage: Usage,
    /// 用量语义标识（如 `openai.responses.v1`），由 adapter 声明。
    pub usage_semantics: String,
    /// 成本。
    pub cost: Cost,
    /// 价格表版本。
    pub price_table_version: String,
    /// 用量来源。
    pub source: UsageSource,
    /// 端到端延迟（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// 首 token 延迟（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    /// 本次调用经历的重试次数。
    #[serde(default)]
    pub retry_count: u32,
    /// 故障转移来源模型（发生 failover 时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover_from: Option<String>,
}

impl UsageRecord {
    /// 记账成本（USD）。
    #[must_use]
    pub fn cost_usd(&self) -> f64 {
        self.cost.total
    }

    /// 记账 token（见 [`Usage::budget_tokens`]）。
    #[must_use]
    pub fn budget_tokens(&self) -> u64 {
        self.usage.budget_tokens()
    }

    /// 是否为估算记录（计量缺失时的 fail-closed 记账）。
    #[must_use]
    pub fn is_estimated(&self) -> bool {
        matches!(self.source, UsageSource::Estimated | UsageSource::Mixed)
    }

    /// 记录是否可用于预算记账：id 非空且成本有限非负。
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.id.is_empty() && self.cost.is_valid()
    }
}

/// 聚合后的 token/cost 总量（账本查询结果）。
///
/// 所有累加均为饱和加法；`usd` 为记录 `cost.total` 之和。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    /// 记录条数（调用次数）。
    pub calls: u64,
    /// 输入 token 总数。
    pub input_tokens: u64,
    /// 缓存命中输入 token 总数。
    pub cached_input_tokens: u64,
    /// 缓存写入输入 token 总数。
    pub cache_write_input_tokens: u64,
    /// 输出 token 总数。
    pub output_tokens: u64,
    /// reasoning token 总数（已含在 output 中，不重复计入总量）。
    pub reasoning_tokens: u64,
    /// 可计费输入 token 总数。
    pub billable_input_tokens: u64,
    /// 预算 token 总数（`input + output`）。
    pub total_tokens: u64,
    /// 成本总数（USD）。
    pub usd: f64,
}

impl UsageTotals {
    /// 把一条记录累加进总量。
    pub fn accumulate(&mut self, record: &UsageRecord) {
        let usage = record.usage;
        self.calls = self.calls.saturating_add(1);
        self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(usage.cached_input_tokens);
        self.cache_write_input_tokens = self
            .cache_write_input_tokens
            .saturating_add(usage.cache_write_input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(usage.reasoning_tokens);
        self.billable_input_tokens = self
            .billable_input_tokens
            .saturating_add(usage.billable_input_tokens());
        self.total_tokens = self.total_tokens.saturating_add(usage.budget_tokens());
        self.usd += record.cost.total;
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn sample_record() -> UsageRecord {
        UsageRecord {
            id: "usage-1".to_owned(),
            session_id: "session-1".to_owned(),
            turn_id: "turn-1".to_owned(),
            step_id: Some("step-1".to_owned()),
            agent_id: "agent-main".to_owned(),
            agent_kind: AgentKind::Main,
            parent_agent_id: None,
            profile_id: "profile-codex".to_owned(),
            profile_version: "1.0.0".to_owned(),
            provider: "mock".to_owned(),
            model: "mock-frontier".to_owned(),
            request_id: Some("req-1".to_owned()),
            operation: Operation::Chat,
            usage: Usage {
                input_tokens: 1_000,
                cached_input_tokens: 400,
                cache_write_input_tokens: 50,
                output_tokens: 200,
                reasoning_tokens: 80,
            },
            usage_semantics: "mock.v1".to_owned(),
            cost: Cost {
                input: 0.000_6,
                cached_input: 0.000_04,
                cache_write: 0.000_01,
                output: 0.001_6,
                total: 0.002_25,
                currency: "USD".to_owned(),
            },
            price_table_version: "2026-12-01".to_owned(),
            source: UsageSource::Provider,
            latency_ms: Some(123),
            ttft_ms: Some(45),
            retry_count: 1,
            failover_from: Some("mock-frontier-v0".to_owned()),
        }
    }

    #[test]
    fn billable_input_subtracts_cached_saturating() {
        let usage = Usage {
            input_tokens: 1_000,
            cached_input_tokens: 400,
            cache_write_input_tokens: 50,
            output_tokens: 200,
            reasoning_tokens: 80,
        };
        assert_eq!(usage.billable_input_tokens(), 600);
        assert_eq!(usage.budget_tokens(), 1_200);

        let cached_over_input = Usage {
            input_tokens: 10,
            cached_input_tokens: 50,
            ..Usage::default()
        };
        assert_eq!(cached_over_input.billable_input_tokens(), 0);
    }

    #[test]
    fn cost_validity_rejects_non_finite_and_negative_parts() {
        assert!(Cost::zero("USD").is_valid());
        assert!(!Cost {
            total: f64::NAN,
            ..Cost::zero("USD")
        }
        .is_valid());
        assert!(!Cost {
            total: f64::INFINITY,
            ..Cost::zero("USD")
        }
        .is_valid());
        assert!(!Cost {
            input: -0.1,
            ..Cost::zero("USD")
        }
        .is_valid());
    }

    #[test]
    fn usage_record_serializes_snake_case_and_round_trips() {
        let record = sample_record();
        let value = serde_json::to_value(&record).expect("serialize");

        assert_eq!(value["agent_kind"], json!("main"));
        assert_eq!(value["operation"], json!("chat"));
        assert_eq!(value["source"], json!("provider"));
        assert!(value["usage"].get("billable_input_tokens").is_none());

        let restored: UsageRecord = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored, record);
    }

    #[test]
    fn optional_fields_may_be_omitted_on_deserialize() {
        let mut value = serde_json::to_value(sample_record()).expect("serialize");
        let object = value.as_object_mut().expect("object");
        object.remove("step_id");
        object.remove("parent_agent_id");
        object.remove("request_id");
        object.remove("latency_ms");
        object.remove("ttft_ms");
        object.remove("failover_from");

        let record: UsageRecord = serde_json::from_value(value).expect("deserialize");
        assert!(record.step_id.is_none());
        assert!(record.parent_agent_id.is_none());
        assert!(record.request_id.is_none());
        assert!(record.latency_ms.is_none());
        assert!(record.ttft_ms.is_none());
        assert!(record.failover_from.is_none());
        assert_eq!(record.retry_count, 1);
    }

    #[test]
    fn record_validity_requires_id_and_finite_cost() {
        let record = sample_record();
        assert!(record.is_valid());
        assert!(!record.is_estimated());

        let mut estimated = record.clone();
        estimated.source = UsageSource::Estimated;
        assert!(estimated.is_estimated());

        let mut empty_id = record.clone();
        empty_id.id.clear();
        assert!(!empty_id.is_valid());

        let mut bad_cost = record;
        bad_cost.cost.total = f64::NEG_INFINITY;
        assert!(!bad_cost.is_valid());
    }

    #[test]
    fn enum_labels_are_stable() {
        assert_eq!(AgentKind::Main.as_str(), "main");
        assert_eq!(AgentKind::Partner.as_str(), "partner");
        assert_eq!(AgentKind::Sub.as_str(), "sub");
        assert_eq!(Operation::PartnerConsult.as_str(), "partner_consult");
        assert_eq!(Operation::MemoryEmbed.as_str(), "memory_embed");
        assert_eq!(UsageSource::Mixed.as_str(), "mixed");
    }
}

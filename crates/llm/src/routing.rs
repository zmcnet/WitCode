//! 成本分级路由（decision 0013 §3 / SPEC §11.3、§12）。
//!
//! 本模块只做纯函数选型：按 [`Operation`] 的档位偏好从 `available` 中选择
//! [`ModelRef`]，不发起任何 IO，也不检查预算。预算降级是主动、可逆的：
//! 宿主在预算动作阶梯进入 `Degrade` 时传 `degraded = true`，恢复到正常档位
//! 时再以 `degraded = false` 重新调用即可。
//!
//! `available` 必须由宿主按 operation 的能力要求预过滤（例如 embedding 模型
//! 只应放进 `MemoryEmbed` 的候选）。本模块只认识 `cost_class`；`cost_class`
//! 缺失的模型视为不可路由（fail-closed），避免把未知价位模型用于记忆、
//! 摘要等治理操作。宿主应在构造 `available` 时用适配器能力补全档位。
//!
//! 与 failover 的分工：本模块是主动降级链，[`crate::failover`] 是被动故障
//! 转移链；两者都由宿主在决策后写 `model/downgraded` / `model/failover`
//! 事件。本模块只提供事件 payload 结构，不注册事件 kind、不写日志。

use serde::{Deserialize, Serialize};

use crate::types::{CostClass, ModelRef};

/// `model/downgraded` 事件中预算降级的原因值。
pub const DOWNGRADE_REASON_BUDGET: &str = "budget";

/// `model/downgraded` 事件中首选档位不可用的原因值。
pub const DOWNGRADE_REASON_CLASS_UNAVAILABLE: &str = "cost_class_unavailable";

/// 模型调用操作类型（decision 0013 §1 / SPEC §11.1）。
///
/// 该枚举与 `UsageRecord.operation` 的词汇表一致。core 的账本若定义自己的
/// `Operation`，由宿主做一一映射；llm 不依赖 core。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    /// 主循环/规划对话。
    Chat,
    /// 上下文压缩。
    Compact,
    /// 摘要/标题生成。
    Summarize,
    /// 伙伴咨询（正常应使用伙伴自己的 Profile 模型，此处仅作回退策略）。
    PartnerConsult,
    /// 子代理执行。
    SubagentRun,
    /// 记忆抽取。
    MemoryExtract,
    /// 记忆 embedding。
    MemoryEmbed,
}

/// 主循环：优先 frontier，其次 standard，最后 economy。
const CHAT_CLASSES: &[CostClass] = &[CostClass::Frontier, CostClass::Standard, CostClass::Economy];

/// 伙伴咨询回退：优先 standard，其次 frontier，最后 economy。
const PARTNER_CLASSES: &[CostClass] =
    &[CostClass::Standard, CostClass::Frontier, CostClass::Economy];

/// 子代理：优先 standard，economy 可回退；不让子代理静默升到 frontier。
const SUBAGENT_CLASSES: &[CostClass] = &[CostClass::Standard, CostClass::Economy];

/// 摘要/压缩/记忆：优先 economy，standard 可回退；禁止 frontier（可能带
/// reasoning 能力，且成本失控）。
const GOVERNANCE_CLASSES: &[CostClass] = &[CostClass::Economy, CostClass::Standard];

/// 预算降级档位：economy 优先，economy 不可用时退回 standard；绝不再用
/// frontier。没有可用档位时返回 `None`，由宿主停止或等待预算恢复。
const DEGRADED_CLASSES: &[CostClass] = &[CostClass::Economy, CostClass::Standard];

impl Operation {
    /// 正常运行时的档位偏好顺序。
    #[must_use]
    pub fn preferred_classes(self) -> &'static [CostClass] {
        match self {
            Self::Chat => CHAT_CLASSES,
            Self::PartnerConsult => PARTNER_CLASSES,
            Self::SubagentRun => SUBAGENT_CLASSES,
            Self::Compact | Self::Summarize | Self::MemoryExtract | Self::MemoryEmbed => {
                GOVERNANCE_CLASSES
            }
        }
    }

    /// 预算降级时的档位偏好顺序。
    #[must_use]
    pub fn degraded_classes(self) -> &'static [CostClass] {
        match self {
            Self::Chat | Self::PartnerConsult | Self::SubagentRun => DEGRADED_CLASSES,
            Self::Compact | Self::Summarize | Self::MemoryExtract | Self::MemoryEmbed => {
                GOVERNANCE_CLASSES
            }
        }
    }
}

/// 路由决策原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteReason {
    /// 使用首选档位。
    Preferred,
    /// 预算 Degrade 导致的主动降级。
    BudgetDegraded,
    /// 首选档位没有可用模型，回退到较低档位。
    ClassUnavailable,
}

/// `model/downgraded` 事件 payload（SPEC §11.3）。
///
/// 字段与事件契约一致：`{ from, to, reason }`。事件 kind 由 core 注册，
/// 本 crate 不写日志。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelDowngradedEvent {
    /// 正常档位本应选择的模型。
    pub from: ModelRef,
    /// 实际选择的降级模型。
    pub to: ModelRef,
    /// 降级原因（如 `budget` / `cost_class_unavailable`）。
    pub reason: String,
}

impl ModelDowngradedEvent {
    /// 用 from/to/原因构造事件 payload。
    #[must_use]
    pub fn new(from: ModelRef, to: ModelRef, reason: impl Into<String>) -> Self {
        Self {
            from,
            to,
            reason: reason.into(),
        }
    }
}

/// 路由的完整结果。
///
/// [`route`] 只返回模型；需要记录 `model/downgraded` 事件或解释档位时使用
/// [`route_decision`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteDecision {
    /// 请求的操作类型。
    pub operation: Operation,
    /// 选中的模型。
    pub model: ModelRef,
    /// 正常模式下首选档位（Chat = frontier，子代理 = standard，
    /// 治理操作 = economy）。
    pub requested_class: CostClass,
    /// 实际选中模型的档位。
    pub effective_class: CostClass,
    /// 决策原因。
    pub reason: RouteReason,
    /// 档位实际下降时的事件 payload；正常档位选中时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downgrade: Option<ModelDowngradedEvent>,
}

impl RouteDecision {
    /// 实际档位是否低于首选档位（主动或被动降级）。
    #[must_use]
    pub fn is_degraded(&self) -> bool {
        self.reason != RouteReason::Preferred
    }
}

/// 按操作类型与档位偏好选择模型。
///
/// - 主循环/规划：frontier → standard → economy；
/// - 子代理：standard → economy；
/// - 摘要/压缩/记忆：economy → standard（禁止 frontier）；
/// - `degraded = true`：economy → standard（禁止 frontier）。
///
/// 没有匹配档位的模型时返回 `None`（fail-closed）。
#[must_use]
pub fn route(operation: Operation, available: &[ModelRef], degraded: bool) -> Option<ModelRef> {
    route_decision(operation, available, degraded).map(|decision| decision.model)
}

/// 与 [`route`] 相同，但返回完整的档位与降级事件数据。
///
/// `downgrade` 仅在“正常档位能选中某个模型、实际却选了更低档位”时出现，
/// 因此 `from` 总是具体模型。首选档位整体缺失导致回退时，`reason` 为
/// [`RouteReason::ClassUnavailable`]，但不会伪造一个不存在的 `from`。
#[must_use]
pub fn route_decision(
    operation: Operation,
    available: &[ModelRef],
    degraded: bool,
) -> Option<RouteDecision> {
    let normal_preferences = operation.preferred_classes();
    let normal = select(available, normal_preferences);

    let preferences = if degraded {
        operation.degraded_classes()
    } else {
        normal_preferences
    };
    let selected = select(available, preferences)?;
    let effective_class = selected.cost_class?;

    let requested_class = normal_preferences.first().copied()?;
    let normal_class = normal.as_ref().and_then(|model| model.cost_class);
    let lower_than_normal = normal_class
        .is_some_and(|normal_class| class_rank(effective_class) < class_rank(normal_class));

    let reason = if lower_than_normal {
        if degraded {
            RouteReason::BudgetDegraded
        } else {
            RouteReason::ClassUnavailable
        }
    } else if effective_class != requested_class {
        RouteReason::ClassUnavailable
    } else {
        RouteReason::Preferred
    };

    let downgrade = normal
        .as_ref()
        .filter(|from| {
            from.cost_class
                .is_some_and(|from_class| class_rank(effective_class) < class_rank(from_class))
        })
        .map(|from| {
            let reason = match reason {
                RouteReason::BudgetDegraded => DOWNGRADE_REASON_BUDGET,
                _ => DOWNGRADE_REASON_CLASS_UNAVAILABLE,
            };
            ModelDowngradedEvent::new(from.clone(), selected.clone(), reason)
        });

    Some(RouteDecision {
        operation,
        model: selected,
        requested_class,
        effective_class,
        reason,
        downgrade,
    })
}

/// 档位从高到低的排序值；仅用于判断是否发生降级。
const fn class_rank(class: CostClass) -> u8 {
    match class {
        CostClass::Frontier => 3,
        CostClass::Standard => 2,
        CostClass::Economy => 1,
    }
}

/// 按偏好顺序选择第一个有显式档位匹配的模型；输入顺序决定同档位优先级。
fn select(available: &[ModelRef], preferences: &[CostClass]) -> Option<ModelRef> {
    preferences.iter().find_map(|preferred| {
        available
            .iter()
            .find(|model| model.cost_class == Some(*preferred))
            .cloned()
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn model(provider: &str, name: &str, class: CostClass) -> ModelRef {
        let mut model = ModelRef::new(provider, name);
        model.cost_class = Some(class);
        model
    }

    fn catalog() -> Vec<ModelRef> {
        // 故意把 economy 放在最前，验证选择依据是档位偏好而不是列表顺序。
        vec![
            model("mock", "economy-1", CostClass::Economy),
            model("mock", "standard-1", CostClass::Standard),
            model("mock", "frontier-1", CostClass::Frontier),
        ]
    }

    #[test]
    fn routes_each_operation_to_its_cost_class() {
        let available = catalog();

        assert_eq!(
            route(Operation::Chat, &available, false),
            Some(model("mock", "frontier-1", CostClass::Frontier))
        );
        assert_eq!(
            route(Operation::PartnerConsult, &available, false),
            Some(model("mock", "standard-1", CostClass::Standard))
        );
        assert_eq!(
            route(Operation::SubagentRun, &available, false),
            Some(model("mock", "standard-1", CostClass::Standard))
        );
        for operation in [
            Operation::Compact,
            Operation::Summarize,
            Operation::MemoryExtract,
            Operation::MemoryEmbed,
        ] {
            assert_eq!(
                route(operation, &available, false),
                Some(model("mock", "economy-1", CostClass::Economy)),
                "{operation:?} should route to economy"
            );
        }
    }

    #[test]
    fn budget_degrade_switches_to_economy_and_reports_event() {
        let available = catalog();
        let decision = route_decision(Operation::Chat, &available, true).expect("route");

        assert_eq!(decision.operation, Operation::Chat);
        assert_eq!(
            decision.model,
            model("mock", "economy-1", CostClass::Economy)
        );
        assert_eq!(decision.requested_class, CostClass::Frontier);
        assert_eq!(decision.effective_class, CostClass::Economy);
        assert_eq!(decision.reason, RouteReason::BudgetDegraded);
        assert!(decision.is_degraded());

        let event = decision.downgrade.expect("downgrade event");
        assert_eq!(event.from, model("mock", "frontier-1", CostClass::Frontier));
        assert_eq!(event.to, model("mock", "economy-1", CostClass::Economy));
        assert_eq!(event.reason, DOWNGRADE_REASON_BUDGET);
    }

    #[test]
    fn budget_degrade_falls_back_to_standard_without_economy() {
        let available = vec![
            model("mock", "frontier-1", CostClass::Frontier),
            model("mock", "standard-1", CostClass::Standard),
        ];
        let decision = route_decision(Operation::Chat, &available, true).expect("route");

        assert_eq!(
            decision.model,
            model("mock", "standard-1", CostClass::Standard)
        );
        assert_eq!(decision.effective_class, CostClass::Standard);
        assert_eq!(decision.reason, RouteReason::BudgetDegraded);

        let event = decision.downgrade.expect("downgrade event");
        assert_eq!(event.from, model("mock", "frontier-1", CostClass::Frontier));
        assert_eq!(event.to, model("mock", "standard-1", CostClass::Standard));
        assert_eq!(event.reason, DOWNGRADE_REASON_BUDGET);
    }

    #[test]
    fn budget_degrade_never_uses_frontier() {
        let available = vec![model("mock", "frontier-1", CostClass::Frontier)];

        assert_eq!(route(Operation::Chat, &available, true), None);
        assert_eq!(route_decision(Operation::Chat, &available, true), None);
    }

    #[test]
    fn missing_preferred_class_falls_back_and_explains() {
        let available = vec![model("mock", "standard-1", CostClass::Standard)];
        let decision = route_decision(Operation::Chat, &available, false).expect("route");

        assert_eq!(
            decision.model,
            model("mock", "standard-1", CostClass::Standard)
        );
        assert_eq!(decision.requested_class, CostClass::Frontier);
        assert_eq!(decision.effective_class, CostClass::Standard);
        assert_eq!(decision.reason, RouteReason::ClassUnavailable);
        assert_eq!(decision.downgrade, None);
    }

    #[test]
    fn governance_operations_never_select_frontier() {
        let available = vec![model("mock", "frontier-1", CostClass::Frontier)];

        for operation in [
            Operation::Compact,
            Operation::Summarize,
            Operation::MemoryExtract,
            Operation::MemoryEmbed,
        ] {
            assert_eq!(route(operation, &available, false), None);
        }
    }

    #[test]
    fn unknown_cost_class_is_not_routable() {
        let available = vec![ModelRef::new("mock", "unclassified")];

        assert_eq!(route(Operation::Chat, &available, false), None);
        assert_eq!(route(Operation::MemoryEmbed, &available, false), None);
    }

    #[test]
    fn empty_catalog_returns_none() {
        assert_eq!(route(Operation::Chat, &[], false), None);
        assert_eq!(route_decision(Operation::Chat, &[], true), None);
    }

    #[test]
    fn operation_serializes_with_contract_vocabulary() {
        assert_eq!(
            serde_json::to_string(&Operation::MemoryExtract).expect("serialize"),
            "\"memory_extract\""
        );
    }

    #[test]
    fn downgrade_event_serializes_from_to_reason() {
        let event = ModelDowngradedEvent::new(
            model("mock", "frontier-1", CostClass::Frontier),
            model("mock", "economy-1", CostClass::Economy),
            DOWNGRADE_REASON_BUDGET,
        );
        let value = serde_json::to_value(event).expect("serialize");

        assert_eq!(value["from"]["model"], "frontier-1");
        assert_eq!(value["to"]["model"], "economy-1");
        assert_eq!(value["reason"], DOWNGRADE_REASON_BUDGET);
    }
}

//! failover 链（decision 0013 §4 / SPEC §12）。
//!
//! 重试策略（[`crate::retry`]）先处理超时、限流等瞬时错误；重试耗尽后由
//! 本模块按 profile 的配置链选择下一个目标。链是纯配置数据，与伙伴列表
//! 无关；本模块不发起模型调用、不写日志，只返回决策与事件 payload。
//!
//! 切换前必须通过 [`BudgetView`] 检查目标是否可负担，避免 failover 绕过
//! 预算硬顶。`BudgetView` 定义在 llm crate，core/宿主通过适配器实现它，
//! 因此 llm 不依赖 core。
//!
//! 链的顺序即优先级。`next` 从失败目标在链中的位置之后继续；失败目标不在
//! 链中时从链首开始。重复模型（provider + model 相同）会被跳过，不会出现
//! `Switch { from == to }`。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::types::ModelRef;

/// 一次模型调用的 token 估算。
///
/// `input_tokens` 是总输入（按 `Usage` 语义包含缓存命中与缓存写入）；
/// `cached_input_tokens` 是其子集。[`BudgetView`] 实现负责结合目标模型的
/// 单价表与剩余额度判断是否可负担。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallEstimate {
    /// 总输入 token。
    pub input_tokens: u64,
    /// 缓存命中并复用的输入 token。
    pub cached_input_tokens: u64,
    /// 预估输出 token。
    pub output_tokens: u64,
}

impl CallEstimate {
    /// 构造不含缓存命中的估算。
    #[must_use]
    pub fn new(input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            input_tokens,
            cached_input_tokens: 0,
            output_tokens,
        }
    }

    /// 设置缓存命中的输入 token。
    #[must_use]
    pub fn with_cached_input(mut self, cached_input_tokens: u64) -> Self {
        self.cached_input_tokens = cached_input_tokens.min(self.input_tokens);
        self
    }
}

/// 预算只读视图。
///
/// core 的 `BudgetGuard` / 宿主适配器实现该 trait：根据目标模型的单价表、
/// 当前剩余额度与 `estimate` 返回是否允许切换。实现应把 `estimate` 视为
/// 预估而非硬保证；零 token 估算表示调用方未提供估算，实现应使用自己的
/// 保守下限或直接按剩余额度判断。
pub trait BudgetView {
    /// 在给定估算下，目标模型是否可负担。
    fn can_afford(&self, target: &ModelRef, estimate: &CallEstimate) -> bool;
}

/// 让闭包可以直接作为预算视图使用（测试与轻量宿主适配）。
impl<F> BudgetView for F
where
    F: Fn(&ModelRef, &CallEstimate) -> bool,
{
    fn can_afford(&self, target: &ModelRef, estimate: &CallEstimate) -> bool {
        self(target, estimate)
    }
}

/// 单个 Profile 的 failover 链（配置数据）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverChain {
    /// Profile 标识。
    pub profile_id: String,
    /// 按优先级排列的目标模型。
    pub targets: Vec<ModelRef>,
}

impl FailoverChain {
    /// 构造链；保留配置顺序与重复项，选择时再按 provider + model 去重。
    #[must_use]
    pub fn new(profile_id: impl Into<String>, targets: Vec<ModelRef>) -> Self {
        Self {
            profile_id: profile_id.into(),
            targets,
        }
    }

    /// 去重后的目标列表（保持首次出现顺序）。
    #[must_use]
    pub fn deduped_targets(&self) -> Vec<ModelRef> {
        dedupe(&self.targets)
    }
}

/// failover 决策（decision 0013 §4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FailoverDecision {
    /// 链中没有不同于失败目标的可切换目标；保持当前模型（由调用方决定
    /// 继续重试还是向上抛出）。
    RetrySame,
    /// 切换到链中的下一个目标。
    Switch {
        /// 刚失败、需要被替换的模型。
        from: ModelRef,
        /// 下一个目标。
        to: ModelRef,
    },
    /// 链已耗尽：`candidates` 是去重后的完整链，供 UI 呈现候选。
    Exhausted {
        /// 完整候选列表；未知 profile 或空链时为空。
        candidates: Vec<ModelRef>,
    },
    /// 后续候选全部超出预算；不得继续切换。
    BudgetBlocked {
        /// 可解释的原因。
        reason: String,
    },
}

impl FailoverDecision {
    /// 若决策是切换，返回 `(from, to)`。
    #[must_use]
    pub fn switched(&self) -> Option<(&ModelRef, &ModelRef)> {
        match self {
            Self::Switch { from, to } => Some((from, to)),
            _ => None,
        }
    }

    /// 为切换决策生成 `model/failover` 事件 payload；非切换决策返回 `None`。
    ///
    /// `reason` 由调用方根据失败分类填写（如 `timeout` / `rate_limit` /
    /// `quota_exhausted`）；事件 kind 由 core 注册。
    #[must_use]
    pub fn failover_event(&self, reason: impl Into<String>) -> Option<ModelFailoverEvent> {
        let (from, to) = self.switched()?;
        Some(ModelFailoverEvent {
            from: from.clone(),
            to: to.clone(),
            reason: reason.into(),
        })
    }

    /// 是否已经无法再切换（链耗尽或预算阻止）。
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Exhausted { .. } | Self::BudgetBlocked { .. })
    }
}

/// `model/failover` 事件 payload（SPEC §12）。
///
/// 字段与事件契约一致：`{ from, to, reason }`。事件 kind 由 core 注册，
/// 本 crate 不写日志。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFailoverEvent {
    /// 失败的模型。
    pub from: ModelRef,
    /// 切换到的模型。
    pub to: ModelRef,
    /// 失败原因（由调用方填写）。
    pub reason: String,
}

/// 按 Profile 管理 failover 链。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverRouter {
    #[serde(default)]
    chains: BTreeMap<String, FailoverChain>,
    /// `next` 使用的默认估算；需要精确估算时调用 [`Self::next_with_estimate`]。
    #[serde(default)]
    estimate: CallEstimate,
}

impl FailoverRouter {
    /// 空路由器。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 从链集合构造；同一 profile 重复出现时后写入的链生效。
    #[must_use]
    pub fn from_chains(chains: impl IntoIterator<Item = FailoverChain>) -> Self {
        let mut router = Self::new();
        for chain in chains {
            let _ = router.insert_chain(chain);
        }
        router
    }

    /// 注册一条链并返回自身（构建器风格）。
    #[must_use]
    pub fn with_chain(mut self, chain: FailoverChain) -> Self {
        let _ = self.insert_chain(chain);
        self
    }

    /// 设置 `next` 的默认估算。
    #[must_use]
    pub fn with_estimate(mut self, estimate: CallEstimate) -> Self {
        self.estimate = estimate;
        self
    }

    /// 更新 `next` 的默认估算。
    pub fn set_estimate(&mut self, estimate: CallEstimate) {
        self.estimate = estimate;
    }

    /// 当前的默认估算。
    #[must_use]
    pub fn estimate(&self) -> CallEstimate {
        self.estimate
    }

    /// 插入/替换一条链，返回被替换的旧链。
    pub fn insert_chain(&mut self, chain: FailoverChain) -> Option<FailoverChain> {
        self.chains.insert(chain.profile_id.clone(), chain)
    }

    /// 以 profile_id + targets 的便捷形式插入/替换一条链。
    pub fn insert_targets(
        &mut self,
        profile_id: impl Into<String>,
        targets: Vec<ModelRef>,
    ) -> Option<FailoverChain> {
        self.insert_chain(FailoverChain::new(profile_id, targets))
    }

    /// 查询某个 Profile 的链。
    #[must_use]
    pub fn chain(&self, profile_id: &str) -> Option<&FailoverChain> {
        self.chains.get(profile_id)
    }

    /// 遍历全部链（按 profile_id 排序）。
    pub fn chains(&self) -> impl Iterator<Item = &FailoverChain> {
        self.chains.values()
    }

    /// 已配置链数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.chains.len()
    }

    /// 是否没有任何链。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chains.is_empty()
    }

    /// 选择失败后的下一个目标（使用路由器配置的默认估算）。
    ///
    /// - 未知 profile / 空链：`Exhausted { candidates: vec![] }`（fail-closed，
    ///   不猜测其他 profile 的链）；
    /// - 链中只有失败模型本身：`RetrySame`；
    /// - 从失败模型之后按顺序选择第一个可负担目标；
    /// - 所有后续目标都超预算：`BudgetBlocked`；
    /// - 已到链尾：`Exhausted`，返回去重后的完整候选链。
    #[must_use]
    pub fn next(
        &self,
        profile_id: &str,
        failed: &ModelRef,
        budget: &dyn BudgetView,
    ) -> FailoverDecision {
        self.next_with_estimate(profile_id, failed, &self.estimate, budget)
    }

    /// 与 [`Self::next`] 相同，但使用调用方提供的 token 估算做预算检查。
    #[must_use]
    pub fn next_with_estimate(
        &self,
        profile_id: &str,
        failed: &ModelRef,
        estimate: &CallEstimate,
        budget: &dyn BudgetView,
    ) -> FailoverDecision {
        let Some(chain) = self.chains.get(profile_id) else {
            return FailoverDecision::Exhausted {
                candidates: Vec::new(),
            };
        };

        let targets = chain.deduped_targets();
        if targets.is_empty() {
            return FailoverDecision::Exhausted {
                candidates: Vec::new(),
            };
        }

        // 链里唯一的模型就是失败模型：没有可切换目标，也不伪造 from == to。
        if targets.len() == 1 && same_model(&targets[0], failed) {
            return FailoverDecision::RetrySame;
        }

        let start = targets.iter().position(|target| same_model(target, failed));
        let remaining: Vec<&ModelRef> = match start {
            Some(index) => targets[index + 1..]
                .iter()
                .filter(|target| !same_model(target, failed))
                .collect(),
            None => targets
                .iter()
                .filter(|target| !same_model(target, failed))
                .collect(),
        };

        if remaining.is_empty() {
            return FailoverDecision::Exhausted {
                candidates: targets,
            };
        }

        let mut blocked = Vec::new();
        for target in &remaining {
            if budget.can_afford(target, estimate) {
                return FailoverDecision::Switch {
                    from: failed.clone(),
                    to: (*target).clone(),
                };
            }
            blocked.push(format!("{}/{}", target.provider, target.model));
        }

        FailoverDecision::BudgetBlocked {
            reason: format!(
                "no affordable failover target for profile `{profile_id}`: {}",
                blocked.join(", ")
            ),
        }
    }
}

/// 模型身份：provider + model；`cost_class` / `context_window` 覆盖不影响
/// 是否为同一底层模型。
fn same_model(left: &ModelRef, right: &ModelRef) -> bool {
    left.provider == right.provider && left.model == right.model
}

fn dedupe(targets: &[ModelRef]) -> Vec<ModelRef> {
    let mut unique = Vec::with_capacity(targets.len());
    for target in targets {
        if !unique.iter().any(|existing| same_model(existing, target)) {
            unique.push(target.clone());
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use pretty_assertions::assert_eq;

    use super::*;

    fn model(provider: &str, name: &str) -> ModelRef {
        ModelRef::new(provider, name)
    }

    fn chain(profile_id: &str, targets: Vec<ModelRef>) -> FailoverChain {
        FailoverChain::new(profile_id, targets)
    }

    #[derive(Default)]
    struct FakeBudget {
        denied: Vec<(String, String)>,
        seen: RefCell<Vec<(String, String, CallEstimate)>>,
    }

    impl FakeBudget {
        fn deny(mut self, target: &ModelRef) -> Self {
            self.denied
                .push((target.provider.clone(), target.model.clone()));
            self
        }

        fn seen(&self) -> Vec<(String, String, CallEstimate)> {
            self.seen.borrow().clone()
        }
    }

    impl BudgetView for FakeBudget {
        fn can_afford(&self, target: &ModelRef, estimate: &CallEstimate) -> bool {
            self.seen
                .borrow_mut()
                .push((target.provider.clone(), target.model.clone(), *estimate));
            !self
                .denied
                .iter()
                .any(|(provider, name)| provider == &target.provider && name == &target.model)
        }
    }

    #[test]
    fn switches_in_chain_order() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let c = model("mock", "c");
        let router =
            FailoverRouter::new().with_chain(chain("codex", vec![a.clone(), b.clone(), c.clone()]));
        let budget = FakeBudget::default();

        assert_eq!(
            router.next("codex", &a, &budget),
            FailoverDecision::Switch {
                from: a.clone(),
                to: b.clone(),
            }
        );
        assert_eq!(
            router.next("codex", &b, &budget),
            FailoverDecision::Switch {
                from: b.clone(),
                to: c.clone(),
            }
        );
        assert_eq!(
            router.next("codex", &c, &budget),
            FailoverDecision::Exhausted {
                candidates: vec![a, b, c],
            }
        );
    }

    #[test]
    fn unknown_profile_is_exhausted_without_candidates() {
        let router = FailoverRouter::new().with_chain(chain("codex", vec![model("mock", "a")]));
        let budget = FakeBudget::default();

        assert_eq!(
            router.next("unknown", &model("mock", "a"), &budget),
            FailoverDecision::Exhausted {
                candidates: Vec::new(),
            }
        );
        assert!(router
            .next("unknown", &model("mock", "a"), &budget)
            .is_terminal());
    }

    #[test]
    fn empty_chain_is_exhausted_without_candidates() {
        let router = FailoverRouter::new().with_chain(chain("codex", Vec::new()));
        let budget = FakeBudget::default();

        assert_eq!(
            router.next("codex", &model("mock", "a"), &budget),
            FailoverDecision::Exhausted {
                candidates: Vec::new(),
            }
        );
    }

    #[test]
    fn duplicate_targets_are_skipped_and_not_reported() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let router =
            FailoverRouter::new().with_chain(chain("codex", vec![a.clone(), a.clone(), b.clone()]));
        let budget = FakeBudget::default();

        assert_eq!(
            router.next("codex", &a, &budget),
            FailoverDecision::Switch {
                from: a.clone(),
                to: b.clone(),
            }
        );
        assert_eq!(
            router.next("codex", &b, &budget),
            FailoverDecision::Exhausted {
                candidates: vec![a, b],
            }
        );
    }

    #[test]
    fn single_target_equal_to_failed_is_retry_same() {
        let a = model("mock", "a");
        let router = FailoverRouter::new().with_chain(chain("codex", vec![a.clone()]));
        let budget = FakeBudget::default();

        assert_eq!(
            router.next("codex", &a, &budget),
            FailoverDecision::RetrySame
        );
        assert!(!FailoverDecision::RetrySame.is_terminal());
    }

    #[test]
    fn failed_model_outside_chain_starts_at_chain_head() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let failed = model("mock", "outside");
        let router = FailoverRouter::new().with_chain(chain("codex", vec![a.clone(), b.clone()]));
        let budget = FakeBudget::default();

        assert_eq!(
            router.next("codex", &failed, &budget),
            FailoverDecision::Switch {
                from: failed,
                to: a,
            }
        );
    }

    #[test]
    fn budget_skips_unaffordable_targets() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let c = model("mock", "c");
        let router =
            FailoverRouter::new().with_chain(chain("codex", vec![a.clone(), b.clone(), c.clone()]));
        let budget = FakeBudget::default().deny(&b);

        assert_eq!(
            router.next("codex", &a, &budget),
            FailoverDecision::Switch { from: a, to: c }
        );
    }

    #[test]
    fn budget_blocks_when_no_remaining_target_is_affordable() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let c = model("mock", "c");
        let router =
            FailoverRouter::new().with_chain(chain("codex", vec![a.clone(), b.clone(), c.clone()]));
        let budget = FakeBudget::default().deny(&b).deny(&c);

        let decision = router.next("codex", &a, &budget);
        assert!(matches!(decision, FailoverDecision::BudgetBlocked { .. }));
        assert!(decision.is_terminal());
        match decision {
            FailoverDecision::BudgetBlocked { reason } => {
                assert!(reason.contains("mock/b"), "reason: {reason}");
                assert!(reason.contains("mock/c"), "reason: {reason}");
            }
            other => panic!("expected BudgetBlocked, got {other:?}"),
        }
    }

    #[test]
    fn exhausted_chain_wins_over_budget_check() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let router = FailoverRouter::new().with_chain(chain("codex", vec![a.clone(), b.clone()]));
        let budget = FakeBudget::default().deny(&b);

        // 已到链尾时不再做预算检查，直接呈现完整候选。
        assert_eq!(
            router.next("codex", &b, &budget),
            FailoverDecision::Exhausted {
                candidates: vec![a, b],
            }
        );
        assert!(budget.seen().is_empty());
    }

    #[test]
    fn next_forwards_router_estimate_and_next_with_estimate_overrides() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let router = FailoverRouter::new()
            .with_chain(chain("codex", vec![a.clone(), b.clone()]))
            .with_estimate(CallEstimate::new(100, 20));
        let budget = FakeBudget::default();

        let _ = router.next("codex", &a, &budget);
        assert_eq!(
            budget.seen(),
            vec![("mock".into(), "b".into(), CallEstimate::new(100, 20))]
        );

        let custom = CallEstimate::new(9_000, 1_000).with_cached_input(4_000);
        let _ = router.next_with_estimate("codex", &a, &custom, &budget);
        assert_eq!(
            budget.seen().last().cloned(),
            Some(("mock".into(), "b".into(), custom))
        );
    }

    #[test]
    fn closure_can_be_used_as_budget_view() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let router = FailoverRouter::new().with_chain(chain("codex", vec![a.clone(), b.clone()]));
        let budget = |_: &ModelRef, _: &CallEstimate| true;

        assert_eq!(
            router.next("codex", &a, &budget),
            FailoverDecision::Switch { from: a, to: b }
        );
    }

    #[test]
    fn switch_decision_builds_failover_event() {
        let a = model("mock", "a");
        let b = model("mock", "b");
        let decision = FailoverDecision::Switch {
            from: a.clone(),
            to: b.clone(),
        };
        let event = decision
            .failover_event("timeout")
            .expect("switch has event");

        assert_eq!(event.from, a);
        assert_eq!(event.to, b);
        assert_eq!(event.reason, "timeout");

        let value = serde_json::to_value(event).expect("serialize");
        assert_eq!(value["from"]["model"], "a");
        assert_eq!(value["to"]["model"], "b");
        assert_eq!(value["reason"], "timeout");

        assert!(FailoverDecision::RetrySame
            .failover_event("timeout")
            .is_none());
    }

    #[test]
    fn router_round_trips_as_config_data() {
        let router = FailoverRouter::new()
            .with_chain(chain("codex", vec![model("mock", "a"), model("mock", "b")]))
            .with_estimate(CallEstimate::new(2_000, 500));

        let encoded = serde_json::to_string(&router).expect("serialize");
        let decoded: FailoverRouter = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, router);
        assert_eq!(decoded.len(), 1);
        assert!(!decoded.is_empty());
        assert_eq!(
            decoded
                .chain("codex")
                .expect("chain")
                .deduped_targets()
                .len(),
            2
        );
        assert_eq!(decoded.chains().count(), 1);
    }
}

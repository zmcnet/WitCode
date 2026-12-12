//! P13-C integration tests: cost-class routing and failover chains.
//!
//! Contract: `data/decisions/0013-p13-budget-contract.md` §3–§4 and
//! `data/SPEC-v2.md` §11.3 / §12.
//!
//! These tests treat the LLM crate as a black box: routing is a pure function
//! over a catalog, and failover is a pure decision over a chain plus a budget
//! view. No HTTP, no provider keys and no session log are involved. The budget
//! view is implemented locally (or bridged from core's guard where the API
//! allows) so the tests do not depend on the working directory or on wall-clock
//! time.

use pretty_assertions::assert_eq;
use serde_json::json;

use witcode_core::budget::{
    AgentKind, BudgetEstimate, BudgetGuard, BudgetLimits, Cost, Operation as BudgetOperation,
    Usage, UsageRecord, UsageSource,
};
use witcode_llm::failover::{
    BudgetView, CallEstimate, FailoverChain, FailoverDecision, FailoverRouter, ModelFailoverEvent,
};
use witcode_llm::routing::{
    route, route_decision, Operation, RouteDecision, RouteReason, DOWNGRADE_REASON_BUDGET,
    DOWNGRADE_REASON_CLASS_UNAVAILABLE,
};
use witcode_llm::types::{CostClass, ModelRef};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn model(provider: &str, name: &str) -> ModelRef {
    ModelRef::new(provider, name)
}

fn classed(name: &str, class: CostClass) -> ModelRef {
    let mut reference = ModelRef::new("mock", name);
    reference.cost_class = Some(class);
    reference
}

/// Catalog with economy deliberately first: routing must use `cost_class`,
/// never list position.
fn catalog() -> Vec<ModelRef> {
    vec![
        classed("economy-1", CostClass::Economy),
        classed("standard-1", CostClass::Standard),
        classed("frontier-1", CostClass::Frontier),
    ]
}

/// Budget view that only allows models in an allow-list.
struct AllowList {
    allowed: Vec<(&'static str, &'static str)>,
}

impl AllowList {
    fn new(allowed: &[(&'static str, &'static str)]) -> Self {
        Self {
            allowed: allowed.to_vec(),
        }
    }
}

impl BudgetView for AllowList {
    fn can_afford(&self, target: &ModelRef, _estimate: &CallEstimate) -> bool {
        self.allowed
            .iter()
            .any(|(provider, name)| *provider == target.provider && *name == target.model)
    }
}

/// Budget view that rejects everything (exhausted session budget).
struct NoBudget;

impl BudgetView for NoBudget {
    fn can_afford(&self, _target: &ModelRef, _estimate: &CallEstimate) -> bool {
        false
    }
}

/// Records every budget probe so estimate forwarding is observable.
#[derive(Default)]
struct RecordingBudget {
    seen: std::cell::RefCell<Vec<(String, String, CallEstimate)>>,
}

impl RecordingBudget {
    fn seen(&self) -> Vec<(String, String, CallEstimate)> {
        self.seen.borrow().clone()
    }
}

impl BudgetView for RecordingBudget {
    fn can_afford(&self, target: &ModelRef, estimate: &CallEstimate) -> bool {
        self.seen
            .borrow_mut()
            .push((target.provider.clone(), target.model.clone(), *estimate));
        true
    }
}

fn three_model_router() -> (FailoverRouter, ModelRef, ModelRef, ModelRef) {
    let a = model("mock", "a");
    let b = model("mock", "b");
    let c = model("mock", "c");
    let router = FailoverRouter::new().with_chain(FailoverChain::new(
        "codex",
        vec![a.clone(), b.clone(), c.clone()],
    ));
    (router, a, b, c)
}

/// A ledger record with an explicit cost, used only to move core's guard into
/// a budget tier before consulting the failover router.
fn spend_record(id: &str, usd: f64) -> UsageRecord {
    UsageRecord {
        id: id.to_owned(),
        session_id: "session-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        step_id: None,
        agent_id: "main".to_owned(),
        agent_kind: AgentKind::Main,
        parent_agent_id: None,
        profile_id: "profile-codex".to_owned(),
        profile_version: "1.0.0".to_owned(),
        provider: "mock".to_owned(),
        model: "mock-frontier".to_owned(),
        request_id: None,
        operation: BudgetOperation::Chat,
        usage: Usage {
            input_tokens: 10,
            ..Usage::default()
        },
        usage_semantics: "mock.v1".to_owned(),
        cost: Cost {
            total: usd,
            currency: "USD".to_owned(),
            ..Cost::default()
        },
        price_table_version: "price-v1".to_owned(),
        source: UsageSource::Provider,
        latency_ms: None,
        ttft_ms: None,
        retry_count: 0,
        failover_from: None,
    }
}

// ---------------------------------------------------------------------------
// Routing: cost-class tiers
// ---------------------------------------------------------------------------

#[test]
fn chat_prefers_frontier_then_standard_then_economy() {
    let available = catalog();
    assert_eq!(
        route(Operation::Chat, &available, false),
        Some(classed("frontier-1", CostClass::Frontier))
    );

    let no_frontier = vec![
        classed("economy-1", CostClass::Economy),
        classed("standard-1", CostClass::Standard),
    ];
    assert_eq!(
        route(Operation::Chat, &no_frontier, false),
        Some(classed("standard-1", CostClass::Standard))
    );

    let economy_only = vec![classed("economy-1", CostClass::Economy)];
    assert_eq!(
        route(Operation::Chat, &economy_only, false),
        Some(classed("economy-1", CostClass::Economy))
    );
}

#[test]
fn subagent_prefers_standard_and_never_silently_uses_frontier() {
    let available = vec![classed("frontier-1", CostClass::Frontier)];
    assert_eq!(route(Operation::SubagentRun, &available, false), None);

    let standard = vec![
        classed("economy-1", CostClass::Economy),
        classed("standard-1", CostClass::Standard),
    ];
    assert_eq!(
        route(Operation::SubagentRun, &standard, false),
        Some(classed("standard-1", CostClass::Standard))
    );
}

#[test]
fn governance_operations_route_to_economy_and_never_frontier() {
    let available = catalog();
    for operation in [
        Operation::Compact,
        Operation::Summarize,
        Operation::MemoryExtract,
        Operation::MemoryEmbed,
    ] {
        assert_eq!(
            route(operation, &available, false),
            Some(classed("economy-1", CostClass::Economy)),
            "{operation:?} must route to economy"
        );
    }

    let frontier_only = vec![classed("frontier-1", CostClass::Frontier)];
    for operation in [
        Operation::Compact,
        Operation::Summarize,
        Operation::MemoryExtract,
        Operation::MemoryEmbed,
    ] {
        assert_eq!(
            route(operation, &frontier_only, false),
            None,
            "{operation:?} must not use a frontier model"
        );
    }
}

#[test]
fn budget_degrade_switches_chat_to_economy_and_emits_downgrade_event() {
    let decision: RouteDecision =
        route_decision(Operation::Chat, &catalog(), true).expect("degraded route");

    assert_eq!(decision.operation, Operation::Chat);
    assert_eq!(decision.model, classed("economy-1", CostClass::Economy));
    assert_eq!(decision.requested_class, CostClass::Frontier);
    assert_eq!(decision.effective_class, CostClass::Economy);
    assert_eq!(decision.reason, RouteReason::BudgetDegraded);
    assert!(decision.is_degraded());

    let downgrade = decision.downgrade.expect("downgrade payload");
    assert_eq!(downgrade.from, classed("frontier-1", CostClass::Frontier));
    assert_eq!(downgrade.to, classed("economy-1", CostClass::Economy));
    assert_eq!(downgrade.reason, DOWNGRADE_REASON_BUDGET);

    let payload = serde_json::to_value(&downgrade).expect("serialize downgrade");
    assert_eq!(payload["from"]["model"], json!("frontier-1"));
    assert_eq!(payload["to"]["model"], json!("economy-1"));
    assert_eq!(payload["reason"], json!("budget"));
}

#[test]
fn degraded_route_falls_back_to_standard_when_economy_is_missing() {
    let available = vec![
        classed("frontier-1", CostClass::Frontier),
        classed("standard-1", CostClass::Standard),
    ];
    let decision = route_decision(Operation::Chat, &available, true).expect("degraded route");

    assert_eq!(decision.model, classed("standard-1", CostClass::Standard));
    assert_eq!(decision.effective_class, CostClass::Standard);
    assert_eq!(decision.reason, RouteReason::BudgetDegraded);
    assert_eq!(
        decision.downgrade.expect("downgrade").reason,
        DOWNGRADE_REASON_BUDGET
    );
}

#[test]
fn degraded_route_never_uses_frontier() {
    let frontier_only = vec![classed("frontier-1", CostClass::Frontier)];
    assert_eq!(route(Operation::Chat, &frontier_only, true), None);
    assert_eq!(route_decision(Operation::Chat, &frontier_only, true), None);
}

#[test]
fn missing_cost_class_is_not_routable() {
    let unclassified = vec![model("mock", "unknown")];
    assert_eq!(route(Operation::Chat, &unclassified, false), None);
    assert_eq!(route(Operation::MemoryEmbed, &unclassified, false), None);
}

#[test]
fn class_unavailable_fallback_has_no_fabricated_from() {
    let available = vec![classed("standard-1", CostClass::Standard)];
    let decision = route_decision(Operation::Chat, &available, false).expect("route");

    assert_eq!(decision.requested_class, CostClass::Frontier);
    assert_eq!(decision.effective_class, CostClass::Standard);
    assert_eq!(decision.reason, RouteReason::ClassUnavailable);
    assert!(decision.downgrade.is_none());
    assert!(decision.is_degraded());
}

#[test]
fn governance_fallback_does_not_fabricate_unavailable_preferred_model() {
    // Economy is preferred for governance, but only standard is available.
    // The fallback is explained, yet no downgrade event is emitted because
    // there is no concrete economy model to point `from` at.
    let available = vec![classed("standard-1", CostClass::Standard)];
    let decision = route_decision(Operation::Summarize, &available, false).expect("route");

    assert_eq!(decision.requested_class, CostClass::Economy);
    assert_eq!(decision.effective_class, CostClass::Standard);
    assert_eq!(decision.reason, RouteReason::ClassUnavailable);
    assert!(decision.downgrade.is_none());
    assert!(decision.is_degraded());
    assert_eq!(DOWNGRADE_REASON_CLASS_UNAVAILABLE, "cost_class_unavailable");
}

#[test]
fn operation_vocabulary_matches_usage_contract() {
    for (operation, label) in [
        (Operation::Chat, "chat"),
        (Operation::Compact, "compact"),
        (Operation::Summarize, "summarize"),
        (Operation::PartnerConsult, "partner_consult"),
        (Operation::SubagentRun, "subagent_run"),
        (Operation::MemoryExtract, "memory_extract"),
        (Operation::MemoryEmbed, "memory_embed"),
    ] {
        assert_eq!(
            serde_json::to_string(&operation).expect("serialize"),
            format!("\"{label}\"")
        );
    }
}

// ---------------------------------------------------------------------------
// Failover: chain switching, exhaustion, budget blocking, events
// ---------------------------------------------------------------------------

#[test]
fn failover_switches_along_chain_in_order() {
    let (router, a, b, c) = three_model_router();
    let budget = AllowList::new(&[("mock", "a"), ("mock", "b"), ("mock", "c")]);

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
}

#[test]
fn exhausted_chain_reports_full_candidates_for_ui() {
    let (router, a, b, c) = three_model_router();
    let budget = AllowList::new(&[]);

    let decision = router.next("codex", &c, &budget);
    assert_eq!(
        decision,
        FailoverDecision::Exhausted {
            candidates: vec![a.clone(), b.clone(), c.clone()],
        }
    );
    assert!(decision.is_terminal());
    assert!(decision.switched().is_none());
    assert!(decision.failover_event("timeout").is_none());
}

#[test]
fn unknown_profile_is_terminal_without_candidates() {
    let router = FailoverRouter::new();
    let budget = AllowList::new(&[]);
    let decision = router.next("missing", &model("mock", "a"), &budget);

    assert_eq!(
        decision,
        FailoverDecision::Exhausted {
            candidates: Vec::new(),
        }
    );
    assert!(decision.is_terminal());
}

#[test]
fn failed_model_outside_chain_starts_from_chain_head() {
    let (router, a, _, _) = three_model_router();
    let budget = AllowList::new(&[("mock", "a")]);
    let failed = model("other", "outside");

    assert_eq!(
        router.next("codex", &failed, &budget),
        FailoverDecision::Switch {
            from: failed,
            to: a,
        }
    );
}

#[test]
fn budget_blocks_switch_when_no_remaining_target_is_affordable() {
    let (router, a, _b, _c) = three_model_router();
    let budget = NoBudget;

    let decision = router.next("codex", &a, &budget);
    match &decision {
        FailoverDecision::BudgetBlocked { reason } => {
            assert!(reason.contains("mock/b"), "reason: {reason}");
            assert!(reason.contains("mock/c"), "reason: {reason}");
            assert!(!reason.contains("mock/a"), "failed model is not a target");
        }
        other => panic!("expected BudgetBlocked, got {other:?}"),
    }
    assert!(decision.is_terminal());
    assert!(decision.failover_event("rate_limited").is_none());
}

#[test]
fn budget_skips_unaffordable_target_and_switches_to_next() {
    let (router, a, b, c) = three_model_router();
    // Cheap enough for c, but not b: failover must not stop at the first
    // unaffordable candidate.
    let budget = AllowList::new(&[("mock", "c")]);

    assert_eq!(
        router.next("codex", &a, &budget),
        FailoverDecision::Switch { from: a, to: c }
    );
    assert_eq!(b.model, "b");
}

#[test]
fn failover_estimate_is_forwarded_to_budget_view() {
    let (router, a, _, _) = three_model_router();
    let router = router.with_estimate(CallEstimate::new(1_200, 300));
    let budget = RecordingBudget::default();

    let _ = router.next("codex", &a, &budget);
    assert_eq!(
        budget.seen(),
        vec![(
            "mock".to_owned(),
            "b".to_owned(),
            CallEstimate::new(1_200, 300)
        )]
    );

    let custom = CallEstimate::new(8_000, 500).with_cached_input(3_000);
    let _ = router.next_with_estimate("codex", &a, &custom, &budget);
    assert_eq!(
        budget.seen().last().cloned(),
        Some(("mock".to_owned(), "b".to_owned(), custom))
    );
}

#[test]
fn switch_decision_builds_model_failover_event_payload() {
    let a = model("mock", "a");
    let b = model("mock", "b");
    let decision = FailoverDecision::Switch {
        from: a.clone(),
        to: b.clone(),
    };

    let event: ModelFailoverEvent = decision
        .failover_event("quota_exhausted")
        .expect("switch has payload");
    assert_eq!(event.from, a);
    assert_eq!(event.to, b);
    assert_eq!(event.reason, "quota_exhausted");

    let value = serde_json::to_value(&event).expect("serialize");
    assert_eq!(
        value,
        json!({
            "from": {"provider": "mock", "model": "a"},
            "to": {"provider": "mock", "model": "b"},
            "reason": "quota_exhausted"
        })
    );

    let round_trip: ModelFailoverEvent = serde_json::from_value(value).expect("deserialize");
    assert_eq!(round_trip, event);
}

#[test]
fn non_switch_decisions_have_no_failover_event() {
    assert!(FailoverDecision::RetrySame
        .failover_event("timeout")
        .is_none());
    assert!(FailoverDecision::Exhausted {
        candidates: Vec::new()
    }
    .failover_event("timeout")
    .is_none());
    assert!(FailoverDecision::BudgetBlocked {
        reason: "exhausted".to_owned()
    }
    .failover_event("timeout")
    .is_none());
}

#[test]
fn single_target_chain_equal_to_failed_model_retries_same() {
    let a = model("mock", "a");
    let router = FailoverRouter::new().with_chain(FailoverChain::new("solo", vec![a.clone()]));
    let budget = AllowList::new(&[("mock", "a")]);

    assert_eq!(
        router.next("solo", &a, &budget),
        FailoverDecision::RetrySame
    );
    assert!(!FailoverDecision::RetrySame.is_terminal());
}

#[test]
fn duplicate_chain_entries_are_skipped() {
    let a = model("mock", "a");
    let b = model("mock", "b");
    let router = FailoverRouter::new().with_chain(FailoverChain::new(
        "codex",
        vec![a.clone(), a.clone(), b.clone()],
    ));
    let budget = AllowList::new(&[("mock", "b")]);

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
fn retry_exhaustion_then_failover_switches_after_attempts() {
    // The decision contract is "retry first, then switch": simulate the retry
    // budget being spent, then ask the router for the next target.
    let policy = witcode_llm::retry::RetryPolicy::default();
    assert_eq!(policy.request_attempts(), 4);

    let (router, a, b, _) = three_model_router();
    let budget = AllowList::new(&[("mock", "b")]);
    let mut attempts = 0_u32;
    let mut decision = FailoverDecision::RetrySame;
    while attempts < policy.request_attempts() {
        attempts += 1;
        // All retries against `a` fail; only after the last attempt do we ask
        // for a failover target.
        if attempts == policy.request_attempts() {
            decision = router.next("codex", &a, &budget);
        }
    }

    assert_eq!(attempts, 4);
    assert_eq!(decision, FailoverDecision::Switch { from: a, to: b });
}

#[test]
fn chains_are_configuration_data_independent_of_partners() {
    let (router, _, _, _) = three_model_router();
    assert_eq!(router.len(), 1);
    assert_eq!(
        router
            .chain("codex")
            .expect("codex chain")
            .deduped_targets()
            .len(),
        3
    );
    assert!(router.chain("partner-list").is_none());

    let encoded = serde_json::to_string(&router).expect("serialize router");
    let decoded: FailoverRouter = serde_json::from_str(&encoded).expect("deserialize router");
    assert_eq!(decoded, router);
}

#[test]
fn closure_budget_view_blocks_failover() {
    let (router, a, _, _) = three_model_router();
    let exhausted = |_: &ModelRef, _: &CallEstimate| false;

    assert!(matches!(
        router.next("codex", &a, &exhausted),
        FailoverDecision::BudgetBlocked { .. }
    ));
}

#[test]
fn failover_consults_core_budget_guard_hard_stop() {
    let (router, a, b, _) = three_model_router();

    // A guard at 100% of the session budget must block the switch: failover
    // may not bypass the hard stop.
    let mut exhausted_guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
    exhausted_guard
        .record_usage(spend_record("u1", 100.0))
        .expect("spend to 100%");
    let blocked = |_: &ModelRef, _: &CallEstimate| {
        !exhausted_guard
            .check("main", AgentKind::Main, BudgetEstimate::default())
            .is_stop()
    };
    assert!(matches!(
        router.next("codex", &a, &blocked),
        FailoverDecision::BudgetBlocked { .. }
    ));

    // Below the hard stop the switch is still allowed even in the Degrade tier.
    let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
    guard
        .record_usage(spend_record("u2", 80.0))
        .expect("spend to 80%");
    let affordable = |_: &ModelRef, _: &CallEstimate| {
        !guard
            .check("main", AgentKind::Main, BudgetEstimate::default())
            .is_stop()
    };
    assert_eq!(
        router.next("codex", &a, &affordable),
        FailoverDecision::Switch { from: a, to: b }
    );
}

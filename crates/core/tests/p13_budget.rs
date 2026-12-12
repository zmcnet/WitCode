//! P13-C integration tests: budget ledger, guard ladder, reservations,
//! orphan cleanup, aggregation, fail-closed accounting and OTel attributes.
//!
//! Contract: `data/decisions/0013-p13-budget-contract.md` §1–§2, §5 and
//! `data/SPEC-v2.md` §11.1–§11.4.
//!
//! Time-sensitive reservation behaviour is exercised through the explicit
//! `expire_reservations_at` seam rather than wall-clock sleeps, so the tests are
//! deterministic on CI. No test depends on the process working directory, and
//! no real provider/key is involved: costs are fixed numbers written into the
//! in-memory ledger.

use pretty_assertions::assert_eq;

use witcode_core::budget::otel::{keys, AttributeValue, SpanAttributes};
use witcode_core::budget::{
    AgentKind, BudgetAction, BudgetError, BudgetEstimate, BudgetGuard, BudgetLimits, Cost,
    LedgerError, LedgerScope, MemoryUsageLedger, Operation, Reservation, ReservationStatus, Usage,
    UsageLedger, UsageRecord, UsageSource,
};
use witcode_core::context::Layer;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn record(
    id: &str,
    turn: &str,
    agent: &str,
    kind: AgentKind,
    operation: Operation,
    usd: f64,
    tokens: u64,
) -> UsageRecord {
    UsageRecord {
        id: id.to_owned(),
        session_id: "session-1".to_owned(),
        turn_id: turn.to_owned(),
        step_id: None,
        agent_id: agent.to_owned(),
        agent_kind: kind,
        parent_agent_id: None,
        profile_id: "profile-codex".to_owned(),
        profile_version: "1.0.0".to_owned(),
        provider: "mock".to_owned(),
        model: "mock-standard".to_owned(),
        request_id: None,
        operation,
        usage: Usage {
            input_tokens: tokens,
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

fn main_chat(id: &str, usd: f64, tokens: u64) -> UsageRecord {
    record(
        id,
        "turn-1",
        "main",
        AgentKind::Main,
        Operation::Chat,
        usd,
        tokens,
    )
}

fn sub_run(id: &str, agent: &str, usd: f64, tokens: u64) -> UsageRecord {
    record(
        id,
        "turn-1",
        agent,
        AgentKind::Sub,
        Operation::SubagentRun,
        usd,
        tokens,
    )
}

fn guard(limits: BudgetLimits) -> BudgetGuard {
    BudgetGuard::new(limits)
}

fn check_zero(guard: &BudgetGuard, agent: &str, kind: AgentKind) -> BudgetAction {
    guard.check(agent, kind, BudgetEstimate::default())
}

// ---------------------------------------------------------------------------
// 50/70/100 ladder boundaries
// ---------------------------------------------------------------------------

#[test]
fn usd_ladder_boundaries_are_49_50_70_and_100_percent() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));

    guard
        .record_usage(main_chat("u1", 49.0, 0))
        .expect("spend 49%");
    assert_eq!(
        check_zero(&guard, "main", AgentKind::Main),
        BudgetAction::Allow
    );

    guard
        .record_usage(main_chat("u2", 1.0, 0))
        .expect("spend to 50%");
    assert_eq!(
        check_zero(&guard, "main", AgentKind::Main),
        BudgetAction::Notify {
            remaining_usd: 50.0
        }
    );

    guard
        .record_usage(main_chat("u3", 19.0, 0))
        .expect("spend to 69%");
    assert_eq!(
        check_zero(&guard, "main", AgentKind::Main),
        BudgetAction::Notify {
            remaining_usd: 31.0
        }
    );

    guard
        .record_usage(main_chat("u4", 1.0, 0))
        .expect("spend to 70%");
    let degrade = check_zero(&guard, "main", AgentKind::Main);
    assert!(degrade.is_degrade(), "70% must degrade: {degrade:?}");
    match degrade {
        BudgetAction::Degrade { reason } => {
            assert!(reason.contains("degrade at 70%"), "reason: {reason}");
        }
        other => panic!("expected Degrade, got {other:?}"),
    }

    guard
        .record_usage(main_chat("u5", 29.0, 0))
        .expect("spend to 99%");
    assert!(check_zero(&guard, "main", AgentKind::Main).is_degrade());

    guard
        .record_usage(main_chat("u6", 1.0, 0))
        .expect("spend to 100%");
    let stop = check_zero(&guard, "main", AgentKind::Main);
    assert!(stop.is_stop(), "100% must stop: {stop:?}");
    match stop {
        BudgetAction::Stop { reason } => {
            assert!(reason.contains("hard stop at 100%"), "reason: {reason}");
        }
        other => panic!("expected Stop, got {other:?}"),
    }
}

#[test]
fn estimate_is_included_in_the_ladder_decision() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    guard
        .record_usage(main_chat("u1", 40.0, 0))
        .expect("spend 40%");

    assert_eq!(
        guard.check("main", AgentKind::Main, BudgetEstimate::from_usd(9.0)),
        BudgetAction::Allow
    );
    assert_eq!(
        guard.check("main", AgentKind::Main, BudgetEstimate::from_usd(10.0)),
        BudgetAction::Notify {
            remaining_usd: 60.0
        }
    );
    assert!(guard
        .check("main", AgentKind::Main, BudgetEstimate::from_usd(30.0))
        .is_degrade());
    assert!(guard
        .check("main", AgentKind::Main, BudgetEstimate::from_usd(60.0))
        .is_stop());
}

#[test]
fn token_ladder_is_independent_of_usd() {
    let mut guard = guard(BudgetLimits::default().with_session_tokens(1_000));

    guard
        .record_usage(main_chat("u1", 0.0, 499))
        .expect("spend 499 tokens");
    assert_eq!(
        check_zero(&guard, "main", AgentKind::Main),
        BudgetAction::Allow
    );

    guard
        .record_usage(main_chat("u2", 0.0, 1))
        .expect("spend to 500 tokens");
    assert!(matches!(
        check_zero(&guard, "main", AgentKind::Main),
        BudgetAction::Notify { .. }
    ));

    guard
        .record_usage(main_chat("u3", 0.0, 200))
        .expect("spend to 700 tokens");
    let degrade = check_zero(&guard, "main", AgentKind::Main);
    match degrade {
        BudgetAction::Degrade { reason } => {
            assert!(reason.contains("session tokens"), "reason: {reason}");
        }
        other => panic!("expected Degrade, got {other:?}"),
    }

    guard
        .record_usage(main_chat("u4", 0.0, 300))
        .expect("spend to 1000 tokens");
    assert!(check_zero(&guard, "main", AgentKind::Main).is_stop());
}

#[test]
fn token_ratio_can_be_stricter_than_usd_within_one_layer() {
    // 10% of the USD budget but 90% of the token budget must degrade, and the
    // reported layer must name the token track.
    let mut guard = guard(
        BudgetLimits::default()
            .with_session_usd(100.0)
            .with_session_tokens(100),
    );
    guard
        .record_usage(main_chat("u1", 10.0, 90))
        .expect("spend");

    let action = check_zero(&guard, "main", AgentKind::Main);
    match action {
        BudgetAction::Degrade { reason } => {
            assert!(reason.contains("session tokens"), "reason: {reason}");
        }
        other => panic!("expected token Degrade, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Multiple layers: strictest wins
// ---------------------------------------------------------------------------

#[test]
fn strictest_layer_wins_across_session_kind_and_agent_limits() {
    let limits = BudgetLimits::default()
        .with_session_usd(100.0)
        .with_kind_usd(AgentKind::Sub, 10.0)
        .with_subagent_usd(5.0);
    let mut guard = guard(limits);

    guard
        .record_usage(main_chat("m1", 60.0, 0))
        .expect("main spend");
    guard
        .record_usage(sub_run("s1", "sub-a", 4.5, 0))
        .expect("sub spend");

    // Main: 64.5% session -> Notify; remaining is the tightest layer.
    assert_eq!(
        check_zero(&guard, "main", AgentKind::Main),
        BudgetAction::Notify {
            remaining_usd: 35.5
        }
    );

    // Sub-a: 90% of the per-subagent limit beats 45% of the kind limit.
    let sub_action = check_zero(&guard, "sub-a", AgentKind::Sub);
    match sub_action {
        BudgetAction::Degrade { reason } => {
            assert!(reason.contains("subagent sub-a"), "reason: {reason}");
        }
        other => panic!("expected subagent Degrade, got {other:?}"),
    }

    // Another sub agent has no per-agent history. The session layer (64.5%)
    // sets the action tier, and the tightest remaining budget is the fresh
    // agent's own 5.0 USD sub-agent allowance.
    let fresh_sub = check_zero(&guard, "sub-b", AgentKind::Sub);
    assert_eq!(fresh_sub, BudgetAction::Notify { remaining_usd: 5.0 });
}

#[test]
fn kind_limit_beats_a_looser_per_agent_limit() {
    let limits = BudgetLimits::default()
        .with_session_usd(1_000.0)
        .with_kind_usd(AgentKind::Sub, 10.0)
        .with_subagent_usd(100.0);
    let mut guard = guard(limits);
    guard
        .record_usage(sub_run("s1", "sub-a", 9.0, 0))
        .expect("sub spend");

    let action = check_zero(&guard, "sub-a", AgentKind::Sub);
    match action {
        BudgetAction::Degrade { reason } => {
            assert!(reason.contains("agent kind sub"), "reason: {reason}");
        }
        other => panic!("expected kind Degrade, got {other:?}"),
    }
}

#[test]
fn per_partner_and_per_turn_limits_are_enforced() {
    let limits = BudgetLimits::default()
        .with_session_usd(100.0)
        .with_partner_usd(3.0)
        .with_turn_usd(2.0);
    let mut guard = guard(limits);

    guard
        .record_usage(record(
            "p1",
            "partner-turn",
            "partner-a",
            AgentKind::Partner,
            Operation::PartnerConsult,
            2.7,
            0,
        ))
        .expect("partner spend");
    let partner_action = check_zero(&guard, "partner-a", AgentKind::Partner);
    assert!(partner_action.is_degrade(), "{partner_action:?}");

    guard.set_current_turn(Some("turn-1".to_owned()));
    guard
        .record_usage(record(
            "p2",
            "turn-1",
            "main",
            AgentKind::Main,
            Operation::Chat,
            1.9,
            0,
        ))
        .expect("turn spend");
    let turn_action = check_zero(&guard, "main", AgentKind::Main);
    match turn_action {
        BudgetAction::Degrade { reason } => {
            assert!(reason.contains("turn turn-1"), "reason: {reason}");
        }
        other => panic!("expected turn Degrade, got {other:?}"),
    }

    // A different turn is unaffected by the per-turn limit, and session spend
    // (4.6%) is still below the Notify tier.
    guard.set_current_turn(Some("turn-2".to_owned()));
    assert_eq!(
        check_zero(&guard, "main", AgentKind::Main),
        BudgetAction::Allow
    );
}

// ---------------------------------------------------------------------------
// Reservations: reject, settle, release
// ---------------------------------------------------------------------------

#[test]
fn reserve_is_rejected_at_the_hundred_percent_boundary() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    guard
        .record_usage(main_chat("u1", 99.0, 0))
        .expect("spend 99%");

    let error = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(1.0))
        .expect_err("reserve would hit 100%");
    assert!(matches!(error, BudgetError::Exhausted(_)));
    assert!(guard.active_reservations().is_empty());

    // Below the boundary the reservation is accepted and counts immediately.
    let reservation = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(0.5))
        .expect("99.5% is allowed");
    assert_eq!(reservation.usd, 0.5);
    assert_eq!(guard.reserved_usd(), 0.5);
    assert_eq!(guard.active_reservations().len(), 1);
}

#[test]
fn reserve_rejects_invalid_estimates_without_touching_state() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.01] {
        let error = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(bad))
            .expect_err("invalid estimate");
        assert!(
            matches!(error, BudgetError::InvalidEstimate(_)),
            "bad value {bad} produced {error:?}"
        );
    }
    assert!(guard.active_reservations().is_empty());
}

#[test]
fn active_reservation_pushes_the_ladder_into_degrade() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let _reservation = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(60.0))
        .expect("reserve 60%");

    // With 60% reserved, a 10% call crosses 70%.
    let action = guard.check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(10.0));
    assert!(action.is_degrade(), "{action:?}");
    assert_eq!(guard.remaining_usd(), Some(40.0));
}

#[test]
fn settle_replaces_the_reservation_with_actual_usage() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let reservation = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::new(50.0, 5_000))
        .expect("reserve");

    guard
        .settle(&reservation, sub_run("u1", "sub-a", 4.0, 400))
        .expect("settle");

    assert_eq!(guard.reserved_usd(), 0.0);
    assert_eq!(guard.reserved_tokens(), 0);
    assert_eq!(guard.spent_usd(), 4.0);
    assert_eq!(guard.spent_tokens(), 400);
    assert_eq!(
        guard.reservation_status(&reservation.id),
        Some(ReservationStatus::Settled)
    );
    assert_eq!(guard.records().len(), 1);

    let double = guard
        .settle(&reservation, sub_run("u2", "sub-a", 1.0, 100))
        .expect_err("double settle");
    assert!(matches!(double, BudgetError::ReservationAlreadySettled(_)));
    assert_eq!(guard.spent_usd(), 4.0);
}

#[test]
fn actual_usage_above_the_reservation_replaces_it() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let reservation = guard
        .reserve(
            "partner-a",
            AgentKind::Partner,
            BudgetEstimate::from_usd(10.0),
        )
        .expect("reserve");

    guard
        .settle(
            &reservation,
            record(
                "u1",
                "turn-1",
                "partner-a",
                AgentKind::Partner,
                Operation::PartnerConsult,
                15.0,
                1_500,
            ),
        )
        .expect("settle overrun");

    assert_eq!(guard.reserved_usd(), 0.0);
    assert_eq!(guard.spent_usd(), 15.0);
    assert_eq!(guard.remaining_usd(), Some(85.0));
}

#[test]
fn settle_rejects_agent_mismatch_and_keeps_the_reservation_active() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let reservation = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(50.0))
        .expect("reserve");

    let error = guard
        .settle(&reservation, sub_run("u1", "sub-b", 1.0, 100))
        .expect_err("agent mismatch");
    assert_eq!(
        error,
        BudgetError::AgentMismatch {
            stored: "sub-a".to_owned(),
            actual: "sub-b".to_owned(),
        }
    );
    assert_eq!(guard.reserved_usd(), 50.0);
    assert_eq!(
        guard.reservation_status(&reservation.id),
        Some(ReservationStatus::Active)
    );
}

#[test]
fn release_returns_the_estimate_and_late_usage_still_lands() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let reservation = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(50.0))
        .expect("reserve");

    guard.release(&reservation).expect("release");
    assert_eq!(guard.reserved_usd(), 0.0);
    assert_eq!(
        guard.reservation_status(&reservation.id),
        Some(ReservationStatus::Released)
    );
    // Release is idempotent and does not resurrect the hold.
    guard.release(&reservation).expect("release again");
    assert_eq!(guard.reserved_usd(), 0.0);
    assert_eq!(
        guard.check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(10.0)),
        BudgetAction::Allow
    );

    // A late partner/sub-agent result still settles against the released hold.
    guard
        .settle(&reservation, sub_run("u1", "sub-a", 5.0, 500))
        .expect("late settle");
    assert_eq!(guard.spent_usd(), 5.0);
    assert_eq!(
        guard.reservation_status(&reservation.id),
        Some(ReservationStatus::Settled)
    );
}

#[test]
fn unknown_reservations_are_rejected() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let unknown = Reservation::with_id("missing", "sub-a", 1.0, 10, u64::MAX);

    assert_eq!(
        guard.release(&unknown).expect_err("unknown release"),
        BudgetError::UnknownReservation("missing".to_owned())
    );
    assert!(matches!(
        guard
            .settle(&unknown, sub_run("u1", "sub-a", 1.0, 10))
            .expect_err("unknown settle"),
        BudgetError::UnknownReservation(_)
    ));
}

// ---------------------------------------------------------------------------
// Orphan cleanup: no permanent reservations
// ---------------------------------------------------------------------------

#[test]
fn expired_reservation_releases_its_estimate() {
    let mut guard =
        BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0)).with_ttl_ms(1_000);
    let reservation = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(60.0))
        .expect("reserve");
    assert!(guard
        .check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(10.0))
        .is_degrade());

    let expired = guard.expire_reservations_at(reservation.expires_at_ms);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].id, reservation.id);
    assert_eq!(guard.reserved_usd(), 0.0);
    assert_eq!(guard.remaining_usd(), Some(100.0));
    assert_eq!(
        guard.reservation_status(&reservation.id),
        Some(ReservationStatus::Expired)
    );

    // Cleanup is idempotent and the expired hold is not resurrected.
    assert!(guard
        .expire_reservations_at(reservation.expires_at_ms + 1)
        .is_empty());
    guard
        .release(&reservation)
        .expect("release expired is a no-op");
    assert_eq!(
        guard.reservation_status(&reservation.id),
        Some(ReservationStatus::Expired)
    );
}

#[test]
fn orphan_agent_usage_is_recorded_without_a_reservation() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));

    // The sub-agent died before reserving/settling; its usage still lands and
    // is counted against the session.
    guard
        .record_usage(sub_run("orphan-1", "sub-ghost", 12.5, 1_250))
        .expect("orphan usage");
    assert!(guard.active_reservations().is_empty());
    assert_eq!(guard.spent_usd(), 12.5);
    assert_eq!(guard.spent_tokens(), 1_250);

    // Spending the orphan record can push the budget into a stricter tier.
    guard
        .record_usage(main_chat("orphan-2", 57.5, 0))
        .expect("more usage");
    assert!(check_zero(&guard, "main", AgentKind::Main).is_degrade());
}

#[test]
fn reservations_never_survive_a_new_guard_ttl_sweep() {
    // Even a reservation whose owner never reports back stops counting at its
    // deadline; there is no unbounded "permanent hold" state.
    let mut guard =
        BudgetGuard::new(BudgetLimits::default().with_session_usd(10.0)).with_ttl_ms(60_000);
    let first = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(8.0))
        .expect("reserve 80%");
    let second = guard
        .reserve("sub-b", AgentKind::Sub, BudgetEstimate::from_usd(1.0))
        .expect("within the boundary");
    assert_eq!(guard.active_reservations().len(), 2);

    let expired = guard.expire_reservations_at(second.expires_at_ms.max(first.expires_at_ms));
    assert_eq!(expired.len(), 2);
    assert!(guard.active_reservations().is_empty());
    assert_eq!(guard.reserved_usd(), 0.0);
}

// ---------------------------------------------------------------------------
// Ledger aggregation
// ---------------------------------------------------------------------------

fn seeded_ledger() -> MemoryUsageLedger {
    let mut ledger = MemoryUsageLedger::new();
    ledger.append(main_chat("r1", 1.0, 10)).expect("r1");
    ledger.append(sub_run("r2", "sub-a", 2.0, 20)).expect("r2");
    ledger
        .append(record(
            "r3",
            "turn-2",
            "main",
            AgentKind::Main,
            Operation::Compact,
            3.0,
            30,
        ))
        .expect("r3");
    ledger
        .append(record(
            "r4",
            "turn-3",
            "partner-a",
            AgentKind::Partner,
            Operation::PartnerConsult,
            4.0,
            40,
        ))
        .expect("r4");
    ledger
}

#[test]
fn ledger_appends_are_append_only_and_duplicate_ids_are_rejected() {
    let mut ledger = MemoryUsageLedger::new();
    ledger.append(main_chat("r1", 1.0, 10)).expect("append");
    assert_eq!(ledger.len(), 1);

    let error = ledger
        .append(main_chat("r1", 99.0, 99))
        .expect_err("duplicate id");
    assert_eq!(error, LedgerError::DuplicateId("r1".to_owned()));
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger.list()[0].cost.total, 1.0);
}

#[test]
fn ledger_aggregates_total_and_groups_by_agent_kind_and_operation() {
    let ledger = seeded_ledger();

    let totals = ledger.aggregate(&LedgerScope::all());
    assert_eq!(totals.calls, 4);
    assert_eq!(totals.usd, 10.0);
    assert_eq!(totals.total_tokens, 100);

    let main = ledger.aggregate(&LedgerScope::agent("main"));
    assert_eq!(main.calls, 2);
    assert_eq!(main.usd, 4.0);

    let subs = ledger.aggregate(&LedgerScope::agent_kind(AgentKind::Sub));
    assert_eq!(subs.calls, 1);
    assert_eq!(subs.usd, 2.0);

    let governance = ledger.aggregate(&LedgerScope::operation(Operation::Compact));
    assert_eq!(governance.calls, 1);
    assert_eq!(governance.usd, 3.0);

    let breakdown = ledger.breakdown(&LedgerScope::all());
    assert_eq!(breakdown.by_agent.len(), 3);
    assert_eq!(breakdown.by_kind.len(), 3);
    assert_eq!(breakdown.by_operation.len(), 4);
    assert_eq!(breakdown.by_kind[&AgentKind::Partner].usd, 4.0);
    assert_eq!(breakdown.by_operation[&Operation::SubagentRun].calls, 1);
}

#[test]
fn aggregation_uses_billable_input_and_budget_token_rules() {
    let mut ledger = MemoryUsageLedger::new();
    let mut record = main_chat("r1", 1.0, 0);
    record.usage = Usage {
        input_tokens: 1_000,
        cached_input_tokens: 400,
        cache_write_input_tokens: 50,
        output_tokens: 200,
        reasoning_tokens: 80,
    };
    ledger.append(record).expect("append");

    let totals = ledger.aggregate(&LedgerScope::all());
    assert_eq!(totals.input_tokens, 1_000);
    assert_eq!(totals.cached_input_tokens, 400);
    assert_eq!(totals.cache_write_input_tokens, 50);
    assert_eq!(totals.output_tokens, 200);
    assert_eq!(totals.reasoning_tokens, 80);
    assert_eq!(totals.billable_input_tokens, 600);
    // reasoning is already included in output; total = input + output.
    assert_eq!(totals.total_tokens, 1_200);
}

// ---------------------------------------------------------------------------
// Fail-closed estimated accounting
// ---------------------------------------------------------------------------

#[test]
fn estimated_usage_is_counted_and_blocks_further_overspend() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let mut estimated = main_chat("est-1", 100.0, 1_000);
    estimated.source = UsageSource::Estimated;

    guard
        .record_usage(estimated)
        .expect("estimated usage lands");
    assert!(guard.records()[0].is_estimated());
    assert_eq!(guard.spent_usd(), 100.0);
    assert!(check_zero(&guard, "main", AgentKind::Main).is_stop());
    assert!(matches!(
        guard.reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(0.01)),
        Err(BudgetError::Exhausted(_))
    ));
}

#[test]
fn ledger_append_failure_trips_sticky_fail_closed() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    guard
        .record_usage(main_chat("dup", 1.0, 10))
        .expect("first append");

    let error = guard
        .record_usage(main_chat("dup", 1.0, 10))
        .expect_err("duplicate id");
    assert!(matches!(
        error,
        BudgetError::Ledger(LedgerError::DuplicateId(_))
    ));
    assert!(guard.fail_closed_reason().is_some());

    // Fail-closed is sticky: even a zero estimate stops and reservations fail.
    let action = guard.check("main", AgentKind::Main, BudgetEstimate::default());
    assert!(action.is_stop(), "{action:?}");
    assert!(matches!(
        guard.reserve("sub-a", AgentKind::Sub, BudgetEstimate::default()),
        Err(BudgetError::FailClosed(_))
    ));
}

#[test]
fn invalid_usage_record_trips_fail_closed() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let mut invalid = main_chat("bad", 1.0, 10);
    invalid.cost.total = f64::NAN;

    let error = guard.record_usage(invalid).expect_err("invalid cost");
    assert!(matches!(error, BudgetError::InvalidUsage(_)));
    assert!(guard.fail_closed_reason().is_some());
    assert!(check_zero(&guard, "main", AgentKind::Main).is_stop());
}

#[test]
fn manual_fail_closed_trip_blocks_checks_and_reservations() {
    let mut guard = guard(BudgetLimits::default());
    guard.trip_fail_closed("metering unavailable");

    match check_zero(&guard, "main", AgentKind::Main) {
        BudgetAction::Stop { reason } => {
            assert!(reason.contains("fail-closed"), "reason: {reason}");
            assert!(reason.contains("metering unavailable"), "reason: {reason}");
        }
        other => panic!("expected Stop, got {other:?}"),
    }
    assert!(matches!(
        guard.reserve("sub-a", AgentKind::Sub, BudgetEstimate::default()),
        Err(BudgetError::FailClosed(_))
    ));
}

#[test]
fn no_limits_means_unlimited_but_still_accounts() {
    let mut guard = guard(BudgetLimits::default());
    assert_eq!(
        guard.check(
            "main",
            AgentKind::Main,
            BudgetEstimate::new(1_000_000.0, u64::MAX)
        ),
        BudgetAction::Allow
    );
    guard
        .record_usage(main_chat("u1", 500.0, 1_000_000))
        .expect("usage");
    assert_eq!(guard.spent_usd(), 500.0);
    assert_eq!(guard.remaining_usd(), None);
    assert_eq!(guard.remaining_tokens(), None);
}

// ---------------------------------------------------------------------------
// OTel attributes agree with budget accounting
// ---------------------------------------------------------------------------

#[test]
fn span_attributes_reflect_usage_and_remaining_budget() {
    let mut guard = guard(BudgetLimits::default().with_session_usd(100.0));
    let mut record = main_chat("u1", 12.5, 0);
    record.usage = Usage {
        input_tokens: 1_000,
        cached_input_tokens: 400,
        cache_write_input_tokens: 0,
        output_tokens: 200,
        reasoning_tokens: 0,
    };
    guard.record_usage(record.clone()).expect("append");

    let cache_hit_ratio =
        record.usage.cached_input_tokens as f64 / record.usage.input_tokens as f64;
    let span = SpanAttributes::model_call()
        .with_model("mock", "mock-standard")
        .with_usage(record.usage.input_tokens, record.usage.output_tokens)
        .with_agent("main", "main-agent", AgentKind::Main)
        .with_conversation("session-1")
        .with_profile("profile-codex")
        .with_budget_remaining(guard.remaining_usd().expect("remaining"))
        .with_cache_hit_ratio(cache_hit_ratio);
    let attributes = span.to_attributes();

    assert_eq!(
        attributes
            .get(keys::GEN_AI_USAGE_INPUT_TOKENS)
            .and_then(AttributeValue::as_i64),
        Some(1_000)
    );
    assert_eq!(
        attributes
            .get(keys::GEN_AI_USAGE_OUTPUT_TOKENS)
            .and_then(AttributeValue::as_i64),
        Some(200)
    );
    assert_eq!(
        attributes
            .get(keys::WITCODE_BUDGET_REMAINING)
            .and_then(AttributeValue::as_f64),
        Some(87.5)
    );
    assert_eq!(
        attributes
            .get(keys::WITCODE_CACHE_HIT_RATIO)
            .and_then(AttributeValue::as_f64),
        Some(0.4)
    );
    assert_eq!(
        attributes
            .get(keys::WITCODE_AGENT_KIND)
            .and_then(AttributeValue::as_str),
        Some("main")
    );
}

#[test]
fn compaction_span_reports_layer_and_reclaimed_tokens() {
    let span = SpanAttributes::compaction(Layer::L2, 4_096)
        .with_model("mock", "mock-economy")
        .with_usage(8_000, 300)
        .with_budget_remaining(3.5);
    let attributes = span.to_attributes();

    assert_eq!(
        attributes
            .get(keys::WITCODE_OPERATION)
            .and_then(AttributeValue::as_str),
        Some("compact")
    );
    assert_eq!(
        attributes
            .get(keys::WITCODE_COMPACTION_LAYER)
            .and_then(AttributeValue::as_str),
        Some("L2")
    );
    assert_eq!(
        attributes
            .get(keys::WITCODE_TOKENS_RECLAIMED)
            .and_then(AttributeValue::as_i64),
        Some(4_096)
    );
    assert_eq!(
        attributes
            .get(keys::GEN_AI_OPERATION_NAME)
            .and_then(AttributeValue::as_str),
        Some("chat")
    );
}

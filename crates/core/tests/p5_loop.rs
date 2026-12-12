//! P5-C scenario tests: turn phases, pending-input boundary delivery,
//! approval waiting, abort/pause and termination policy.
//!
//! Contract: `data/decisions/0005-p5-loop-contract.md` sections 1-6.
//!
//! These tests drive only the public `agent_loop` API. No model, tool or
//! network is involved; wall-clock and token counters are injected through
//! [`EvalContext`] so every scenario is deterministic.

use pretty_assertions::assert_eq;
use witcode_core::agent_loop::termination::{
    evaluate, EvalContext, EvaluatePoint, HardGuards, ProgressDetector, ResetPoint, StopKind,
    StopReason, TerminationLeaf, TerminationNode, TerminationPolicy, TokenScope,
};
use witcode_core::agent_loop::{
    DeliveryClass, LoopError, PendingInput, TurnEvent, TurnMachine, TurnPhase,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn leaf(leaf: TerminationLeaf) -> TerminationNode {
    TerminationNode::Leaf(leaf)
}

fn any(children: Vec<TerminationNode>) -> TerminationNode {
    TerminationNode::Any { children }
}

fn all(children: Vec<TerminationNode>) -> TerminationNode {
    TerminationNode::All { children }
}

fn not(child: TerminationNode) -> TerminationNode {
    TerminationNode::Not {
        child: Box::new(child),
    }
}

/// Guards high enough not to trigger in ordinary condition tests.
fn loose_guards() -> HardGuards {
    HardGuards {
        max_rounds: 1_000,
        max_tokens: 1_000_000,
        max_cost_usd: 1_000.0,
        max_wall_clock_ms: 86_400_000,
    }
}

fn policy_with(root: TerminationNode) -> TerminationPolicy {
    TerminationPolicy {
        root,
        evaluate_on: EvaluatePoint::AfterToolBatch,
        reset_on: ResetPoint::RunStart,
        hard_guards: loose_guards(),
    }
}

fn leaf_policy(leaf: TerminationLeaf) -> TerminationPolicy {
    policy_with(TerminationNode::Leaf(leaf))
}

fn machine_at_executing_tools() -> TurnMachine {
    let mut machine = TurnMachine::new();
    machine.transition(TurnEvent::UserInput).unwrap();
    machine.transition(TurnEvent::InputAccepted).unwrap();
    machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    machine.transition(TurnEvent::ToolBatchScheduled).unwrap();
    machine.transition(TurnEvent::ToolBatchStarted).unwrap();
    assert_eq!(machine.phase(), TurnPhase::ExecutingTools);
    machine
}

fn machine_at_awaiting_model() -> TurnMachine {
    let mut machine = TurnMachine::new();
    machine.transition(TurnEvent::UserInput).unwrap();
    machine.transition(TurnEvent::InputAccepted).unwrap();
    assert_eq!(machine.phase(), TurnPhase::AwaitingModel);
    machine
}

fn machine_at_awaiting_permission() -> TurnMachine {
    let mut machine = machine_at_executing_tools();
    machine.transition(TurnEvent::ToolBatchCompleted).unwrap();
    machine.transition(TurnEvent::PermissionRequired).unwrap();
    assert_eq!(machine.phase(), TurnPhase::AwaitingPermission);
    machine
}

fn delivered_texts(inputs: &[PendingInput]) -> Vec<String> {
    inputs.iter().map(|input| input.text.clone()).collect()
}

fn delivered_classes(inputs: &[PendingInput]) -> Vec<DeliveryClass> {
    inputs.iter().map(|input| input.class).collect()
}

fn assert_fifo_within_class(inputs: &[PendingInput]) {
    for class in [
        DeliveryClass::Control,
        DeliveryClass::Steer,
        DeliveryClass::Inform,
    ] {
        let sequences: Vec<u64> = inputs
            .iter()
            .filter(|input| input.class == class)
            .map(|input| input.created_seq)
            .collect();
        assert!(
            sequences.windows(2).all(|pair| pair[0] < pair[1]),
            "{class:?} inputs must keep enqueue order: {sequences:?}"
        );
    }
}

/// Drives a tool-using turn up to the `Aggregating` boundary and returns the
/// observed phase chain.
///
/// `tool_finishes` is the number of tools in the single batch of that turn.
fn drive_tool_turn_to_aggregating(
    machine: &mut TurnMachine,
    tool_finishes: usize,
) -> Vec<TurnPhase> {
    let mut phases = vec![machine.phase()];
    for event in [
        TurnEvent::UserInput,
        TurnEvent::InputAccepted,
        TurnEvent::ModelStreamStarted,
        TurnEvent::ToolBatchScheduled,
        TurnEvent::ToolBatchStarted,
    ] {
        phases.push(machine.transition(event).unwrap().to);
    }
    for _ in 0..tool_finishes {
        let transition = machine.transition(TurnEvent::ToolFinished).unwrap();
        assert_eq!(transition.from, TurnPhase::ExecutingTools);
        assert_eq!(transition.to, TurnPhase::ExecutingTools);
    }
    phases.push(
        machine
            .transition(TurnEvent::ToolBatchCompleted)
            .unwrap()
            .to,
    );
    assert_eq!(machine.phase(), TurnPhase::Aggregating);
    phases
}

/// Drives one complete tool-using turn and returns the observed phase chain.
fn run_tool_turn(machine: &mut TurnMachine, tool_finishes: usize) -> Vec<TurnPhase> {
    let mut phases = drive_tool_turn_to_aggregating(machine, tool_finishes);
    for event in [TurnEvent::AggregationDone, TurnEvent::TurnFinished] {
        phases.push(machine.transition(event).unwrap().to);
    }
    phases
}

// ---------------------------------------------------------------------------
// 1. Full phase chain, multiple tool batches
// ---------------------------------------------------------------------------

#[test]
fn full_phase_chain_with_multiple_tool_batches_returns_to_idle() {
    let mut machine = TurnMachine::new();
    let expected = vec![
        TurnPhase::Idle,
        TurnPhase::ProcessingInput,
        TurnPhase::AwaitingModel,
        TurnPhase::Streaming,
        TurnPhase::SchedulingTools,
        TurnPhase::ExecutingTools,
        TurnPhase::Aggregating,
        TurnPhase::Completing,
        TurnPhase::Idle,
    ];

    // Three consecutive tool batches with different batch sizes.
    for tool_finishes in [2, 3, 1] {
        assert_eq!(run_tool_turn(&mut machine, tool_finishes), expected);
        assert_eq!(machine.phase(), TurnPhase::Idle);
        assert!(!machine.abort_requested());
        assert!(machine.can_start_next());
    }

    // A fourth turn completes without scheduling any tool batch.
    let mut phases = vec![machine.phase()];
    for event in [
        TurnEvent::UserInput,
        TurnEvent::InputAccepted,
        TurnEvent::ModelStreamStarted,
        TurnEvent::ModelCompletedNoTools,
        TurnEvent::TurnFinished,
    ] {
        phases.push(machine.transition(event).unwrap().to);
    }
    assert_eq!(
        phases,
        vec![
            TurnPhase::Idle,
            TurnPhase::ProcessingInput,
            TurnPhase::AwaitingModel,
            TurnPhase::Streaming,
            TurnPhase::Completing,
            TurnPhase::Idle,
        ]
    );
}

// ---------------------------------------------------------------------------
// 2. Inputs are never delivered while tools execute
// ---------------------------------------------------------------------------

#[test]
fn inputs_queued_during_tool_execution_are_delivered_only_at_batch_boundary() {
    let mut machine = machine_at_executing_tools();

    // Interleave classes to prove ordering is by class and FIFO per class,
    // not by global enqueue order.
    machine
        .enqueue_input(DeliveryClass::Inform, "inform-1")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Steer, "steer-1")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Control, "control-1")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Inform, "inform-2")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Steer, "steer-2")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Control, "control-2")
        .unwrap();

    // Queueing never changes the phase and nothing is delivered yet.
    assert_eq!(machine.phase(), TurnPhase::ExecutingTools);
    assert_eq!(machine.pending_input_count(DeliveryClass::Control), 2);
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 2);
    assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 2);

    // A tool finishing is not a delivery boundary.
    let transition = machine.transition(TurnEvent::ToolFinished).unwrap();
    assert_eq!(transition.to, TurnPhase::ExecutingTools);
    assert!(
        transition.delivered_inputs.is_empty(),
        "ToolFinished must not deliver pending inputs"
    );

    // Draining is illegal before aggregation and must not drop inputs.
    let error = machine.drain_at_boundary().unwrap_err();
    assert_eq!(
        error,
        LoopError::InputDeliveryNotAllowed {
            phase: TurnPhase::ExecutingTools,
        }
    );
    assert_eq!(machine.pending_input_count(DeliveryClass::Control), 2);

    // The batch boundary enters Aggregating and delivers exactly once.
    let transition = machine.transition(TurnEvent::ToolBatchCompleted).unwrap();
    assert_eq!(transition.from, TurnPhase::ExecutingTools);
    assert_eq!(transition.to, TurnPhase::Aggregating);
    assert_eq!(
        delivered_classes(&transition.delivered_inputs),
        vec![
            DeliveryClass::Control,
            DeliveryClass::Control,
            DeliveryClass::Steer,
            DeliveryClass::Steer,
            DeliveryClass::Inform,
            DeliveryClass::Inform,
        ]
    );
    assert_eq!(
        delivered_texts(&transition.delivered_inputs),
        vec![
            "control-1",
            "control-2",
            "steer-1",
            "steer-2",
            "inform-1",
            "inform-2",
        ]
    );
    assert_fifo_within_class(&transition.delivered_inputs);
    for class in [
        DeliveryClass::Control,
        DeliveryClass::Steer,
        DeliveryClass::Inform,
    ] {
        assert_eq!(machine.pending_input_count(class), 0);
    }

    // Inputs queued after the boundary are returned by the explicit drain in
    // the same priority order.
    machine
        .enqueue_input(DeliveryClass::Inform, "late-inform")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Control, "late-control")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Steer, "late-steer")
        .unwrap();
    let drained = machine.drain_at_boundary().unwrap();
    assert_eq!(
        delivered_texts(&drained),
        vec!["late-control", "late-steer", "late-inform"]
    );
    assert_eq!(drained[0].class, DeliveryClass::Control);
    assert_eq!(drained[1].class, DeliveryClass::Steer);
    assert_eq!(drained[2].class, DeliveryClass::Inform);
}

// ---------------------------------------------------------------------------
// 3. Approval waiting: inputs queue but never decide anything
// ---------------------------------------------------------------------------

#[test]
fn approval_wait_queues_inputs_without_delivery_or_substitution() {
    let mut machine = machine_at_awaiting_permission();

    machine
        .enqueue_input(DeliveryClass::Control, "control-note")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Steer, "steer-note")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Inform, "inform-note")
        .unwrap();

    // Enqueuing does not advance the phase or deliver anything.
    assert_eq!(machine.phase(), TurnPhase::AwaitingPermission);
    assert_eq!(machine.pending_input_count(DeliveryClass::Control), 1);
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
    assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 1);

    // Drain is not a legal delivery point during approval waiting.
    let error = machine.drain_at_boundary().unwrap_err();
    assert_eq!(
        error,
        LoopError::InputDeliveryNotAllowed {
            phase: TurnPhase::AwaitingPermission,
        }
    );
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);

    // One resolved request with remaining decisions keeps waiting; queued
    // inputs are still neither delivered nor consumed as an approval.
    let transition = machine
        .transition(TurnEvent::PermissionResolved { remaining: 1 })
        .unwrap();
    assert_eq!(transition.to, TurnPhase::AwaitingPermission);
    assert!(transition.delivered_inputs.is_empty());
    assert_eq!(machine.pending_input_count(DeliveryClass::Control), 1);
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
    assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 1);

    // Only `remaining == 0` retires the approval phase.
    let transition = machine
        .transition(TurnEvent::PermissionResolved { remaining: 0 })
        .unwrap();
    assert_eq!(transition.from, TurnPhase::AwaitingPermission);
    assert_eq!(transition.to, TurnPhase::Completing);
    assert!(transition.delivered_inputs.is_empty());
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Control),
        1,
        "inputs stay queued after approval resolves"
    );
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
    assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 1);
}

// ---------------------------------------------------------------------------
// 4. Abort: request is deferred to a safe boundary
// ---------------------------------------------------------------------------

#[test]
fn abort_during_tool_execution_waits_for_batch_boundary_and_stops_gracefully() {
    let mut machine = machine_at_executing_tools();
    machine
        .enqueue_input(DeliveryClass::Steer, "not-delivered-on-abort")
        .unwrap();

    machine.abort("user cancelled");
    // Abort is only a request: phase and running tool are untouched.
    assert_eq!(machine.phase(), TurnPhase::ExecutingTools);
    assert!(machine.abort_requested());
    assert!(!machine.can_start_next());

    // A subsequent resume cannot clear an abort request.
    machine.resume();
    assert!(!machine.can_start_next());
    assert!(machine.abort_requested());

    // The in-flight tool is allowed to finish without aborting the phase.
    let transition = machine.transition(TurnEvent::ToolFinished).unwrap();
    assert_eq!(transition.from, TurnPhase::ExecutingTools);
    assert_eq!(transition.to, TurnPhase::ExecutingTools);
    assert!(!transition.aborting);

    // Batch completion retires the turn and suppresses input delivery.
    let transition = machine.transition(TurnEvent::ToolBatchCompleted).unwrap();
    assert_eq!(transition.from, TurnPhase::ExecutingTools);
    assert_eq!(transition.to, TurnPhase::Completing);
    assert!(transition.aborting);
    assert!(
        transition.delivered_inputs.is_empty(),
        "aborting turns must not deliver queued inputs"
    );
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);

    // The abort cause can be mapped into the stable stop vocabulary.
    let cause = machine
        .take_abort_reason()
        .expect("abort cause remains available at the boundary");
    let stop = StopReason {
        kind: StopKind::Aborted,
        path: "turn.abort".to_owned(),
        evidence: vec![format!("cause={}", cause.as_str())],
        stop_message: "turn aborted".to_owned(),
        graceful: true,
    };
    assert_eq!(stop.kind, StopKind::Aborted);
    assert!(stop.graceful);
    assert_eq!(stop.evidence, vec!["cause=user cancelled".to_owned()]);

    // Finishing returns to idle and clears the abort request and cause.
    machine.transition(TurnEvent::TurnFinished).unwrap();
    assert_eq!(machine.phase(), TurnPhase::Idle);
    assert!(!machine.abort_requested());
    assert!(machine.take_abort_reason().is_none());
    assert!(machine.can_start_next());
}

// ---------------------------------------------------------------------------
// 5. Pause blocks the next call; resume restores it; abort wins
// ---------------------------------------------------------------------------

#[test]
fn pause_blocks_next_model_call_until_resume() {
    let mut machine = machine_at_awaiting_model();
    machine.pause();

    assert!(machine.is_paused());
    assert!(!machine.can_start_next());
    let error = machine
        .transition(TurnEvent::ModelStreamStarted)
        .unwrap_err();
    assert_eq!(error, LoopError::Paused);
    assert_eq!(
        machine.phase(),
        TurnPhase::AwaitingModel,
        "rejected start must not change the phase"
    );

    machine.resume();
    assert!(!machine.is_paused());
    assert!(machine.can_start_next());
    let transition = machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    assert_eq!(transition.to, TurnPhase::Streaming);
}

#[test]
fn pause_blocks_tool_batch_start_until_resume() {
    let mut machine = TurnMachine::new();
    machine.transition(TurnEvent::UserInput).unwrap();
    machine.transition(TurnEvent::InputAccepted).unwrap();
    machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    machine.transition(TurnEvent::ToolBatchScheduled).unwrap();
    assert_eq!(machine.phase(), TurnPhase::SchedulingTools);

    machine.pause();
    assert!(!machine.can_start_next());
    let error = machine.transition(TurnEvent::ToolBatchStarted).unwrap_err();
    assert_eq!(error, LoopError::Paused);
    assert_eq!(machine.phase(), TurnPhase::SchedulingTools);

    machine.resume();
    let transition = machine.transition(TurnEvent::ToolBatchStarted).unwrap();
    assert_eq!(transition.to, TurnPhase::ExecutingTools);

    // Silence the unused helper by exercising it: pausing during execution
    // does not interrupt already-running tools.
    let mut executing = machine_at_executing_tools();
    executing.pause();
    let transition = executing.transition(TurnEvent::ToolFinished).unwrap();
    assert_eq!(transition.to, TurnPhase::ExecutingTools);
}

#[test]
fn abort_has_priority_over_pause() {
    let mut machine = machine_at_awaiting_model();
    machine.pause();
    machine.abort("abort wins");

    // Resume is a no-op once abort was requested.
    machine.resume();
    assert!(machine.is_paused());
    assert!(!machine.can_start_next());

    let transition = machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    assert_eq!(
        transition.to,
        TurnPhase::Completing,
        "the abort boundary must take precedence over Paused"
    );
    assert!(transition.aborting);
}

// ---------------------------------------------------------------------------
// 6. TerminationPolicy: condition tree, hard guards, stop reasons
// ---------------------------------------------------------------------------

#[test]
fn nested_any_all_not_evaluates_every_leaf_and_reports_stable_paths() {
    let policy = policy_with(any(vec![
        leaf(TerminationLeaf::MaxRounds { limit: 2 }),
        all(vec![
            leaf(TerminationLeaf::SubmitSignal {
                signal: "done".to_owned(),
            }),
            leaf(TerminationLeaf::Handoff {
                target: "reviewer".to_owned(),
            }),
        ]),
        not(leaf(TerminationLeaf::NoToolCalls)),
        leaf(TerminationLeaf::TokenBudget {
            limit: 100,
            scope: TokenScope::Session,
        }),
        leaf(TerminationLeaf::NoProgress {
            rounds: 2,
            detector: ProgressDetector::ArtifactDigest,
        }),
        leaf(TerminationLeaf::External {
            signal_id: "stop".to_owned(),
        }),
    ]));

    // One tool call keeps `no_tool_calls` false, so its negation matches.
    let context = EvalContext::builder()
        .rounds(1)
        .session_tokens(10)
        .last_round_tool_calls(1)
        .no_progress_rounds(1)
        .build();
    let report = evaluate(&policy, &context);

    assert_eq!(
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.path.as_str())
            .collect::<Vec<_>>(),
        vec![
            "root.any.children[0].leaf",
            "root.any.children[1].all.children[0].leaf",
            "root.any.children[1].all.children[1].leaf",
            "root.any.children[2].not.child.leaf",
            "root.any.children[3].leaf",
            "root.any.children[4].leaf",
            "root.any.children[5].leaf",
        ],
        "every leaf must appear exactly once in traversal order"
    );
    assert_eq!(
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.triggered)
            .collect::<Vec<_>>(),
        vec![false, false, false, false, false, false, false]
    );
    assert_eq!(
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.negated)
            .collect::<Vec<_>>(),
        vec![false, false, false, true, false, false, false],
        "only the leaf below `not` is marked as negated"
    );
    assert_eq!(
        report.leaves[3].evidence,
        vec!["last_round_tool_calls=1".to_owned()]
    );

    let matched = report.matched.as_ref().expect("negation should match");
    assert_eq!(matched.path, "root.any.children[2].not");
    assert_eq!(matched.kind, "not");
    assert_eq!(
        matched.evidence,
        vec![
            "last_round_tool_calls=1".to_owned(),
            "negated=true".to_owned()
        ]
    );

    let stop = report.stop_reason().expect("stop reason");
    assert_eq!(stop.kind, StopKind::Condition);
    assert_eq!(stop.path, "root.any.children[2].not");
    assert_eq!(stop.evidence, matched.evidence);
    assert_eq!(
        stop.stop_message,
        "termination condition matched: root.any.children[2].not"
    );
    assert!(stop.graceful);

    // Two rounds make the first `any` child true; the whole tree is still
    // fully evaluated and the first triggered child supplies the witness.
    let context = EvalContext::builder()
        .rounds(2)
        .session_tokens(10)
        .last_round_tool_calls(1)
        .no_progress_rounds(1)
        .build();
    let report = evaluate(&policy, &context);
    assert_eq!(report.leaves.len(), 7);
    assert_eq!(
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.triggered)
            .collect::<Vec<_>>(),
        vec![true, false, false, false, false, false, false]
    );
    let matched = report.matched.as_ref().expect("max rounds should match");
    assert_eq!(matched.path, "root.any.children[0].leaf");
    assert_eq!(matched.kind, "max_rounds");
    assert_eq!(matched.evidence, vec!["rounds=2 limit=2".to_owned()]);
}

#[test]
fn all_requires_every_child_and_not_is_the_only_marker() {
    let policy = policy_with(all(vec![
        leaf(TerminationLeaf::MaxRounds { limit: 3 }),
        leaf(TerminationLeaf::NoToolCalls),
        not(leaf(TerminationLeaf::SubmitSignal {
            signal: "done".to_owned(),
        })),
    ]));

    // max_rounds true, no_tool_calls true, not(submit) true -> all matches.
    let context = EvalContext::builder()
        .rounds(3)
        .last_round_tool_calls(0)
        .build();
    let report = evaluate(&policy, &context);
    assert_eq!(
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.triggered)
            .collect::<Vec<_>>(),
        vec![true, true, false]
    );
    assert_eq!(
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.negated)
            .collect::<Vec<_>>(),
        vec![false, false, true]
    );
    let matched = report.matched.as_ref().expect("all should match");
    assert_eq!(matched.path, "root.all.children[0].leaf");
    assert_eq!(matched.kind, "max_rounds");

    // One false child (rounds below the limit) makes `all` false, but all
    // leaves are still reported.
    let context = EvalContext::builder()
        .rounds(2)
        .last_round_tool_calls(0)
        .build();
    let report = evaluate(&policy, &context);
    assert_eq!(report.leaves.len(), 3);
    assert!(report.matched.is_none());
    assert_eq!(
        report.leaves[2].evidence,
        vec!["signal=done present=false".to_owned()]
    );

    // A submit signal flips the negated leaf to true, so `all` is false again.
    let context = EvalContext::builder()
        .rounds(2)
        .last_round_tool_calls(0)
        .submit_signal("done")
        .build();
    let report = evaluate(&policy, &context);
    assert_eq!(
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.triggered)
            .collect::<Vec<_>>(),
        vec![false, true, true]
    );
    assert!(report.matched.is_none());
}

#[test]
fn each_hard_guard_yields_a_graceful_hard_guard_stop_reason() {
    // Any of nothing is false, so every stop below is caused by the guard.
    let cases = vec![
        (
            HardGuards {
                max_rounds: 5,
                ..loose_guards()
            },
            EvalContext::builder().rounds(5).build(),
            "max_rounds",
            5.0,
            5.0,
        ),
        (
            HardGuards {
                max_tokens: 120,
                ..loose_guards()
            },
            EvalContext::builder()
                .session_tokens(100)
                .agent_tokens(150)
                .subtree_tokens(20)
                .build(),
            "max_tokens",
            120.0,
            150.0,
        ),
        (
            HardGuards {
                max_cost_usd: 2.0,
                ..loose_guards()
            },
            EvalContext::builder().cost_usd(2.5).build(),
            "max_cost_usd",
            2.0,
            2.5,
        ),
        (
            HardGuards {
                max_wall_clock_ms: 1_000,
                ..loose_guards()
            },
            EvalContext::builder().elapsed_ms(1_000).build(),
            "max_wall_clock_ms",
            1_000.0,
            1_000.0,
        ),
    ];

    for (hard_guards, context, field, limit, observed) in cases {
        let policy = TerminationPolicy {
            root: any(Vec::new()),
            evaluate_on: EvaluatePoint::AfterToolBatch,
            reset_on: ResetPoint::RunStart,
            hard_guards,
        };
        let report = policy.evaluate(&context);
        assert!(report.matched.is_none(), "condition tree is empty");
        let hit = report.hard_guard.as_ref().expect("hard guard should hit");
        assert_eq!(hit.field, field);
        assert_eq!(hit.limit, limit);
        assert_eq!(hit.observed, observed);
        assert!(!hit.evidence.is_empty());

        let stop = report.stop_reason().expect("stop reason");
        assert_eq!(stop.kind, StopKind::HardGuard);
        assert_eq!(stop.path, format!("hard_guards.{field}"));
        assert_eq!(stop.evidence, hit.evidence);
        assert_eq!(stop.stop_message, format!("hard guard exceeded: {field}"));
        assert!(stop.graceful, "budget stops must be graceful");
    }
}

#[test]
fn normal_termination_leaves_map_to_the_expected_stop_reason() {
    let cases = vec![
        (
            TerminationLeaf::NoToolCalls,
            EvalContext::builder().last_round_tool_calls(0).build(),
            "no_tool_calls",
            "last_round_tool_calls=0",
        ),
        (
            TerminationLeaf::NoProgress {
                rounds: 2,
                detector: ProgressDetector::StepRepeat,
            },
            EvalContext::builder()
                .no_progress_rounds(2)
                .last_round_tool_calls(1)
                .build(),
            "no_progress",
            "detector=step_repeat no_progress_rounds=2 required_rounds=2 \
             last_round_tool_calls=1",
        ),
        (
            TerminationLeaf::SubmitSignal {
                signal: "done".to_owned(),
            },
            EvalContext::builder().submit_signal("done").build(),
            "submit_signal",
            "signal=done present=true",
        ),
        (
            TerminationLeaf::Handoff {
                target: "reviewer".to_owned(),
            },
            EvalContext::builder().handoff_target("reviewer").build(),
            "handoff",
            "handoff_target=reviewer target=reviewer",
        ),
        (
            TerminationLeaf::External {
                signal_id: "deploy-approved".to_owned(),
            },
            EvalContext::builder()
                .external_signal("deploy-approved")
                .build(),
            "external",
            "signal_id=deploy-approved present=true",
        ),
    ];

    for (leaf, context, kind, evidence) in cases {
        let policy = leaf_policy(leaf);
        let report = policy.evaluate(&context);
        let matched = report.matched.as_ref().expect("leaf should match");
        assert_eq!(matched.path, "root.leaf");
        assert_eq!(matched.kind, kind);
        assert_eq!(matched.evidence, vec![evidence.to_owned()]);
        assert!(report.leaves[0].triggered);
        assert_eq!(report.leaves[0].evidence, vec![evidence.to_owned()]);

        let stop = report.stop_reason().expect("stop reason");
        assert_eq!(stop.kind, StopKind::Condition);
        assert_eq!(stop.path, "root.leaf");
        assert_eq!(stop.evidence, vec![evidence.to_owned()]);
        assert_eq!(
            stop.stop_message,
            "termination condition matched: root.leaf"
        );
        assert!(stop.graceful);
    }
}

#[test]
fn hard_guard_takes_precedence_over_a_matching_condition() {
    let policy = TerminationPolicy {
        root: leaf(TerminationLeaf::SubmitSignal {
            signal: "done".to_owned(),
        }),
        evaluate_on: EvaluatePoint::AfterRound,
        reset_on: ResetPoint::RunStart,
        hard_guards: HardGuards {
            max_rounds: 3,
            ..loose_guards()
        },
    };
    let context = EvalContext::builder()
        .rounds(3)
        .submit_signal("done")
        .build();

    let report = policy.evaluate(&context);
    assert!(report.matched.is_some(), "condition also matched");
    assert_eq!(report.leaves.len(), 1);
    let stop = report.stop_reason().expect("stop reason");
    assert_eq!(
        stop.kind,
        StopKind::HardGuard,
        "hard guard wins over a condition witness"
    );
    assert_eq!(stop.path, "hard_guards.max_rounds");
    assert!(stop.graceful);
}

#[test]
fn over_budget_evaluation_does_not_panic_and_is_deterministic() {
    let policy = policy_with(any(vec![
        leaf(TerminationLeaf::NoToolCalls),
        not(leaf(TerminationLeaf::SubmitSignal {
            signal: "never".to_owned(),
        })),
        all(vec![
            leaf(TerminationLeaf::TokenBudget {
                limit: 1,
                scope: TokenScope::Subtree,
            }),
            leaf(TerminationLeaf::WallClock { limit_ms: 1 }),
        ]),
    ]));
    let context = EvalContext::builder()
        .rounds(u64::MAX)
        .session_tokens(u64::MAX)
        .agent_tokens(u64::MAX)
        .subtree_tokens(u64::MAX)
        .cost_usd(f64::MAX)
        .elapsed_ms(u64::MAX)
        .last_round_tool_calls(1)
        .no_progress_rounds(u64::MAX)
        .build();

    let first = policy.evaluate(&context);
    let second = policy.evaluate(&context);
    assert_eq!(first, second);
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(&second).unwrap(),
        "same input must serialize to the same report"
    );
    assert_eq!(first.leaves.len(), 4);

    let stop = first.stop_reason().expect("over-budget stop");
    assert_eq!(stop.kind, StopKind::HardGuard);
    assert_eq!(stop.path, "hard_guards.max_rounds");
    assert!(stop.graceful);
    assert!(!stop.evidence.is_empty());
}

// ---------------------------------------------------------------------------
// 7. TurnMachine + termination: evidence remains traceable across rounds
// ---------------------------------------------------------------------------

#[test]
fn multi_round_turn_machine_reaches_termination_with_traceable_evidence() {
    let policy = TerminationPolicy {
        root: any(vec![
            leaf(TerminationLeaf::NoProgress {
                rounds: 2,
                detector: ProgressDetector::StepRepeat,
            }),
            leaf(TerminationLeaf::MaxRounds { limit: 5 }),
        ]),
        evaluate_on: EvaluatePoint::AfterToolBatch,
        reset_on: ResetPoint::RunStart,
        hard_guards: loose_guards(),
    };

    let mut machine = TurnMachine::new();
    let mut reports = Vec::new();
    let mut first_stop = None;

    for round in 1..=4u64 {
        let phases = drive_tool_turn_to_aggregating(&mut machine, 2);
        assert_eq!(phases.last(), Some(&TurnPhase::Aggregating));
        assert_eq!(machine.phase(), TurnPhase::Aggregating);

        // The host reports consecutive stalled rounds; rounds 1-2 made
        // progress, rounds 3-4 did not.
        let no_progress_rounds = round.saturating_sub(1);
        let context = EvalContext::builder()
            .rounds(round)
            .last_round_tool_calls(2)
            .no_progress_rounds(no_progress_rounds)
            .build();
        let report = policy.evaluate(&context);

        // Stable shape on every round: both leaves are always present.
        assert_eq!(report.leaves.len(), 2);
        assert_eq!(report.leaves[0].path, "root.any.children[0].leaf");
        assert_eq!(report.leaves[1].path, "root.any.children[1].leaf");
        assert_eq!(
            report.leaves[1].evidence,
            vec![format!("rounds={round} limit=5")]
        );

        if first_stop.is_none() {
            if let Some(stop) = report.stop_reason() {
                first_stop = Some((round, stop, report.clone()));
            }
        }
        reports.push(report);

        // Finish the turn even after a stop reason so the machine returns to
        // idle; P5 does not own the wind-down actions.
        machine.transition(TurnEvent::AggregationDone).unwrap();
        machine.transition(TurnEvent::TurnFinished).unwrap();
        assert_eq!(machine.phase(), TurnPhase::Idle);
    }

    let (round, stop, report) = first_stop.expect("no-progress should stop the run");
    assert_eq!(round, 3, "two stalled rounds after one productive round");
    assert_eq!(stop.kind, StopKind::Condition);
    assert_eq!(stop.path, "root.any.children[0].leaf");
    assert!(stop
        .evidence
        .iter()
        .any(|line| line.contains("detector=step_repeat")));
    assert!(stop
        .evidence
        .iter()
        .any(|line| line.contains("no_progress_rounds=2 required_rounds=2")));
    assert!(stop.graceful);

    let matched = report.matched.as_ref().expect("matched witness");
    assert_eq!(matched.path, stop.path);
    assert_eq!(matched.evidence, stop.evidence);

    assert_eq!(reports.len(), 4);
    assert!(reports[0].matched.is_none());
    assert!(reports[1].matched.is_none());
    assert!(reports[2].matched.is_some());
    assert!(reports[3].matched.is_some());
    assert!(machine.can_start_next());
}

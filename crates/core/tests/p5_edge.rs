//! P5-D 边界测试：非法迁移、输入队列、abort/pause 与终止条件树边界。
//!
//! 契约：`data/decisions/0005-p5-loop-contract.md` §1–§5。
//! 这些测试只使用 `agent_loop` 的公开 API，不触碰实现内部状态。

use pretty_assertions::assert_eq;
use witcode_core::agent_loop::termination::{
    EvalContext, EvaluatePoint, HardGuards, ResetPoint, StopKind, TerminationLeaf, TerminationNode,
    TerminationPolicy, TokenScope,
};
use witcode_core::agent_loop::{
    DeliveryClass, LoopError, TurnEvent, TurnMachine, TurnPhase, PENDING_INPUT_QUEUE_LIMIT,
};

// ---------------------------------------------------------------------------
// 相位机辅助
// ---------------------------------------------------------------------------

fn machine_at_processing_input() -> TurnMachine {
    let mut machine = TurnMachine::new();
    machine.transition(TurnEvent::UserInput).unwrap();
    machine
}

fn machine_at_awaiting_model() -> TurnMachine {
    let mut machine = machine_at_processing_input();
    machine.transition(TurnEvent::InputAccepted).unwrap();
    machine
}

fn machine_at_streaming() -> TurnMachine {
    let mut machine = machine_at_awaiting_model();
    machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    machine
}

fn machine_at_executing_tools() -> TurnMachine {
    let mut machine = machine_at_streaming();
    machine.transition(TurnEvent::ToolBatchScheduled).unwrap();
    machine.transition(TurnEvent::ToolBatchStarted).unwrap();
    machine
}

fn machine_at_aggregating() -> TurnMachine {
    let mut machine = machine_at_executing_tools();
    machine.transition(TurnEvent::ToolBatchCompleted).unwrap();
    machine
}

fn machine_at_awaiting_permission() -> TurnMachine {
    let mut machine = machine_at_aggregating();
    machine.transition(TurnEvent::PermissionRequired).unwrap();
    machine
}

// ---------------------------------------------------------------------------
// §1 非法迁移：必须报 IllegalTransition 且相位不变
// ---------------------------------------------------------------------------

#[test]
fn idle_rejects_tool_batch_completed_and_keeps_phase() {
    let mut machine = TurnMachine::new();

    let error = machine
        .transition(TurnEvent::ToolBatchCompleted)
        .unwrap_err();

    assert_eq!(
        error,
        LoopError::IllegalTransition {
            from: TurnPhase::Idle,
            event: TurnEvent::ToolBatchCompleted,
        }
    );
    assert_eq!(machine.phase(), TurnPhase::Idle);
}

#[test]
fn streaming_rejects_turn_finished_and_keeps_phase() {
    let mut machine = machine_at_streaming();

    let error = machine.transition(TurnEvent::TurnFinished).unwrap_err();

    assert_eq!(
        error,
        LoopError::IllegalTransition {
            from: TurnPhase::Streaming,
            event: TurnEvent::TurnFinished,
        }
    );
    assert_eq!(machine.phase(), TurnPhase::Streaming);
}

#[test]
fn error_rejects_user_input_until_reset() {
    let mut machine = machine_at_awaiting_model();

    machine
        .transition(TurnEvent::Fail {
            reason: "provider exploded".to_owned(),
        })
        .unwrap();
    assert_eq!(machine.phase(), TurnPhase::Error);
    assert_eq!(machine.failure_reason(), Some("provider exploded"));

    let error = machine.transition(TurnEvent::UserInput).unwrap_err();
    assert_eq!(
        error,
        LoopError::IllegalTransition {
            from: TurnPhase::Error,
            event: TurnEvent::UserInput,
        }
    );
    assert_eq!(machine.phase(), TurnPhase::Error);

    // A second failure does not implicitly recover either.
    let error = machine
        .transition(TurnEvent::Fail {
            reason: "still broken".to_owned(),
        })
        .unwrap_err();
    assert_eq!(
        error,
        LoopError::IllegalTransition {
            from: TurnPhase::Error,
            event: TurnEvent::Fail {
                reason: "still broken".to_owned(),
            },
        }
    );
    assert_eq!(machine.phase(), TurnPhase::Error);
}

#[test]
fn error_reset_returns_to_idle_and_clears_failure() {
    let mut machine = machine_at_awaiting_model();
    machine
        .transition(TurnEvent::Fail {
            reason: "transient".to_owned(),
        })
        .unwrap();

    let transition = machine.transition(TurnEvent::Reset).unwrap();

    assert_eq!(transition.from, TurnPhase::Error);
    assert_eq!(transition.to, TurnPhase::Idle);
    assert_eq!(machine.phase(), TurnPhase::Idle);
    assert_eq!(machine.failure_reason(), None);
    assert!(!machine.abort_requested());

    // Idle is usable again.
    machine.transition(TurnEvent::UserInput).unwrap();
    assert_eq!(machine.phase(), TurnPhase::ProcessingInput);
}

#[test]
fn reset_is_illegal_while_active() {
    let mut machine = machine_at_streaming();

    let error = machine.transition(TurnEvent::Reset).unwrap_err();

    assert_eq!(
        error,
        LoopError::IllegalTransition {
            from: TurnPhase::Streaming,
            event: TurnEvent::Reset,
        }
    );
    assert_eq!(machine.phase(), TurnPhase::Streaming);
}

// ---------------------------------------------------------------------------
// §2 pending input：上限、Control 不丢、边界投递与优先级
// ---------------------------------------------------------------------------

#[test]
fn steer_and_inform_inboxes_overflow_at_limit() {
    let mut machine = TurnMachine::new();

    for index in 0..PENDING_INPUT_QUEUE_LIMIT {
        assert!(machine
            .enqueue_input(DeliveryClass::Steer, format!("steer-{index}"))
            .unwrap());
        assert!(machine
            .enqueue_input(DeliveryClass::Inform, format!("inform-{index}"))
            .unwrap());
    }
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Steer),
        PENDING_INPUT_QUEUE_LIMIT
    );
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Inform),
        PENDING_INPUT_QUEUE_LIMIT
    );

    let error = machine
        .enqueue_input(DeliveryClass::Steer, "steer-overflow")
        .unwrap_err();
    assert_eq!(
        error,
        LoopError::InboxFull {
            class: DeliveryClass::Steer,
            limit: PENDING_INPUT_QUEUE_LIMIT,
        }
    );
    let error = machine
        .enqueue_input(DeliveryClass::Inform, "inform-overflow")
        .unwrap_err();
    assert_eq!(
        error,
        LoopError::InboxFull {
            class: DeliveryClass::Inform,
            limit: PENDING_INPUT_QUEUE_LIMIT,
        }
    );

    // Rejected inputs must not change queue sizes.
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Steer),
        PENDING_INPUT_QUEUE_LIMIT
    );
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Inform),
        PENDING_INPUT_QUEUE_LIMIT
    );
}

#[test]
fn control_inputs_are_never_dropped_and_drain_in_priority_order() {
    const EXTRA_CONTROL: usize = 8;

    let mut machine = TurnMachine::new();
    for index in 0..PENDING_INPUT_QUEUE_LIMIT {
        machine
            .enqueue_input(DeliveryClass::Steer, format!("steer-{index}"))
            .unwrap();
        machine
            .enqueue_input(DeliveryClass::Inform, format!("inform-{index}"))
            .unwrap();
    }
    // Beyond the bounded queue limits: Control must still be accepted.
    for index in 0..(PENDING_INPUT_QUEUE_LIMIT + EXTRA_CONTROL) {
        machine
            .enqueue_input(DeliveryClass::Control, format!("control-{index}"))
            .unwrap();
    }
    let control_count = PENDING_INPUT_QUEUE_LIMIT + EXTRA_CONTROL;
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Control),
        control_count
    );

    // Drive to the only legal delivery boundary.
    machine.transition(TurnEvent::UserInput).unwrap();
    machine.transition(TurnEvent::InputAccepted).unwrap();
    machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    machine.transition(TurnEvent::ToolBatchScheduled).unwrap();
    machine.transition(TurnEvent::ToolBatchStarted).unwrap();
    let transition = machine.transition(TurnEvent::ToolBatchCompleted).unwrap();

    assert_eq!(transition.to, TurnPhase::Aggregating);
    let delivered = transition.delivered_inputs;
    assert_eq!(
        delivered.len(),
        control_count + 2 * PENDING_INPUT_QUEUE_LIMIT,
        "all queued inputs must be delivered exactly once"
    );

    let (controls, rest) = delivered.split_at(control_count);
    assert!(controls
        .iter()
        .all(|input| input.class == DeliveryClass::Control));
    let (steers, informs) = rest.split_at(PENDING_INPUT_QUEUE_LIMIT);
    assert!(steers
        .iter()
        .all(|input| input.class == DeliveryClass::Steer));
    assert!(informs
        .iter()
        .all(|input| input.class == DeliveryClass::Inform));

    // FIFO within each class.
    for (index, input) in controls.iter().enumerate() {
        assert_eq!(input.text, format!("control-{index}"));
    }
    for (index, input) in steers.iter().enumerate() {
        assert_eq!(input.text, format!("steer-{index}"));
    }
    for (index, input) in informs.iter().enumerate() {
        assert_eq!(input.text, format!("inform-{index}"));
    }
    // FIFO within a class means strictly increasing enqueue sequence there.
    for group in [&controls, &steers, &informs] {
        assert!(
            group
                .windows(2)
                .all(|pair| pair[0].created_seq < pair[1].created_seq),
            "within-class delivery must preserve enqueue sequence"
        );
    }

    for class in [
        DeliveryClass::Control,
        DeliveryClass::Steer,
        DeliveryClass::Inform,
    ] {
        assert_eq!(machine.pending_input_count(class), 0);
    }
}

#[test]
fn drain_at_boundary_is_legal_only_while_aggregating() {
    let mut machine = machine_at_awaiting_model();
    machine
        .enqueue_input(DeliveryClass::Steer, "queued")
        .unwrap();

    let error = machine.drain_at_boundary().unwrap_err();
    assert_eq!(
        error,
        LoopError::InputDeliveryNotAllowed {
            phase: TurnPhase::AwaitingModel,
        }
    );
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Steer),
        1,
        "failed drain must not drop inputs"
    );

    // Ready the machine for aggregation without queueing anything else.
    machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    machine.transition(TurnEvent::ToolBatchScheduled).unwrap();
    machine.transition(TurnEvent::ToolBatchStarted).unwrap();
    machine.transition(TurnEvent::ToolBatchCompleted).unwrap();
    assert_eq!(machine.phase(), TurnPhase::Aggregating);

    // `ToolBatchCompleted` already delivered the earlier input; a second drain
    // returns only inputs queued after the boundary.
    machine
        .enqueue_input(DeliveryClass::Inform, "late-inform")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Control, "late-control")
        .unwrap();
    let drained = machine.drain_at_boundary().unwrap();
    assert_eq!(drained.len(), 2);
    assert_eq!(drained[0].class, DeliveryClass::Control);
    assert_eq!(drained[1].class, DeliveryClass::Inform);
    assert_eq!(machine.pending_input_count(DeliveryClass::Control), 0);
    assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 0);
}

// ---------------------------------------------------------------------------
// §2 审批等待：输入只排队，drain 不投递
// ---------------------------------------------------------------------------

#[test]
fn awaiting_permission_never_delivers_inputs() {
    let mut machine = machine_at_awaiting_permission();
    machine
        .enqueue_input(DeliveryClass::Control, "approval-note")
        .unwrap();
    machine
        .enqueue_input(DeliveryClass::Steer, "next-direction")
        .unwrap();
    machine.enqueue_input(DeliveryClass::Inform, "fyi").unwrap();

    // Draining is not a delivery point during approval wait.
    let error = machine.drain_at_boundary().unwrap_err();
    assert_eq!(
        error,
        LoopError::InputDeliveryNotAllowed {
            phase: TurnPhase::AwaitingPermission,
        }
    );
    assert_eq!(machine.pending_input_count(DeliveryClass::Control), 1);
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
    assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 1);

    // Approval decisions never turn into input deliveries.
    let transition = machine
        .transition(TurnEvent::PermissionResolved { remaining: 1 })
        .unwrap();
    assert_eq!(transition.to, TurnPhase::AwaitingPermission);
    assert_eq!(machine.phase(), TurnPhase::AwaitingPermission);
    assert!(transition.delivered_inputs.is_empty());
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);

    let transition = machine
        .transition(TurnEvent::PermissionResolved { remaining: 0 })
        .unwrap();
    assert_eq!(transition.from, TurnPhase::AwaitingPermission);
    assert_eq!(transition.to, TurnPhase::Completing);
    assert!(transition.delivered_inputs.is_empty());
    assert_eq!(
        machine.pending_input_count(DeliveryClass::Steer),
        1,
        "queued inputs stay queued after approval resolves"
    );
}

// ---------------------------------------------------------------------------
// §3 abort / pause
// ---------------------------------------------------------------------------

#[test]
fn abort_in_awaiting_model_retires_at_model_boundary() {
    let mut machine = machine_at_awaiting_model();

    machine.abort("user cancelled");
    // Abort is a request: no immediate phase change, no interruption.
    assert_eq!(machine.phase(), TurnPhase::AwaitingModel);
    assert!(machine.abort_requested());
    assert!(!machine.can_start_next());
    assert_eq!(
        machine.take_abort_reason().map(|cause| cause.reason),
        Some("user cancelled".to_owned())
    );

    let transition = machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    assert_eq!(transition.from, TurnPhase::AwaitingModel);
    assert_eq!(transition.to, TurnPhase::Completing);
    assert!(transition.aborting);
    assert_eq!(machine.phase(), TurnPhase::Completing);

    machine.transition(TurnEvent::TurnFinished).unwrap();
    assert_eq!(machine.phase(), TurnPhase::Idle);
    assert!(!machine.abort_requested());
    assert!(machine.take_abort_reason().is_none());
}

#[test]
fn abort_in_streaming_waits_for_stream_boundary() {
    let mut machine = machine_at_streaming();

    machine.abort("stop after stream");
    assert_eq!(
        machine.phase(),
        TurnPhase::Streaming,
        "abort must not change phase mid-stream"
    );
    assert!(!machine.can_start_next());

    let transition = machine
        .transition(TurnEvent::ModelCompletedNoTools)
        .unwrap();
    assert_eq!(transition.to, TurnPhase::Completing);
    assert!(transition.aborting);
    assert!(transition.delivered_inputs.is_empty());
}

#[test]
fn abort_before_tool_batch_start_skips_tool_execution() {
    let mut machine = machine_at_streaming();
    machine.transition(TurnEvent::ToolBatchScheduled).unwrap();
    assert_eq!(machine.phase(), TurnPhase::SchedulingTools);

    machine.abort("cancel batch");
    assert_eq!(machine.phase(), TurnPhase::SchedulingTools);

    let transition = machine.transition(TurnEvent::ToolBatchStarted).unwrap();
    assert_eq!(transition.to, TurnPhase::Completing);
    assert!(transition.aborting);
    assert_ne!(machine.phase(), TurnPhase::ExecutingTools);
}

#[test]
fn abort_during_tool_execution_finishes_current_tool_then_stops() {
    let mut machine = machine_at_executing_tools();
    machine
        .enqueue_input(DeliveryClass::Steer, "not-delivered-on-abort")
        .unwrap();

    machine.abort("cancel after tool");
    assert_eq!(
        machine.phase(),
        TurnPhase::ExecutingTools,
        "running tools are not interrupted"
    );

    // The in-flight tool is allowed to finish.
    let transition = machine.transition(TurnEvent::ToolFinished).unwrap();
    assert_eq!(transition.to, TurnPhase::ExecutingTools);

    let transition = machine.transition(TurnEvent::ToolBatchCompleted).unwrap();
    assert_eq!(transition.to, TurnPhase::Completing);
    assert!(transition.aborting);
    assert!(
        transition.delivered_inputs.is_empty(),
        "aborting turns must not deliver pending inputs"
    );
    assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
}

#[test]
fn pause_blocks_next_model_call_until_resume() {
    let mut machine = machine_at_awaiting_model();
    machine.pause();

    let error = machine
        .transition(TurnEvent::ModelStreamStarted)
        .unwrap_err();
    assert_eq!(error, LoopError::Paused);
    assert_eq!(machine.phase(), TurnPhase::AwaitingModel);
    assert!(!machine.can_start_next());

    machine.resume();
    assert!(!machine.is_paused());
    assert!(machine.can_start_next());
    let transition = machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    assert_eq!(transition.to, TurnPhase::Streaming);
}

#[test]
fn abort_has_priority_over_pause() {
    let mut machine = machine_at_awaiting_model();
    machine.pause();
    machine.abort("abort wins");

    // Resume is a no-op once abort is requested.
    machine.resume();
    assert!(machine.is_paused());
    assert!(!machine.can_start_next());

    let transition = machine.transition(TurnEvent::ModelStreamStarted).unwrap();
    assert_eq!(
        transition.to,
        TurnPhase::Completing,
        "abort boundary takes precedence over Paused"
    );
    assert!(transition.aborting);
}

// ---------------------------------------------------------------------------
// §4 TerminationPolicy 边界：空节点、Not 嵌套、全叶求值、路径稳定
// ---------------------------------------------------------------------------

fn policy(root: TerminationNode) -> TerminationPolicy {
    TerminationPolicy {
        root,
        evaluate_on: EvaluatePoint::AfterToolBatch,
        reset_on: ResetPoint::RunStart,
        hard_guards: HardGuards::default(),
    }
}

#[test]
fn empty_any_is_false_and_empty_all_is_true() {
    let any_report = policy(TerminationNode::Any {
        children: Vec::new(),
    })
    .evaluate(&EvalContext::new());
    assert!(any_report.leaves.is_empty());
    assert!(any_report.matched.is_none());
    assert!(any_report.hard_guard.is_none());
    assert!(any_report.stop_reason().is_none());

    let all_report = policy(TerminationNode::All {
        children: Vec::new(),
    })
    .evaluate(&EvalContext::new());
    assert!(all_report.leaves.is_empty());
    let matched = all_report
        .matched
        .clone()
        .expect("empty All is true by boolean identity");
    assert_eq!(matched.path, "root.all");
    assert_eq!(matched.kind, "all");
    assert!(!matched.evidence.is_empty());

    let stop = all_report
        .stop_reason()
        .expect("empty All must produce a StopReason");
    assert_eq!(stop.kind, StopKind::Condition);
    assert_eq!(stop.path, "root.all");
    assert!(stop.graceful);
}

#[test]
fn nested_not_combines_booleans_without_rewriting_evidence() {
    let policy = policy(TerminationNode::Not {
        child: Box::new(TerminationNode::Not {
            child: Box::new(TerminationNode::Leaf(TerminationLeaf::SubmitSignal {
                signal: "done".to_owned(),
            })),
        }),
    });

    // Double negation restores the leaf polarity: false.
    let report = policy.evaluate(&EvalContext::new());
    assert_eq!(report.leaves.len(), 1);
    assert_eq!(report.leaves[0].path, "root.not.child.not.child.leaf");
    assert!(!report.leaves[0].triggered);
    assert!(!report.leaves[0].negated, "double Not restores polarity");
    assert!(report.matched.is_none());

    // Double negation of a true leaf: the witness is the outer `not` node.
    let ctx = EvalContext::builder().submit_signal("done").build();
    let report = policy.evaluate(&ctx);
    assert_eq!(report.leaves.len(), 1);
    assert!(report.leaves[0].triggered);
    assert!(
        !report.leaves[0].negated,
        "only odd Not counts mark the leaf negated"
    );
    assert_eq!(
        report.leaves[0].evidence,
        vec!["signal=done present=true".to_owned()],
        "evidence text must never be flipped"
    );
    let matched = report.matched.clone().unwrap();
    assert_eq!(matched.path, "root.not");
    assert_eq!(matched.kind, "not");
    assert!(matched.evidence.iter().any(|line| line == "negated=true"));

    let stop = report.stop_reason().unwrap();
    assert_eq!(stop.kind, StopKind::Condition);
    assert_eq!(stop.path, "root.not");
    assert_eq!(stop.stop_message, "termination condition matched: root.not");
    assert!(stop.graceful);
}

#[test]
fn not_marks_negation_without_flipping_evidence_text() {
    let policy = policy(TerminationNode::Not {
        child: Box::new(TerminationNode::Leaf(TerminationLeaf::NoToolCalls)),
    });

    // Default context has zero tool calls: the leaf is true, Not is false.
    let report = policy.evaluate(&EvalContext::new());
    assert_eq!(report.leaves.len(), 1);
    assert!(report.leaves[0].triggered);
    assert!(report.leaves[0].negated);
    assert_eq!(
        report.leaves[0].evidence,
        vec!["last_round_tool_calls=0".to_owned()]
    );
    assert!(report.matched.is_none());

    // With tool calls the leaf is false and Not becomes decisive.
    let ctx = EvalContext::builder().last_round_tool_calls(2).build();
    let report = policy.evaluate(&ctx);
    assert!(!report.leaves[0].triggered);
    assert!(report.leaves[0].negated, "negated is a structural marker");
    assert_eq!(
        report.leaves[0].evidence,
        vec!["last_round_tool_calls=2".to_owned()]
    );
    let matched = report.matched.unwrap();
    assert_eq!(matched.path, "root.not");
    assert_eq!(matched.kind, "not");
    // The leaf evidence above stays untouched; the decisive witness carries
    // the explicit negation marker instead of an exact evidence array.
    assert!(
        matched.evidence.iter().any(|line| line == "negated=true"),
        "not witness must be marked negated: {:?}",
        matched.evidence
    );
    assert!(
        matched
            .evidence
            .iter()
            .all(|line| !line.starts_with("NOT ") && !line.contains("NOT last_round")),
        "evidence text must not be flipped: {:?}",
        matched.evidence
    );
}

#[test]
fn every_leaf_is_evaluated_and_paths_are_stable() {
    let policy = policy(TerminationNode::All {
        children: vec![
            TerminationNode::Not {
                child: Box::new(TerminationNode::Leaf(TerminationLeaf::NoToolCalls)),
            },
            TerminationNode::Any {
                children: vec![
                    TerminationNode::Leaf(TerminationLeaf::External {
                        signal_id: "ci-done".to_owned(),
                    }),
                    TerminationNode::Leaf(TerminationLeaf::SubmitSignal {
                        signal: "final".to_owned(),
                    }),
                ],
            },
        ],
    });

    // `All` is false because the first child is false, yet no leaf may be
    // skipped: evidence collection never short-circuits.
    let report = policy.evaluate(&EvalContext::new());
    assert_eq!(report.leaves.len(), 3);
    let paths: Vec<&str> = report
        .leaves
        .iter()
        .map(|evaluation| evaluation.path.as_str())
        .collect();
    assert_eq!(
        paths,
        vec![
            "root.all.children[0].not.child.leaf",
            "root.all.children[1].any.children[0].leaf",
            "root.all.children[1].any.children[1].leaf",
        ]
    );
    assert!(report.matched.is_none());

    // Same input -> byte-identical report, including evidence order.
    let ctx = EvalContext::new();
    let first = serde_json::to_value(policy.evaluate(&ctx)).unwrap();
    let second = serde_json::to_value(policy.evaluate(&ctx)).unwrap();
    assert_eq!(first, second);
}

#[test]
fn leaf_evidence_is_deterministic_and_path_addressable() {
    let policy = policy(TerminationNode::Any {
        children: vec![
            TerminationNode::Leaf(TerminationLeaf::MaxRounds { limit: 5 }),
            TerminationNode::Leaf(TerminationLeaf::TokenBudget {
                limit: 100,
                scope: TokenScope::Agent,
            }),
        ],
    });
    let ctx = EvalContext::builder().rounds(5).agent_tokens(100).build();

    // The first child already makes `Any` true; the second must still be
    // evaluated and carry its own evidence.
    let report = policy.evaluate(&ctx);
    assert_eq!(report.leaves.len(), 2);
    assert_eq!(report.leaves[0].path, "root.any.children[0].leaf");
    assert_eq!(report.leaves[0].leaf, "max_rounds");
    assert!(report.leaves[0].triggered);
    assert_eq!(
        report.leaves[0].evidence,
        vec!["rounds=5 limit=5".to_owned()]
    );
    assert_eq!(report.leaves[1].path, "root.any.children[1].leaf");
    assert_eq!(report.leaves[1].leaf, "token_budget");
    assert!(report.leaves[1].triggered);
    assert_eq!(
        report.leaves[1].evidence,
        vec!["scope=agent tokens=100 limit=100".to_owned()]
    );

    let stop = report.stop_reason().unwrap();
    assert_eq!(stop.kind, StopKind::Condition);
    assert_eq!(stop.path, "root.any.children[0].leaf");
    assert_eq!(stop.evidence, vec!["rounds=5 limit=5".to_owned()]);
    assert!(stop.graceful);

    // Re-evaluation is deterministic.
    assert_eq!(report, policy.evaluate(&ctx));
}

// ---------------------------------------------------------------------------
// §5 硬护栏优先于条件树
// ---------------------------------------------------------------------------

#[test]
fn hard_guards_win_over_matching_conditions() {
    let condition = || TerminationNode::Any {
        children: vec![TerminationNode::Leaf(TerminationLeaf::NoToolCalls)],
    };

    let cases: Vec<(&str, HardGuards, EvalContext)> = vec![
        (
            "max_rounds",
            HardGuards {
                max_rounds: 3,
                ..HardGuards::default()
            },
            EvalContext::builder().rounds(3).build(),
        ),
        (
            "max_tokens",
            HardGuards {
                max_tokens: 100,
                ..HardGuards::default()
            },
            EvalContext::builder().session_tokens(100).build(),
        ),
        (
            "max_cost_usd",
            HardGuards {
                max_cost_usd: 1.25,
                ..HardGuards::default()
            },
            EvalContext::builder().cost_usd(1.25).build(),
        ),
        (
            "max_wall_clock_ms",
            HardGuards {
                max_wall_clock_ms: 500,
                ..HardGuards::default()
            },
            EvalContext::builder().elapsed_ms(500).build(),
        ),
    ];

    for (field, guards, ctx) in cases {
        let mut policy = policy(condition());
        policy.hard_guards = guards;

        let report = policy.evaluate(&ctx);
        assert!(
            report.matched.is_some(),
            "{field}: the condition tree must also match for this test"
        );
        let hit = report
            .hard_guard
            .as_ref()
            .unwrap_or_else(|| panic!("{field}: hard guard should have been hit"));
        assert_eq!(hit.field, field);
        assert!(!hit.evidence.is_empty());

        let stop = report
            .stop_reason()
            .unwrap_or_else(|| panic!("{field}: stop reason missing"));
        assert_eq!(
            stop.kind,
            StopKind::HardGuard,
            "{field}: hard guard must take precedence over a condition match"
        );
        assert_eq!(stop.path, format!("hard_guards.{field}"));
        assert_eq!(stop.stop_message, format!("hard guard exceeded: {field}"));
        assert!(stop.graceful);
    }
}

#[test]
fn hard_guard_alone_still_produces_a_graceful_stop() {
    let mut policy = policy(TerminationNode::Any {
        children: Vec::new(),
    });
    policy.hard_guards = HardGuards {
        max_rounds: 4,
        ..HardGuards::default()
    };

    let report = policy.evaluate(&EvalContext::builder().rounds(4).build());
    assert!(report.matched.is_none());
    assert_eq!(
        report.hard_guard.as_ref().map(|hit| hit.field.as_str()),
        Some("max_rounds")
    );

    let stop = report.stop_reason().unwrap();
    assert_eq!(stop.kind, StopKind::HardGuard);
    assert_eq!(stop.path, "hard_guards.max_rounds");
    assert!(stop.graceful);
}

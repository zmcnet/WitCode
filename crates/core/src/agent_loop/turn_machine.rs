//! Turn phase machine, pending-input inbox and abort/pause control.
//!
//! Contract: `data/decisions/0005-p5-loop-contract.md` §1–§3 and §6.
//!
//! The machine is pure state: it never reads the system clock and never
//! executes model calls or tools. Callers drive it with [`TurnEvent`]s and
//! inspect the returned [`Transition`].

use std::fmt;
use std::ops::Deref;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum number of queued `Steer` or `Inform` inputs per class.
///
/// `Control` inputs are never dropped and therefore not capped.
pub const PENDING_INPUT_QUEUE_LIMIT: usize = 64;

/// Phase of a single agent turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    /// No turn is running.
    Idle,
    /// User input has arrived and is being accepted.
    ProcessingInput,
    /// Input was accepted; the next model call may start.
    AwaitingModel,
    /// The model stream is in flight.
    Streaming,
    /// Tool calls were scheduled and the batch is about to start.
    SchedulingTools,
    /// A tool batch is executing.
    ExecutingTools,
    /// The tool batch finished; aggregation and approval may follow.
    Aggregating,
    /// Waiting for an approval decision.
    AwaitingPermission,
    /// The turn is wrapping up.
    Completing,
    /// The turn failed; only `Reset` leaves this phase.
    Error,
    /// The turn is permanently stopped; only `Reset` leaves this phase.
    Terminal,
}

impl TurnPhase {
    /// Returns `true` for phases in which a turn is in flight.
    ///
    /// `Idle`, `Error` and `Terminal` are resting states. A `Fail` event from
    /// one of them is therefore an illegal transition.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::ProcessingInput
                | Self::AwaitingModel
                | Self::Streaming
                | Self::SchedulingTools
                | Self::ExecutingTools
                | Self::Aggregating
                | Self::AwaitingPermission
                | Self::Completing
        )
    }
}

/// Events accepted by [`TurnMachine::transition`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnEvent {
    /// A user message arrived while idle.
    UserInput,
    /// Input processing finished and the input was accepted.
    InputAccepted,
    /// The model stream started.
    ModelStreamStarted,
    /// The model produced tool calls that were scheduled as one batch.
    ToolBatchScheduled,
    /// The scheduled tool batch started executing.
    ToolBatchStarted,
    /// One tool in the current batch finished (the batch continues).
    ToolFinished,
    /// The whole tool batch finished.
    ToolBatchCompleted,
    /// Aggregation requires an approval decision.
    PermissionRequired,
    /// An approval decision arrived; `remaining` counts unresolved requests.
    PermissionResolved {
        /// Number of approval requests that are still pending.
        remaining: usize,
    },
    /// Aggregation finished.
    AggregationDone,
    /// The model completed without emitting tool calls.
    ModelCompletedNoTools,
    /// The turn finished and the machine returns to idle.
    TurnFinished,
    /// The turn failed for the given reason.
    Fail {
        /// Human-readable failure reason; must not contain secrets or absolute
        /// paths.
        reason: String,
    },
    /// Explicit recovery from `Error` or `Terminal` back to `Idle`.
    Reset,
}

/// Priority class for inputs queued outside a tool/model boundary.
///
/// Delivery order is `Control` > `Steer` > `Inform`, FIFO within a class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryClass {
    /// Control input (pause/abort/resume); never dropped.
    Control,
    /// Steering input delivered at the next model call.
    Steer,
    /// Informational input with the lowest priority.
    Inform,
}

impl DeliveryClass {
    /// Ordering rank used at a delivery boundary (`Control` first).
    pub fn priority_rank(self) -> u8 {
        match self {
            Self::Control => 0,
            Self::Steer => 1,
            Self::Inform => 2,
        }
    }
}

/// An input held until the next legal delivery boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingInput {
    /// Delivery priority class.
    pub class: DeliveryClass,
    /// Input text (already accepted by the host).
    pub text: String,
    /// Monotonic per-machine enqueue sequence, starting at 1.
    pub created_seq: u64,
}

/// Why a turn was aborted.
///
/// Kept local to the phase machine so it does not depend on the termination
/// module (`termination.rs`); callers can map it into `StopReason`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbortCause {
    /// Stable, non-secret reason text.
    pub reason: String,
}

impl AbortCause {
    /// Creates an abort cause from any string-like value.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    /// Returns the abort reason as a string slice.
    pub fn as_str(&self) -> &str {
        &self.reason
    }
}

impl Deref for AbortCause {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.reason
    }
}

impl AsRef<str> for AbortCause {
    fn as_ref(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for AbortCause {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl From<AbortCause> for String {
    fn from(cause: AbortCause) -> Self {
        cause.reason
    }
}

impl From<String> for AbortCause {
    fn from(reason: String) -> Self {
        Self { reason }
    }
}

impl From<&str> for AbortCause {
    fn from(reason: &str) -> Self {
        Self {
            reason: reason.to_owned(),
        }
    }
}

/// Result of a successful [`TurnMachine::transition`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    /// Phase before the event was applied.
    pub from: TurnPhase,
    /// Phase after the event was applied.
    pub to: TurnPhase,
    /// Inputs delivered at this boundary, in delivery order.
    pub delivered_inputs: Vec<PendingInput>,
    /// `true` when this transition retired the turn early because an abort was
    /// requested.
    pub aborting: bool,
}

/// Errors returned by the turn machine.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LoopError {
    /// The event is not legal in the current phase; the phase is unchanged.
    #[error("illegal turn transition from {from:?} on {event:?}")]
    IllegalTransition {
        /// Phase in which the event arrived.
        from: TurnPhase,
        /// Rejected event.
        event: TurnEvent,
    },

    /// A bounded pending-input queue is full.
    #[error("pending {class:?} inbox is full (limit {limit})")]
    InboxFull {
        /// Class whose queue overflowed.
        class: DeliveryClass,
        /// Configured per-class capacity.
        limit: usize,
    },

    /// Pending inputs can only be drained while aggregating.
    #[error("pending inputs can only be drained in Aggregating, current phase is {phase:?}")]
    InputDeliveryNotAllowed {
        /// Current phase.
        phase: TurnPhase,
    },

    /// A new model call or tool batch was attempted while paused.
    #[error("turn is paused; cannot start the next model call or tool batch")]
    Paused,
}

/// Phase machine for one agent turn plus its pending-input inbox.
#[derive(Debug, Clone)]
pub struct TurnMachine {
    phase: TurnPhase,
    control_inputs: Vec<PendingInput>,
    steer_inputs: Vec<PendingInput>,
    inform_inputs: Vec<PendingInput>,
    next_input_seq: u64,
    abort_requested: bool,
    abort_cause: Option<AbortCause>,
    paused: bool,
    failure_reason: Option<String>,
}

impl TurnMachine {
    /// Creates a machine in [`TurnPhase::Idle`].
    pub fn new() -> Self {
        Self {
            phase: TurnPhase::Idle,
            control_inputs: Vec::new(),
            steer_inputs: Vec::new(),
            inform_inputs: Vec::new(),
            next_input_seq: 0,
            abort_requested: false,
            abort_cause: None,
            paused: false,
            failure_reason: None,
        }
    }

    /// Returns the current phase.
    pub fn phase(&self) -> TurnPhase {
        self.phase
    }

    /// Applies one event according to the decision 0005 transition table.
    ///
    /// Illegal events leave the phase unchanged and return
    /// [`LoopError::IllegalTransition`].
    pub fn transition(&mut self, event: TurnEvent) -> Result<Transition, LoopError> {
        let from = self.phase;
        let (to, aborting, delivered_inputs): (TurnPhase, bool, Vec<PendingInput>) =
            match (from, event) {
                (TurnPhase::Idle, TurnEvent::UserInput) => {
                    (TurnPhase::ProcessingInput, false, Vec::new())
                }
                (TurnPhase::ProcessingInput, TurnEvent::InputAccepted) => {
                    (TurnPhase::AwaitingModel, false, Vec::new())
                }
                (TurnPhase::AwaitingModel, TurnEvent::ModelStreamStarted) => {
                    if self.abort_requested {
                        // Pre-model-call boundary: abort wins over pause.
                        (TurnPhase::Completing, true, Vec::new())
                    } else if self.paused {
                        return Err(LoopError::Paused);
                    } else {
                        (TurnPhase::Streaming, false, Vec::new())
                    }
                }
                (
                    TurnPhase::AwaitingModel | TurnPhase::Streaming,
                    TurnEvent::ModelCompletedNoTools,
                ) => (TurnPhase::Completing, self.abort_requested, Vec::new()),
                (TurnPhase::Streaming, TurnEvent::ToolBatchScheduled) => {
                    (TurnPhase::SchedulingTools, false, Vec::new())
                }
                (TurnPhase::SchedulingTools, TurnEvent::ToolBatchStarted) => {
                    if self.abort_requested {
                        // The batch has not started yet: retire the turn before
                        // any tool side effect.
                        (TurnPhase::Completing, true, Vec::new())
                    } else if self.paused {
                        return Err(LoopError::Paused);
                    } else {
                        (TurnPhase::ExecutingTools, false, Vec::new())
                    }
                }
                (TurnPhase::ExecutingTools, TurnEvent::ToolFinished) => {
                    (TurnPhase::ExecutingTools, false, Vec::new())
                }
                (TurnPhase::ExecutingTools, TurnEvent::ToolBatchCompleted) => {
                    if self.abort_requested {
                        // Safe boundary: never interrupt a running tool, but do
                        // not aggregate or deliver inputs once aborting.
                        (TurnPhase::Completing, true, Vec::new())
                    } else {
                        let delivered = self.take_queued_inputs();
                        (TurnPhase::Aggregating, false, delivered)
                    }
                }
                (TurnPhase::Aggregating, TurnEvent::PermissionRequired) => {
                    (TurnPhase::AwaitingPermission, false, Vec::new())
                }
                (TurnPhase::Aggregating, TurnEvent::AggregationDone) => {
                    (TurnPhase::Completing, self.abort_requested, Vec::new())
                }
                (TurnPhase::AwaitingPermission, TurnEvent::PermissionResolved { remaining }) => {
                    if remaining == 0 {
                        (TurnPhase::Completing, self.abort_requested, Vec::new())
                    } else {
                        (TurnPhase::AwaitingPermission, false, Vec::new())
                    }
                }
                (TurnPhase::Completing, TurnEvent::TurnFinished) => {
                    (TurnPhase::Idle, false, Vec::new())
                }
                (phase, TurnEvent::Fail { reason }) if phase.is_active() => {
                    self.failure_reason = Some(reason);
                    (TurnPhase::Error, false, Vec::new())
                }
                (TurnPhase::Error | TurnPhase::Terminal, TurnEvent::Reset) => {
                    (TurnPhase::Idle, false, Vec::new())
                }
                (phase, event) => {
                    return Err(LoopError::IllegalTransition { from: phase, event });
                }
            };

        if to == TurnPhase::Idle {
            // A finished or reset turn ends any abort in progress. Pause is a
            // user preference and intentionally survives.
            self.abort_requested = false;
            self.abort_cause = None;
            self.failure_reason = None;
        }
        self.phase = to;

        Ok(Transition {
            from,
            to,
            delivered_inputs,
            aborting,
        })
    }

    /// Queues an input without delivering it.
    ///
    /// `Control` inputs are never dropped. `Steer` and `Inform` queues are
    /// capped at [`PENDING_INPUT_QUEUE_LIMIT`] each; overflowing returns
    /// [`LoopError::InboxFull`] and leaves the queue untouched.
    ///
    /// Returns `true` when the input was queued. Queueing is allowed in every
    /// phase; delivery only happens at a legal boundary.
    pub fn enqueue_input(
        &mut self,
        class: DeliveryClass,
        text: impl Into<String>,
    ) -> Result<bool, LoopError> {
        let queued = match class {
            DeliveryClass::Control => 0,
            DeliveryClass::Steer => self.steer_inputs.len(),
            DeliveryClass::Inform => self.inform_inputs.len(),
        };
        if class != DeliveryClass::Control && queued >= PENDING_INPUT_QUEUE_LIMIT {
            return Err(LoopError::InboxFull {
                class,
                limit: PENDING_INPUT_QUEUE_LIMIT,
            });
        }

        self.next_input_seq += 1;
        let input = PendingInput {
            class,
            text: text.into(),
            created_seq: self.next_input_seq,
        };
        match class {
            DeliveryClass::Control => self.control_inputs.push(input),
            DeliveryClass::Steer => self.steer_inputs.push(input),
            DeliveryClass::Inform => self.inform_inputs.push(input),
        }
        Ok(true)
    }

    /// Number of queued inputs in one class (never delivered items).
    pub fn pending_input_count(&self, class: DeliveryClass) -> usize {
        match class {
            DeliveryClass::Control => self.control_inputs.len(),
            DeliveryClass::Steer => self.steer_inputs.len(),
            DeliveryClass::Inform => self.inform_inputs.len(),
        }
    }

    /// Drains queued inputs at a tool-batch boundary.
    ///
    /// Only legal immediately after entering [`TurnPhase::Aggregating`]. The
    /// `ToolBatchCompleted` transition already drains the inbox into
    /// [`Transition::delivered_inputs`]; this method returns any inputs queued
    /// afterwards and clears the queues. Any other phase returns
    /// [`LoopError::InputDeliveryNotAllowed`].
    pub fn drain_at_boundary(&mut self) -> Result<Vec<PendingInput>, LoopError> {
        if self.phase != TurnPhase::Aggregating {
            return Err(LoopError::InputDeliveryNotAllowed { phase: self.phase });
        }
        Ok(self.take_queued_inputs())
    }

    /// Requests a graceful abort.
    ///
    /// The phase is not changed here and a running tool is not interrupted.
    /// The next safe boundary moves the machine to [`TurnPhase::Completing`]
    /// with [`Transition::aborting`] set. Repeated calls keep the first cause
    /// unless it was already taken.
    pub fn abort(&mut self, cause: impl Into<AbortCause>) {
        if self.abort_requested {
            if self.abort_cause.is_none() {
                self.abort_cause = Some(cause.into());
            }
        } else {
            self.abort_requested = true;
            self.abort_cause = Some(cause.into());
        }
    }

    /// Returns whether an abort has been requested.
    ///
    /// Stays `true` after [`TurnMachine::take_abort_reason`] until the turn
    /// returns to idle.
    pub fn abort_requested(&self) -> bool {
        self.abort_requested
    }

    /// Takes the stored abort cause, leaving the abort request active.
    pub fn take_abort_reason(&mut self) -> Option<AbortCause> {
        self.abort_cause.take()
    }

    /// Pauses the turn before the next model call or tool batch.
    ///
    /// Running tools, aggregation and completion are not affected.
    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// Resumes a paused turn.
    ///
    /// No-op once an abort has been requested: abort has priority over pause.
    pub fn resume(&mut self) {
        if !self.abort_requested {
            self.paused = false;
        }
    }

    /// Returns whether the turn is paused.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Returns `false` while paused or aborting.
    ///
    /// Hosts must consult this before starting a model call or tool batch.
    pub fn can_start_next(&self) -> bool {
        !self.paused && !self.abort_requested
    }

    /// Reason recorded by the last [`TurnEvent::Fail`], if any.
    pub fn failure_reason(&self) -> Option<&str> {
        self.failure_reason.as_deref()
    }

    /// Drains queues in `Control` > `Steer` > `Inform` order, FIFO per class.
    fn take_queued_inputs(&mut self) -> Vec<PendingInput> {
        let mut drained = Vec::with_capacity(
            self.control_inputs.len() + self.steer_inputs.len() + self.inform_inputs.len(),
        );
        drained.append(&mut self.control_inputs);
        drained.append(&mut self.steer_inputs);
        drained.append(&mut self.inform_inputs);
        drained
    }
}

impl Default for TurnMachine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advance(machine: &mut TurnMachine, events: impl IntoIterator<Item = TurnEvent>) {
        for event in events {
            machine
                .transition(event)
                .expect("test helper only uses legal events");
        }
    }

    fn machine_at(events: impl IntoIterator<Item = TurnEvent>) -> TurnMachine {
        let mut machine = TurnMachine::new();
        advance(&mut machine, events);
        machine
    }

    fn awaiting_model_machine() -> TurnMachine {
        machine_at([TurnEvent::UserInput, TurnEvent::InputAccepted])
    }

    fn scheduling_machine() -> TurnMachine {
        machine_at([
            TurnEvent::UserInput,
            TurnEvent::InputAccepted,
            TurnEvent::ModelStreamStarted,
            TurnEvent::ToolBatchScheduled,
        ])
    }

    fn executing_machine() -> TurnMachine {
        machine_at([
            TurnEvent::UserInput,
            TurnEvent::InputAccepted,
            TurnEvent::ModelStreamStarted,
            TurnEvent::ToolBatchScheduled,
            TurnEvent::ToolBatchStarted,
        ])
    }

    fn texts(transition: &Transition) -> Vec<&str> {
        transition
            .delivered_inputs
            .iter()
            .map(|input| input.text.as_str())
            .collect()
    }

    #[test]
    fn full_turn_flow_moves_through_each_phase() {
        let mut machine = TurnMachine::new();
        let steps = [
            (TurnEvent::UserInput, TurnPhase::ProcessingInput),
            (TurnEvent::InputAccepted, TurnPhase::AwaitingModel),
            (TurnEvent::ModelStreamStarted, TurnPhase::Streaming),
            (TurnEvent::ToolBatchScheduled, TurnPhase::SchedulingTools),
            (TurnEvent::ToolBatchStarted, TurnPhase::ExecutingTools),
            (TurnEvent::ToolFinished, TurnPhase::ExecutingTools),
            (TurnEvent::ToolBatchCompleted, TurnPhase::Aggregating),
            (TurnEvent::PermissionRequired, TurnPhase::AwaitingPermission),
            (
                TurnEvent::PermissionResolved { remaining: 1 },
                TurnPhase::AwaitingPermission,
            ),
            (
                TurnEvent::PermissionResolved { remaining: 0 },
                TurnPhase::Completing,
            ),
            (TurnEvent::TurnFinished, TurnPhase::Idle),
        ];

        let mut previous = TurnPhase::Idle;
        for (event, expected) in steps {
            let transition = machine.transition(event).expect("step should be legal");
            assert_eq!(transition.from, previous);
            assert_eq!(transition.to, expected);
            assert!(!transition.aborting);
            assert!(transition.delivered_inputs.is_empty());
            assert_eq!(machine.phase(), expected);
            previous = expected;
        }
    }

    #[test]
    fn model_completion_without_tools_enters_completing() {
        let mut awaiting = awaiting_model_machine();
        let transition = awaiting
            .transition(TurnEvent::ModelCompletedNoTools)
            .expect("completion without tools is legal while awaiting the model");
        assert_eq!(transition.from, TurnPhase::AwaitingModel);
        assert_eq!(transition.to, TurnPhase::Completing);

        let mut streaming = machine_at([
            TurnEvent::UserInput,
            TurnEvent::InputAccepted,
            TurnEvent::ModelStreamStarted,
        ]);
        let transition = streaming
            .transition(TurnEvent::ModelCompletedNoTools)
            .expect("completion without tools is legal while streaming");
        assert_eq!(transition.from, TurnPhase::Streaming);
        assert_eq!(transition.to, TurnPhase::Completing);
    }

    #[test]
    fn illegal_transitions_do_not_change_the_phase() {
        let mut idle = TurnMachine::new();
        let error = idle
            .transition(TurnEvent::ToolFinished)
            .expect_err("ToolFinished is illegal while idle");
        assert_eq!(
            error,
            LoopError::IllegalTransition {
                from: TurnPhase::Idle,
                event: TurnEvent::ToolFinished,
            }
        );
        assert_eq!(idle.phase(), TurnPhase::Idle);

        let error = idle
            .transition(TurnEvent::Fail {
                reason: "not running".to_owned(),
            })
            .expect_err("Fail is illegal while idle");
        assert!(matches!(
            error,
            LoopError::IllegalTransition {
                from: TurnPhase::Idle,
                ..
            }
        ));

        let mut awaiting = awaiting_model_machine();
        let error = awaiting
            .transition(TurnEvent::PermissionRequired)
            .expect_err("PermissionRequired is illegal before aggregation");
        assert_eq!(
            error,
            LoopError::IllegalTransition {
                from: TurnPhase::AwaitingModel,
                event: TurnEvent::PermissionRequired,
            }
        );
        assert_eq!(awaiting.phase(), TurnPhase::AwaitingModel);

        let error = awaiting
            .transition(TurnEvent::Reset)
            .expect_err("Reset is only legal from Error or Terminal");
        assert!(matches!(
            error,
            LoopError::IllegalTransition {
                from: TurnPhase::AwaitingModel,
                event: TurnEvent::Reset,
            }
        ));
    }

    #[test]
    fn fail_enters_error_and_only_reset_recovers() {
        let mut machine = executing_machine();
        let transition = machine
            .transition(TurnEvent::Fail {
                reason: "tool crashed".to_owned(),
            })
            .expect("active phases may fail");
        assert_eq!(transition.from, TurnPhase::ExecutingTools);
        assert_eq!(transition.to, TurnPhase::Error);
        assert!(transition.delivered_inputs.is_empty());
        assert!(!transition.aborting);
        assert_eq!(machine.phase(), TurnPhase::Error);
        assert_eq!(machine.failure_reason(), Some("tool crashed"));

        let error = machine
            .transition(TurnEvent::UserInput)
            .expect_err("Error must not accept new input without a reset");
        assert!(matches!(
            error,
            LoopError::IllegalTransition {
                from: TurnPhase::Error,
                ..
            }
        ));
        assert_eq!(machine.phase(), TurnPhase::Error);

        let transition = machine
            .transition(TurnEvent::Reset)
            .expect("Reset recovers from Error");
        assert_eq!(transition.from, TurnPhase::Error);
        assert_eq!(transition.to, TurnPhase::Idle);
        assert_eq!(machine.phase(), TurnPhase::Idle);
        assert_eq!(machine.failure_reason(), None);

        let error = machine
            .transition(TurnEvent::Reset)
            .expect_err("Reset is illegal while idle");
        assert!(matches!(
            error,
            LoopError::IllegalTransition {
                from: TurnPhase::Idle,
                event: TurnEvent::Reset,
            }
        ));
    }

    #[test]
    fn inputs_enqueued_while_executing_tools_are_not_delivered() {
        let mut machine = executing_machine();
        machine
            .enqueue_input(DeliveryClass::Control, "control")
            .expect("control inputs always fit");
        machine
            .enqueue_input(DeliveryClass::Steer, "steer")
            .expect("steer queue has room");
        machine
            .enqueue_input(DeliveryClass::Inform, "inform")
            .expect("inform queue has room");
        assert_eq!(machine.pending_input_count(DeliveryClass::Control), 1);
        assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
        assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 1);

        let transition = machine
            .transition(TurnEvent::ToolFinished)
            .expect("ToolFinished keeps executing");
        assert!(transition.delivered_inputs.is_empty());
        assert_eq!(machine.phase(), TurnPhase::ExecutingTools);
        assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);

        let transition = machine
            .transition(TurnEvent::ToolBatchCompleted)
            .expect("the batch completes into aggregation");
        assert_eq!(transition.to, TurnPhase::Aggregating);
        assert_eq!(
            texts(&transition),
            vec!["control", "steer", "inform"],
            "delivery order is Control > Steer > Inform"
        );
        assert_eq!(machine.pending_input_count(DeliveryClass::Control), 0);
        assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 0);
        assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 0);
        assert!(
            machine
                .drain_at_boundary()
                .expect("draining while aggregating is legal")
                .is_empty(),
            "the boundary transition already delivered the queued inputs"
        );
    }

    #[test]
    fn boundary_delivery_uses_priority_then_fifo() {
        let mut machine = executing_machine();
        machine.enqueue_input(DeliveryClass::Inform, "i1").unwrap();
        machine.enqueue_input(DeliveryClass::Steer, "s1").unwrap();
        machine.enqueue_input(DeliveryClass::Control, "c1").unwrap();
        machine.enqueue_input(DeliveryClass::Inform, "i2").unwrap();
        machine.enqueue_input(DeliveryClass::Steer, "s2").unwrap();
        machine.enqueue_input(DeliveryClass::Control, "c2").unwrap();

        let transition = machine
            .transition(TurnEvent::ToolBatchCompleted)
            .expect("the batch completes into aggregation");
        let delivered: Vec<(DeliveryClass, &str, u64)> = transition
            .delivered_inputs
            .iter()
            .map(|input| (input.class, input.text.as_str(), input.created_seq))
            .collect();
        assert_eq!(
            delivered,
            vec![
                (DeliveryClass::Control, "c1", 3),
                (DeliveryClass::Control, "c2", 6),
                (DeliveryClass::Steer, "s1", 2),
                (DeliveryClass::Steer, "s2", 5),
                (DeliveryClass::Inform, "i1", 1),
                (DeliveryClass::Inform, "i2", 4),
            ]
        );
    }

    #[test]
    fn bounded_queues_return_inbox_full_without_dropping_items() {
        let mut machine = TurnMachine::new();
        for index in 0..PENDING_INPUT_QUEUE_LIMIT {
            machine
                .enqueue_input(DeliveryClass::Steer, format!("steer-{index}"))
                .expect("steer queue has room");
        }
        assert_eq!(
            machine.pending_input_count(DeliveryClass::Steer),
            PENDING_INPUT_QUEUE_LIMIT
        );

        let error = machine
            .enqueue_input(DeliveryClass::Steer, "one-too-many")
            .expect_err("the steer queue is full");
        assert_eq!(
            error,
            LoopError::InboxFull {
                class: DeliveryClass::Steer,
                limit: PENDING_INPUT_QUEUE_LIMIT,
            }
        );
        assert_eq!(
            machine.pending_input_count(DeliveryClass::Steer),
            PENDING_INPUT_QUEUE_LIMIT,
            "a rejected input must not displace a queued one"
        );

        for index in 0..PENDING_INPUT_QUEUE_LIMIT {
            machine
                .enqueue_input(DeliveryClass::Inform, format!("inform-{index}"))
                .expect("inform queue has room");
        }
        let error = machine
            .enqueue_input(DeliveryClass::Inform, "one-too-many")
            .expect_err("the inform queue is full");
        assert!(matches!(
            error,
            LoopError::InboxFull {
                class: DeliveryClass::Inform,
                ..
            }
        ));
    }

    #[test]
    fn control_inputs_are_never_capped() {
        let mut machine = TurnMachine::new();
        for index in 0..(PENDING_INPUT_QUEUE_LIMIT * 2) {
            machine
                .enqueue_input(DeliveryClass::Control, format!("control-{index}"))
                .expect("control inputs are never dropped");
        }
        assert_eq!(
            machine.pending_input_count(DeliveryClass::Control),
            PENDING_INPUT_QUEUE_LIMIT * 2
        );
    }

    #[test]
    fn inputs_queued_during_permission_wait_are_not_approval_decisions() {
        let mut machine = machine_at([
            TurnEvent::UserInput,
            TurnEvent::InputAccepted,
            TurnEvent::ModelStreamStarted,
            TurnEvent::ToolBatchScheduled,
            TurnEvent::ToolBatchStarted,
            TurnEvent::ToolBatchCompleted,
            TurnEvent::PermissionRequired,
        ]);
        assert_eq!(machine.phase(), TurnPhase::AwaitingPermission);
        machine
            .enqueue_input(DeliveryClass::Steer, "queued during approval")
            .expect("steer queue has room");

        let transition = machine
            .transition(TurnEvent::PermissionResolved { remaining: 0 })
            .expect("the last approval resolves the wait");
        assert_eq!(transition.to, TurnPhase::Completing);
        assert!(transition.delivered_inputs.is_empty());
        assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
    }

    #[test]
    fn abort_finishes_at_the_tool_batch_boundary() {
        let mut machine = executing_machine();
        machine
            .enqueue_input(DeliveryClass::Steer, "not delivered while aborting")
            .unwrap();
        machine.abort("user cancelled");
        assert_eq!(machine.phase(), TurnPhase::ExecutingTools);
        assert!(machine.abort_requested());
        assert!(!machine.can_start_next());

        let transition = machine
            .transition(TurnEvent::ToolFinished)
            .expect("a running tool is never interrupted");
        assert_eq!(transition.to, TurnPhase::ExecutingTools);
        assert!(!transition.aborting);

        let transition = machine
            .transition(TurnEvent::ToolBatchCompleted)
            .expect("the batch boundary retires the turn");
        assert_eq!(transition.to, TurnPhase::Completing);
        assert!(transition.aborting);
        assert!(transition.delivered_inputs.is_empty());
        assert_eq!(
            machine.pending_input_count(DeliveryClass::Steer),
            1,
            "aborting must not silently discard queued input"
        );
        assert!(machine.abort_requested());
        assert_eq!(
            machine.take_abort_reason().as_deref(),
            Some("user cancelled")
        );
        assert_eq!(machine.take_abort_reason(), None);
        assert!(machine.abort_requested());

        let transition = machine
            .transition(TurnEvent::TurnFinished)
            .expect("completing may finish");
        assert_eq!(transition.to, TurnPhase::Idle);
        assert!(!machine.abort_requested());
        assert_eq!(machine.take_abort_reason(), None);
    }

    #[test]
    fn abort_finishes_before_model_and_tool_starts() {
        let mut awaiting = awaiting_model_machine();
        awaiting.abort("stop before model");
        let transition = awaiting
            .transition(TurnEvent::ModelStreamStarted)
            .expect("abort wins over starting a model call");
        assert_eq!(transition.from, TurnPhase::AwaitingModel);
        assert_eq!(transition.to, TurnPhase::Completing);
        assert!(transition.aborting);

        let mut completed = awaiting_model_machine();
        completed.abort("stop before model");
        let transition = completed
            .transition(TurnEvent::ModelCompletedNoTools)
            .expect("abort also wins at model completion");
        assert_eq!(transition.to, TurnPhase::Completing);
        assert!(transition.aborting);

        let mut scheduled = scheduling_machine();
        scheduled.abort("stop before tools");
        let transition = scheduled
            .transition(TurnEvent::ToolBatchStarted)
            .expect("abort wins over starting a tool batch");
        assert_eq!(transition.from, TurnPhase::SchedulingTools);
        assert_eq!(transition.to, TurnPhase::Completing);
        assert!(transition.aborting);
    }

    #[test]
    fn pause_blocks_the_next_model_call_and_tool_batch() {
        let mut awaiting = awaiting_model_machine();
        awaiting.pause();
        assert!(awaiting.is_paused());
        assert!(!awaiting.can_start_next());
        let error = awaiting
            .transition(TurnEvent::ModelStreamStarted)
            .expect_err("a paused turn cannot start a model call");
        assert_eq!(error, LoopError::Paused);
        assert_eq!(awaiting.phase(), TurnPhase::AwaitingModel);

        awaiting.resume();
        assert!(!awaiting.is_paused());
        assert!(awaiting.can_start_next());
        assert_eq!(
            awaiting
                .transition(TurnEvent::ModelStreamStarted)
                .expect("resuming allows the model call")
                .to,
            TurnPhase::Streaming
        );

        let mut scheduled = scheduling_machine();
        scheduled.pause();
        let error = scheduled
            .transition(TurnEvent::ToolBatchStarted)
            .expect_err("a paused turn cannot start a tool batch");
        assert_eq!(error, LoopError::Paused);
        assert_eq!(scheduled.phase(), TurnPhase::SchedulingTools);

        scheduled.resume();
        assert_eq!(
            scheduled
                .transition(TurnEvent::ToolBatchStarted)
                .expect("resuming allows the tool batch")
                .to,
            TurnPhase::ExecutingTools
        );
    }

    #[test]
    fn pause_does_not_block_the_end_of_a_running_batch() {
        let mut machine = executing_machine();
        machine.pause();
        assert_eq!(
            machine
                .transition(TurnEvent::ToolBatchCompleted)
                .expect("pause only gates new model calls and tool batches")
                .to,
            TurnPhase::Aggregating
        );
        assert!(machine.is_paused());
    }

    #[test]
    fn abort_has_priority_over_pause() {
        let mut machine = awaiting_model_machine();
        machine.pause();
        machine.abort("abort wins");
        machine.resume();
        assert!(machine.is_paused(), "resume is a no-op while aborting");
        assert!(!machine.can_start_next());

        let transition = machine
            .transition(TurnEvent::ModelStreamStarted)
            .expect("abort wins over pause");
        assert_eq!(transition.to, TurnPhase::Completing);
        assert!(transition.aborting);
    }

    #[test]
    fn drain_at_boundary_is_only_legal_while_aggregating() {
        let mut idle = TurnMachine::new();
        assert_eq!(
            idle.drain_at_boundary()
                .expect_err("Idle is not a delivery boundary"),
            LoopError::InputDeliveryNotAllowed {
                phase: TurnPhase::Idle
            }
        );

        let mut executing = executing_machine();
        assert_eq!(
            executing
                .drain_at_boundary()
                .expect_err("ExecutingTools is not a delivery boundary"),
            LoopError::InputDeliveryNotAllowed {
                phase: TurnPhase::ExecutingTools
            }
        );

        let transition = executing
            .transition(TurnEvent::ToolBatchCompleted)
            .expect("the batch completes into aggregation");
        assert!(transition.delivered_inputs.is_empty());
        executing
            .enqueue_input(DeliveryClass::Control, "after boundary")
            .unwrap();
        let drained = executing
            .drain_at_boundary()
            .expect("draining while aggregating is legal");
        assert_eq!(
            drained
                .iter()
                .map(|input| (input.class, input.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(DeliveryClass::Control, "after boundary")]
        );
        assert!(executing
            .drain_at_boundary()
            .expect("a second drain is a no-op")
            .is_empty());
    }

    #[test]
    fn model_completion_is_not_an_input_delivery_boundary() {
        let mut machine = awaiting_model_machine();
        machine
            .enqueue_input(DeliveryClass::Steer, "steer")
            .unwrap();
        machine
            .enqueue_input(DeliveryClass::Inform, "inform")
            .unwrap();

        let transition = machine
            .transition(TurnEvent::ModelCompletedNoTools)
            .expect("completion without tools is legal");
        assert!(transition.delivered_inputs.is_empty());
        assert_eq!(machine.pending_input_count(DeliveryClass::Steer), 1);
        assert_eq!(machine.pending_input_count(DeliveryClass::Inform), 1);
    }

    #[test]
    fn abort_cause_exposes_the_reason_text() {
        let cause = AbortCause::new("cancelled");
        assert_eq!(cause.as_str(), "cancelled");
        assert_eq!(cause.to_string(), "cancelled");
        assert_eq!(&*cause, "cancelled");

        let reason: String = AbortCause::from("cancelled").into();
        assert_eq!(reason, "cancelled");
    }
}

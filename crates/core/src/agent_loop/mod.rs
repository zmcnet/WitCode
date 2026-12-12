//! Agent loop primitives.
//!
//! P5 contract: `data/decisions/0005-p5-loop-contract.md`.
//!
//! [`turn_machine`] owns the per-turn phase machine, pending-input inbox and
//! abort/pause control. `termination` (added with P5-B) owns the termination
//! condition tree and `StopReason`.

pub mod termination;
pub mod turn_machine;

pub use termination::{
    EvalContext, EvaluationReport, StopKind, StopReason, TerminationLeaf, TerminationNode,
    TerminationPolicy,
};
pub use turn_machine::{
    AbortCause, DeliveryClass, LoopError, PendingInput, Transition, TurnEvent, TurnMachine,
    TurnPhase, PENDING_INPUT_QUEUE_LIMIT,
};

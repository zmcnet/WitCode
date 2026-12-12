//! Engine error surface.

use thiserror::Error;

/// Errors returned by the engine and by host [`crate::SessionLog`]
/// implementations.
///
/// Model failures are not errors: they terminate a turn with
/// [`crate::TurnTermination::ModelError`] after writing `turn/aborted`.
#[derive(Debug, Error)]
pub enum EngineError {
    /// The same session already has a turn in flight.
    #[error("a turn is already running for this session")]
    TurnInProgress,

    /// Configuration was rejected before any turn started.
    #[error("invalid engine configuration: {0}")]
    InvalidConfig(String),

    /// The session log rejected an append or a read.
    #[error("session log error: {0}")]
    Log(String),

    /// Context projection, offload or compaction failed.
    #[error("context error: {0}")]
    Context(String),

    /// A tool-layer failure that is not representable as an observation.
    #[error("tool execution error: {0}")]
    Tool(String),

    /// Any other internal invariant failure.
    #[error("internal engine error: {0}")]
    Internal(String),
}

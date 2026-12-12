//! Errors returned by the projection hub.

use thiserror::Error;

/// Errors that can occur while producing projection state or deltas.
#[derive(Debug, Error)]
pub enum ProjectionError {
    /// The projection state could not be serialised to JSON.
    ///
    /// The state type only contains JSON-compatible fields, so this indicates a
    /// programming error rather than malformed input.
    #[error("projection state serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
}

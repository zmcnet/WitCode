//! Sandbox error taxonomy.
//!
//! Every failure mode is classified instead of panicking. In particular,
//! [`SandboxError::Unavailable`] is returned *before* a process is spawned:
//! missing capabilities never fall back to the host shell.

use std::io;

use thiserror::Error;

use crate::types::SandboxMode;

/// Errors produced by capability matching, confinement or execution.
#[derive(Debug, Error)]
pub enum SandboxError {
    /// No usable provider satisfies the requested policy.
    ///
    /// The command must not be spawned when this is returned.
    #[error("sandbox unavailable for policy `{policy}`: {reasons:?}")]
    Unavailable {
        /// Policy mode that could not be satisfied.
        policy: SandboxMode,
        /// Human-readable reasons, suitable for UI display.
        reasons: Vec<String>,
    },
    /// The caller or provider produced an invalid policy/argv.
    #[error("sandbox policy violation: {reason}")]
    PolicyViolation {
        /// What is invalid.
        reason: String,
    },
    /// The confined process could not be started.
    #[error("failed to spawn `{program}`: {source}")]
    SpawnFailed {
        /// Program that failed to start.
        program: String,
        /// Underlying OS error.
        #[source]
        source: io::Error,
    },
    /// The process exceeded the execution deadline and was killed.
    #[error("command timed out after {timeout_ms} ms")]
    Timeout {
        /// Configured timeout in milliseconds.
        timeout_ms: u64,
    },
    /// Output capture or another process I/O operation failed.
    #[error("sandbox I/O error: {0}")]
    Io(#[from] io::Error),
}

//! Partner errors (P14, decision 0016 §1).
//!
//! Errors are deliberately small and closed-set: a partner failure must be
//! representable as a [`super::ConsultStatus`] envelope so the main loop never
//! aborts because a partner timed out or returned malformed output.

use thiserror::Error;

/// Errors produced by partner selection, validation, projection or broker
/// orchestration.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PartnerError {
    /// The request/profile pair is malformed (empty ids, invalid budget, ...).
    #[error("invalid partner request: {0}")]
    InvalidRequest(String),
    /// The partner answered but the answer does not satisfy the frozen schema.
    #[error("invalid partner output: {0}")]
    InvalidOutput(String),
    /// The caller-owned deadline elapsed.
    #[error("partner timed out: {0}")]
    Timeout(String),
    /// The caller/transport is unavailable.
    #[error("partner unavailable: {0}")]
    Unavailable(String),
    /// The request budget/profile cap cannot be honoured.
    #[error("partner budget exhausted: {0}")]
    BudgetExhausted(String),
    /// The consult was cancelled by the host.
    #[error("partner consult cancelled: {0}")]
    Cancelled(String),
    /// Internal failure that must not escape the partner boundary.
    #[error("partner internal error: {0}")]
    Internal(String),
}

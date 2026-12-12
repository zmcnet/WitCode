//! Crash recovery: write-ahead turn claims, orphan settlement and resume tokens.
//!
//! Contract: `data/decisions/0011-p11-recovery-contract.md` §1–§2.
//!
//! Recovery never deletes or rewrites history. Every settlement is an appended
//! session event (`session/resumed`, `step/interrupted`, synthesised
//! `tool/result`, `turn/aborted`), and a claim file is only marked `Released`.
//!
//! `RecoveryManager::recover_all` is a startup path: it assumes the caller owns
//! the affected sessions and no live writer is appending concurrently. The
//! per-event store lock still protects every individual append.

mod claim;
mod manager;
mod scan;
mod token;
mod types;
mod util;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use thiserror::Error;

pub use claim::{ClaimStore, CLAIMS_DIR_NAME};
pub use manager::RecoveryManager;
pub use token::{issue_resume_token, resume_with_token};
pub use types::{ClaimState, RecoveryReport, ResumeOutcome, ResumeTicket, TurnClaim};

use crate::events::BusError;
use crate::session::StoreError;

/// Errors returned by the P11 recovery primitives.
#[derive(Debug, Error)]
pub enum RecoveryError {
    /// Filesystem failure while reading or writing claims, metadata or events.
    #[error("recovery I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Malformed claim JSON.
    #[error("recovery JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// The underlying session store failed.
    #[error("session store error: {0}")]
    Store(#[from] StoreError),

    /// An event envelope could not be constructed.
    #[error("event construction error: {0}")]
    Event(#[from] BusError),

    /// The requested session does not exist.
    #[error("session not found: {0}")]
    SessionNotFound(String),

    /// The session id is not a canonical UUID accepted by the store.
    #[error("invalid session id: {0}")]
    InvalidSessionId(String),

    /// A resume token is forged, for an old epoch, or was already consumed.
    ///
    /// The variant deliberately carries no details: callers must not be able to
    /// distinguish "wrong epoch" from "wrong token" (both are auth failures).
    #[error("invalid or expired resume token")]
    InvalidToken,

    /// A claim file is unsafe, inconsistent or malformed.
    #[error("invalid recovery claim: {0}")]
    InvalidClaim(String),

    /// A recovery path is a symlink (or another unsafe reparse point).
    #[error("refusing unsafe recovery path: {0}")]
    UnsafePath(PathBuf),
}

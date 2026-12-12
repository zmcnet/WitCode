//! Data types for the P11 recovery contract (0011 §1–§2).

use std::fmt;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Lifecycle of a write-ahead turn claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClaimState {
    /// The turn is (or was, before a crash) in flight.
    #[default]
    Open,
    /// The turn finished and the claim was settled.
    Released,
}

/// Write-ahead claim for one turn.
///
/// The claim file is written before `turn/started`; a file still in
/// [`ClaimState::Open`] after a restart is how recovery finds orphaned work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnClaim {
    /// Unique claim id (UUID v7).
    pub claim_id: String,
    /// Session this claim belongs to.
    pub session_id: String,
    /// Turn this claim guards.
    pub turn_id: String,
    /// User-turn counter aligned with `turn/started.run_count`.
    pub run_count: u64,
    /// RFC3339 UTC timestamp of when the claim was opened.
    pub started_at: String,
    /// Current claim state.
    pub state: ClaimState,
}

impl TurnClaim {
    /// Creates an `Open` claim with a fresh id and timestamp.
    pub fn new(session_id: impl Into<String>, turn_id: impl Into<String>, run_count: u64) -> Self {
        Self {
            claim_id: Uuid::now_v7().to_string(),
            session_id: session_id.into(),
            turn_id: turn_id.into(),
            run_count,
            started_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            state: ClaimState::Open,
        }
    }

    /// Returns `true` while the claim is still open.
    pub fn is_open(&self) -> bool {
        self.state == ClaimState::Open
    }

    /// Marks the claim released in memory.
    pub fn release(&mut self) {
        self.state = ClaimState::Released;
    }
}

/// Result of settling one crashed session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryReport {
    /// Session that was recovered.
    pub session_id: String,
    /// Epoch after the recovery increment.
    pub epoch: u64,
    /// Last sequence number before recovery appended anything.
    pub resumed_from_seq: u64,
    /// Step ids closed with `step/interrupted`.
    pub interrupted_steps: Vec<String>,
    /// Tool call ids that had `tool/intent`/`tool/call` but no `tool/result`.
    pub orphaned_calls: Vec<String>,
    /// Number of synthetic `tool/result` events appended.
    pub synthesized_results: usize,
    /// Call ids whose results were missing (SPEC §9 `unmatched_actions`).
    ///
    /// Mirrors [`RecoveryReport::orphaned_calls`] and is kept as a separate,
    /// self-describing field for recovery consumers.
    #[serde(default)]
    pub unmatched_actions: Vec<String>,
    /// Turn ids closed with `turn/aborted { reason: "recovered" }`.
    #[serde(default)]
    pub aborted_turns: Vec<String>,
    /// Approval correlation ids that were waiting and cannot be revived (0011 §4).
    #[serde(default)]
    pub approval_waiting_lost: Vec<String>,
}

/// A one-time resume credential.
///
/// The token is returned only by [`super::issue_resume_token`]; metadata keeps
/// only its SHA-256 hash. `Debug` redacts the token so accidental logging does
/// not leak it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeTicket {
    /// Session the token authorises.
    pub session_id: String,
    /// Epoch the token was issued for.
    pub epoch: u64,
    /// 64 lowercase hex characters (32 random bytes).
    pub token: String,
}

impl fmt::Debug for ResumeTicket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ResumeTicket")
            .field("session_id", &self.session_id)
            .field("epoch", &self.epoch)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Continuation information returned by a successful token resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeOutcome {
    /// Session that was resumed.
    pub session_id: String,
    /// Epoch presented by the caller and consumed by this resume.
    pub previous_epoch: u64,
    /// New epoch after the resume increment.
    pub epoch: u64,
    /// Last sequence number at the time of resume; the next turn continues
    /// from here. No settlement events are appended by `resume_with_token`.
    pub resumed_from_seq: u64,
    /// Steps still open in the log, in step-id order.
    pub interrupted_steps: Vec<String>,
    /// Calls still missing a `tool/result`, in call-id order.
    pub unmatched_actions: Vec<String>,
    /// Approval correlation ids that were pending when the process stopped.
    #[serde(default)]
    pub approval_waiting_lost: Vec<String>,
}

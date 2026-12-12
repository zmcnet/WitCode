//! Context projection, layered compaction and artifact recall (P12).
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` and SPEC §10.
//!
//! Compaction is **projection-only**: the canonical transcript and event log
//! are never modified. Layers:
//!
//! - L0 (write-time offload, [`offload`]) persists oversized tool output and
//!   keeps a head/tail preview plus an `artifact://` pointer.
//! - L1 ([`l1`]) clears the oldest paired tool results, persisting them first.
//! - L2/L3 (`summary`, `l2`, `l3`) own structured summaries and snapshot
//!   rebuilds (P12-B).
//!
//! `PreparedContext` is generic over the summary payload so P12-B can plug in
//! its `ContextSummary` type without changing this shared contract:
//! `PreparedContext<ContextSummary>`.

pub mod l1;
pub mod l2;
pub mod l3;
pub mod offload;
pub mod output_safety;
pub mod policy;
pub mod summary;

pub use crate::recall::{parse_ref, ArtifactRef, ArtifactStore, LineRange};
pub use l1::{clear_old_tool_results, L1Config, L1Outcome};
pub use offload::{
    classify_tool, ingest_tool_result, ingest_tool_result_with_estimator, IngestOutcome,
    ToolCategory, ToolResultInput,
};
pub use policy::{
    estimate_messages_tokens, estimate_text_tokens, CharTokenEstimator, ContextPolicy,
    ContextState, PolicyAction, PolicyDecision, PolicyReason, TokenEstimator,
    DEFAULT_CHARS_PER_TOKEN,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::session::derive::ModelMessage;

/// Compaction layer (SPEC §10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Layer {
    /// Write-time offload of a single tool result.
    #[serde(rename = "L0")]
    L0,
    /// Clear old paired tool results.
    #[serde(rename = "L1")]
    L1,
    /// Structured summary of older turns.
    #[serde(rename = "L2")]
    L2,
    /// Snapshot-based rebuild (fallback).
    #[serde(rename = "L3")]
    L3,
}

impl Layer {
    /// Stable event/payload name (`"L0"`…`"L3"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L0 => "L0",
            Self::L1 => "L1",
            Self::L2 => "L2",
            Self::L3 => "L3",
        }
    }
}

impl std::fmt::Display for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Status of a tool observation as seen by compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolResultStatus {
    /// Successful observation.
    Ok,
    /// Failed observation; never auto-cleared or reduced to a pure pointer.
    Error,
    /// Observation was clipped by the tool; never auto-cleared.
    Truncated,
    /// Successful but empty.
    Empty,
}

impl ToolResultStatus {
    /// True for `error` and `truncated`.
    pub fn is_failure(self) -> bool {
        matches!(self, Self::Error | Self::Truncated)
    }

    /// Stable snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Truncated => "truncated",
            Self::Empty => "empty",
        }
    }
}

/// Estimated cache break caused by a projection change (SPEC §10.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheBreakEstimate {
    /// Layer that broke the stable prefix.
    pub layer: Layer,
    /// Input tokens before compaction.
    pub before_tokens: u64,
    /// Input tokens after compaction.
    pub after_tokens: u64,
    /// Conservative estimate of prefix tokens invalidated by the change.
    pub estimated_invalidated_tokens: u64,
}

impl CacheBreakEstimate {
    /// `cache_break` event payload shape from decision 0012 §7.
    pub fn to_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "layer": self.layer.as_str(),
            "before_tokens": self.before_tokens,
            "after_tokens": self.after_tokens,
            "estimated_invalidated_tokens": self.estimated_invalidated_tokens,
        })
    }
}

/// Why a compaction pass was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionSkipReason {
    /// Token and pair triggers were not reached.
    BelowThreshold,
    /// Cooldown rounds from the last compaction have not elapsed.
    Cooldown,
    /// Token growth since the last compaction is below the hysteresis band.
    Hysteresis,
    /// Estimated recoverable tokens are below `clear_at_least_tokens`.
    NotWorthwhile,
    /// No eligible paired tool results exist.
    NoCandidates,
    /// Every candidate was protected (failure output, pointer, …).
    NoEligibleCandidates,
}

impl CompactionSkipReason {
    /// Stable snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BelowThreshold => "below_threshold",
            Self::Cooldown => "cooldown",
            Self::Hysteresis => "hysteresis",
            Self::NotWorthwhile => "not_worthwhile",
            Self::NoCandidates => "no_candidates",
            Self::NoEligibleCandidates => "no_eligible_candidates",
        }
    }
}

/// Result of one compaction decision/pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionOutcome {
    /// Layer that was evaluated.
    pub layer: Layer,
    /// Whether the projection changed.
    pub applied: bool,
    /// Input tokens before the pass.
    pub tokens_before: u64,
    /// Input tokens after the pass.
    pub tokens_after: u64,
    /// `tokens_before - tokens_after`.
    pub tokens_saved: u64,
    /// Messages/results affected by the pass.
    pub items_affected: usize,
    /// Artifacts persisted by the pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    /// Cache break estimate when `applied`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_break: Option<CacheBreakEstimate>,
    /// Why the pass was skipped when `!applied`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<CompactionSkipReason>,
}

impl CompactionOutcome {
    /// Builds a skipped outcome.
    pub fn skipped(layer: Layer, tokens_before: u64, reason: CompactionSkipReason) -> Self {
        Self {
            layer,
            applied: false,
            tokens_before,
            tokens_after: tokens_before,
            tokens_saved: 0,
            items_affected: 0,
            artifacts: Vec::new(),
            cache_break: None,
            skipped_reason: Some(reason),
        }
    }
}

/// Provider-ready context for one model call.
///
/// `messages` is a projection; the canonical transcript is untouched. `S` is
/// the summary payload type: L1 uses `()`, L2 uses P12-B's `ContextSummary`
/// (`PreparedContext<ContextSummary>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreparedContext<S = ()> {
    /// Projected provider messages.
    pub messages: Vec<ModelMessage>,
    /// Artifacts referenced by pointers in `messages`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    /// Structured summary when L2 ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<S>,
    /// Estimated input tokens of `messages`.
    pub tokens_estimated: u64,
    /// Estimated invalidated prefix tokens for this projection.
    pub cache_break_estimate: u64,
    /// Layers applied to build this projection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_layers: Vec<Layer>,
}

impl<S> Default for PreparedContext<S> {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            artifacts: Vec::new(),
            summary: None,
            tokens_estimated: 0,
            cache_break_estimate: 0,
            applied_layers: Vec::new(),
        }
    }
}

impl PreparedContext<()> {
    /// Builds a projection without a structured summary.
    pub fn new(messages: Vec<ModelMessage>, tokens_estimated: u64) -> Self {
        Self {
            messages,
            tokens_estimated,
            ..Self::default()
        }
    }
}

/// Errors returned by context projection, compaction and recall.
#[derive(Debug, Error)]
pub enum ContextError {
    /// Filesystem failure.
    #[error("context storage I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization/parsing failure.
    #[error("context JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Session id is not a safe single path component.
    #[error("invalid session id for artifacts: {0}")]
    InvalidSessionId(String),

    /// Artifact reference is malformed.
    #[error("invalid artifact reference: {0}")]
    InvalidRef(String),

    /// Artifact file does not exist.
    #[error("artifact not found: {0}")]
    ArtifactNotFound(String),

    /// Byte or line range outside the artifact.
    #[error("artifact range out of bounds: start={start}, len={len}, size={size}")]
    RangeOutOfBounds {
        /// Requested start (bytes or 1-based line).
        start: usize,
        /// Requested length (bytes or lines).
        len: usize,
        /// Available size (bytes or lines).
        size: usize,
    },

    /// Line range is not 1-based inclusive.
    #[error("invalid line range: start={start}, end={end}")]
    InvalidLineRange {
        /// First line.
        start: usize,
        /// Last line.
        end: usize,
    },

    /// Policy values are inconsistent.
    #[error("invalid context policy: {0}")]
    InvalidPolicy(String),

    /// Tool output could not be projected safely.
    #[error("invalid tool result: {0}")]
    InvalidToolResult(String),

    /// L2 summary failed schema/coverage validation.
    #[error("summary rejected: {0}")]
    InvalidSummary(String),

    /// Summarizer backend failed.
    #[error("summarizer failed: {0}")]
    Summarizer(String),

    /// Snapshot provider could not supply a rebuild point.
    #[error("snapshot unavailable: {0}")]
    Snapshot(String),

    /// Artifact length does not fit in `usize`.
    #[error("artifact too large: {0} bytes")]
    ArtifactTooLarge(u64),

    /// Escape hatch for P12-B/C integration errors.
    #[error("context error: {0}")]
    Other(String),
}

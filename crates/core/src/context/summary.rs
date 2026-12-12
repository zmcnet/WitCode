//! Structured L2 summaries (`ContextSummary`) and the injectable summarizer seam.
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §4 and
//! `data/SPEC-v2.md` §10.2.
//!
//! P12 never calls a real model: [`Summarizer`] is a trait so tests and the
//! later P13 adapter can inject an implementation. The schema is deliberately
//! strict (version, covered range and all required fields are validated) because
//! an invalid summary must fail closed and fall back to L3 snapshot rebuild.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::session::derive::{ModelMessage, ToolCall};

/// Version of the [`ContextSummary`] schema produced by this build.
pub const SUMMARY_VERSION: u32 = 1;

/// A summary may use at most this percentage of the target context window.
pub const SUMMARY_BUDGET_PERCENT: u64 = 10;

/// Model identifier recorded for the injected fake summarizer.
pub const FAKE_SUMMARY_MODEL: &str = "fake-summarizer";

/// Prompt version recorded for the P12 summarizer seam.
pub const SUMMARY_PROMPT_VERSION: &str = "p12-v1";

/// Half-open sequence range covered by a summary.
///
/// `from_seq` and `to_seq` are inclusive session sequence numbers. The message
/// ids are the ids of the covered messages in projection order, so the summary
/// can be traced back to the canonical transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoveredRange {
    /// First covered session sequence number (inclusive).
    pub from_seq: u64,
    /// Last covered session sequence number (inclusive).
    pub to_seq: u64,
    /// Covered message ids in projection order.
    pub message_ids: Vec<String>,
}

impl CoveredRange {
    /// Builds a covered range.
    pub fn new(from_seq: u64, to_seq: u64, message_ids: Vec<String>) -> Self {
        Self {
            from_seq,
            to_seq,
            message_ids,
        }
    }

    /// Builds a covered range from messages, which must be in projection order.
    pub fn from_messages(messages: &[SummaryMessage]) -> Self {
        let from_seq = messages.first().map_or(0, |message| message.seq);
        let to_seq = messages.last().map_or(from_seq, |message| message.seq);
        Self {
            from_seq,
            to_seq,
            message_ids: messages
                .iter()
                .map(|message| message.message_id.clone())
                .collect(),
        }
    }

    /// Returns `true` when the range carries no messages.
    pub fn is_empty(&self) -> bool {
        self.message_ids.is_empty()
    }

    /// Returns `true` when `seq` falls inside the inclusive range.
    pub fn contains_seq(&self, seq: u64) -> bool {
        (self.from_seq..=self.to_seq).contains(&seq)
    }

    /// Schema-level validation of the covered range itself.
    pub fn validate(&self) -> Result<(), SummaryValidationError> {
        if self.from_seq > self.to_seq {
            return Err(SummaryValidationError::InvertedCoveredRange {
                from_seq: self.from_seq,
                to_seq: self.to_seq,
            });
        }
        if self.message_ids.is_empty() {
            return Err(SummaryValidationError::EmptyCoveredMessages);
        }
        let mut seen = HashSet::with_capacity(self.message_ids.len());
        for message_id in &self.message_ids {
            if message_id.trim().is_empty() {
                return Err(SummaryValidationError::EmptyCoveredMessageId);
            }
            if !seen.insert(message_id.as_str()) {
                return Err(SummaryValidationError::DuplicateCoveredMessage(
                    message_id.clone(),
                ));
            }
        }
        Ok(())
    }
}

/// One decision retained by a summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionSummary {
    /// What was decided.
    pub what: String,
    /// Why it was decided.
    pub why: String,
    /// Alternatives that were considered and not chosen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<String>,
}

/// Kind of artifact referenced by a summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// A workspace file.
    File,
    /// A URL.
    Url,
    /// A git commit.
    Commit,
    /// Captured command/tool output.
    Output,
}

/// Lifecycle status of an artifact referenced by a summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactStatus {
    /// Created during the covered range.
    Created,
    /// Modified during the covered range.
    Modified,
    /// Deleted during the covered range.
    Deleted,
}

/// One artifact reference retained by a summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactSummary {
    /// Artifact reference (`artifact://...`, a workspace path, URL or commit).
    pub r#ref: String,
    /// Artifact kind.
    pub kind: ArtifactKind,
    /// Artifact status.
    pub status: ArtifactStatus,
    /// Optional human-readable note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Outcome status of a tool invocation retained by a summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcomeStatus {
    /// The tool succeeded.
    Ok,
    /// The tool failed.
    Failed,
}

/// One tool outcome retained by a summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutcomeSummary {
    /// Tool name.
    pub tool: String,
    /// Optional command, path or query the tool acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Outcome status.
    pub status: ToolOutcomeStatus,
    /// Recallable evidence: artifact ref, log seq or message id.
    pub evidence_ref: String,
}

/// One failed approach retained by a summary.
///
/// Failures are compressed but never deleted: the summary keeps a compact
/// description so later turns (and partner projections) do not repeat a dead
/// end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorLearned {
    /// Error string or symptom.
    pub error: String,
    /// Optional root cause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// How to avoid the failure next time.
    pub avoid: String,
}

/// One identifier that must be preserved verbatim.
///
/// Paths, commands, API names, error codes and versions are copied as-is; a
/// summarizer is not allowed to paraphrase them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerbatimItem {
    /// What the text is (for example `command` or `error-code`).
    pub label: String,
    /// Exact text, never rewritten.
    pub text: String,
}

/// Structured summary of an older, folded part of the transcript.
///
/// This is the P12 contract from SPEC §10.2. An invalid summary must never be
/// used to continue a session: callers validate it and fall back to L3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSummary {
    /// Schema version; must equal [`SUMMARY_VERSION`].
    pub v: u32,
    /// Range of the canonical transcript covered by this summary.
    pub covered: CoveredRange,
    /// User goal(s) for the covered range.
    pub goal: String,
    /// Hard constraints (approval, sandbox, user instructions).
    pub constraints: Vec<String>,
    /// Decisions made in the covered range.
    pub decisions: Vec<DecisionSummary>,
    /// Artifacts created/modified/deleted in the covered range.
    pub artifacts: Vec<ArtifactSummary>,
    /// Tool outcomes, including failures.
    pub tool_outcomes: Vec<ToolOutcomeSummary>,
    /// Failures and the lesson learned.
    pub errors_learned: Vec<ErrorLearned>,
    /// Questions still open.
    pub open_questions: Vec<String>,
    /// Proposed next steps.
    pub next_steps: Vec<String>,
    /// Identifiers that must not be rewritten.
    pub verbatim: Vec<VerbatimItem>,
}

impl ContextSummary {
    /// Builds a minimal valid summary skeleton for a covered range.
    pub fn new(covered: CoveredRange, goal: impl Into<String>) -> Self {
        Self {
            v: SUMMARY_VERSION,
            covered,
            goal: goal.into(),
            constraints: Vec::new(),
            decisions: Vec::new(),
            artifacts: Vec::new(),
            tool_outcomes: Vec::new(),
            errors_learned: Vec::new(),
            open_questions: Vec::new(),
            next_steps: Vec::new(),
            verbatim: Vec::new(),
        }
    }

    /// Validates schema version, covered range and required non-empty fields.
    pub fn validate(&self) -> Result<(), SummaryValidationError> {
        if self.v != SUMMARY_VERSION {
            return Err(SummaryValidationError::UnsupportedVersion(self.v));
        }
        self.covered.validate()?;
        require_text("goal", &self.goal)?;
        require_texts("constraints", &self.constraints)?;

        for (index, decision) in self.decisions.iter().enumerate() {
            require_text(&format!("decisions[{index}].what"), &decision.what)?;
            require_text(&format!("decisions[{index}].why"), &decision.why)?;
            require_texts(
                &format!("decisions[{index}].alternatives"),
                &decision.alternatives,
            )?;
        }
        for (index, artifact) in self.artifacts.iter().enumerate() {
            require_text(&format!("artifacts[{index}].ref"), &artifact.r#ref)?;
            if let Some(note) = &artifact.note {
                require_text(&format!("artifacts[{index}].note"), note)?;
            }
        }
        for (index, outcome) in self.tool_outcomes.iter().enumerate() {
            require_text(&format!("tool_outcomes[{index}].tool"), &outcome.tool)?;
            require_text(
                &format!("tool_outcomes[{index}].evidence_ref"),
                &outcome.evidence_ref,
            )?;
            if let Some(target) = &outcome.target {
                require_text(&format!("tool_outcomes[{index}].target"), target)?;
            }
        }
        for (index, learned) in self.errors_learned.iter().enumerate() {
            require_text(&format!("errors_learned[{index}].error"), &learned.error)?;
            require_text(&format!("errors_learned[{index}].avoid"), &learned.avoid)?;
            if let Some(cause) = &learned.cause {
                require_text(&format!("errors_learned[{index}].cause"), cause)?;
            }
        }
        require_texts("open_questions", &self.open_questions)?;
        require_texts("next_steps", &self.next_steps)?;
        for (index, item) in self.verbatim.iter().enumerate() {
            require_text(&format!("verbatim[{index}].label"), &item.label)?;
            require_text(&format!("verbatim[{index}].text"), &item.text)?;
        }
        Ok(())
    }

    /// Validates the summary and checks that it covers exactly `requested`.
    ///
    /// A summary that covers a different range cannot be used to replace that
    /// range: replay and audit would silently lose or duplicate history.
    pub fn validate_for(&self, requested: &CoveredRange) -> Result<(), SummaryValidationError> {
        self.validate()?;
        requested.validate()?;
        if &self.covered != requested {
            return Err(SummaryValidationError::CoveredMismatch {
                expected_from: requested.from_seq,
                expected_to: requested.to_seq,
                actual_from: self.covered.from_seq,
                actual_to: self.covered.to_seq,
            });
        }
        Ok(())
    }

    /// Approximate token count of the serialized summary.
    ///
    /// P12 has no tokenizer dependency; the estimate is `ceil(json_bytes / 4)`,
    /// the same convention used by the projection helpers in this module.
    pub fn estimated_tokens(&self) -> u64 {
        match serde_json::to_string(self) {
            Ok(json) => estimate_text_tokens(&json),
            Err(_) => {
                // ContextSummary consists only of owned strings/numbers and is
                // always serializable; this fallback keeps the estimate total
                // rather than pretending the summary is free.
                estimate_text_tokens(&self.goal)
                    + self
                        .verbatim
                        .iter()
                        .map(|item| estimate_text_tokens(&item.text))
                        .sum::<u64>()
            }
        }
    }

    /// Returns `true` when the summary exceeds [`SUMMARY_BUDGET_PERCENT`] of
    /// `target_window_tokens`.
    pub fn is_over_budget(&self, target_window_tokens: u64) -> bool {
        self.estimated_tokens() > summary_token_limit(target_window_tokens)
    }

    /// Returns an error when the summary exceeds the target-window budget.
    pub fn check_budget(&self, target_window_tokens: u64) -> Result<(), SummaryError> {
        let limit = summary_token_limit(target_window_tokens);
        let tokens = self.estimated_tokens();
        if tokens > limit {
            return Err(SummaryError::OverBudget { tokens, limit });
        }
        Ok(())
    }

    /// Renders a compact, deterministic projection message body.
    ///
    /// The structured summary remains available in
    /// [`PreparedContext::summary`](super::PreparedContext); this text form is
    /// what the provider sees in place of the folded transcript. Identifiers in
    /// `verbatim` are copied byte-for-byte.
    pub fn render(&self) -> String {
        let mut sections = Vec::new();
        sections.push(format!(
            "[context-summary v={} covered={}..={} messages={}]",
            self.v,
            self.covered.from_seq,
            self.covered.to_seq,
            self.covered.message_ids.len()
        ));
        sections.push(format!("goal: {}", self.goal));
        push_list(&mut sections, "constraints", &self.constraints);
        if !self.decisions.is_empty() {
            let mut lines = Vec::with_capacity(self.decisions.len());
            for decision in &self.decisions {
                let mut line = format!("- {}: {}", decision.what, decision.why);
                if !decision.alternatives.is_empty() {
                    line.push_str(" (alternatives: ");
                    line.push_str(&decision.alternatives.join("; "));
                    line.push(')');
                }
                lines.push(line);
            }
            sections.push(format!("decisions:\n{}", lines.join("\n")));
        }
        if !self.artifacts.is_empty() {
            let lines = self
                .artifacts
                .iter()
                .map(|artifact| {
                    let mut line = format!(
                        "- {} ({:?}, {:?})",
                        artifact.r#ref, artifact.kind, artifact.status
                    );
                    if let Some(note) = &artifact.note {
                        line.push_str(": ");
                        line.push_str(note);
                    }
                    line
                })
                .collect::<Vec<_>>();
            sections.push(format!("artifacts:\n{}", lines.join("\n")));
        }
        if !self.tool_outcomes.is_empty() {
            let lines = self
                .tool_outcomes
                .iter()
                .map(|outcome| {
                    let target = outcome.target.as_deref().unwrap_or("-");
                    format!(
                        "- {} {} [{:?}] evidence={}",
                        outcome.tool, target, outcome.status, outcome.evidence_ref
                    )
                })
                .collect::<Vec<_>>();
            sections.push(format!("tool_outcomes:\n{}", lines.join("\n")));
        }
        if !self.errors_learned.is_empty() {
            let lines = self
                .errors_learned
                .iter()
                .map(|learned| {
                    let cause = learned.cause.as_deref().unwrap_or("unknown cause");
                    format!(
                        "- {} ({}) => avoid: {}",
                        learned.error, cause, learned.avoid
                    )
                })
                .collect::<Vec<_>>();
            sections.push(format!("errors_learned:\n{}", lines.join("\n")));
        }
        push_list(&mut sections, "open_questions", &self.open_questions);
        push_list(&mut sections, "next_steps", &self.next_steps);
        if !self.verbatim.is_empty() {
            let lines = self
                .verbatim
                .iter()
                .map(|item| format!("- {}: {}", item.label, item.text))
                .collect::<Vec<_>>();
            sections.push(format!("verbatim:\n{}", lines.join("\n")));
        }
        sections.join("\n")
    }
}

fn push_list(sections: &mut Vec<String>, label: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }
    let lines = values
        .iter()
        .map(|value| format!("- {value}"))
        .collect::<Vec<_>>();
    sections.push(format!("{label}:\n{}", lines.join("\n")));
}

/// Maximum number of tokens a summary may use for `target_window_tokens`.
pub const fn summary_token_limit(target_window_tokens: u64) -> u64 {
    target_window_tokens.saturating_mul(SUMMARY_BUDGET_PERCENT) / 100
}

/// Budget handed to a [`Summarizer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SummaryBudget {
    /// Token budget of the target context window (after `target_pct`).
    pub target_window_tokens: u64,
}

impl SummaryBudget {
    /// Builds a budget for a target window.
    pub const fn new(target_window_tokens: u64) -> Self {
        Self {
            target_window_tokens,
        }
    }

    /// Maximum tokens the summary itself may occupy (10% of the target window).
    pub const fn token_limit(&self) -> u64 {
        summary_token_limit(self.target_window_tokens)
    }

    /// Checks that `summary` fits the token limit.
    pub fn check(&self, summary: &ContextSummary) -> Result<(), SummaryError> {
        summary.check_budget(self.target_window_tokens)
    }
}

/// One message handed to a summarizer.
///
/// This is a projection-level view of the canonical transcript: it carries the
/// session `seq` and `message_id` needed to build [`CoveredRange`] and to audit
/// a summary, but no storage handles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummaryMessage {
    /// Session sequence number.
    pub seq: u64,
    /// Canonical message id.
    pub message_id: String,
    /// Provider role (`user`, `assistant`, `tool`, `system`).
    pub role: String,
    /// Text body.
    pub content: String,
    /// Tool calls requested by an assistant message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Call id answered by a tool message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl SummaryMessage {
    /// Builds a projection message without tool metadata.
    pub fn new(
        seq: u64,
        message_id: impl Into<String>,
        role: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            seq,
            message_id: message_id.into(),
            role: role.into(),
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    /// Wraps a provider-ready [`ModelMessage`] with session coordinates.
    pub fn from_model_message(
        seq: u64,
        message_id: impl Into<String>,
        message: &ModelMessage,
    ) -> Self {
        Self {
            seq,
            message_id: message_id.into(),
            role: message.role.clone(),
            content: message.content.clone(),
            tool_calls: message.tool_calls.clone(),
            tool_call_id: message.tool_call_id.clone(),
        }
    }

    /// Projects this message back into the provider message type.
    pub fn model_message(&self) -> ModelMessage {
        ModelMessage {
            role: self.role.clone(),
            content: self.content.clone(),
            tool_calls: self.tool_calls.clone(),
            tool_call_id: self.tool_call_id.clone(),
        }
    }

    /// Returns `true` when this message starts a new user turn.
    pub fn is_user_turn(&self) -> bool {
        self.role == "user"
    }
}

/// Estimates tokens for text (`ceil(chars / 4)`, the shared P12 convention).
pub fn estimate_text_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// Estimates the tokens of a projection message slice.
///
/// Role, content and tool-call arguments are counted; four tokens per message
/// are added for role/separator overhead so the estimate matches
/// [`super::estimate_messages_tokens`] for provider messages.
pub fn estimate_messages_tokens(messages: &[SummaryMessage]) -> u64 {
    messages
        .iter()
        .map(|message| {
            let tool_calls = message.tool_calls.iter().fold(0_u64, |total, call| {
                let args =
                    serde_json::to_string(&call.args).map_or(0, |args| estimate_text_tokens(&args));
                total
                    .saturating_add(estimate_text_tokens(&call.name))
                    .saturating_add(args)
                    .saturating_add(4)
            });
            estimate_text_tokens(&message.role)
                .saturating_add(estimate_text_tokens(&message.content))
                .saturating_add(tool_calls)
                .saturating_add(4)
        })
        .sum()
}

/// Provenance of one summary, recorded alongside the projection.
///
/// The canonical transcript is never modified, so the summary itself must carry
/// enough metadata for P13 cost accounting and for audit via `covered`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryProvenance {
    /// Summarizer model identifier.
    pub summary_model: String,
    /// Summarizer prompt version.
    pub summary_prompt_version: String,
    /// Estimated summary tokens.
    pub tokens: u64,
    /// Covered transcript range.
    pub covered: CoveredRange,
    /// Number of summarizer attempts used (1 or 2).
    pub attempts: u8,
}

/// A schema/semantics problem in a [`ContextSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SummaryValidationError {
    /// The summary was produced with an unsupported schema version.
    #[error("unsupported ContextSummary version {0}; expected {SUMMARY_VERSION}")]
    UnsupportedVersion(u32),
    /// `covered.from_seq` is greater than `covered.to_seq`.
    #[error("covered range is inverted: from_seq {from_seq} > to_seq {to_seq}")]
    InvertedCoveredRange {
        /// Reported first sequence number.
        from_seq: u64,
        /// Reported last sequence number.
        to_seq: u64,
    },
    /// The summary claims to cover no messages.
    #[error("covered.message_ids must not be empty")]
    EmptyCoveredMessages,
    /// A covered message id is empty.
    #[error("covered.message_ids contains an empty id")]
    EmptyCoveredMessageId,
    /// A covered message id appears twice.
    #[error("covered.message_ids contains duplicate id: {0}")]
    DuplicateCoveredMessage(String),
    /// A required field (or array element) is empty.
    #[error("required summary field `{0}` is empty")]
    EmptyField(String),
    /// The summary covers a different range than requested.
    #[error(
        "summary covers {actual_from}..={actual_to}, requested {expected_from}..={expected_to}"
    )]
    CoveredMismatch {
        /// Requested first sequence number.
        expected_from: u64,
        /// Requested last sequence number.
        expected_to: u64,
        /// Actual first sequence number.
        actual_from: u64,
        /// Actual last sequence number.
        actual_to: u64,
    },
}

/// Error returned by a [`Summarizer`] or by summary validation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SummaryError {
    /// The summary failed schema validation.
    #[error("summary validation failed: {0}")]
    Validation(#[from] SummaryValidationError),
    /// The summarizer backend failed.
    #[error("summarizer backend failed: {0}")]
    Backend(String),
    /// The summary is larger than the ten-percent target-window budget.
    #[error("summary uses {tokens} tokens, over the {limit}-token budget")]
    OverBudget {
        /// Estimated summary tokens.
        tokens: u64,
        /// Allowed summary tokens.
        limit: u64,
    },
    /// The summary could not be serialized for token accounting.
    #[error("summary serialization failed: {0}")]
    Serialization(String),
}

/// Injectable structured summarizer.
///
/// P12 uses a fake in tests; P13 will implement this trait with a real model
/// adapter. Implementations receive only the folded messages, the exact covered
/// range and the summary token budget.
pub trait Summarizer: Send + Sync {
    /// Summarizes `input` into a validated-by-caller [`ContextSummary`].
    fn summarize(
        &self,
        input: &[SummaryMessage],
        covered: CoveredRange,
        budget: SummaryBudget,
    ) -> Result<ContextSummary, SummaryError>;

    /// Model identifier recorded in [`SummaryProvenance`].
    fn model_id(&self) -> &str {
        FAKE_SUMMARY_MODEL
    }

    /// Prompt version recorded in [`SummaryProvenance`].
    fn prompt_version(&self) -> &str {
        SUMMARY_PROMPT_VERSION
    }
}

/// Recorded call made to a [`FakeSummarizer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryCall {
    /// Range requested by the caller.
    pub covered: CoveredRange,
    /// Number of input messages.
    pub message_count: usize,
    /// Summary token budget.
    pub budget: SummaryBudget,
}

/// Scripted [`Summarizer`] used by tests and by the P12 pipeline.
///
/// Responses are consumed in order. When the script is exhausted the fake fails
/// closed with [`SummaryError::Backend`] instead of inventing a summary.
pub struct FakeSummarizer {
    responses: Mutex<VecDeque<Result<ContextSummary, SummaryError>>>,
    calls: Mutex<Vec<SummaryCall>>,
    model: String,
    prompt_version: String,
}

impl FakeSummarizer {
    /// Builds a fake from scripted responses.
    pub fn new(responses: impl IntoIterator<Item = Result<ContextSummary, SummaryError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            calls: Mutex::new(Vec::new()),
            model: FAKE_SUMMARY_MODEL.to_owned(),
            prompt_version: SUMMARY_PROMPT_VERSION.to_owned(),
        }
    }

    /// Builds a fake that returns `summary` once.
    pub fn succeeding(summary: ContextSummary) -> Self {
        Self::new([Ok(summary)])
    }

    /// Builds a fake that fails once.
    pub fn failing(error: SummaryError) -> Self {
        Self::new([Err(error)])
    }

    /// Overrides the recorded model identifier.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Overrides the recorded prompt version.
    pub fn with_prompt_version(mut self, version: impl Into<String>) -> Self {
        self.prompt_version = version.into();
        self
    }

    /// Calls recorded so far, in order.
    pub fn calls(&self) -> Vec<SummaryCall> {
        lock_unpoisoned(&self.calls).clone()
    }
}

impl Summarizer for FakeSummarizer {
    fn summarize(
        &self,
        input: &[SummaryMessage],
        covered: CoveredRange,
        budget: SummaryBudget,
    ) -> Result<ContextSummary, SummaryError> {
        lock_unpoisoned(&self.calls).push(SummaryCall {
            covered: covered.clone(),
            message_count: input.len(),
            budget,
        });
        let mut responses = lock_unpoisoned(&self.responses);
        responses.pop_front().unwrap_or_else(|| {
            Err(SummaryError::Backend(
                "fake summarizer has no scripted response left".to_owned(),
            ))
        })
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    fn prompt_version(&self) -> &str {
        &self.prompt_version
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn require_text(field: &str, value: &str) -> Result<(), SummaryValidationError> {
    if value.trim().is_empty() {
        return Err(SummaryValidationError::EmptyField(field.to_owned()));
    }
    Ok(())
}

fn require_texts(field: &str, values: &[String]) -> Result<(), SummaryValidationError> {
    for (index, value) in values.iter().enumerate() {
        require_text(&format!("{field}[{index}]"), value)?;
    }
    Ok(())
}

impl From<SummaryValidationError> for super::ContextError {
    fn from(error: SummaryValidationError) -> Self {
        Self::InvalidSummary(error.to_string())
    }
}

impl From<SummaryError> for super::ContextError {
    fn from(error: SummaryError) -> Self {
        match &error {
            SummaryError::Validation(_) | SummaryError::OverBudget { .. } => {
                Self::InvalidSummary(error.to_string())
            }
            SummaryError::Backend(_) => Self::Summarizer(error.to_string()),
            SummaryError::Serialization(_) => Self::Other(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covered() -> CoveredRange {
        CoveredRange::new(3, 9, vec!["m3".to_owned(), "m9".to_owned()])
    }

    fn summary() -> ContextSummary {
        ContextSummary::new(covered(), "finish P12")
    }

    #[test]
    fn valid_summary_passes_schema_validation() {
        let mut value = summary();
        value.constraints.push("fail closed".to_owned());
        value.decisions.push(DecisionSummary {
            what: "use artifact refs".to_owned(),
            why: "recall must stay exact".to_owned(),
            alternatives: vec!["inline everything".to_owned()],
        });
        value.artifacts.push(ArtifactSummary {
            r#ref: "artifact://s/abc#L1-L2".to_owned(),
            kind: ArtifactKind::Output,
            status: ArtifactStatus::Created,
            note: None,
        });
        value.tool_outcomes.push(ToolOutcomeSummary {
            tool: "read_file".to_owned(),
            target: Some("src/lib.rs".to_owned()),
            status: ToolOutcomeStatus::Ok,
            evidence_ref: "seq:7".to_owned(),
        });
        value.errors_learned.push(ErrorLearned {
            error: "E0433".to_owned(),
            cause: Some("missing crate".to_owned()),
            avoid: "declare the dependency first".to_owned(),
        });
        value.open_questions.push("P13 ledger?".to_owned());
        value.next_steps.push("run clippy".to_owned());
        value.verbatim.push(VerbatimItem {
            label: "command".to_owned(),
            text: "cargo test -p witcode-core context".to_owned(),
        });

        value.validate().expect("summary should be valid");
        value
            .validate_for(&covered())
            .expect("covered range should match");
    }

    #[test]
    fn rejects_wrong_version() {
        let mut value = summary();
        value.v = 2;
        assert_eq!(
            value.validate(),
            Err(SummaryValidationError::UnsupportedVersion(2))
        );
    }

    #[test]
    fn rejects_inverted_or_empty_covered_range() {
        let mut value = summary();
        value.covered = CoveredRange::new(9, 3, vec!["m".to_owned()]);
        assert!(matches!(
            value.validate(),
            Err(SummaryValidationError::InvertedCoveredRange { .. })
        ));

        value.covered = CoveredRange::new(3, 9, Vec::new());
        assert_eq!(
            value.validate(),
            Err(SummaryValidationError::EmptyCoveredMessages)
        );
    }

    #[test]
    fn rejects_duplicate_covered_message_ids() {
        let mut value = summary();
        value.covered = CoveredRange::new(1, 2, vec!["m1".to_owned(), "m1".to_owned()]);
        assert!(matches!(
            value.validate(),
            Err(SummaryValidationError::DuplicateCoveredMessage(_))
        ));
    }

    #[test]
    fn rejects_empty_required_field_and_element() {
        let mut value = summary();
        value.goal = "   ".to_owned();
        assert_eq!(
            value.validate(),
            Err(SummaryValidationError::EmptyField("goal".to_owned()))
        );

        let mut value = summary();
        value.verbatim.push(VerbatimItem {
            label: "path".to_owned(),
            text: String::new(),
        });
        assert_eq!(
            value.validate(),
            Err(SummaryValidationError::EmptyField(
                "verbatim[0].text".to_owned()
            ))
        );
    }

    #[test]
    fn rejects_a_summary_covering_the_wrong_range() {
        let mut value = summary();
        value.covered = CoveredRange::new(1, 2, vec!["m1".to_owned()]);
        assert!(matches!(
            value.validate_for(&covered()),
            Err(SummaryValidationError::CoveredMismatch { .. })
        ));
    }

    #[test]
    fn budget_is_ten_percent_and_strictly_greater_overflows() {
        assert_eq!(summary_token_limit(100_000), 10_000);
        let mut value = summary();
        value.goal = "x".repeat(41_000);
        assert!(value.is_over_budget(100_000));
        assert!(matches!(
            value.check_budget(100_000),
            Err(SummaryError::OverBudget { .. })
        ));
    }

    #[test]
    fn fake_summarizer_records_calls_and_fails_closed_when_exhausted() {
        let value = summary();
        let summarizer = FakeSummarizer::new([Ok(value.clone())]);
        let input = [SummaryMessage::new(3, "m3", "user", "hi")];
        let budget = SummaryBudget::new(100_000);
        summarizer
            .summarize(&input, covered(), budget)
            .expect("scripted success");
        let calls = summarizer.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].message_count, 1);
        assert_eq!(calls[0].budget, budget);
        assert!(matches!(
            summarizer.summarize(&input, covered(), budget),
            Err(SummaryError::Backend(_))
        ));
    }

    #[test]
    fn message_token_estimate_is_monotonic() {
        let small = [SummaryMessage::new(1, "m1", "user", "hi")];
        let large = [SummaryMessage::new(1, "m1", "user", "hello world")];
        assert!(estimate_messages_tokens(&large) > estimate_messages_tokens(&small));
    }
}

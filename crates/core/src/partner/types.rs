//! Partner consult contract types (SPEC §13.1, decision 0016 §1).
//!
//! The wire shape is fixed: snake_case enums/fields, `Uuid` for consult ids,
//! RFC3339 timestamps and an explicit [`ConsultStatus`]. A consult is
//! one-shot and stateless; the contract forbids patches and tool execution and
//! only carries verdicts, guidance and snapshot-anchored evidence.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::budget::{AgentKind, Cost, Operation, Usage, UsageRecord, UsageSource};

/// Evidence pointer anchored to a frozen snapshot digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRef {
    /// Workspace-relative path or artifact reference.
    pub path: String,
    /// Optional 1-based first line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// Optional 1-based last line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// Optional excerpt copied from the snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// Digest of the frozen snapshot the evidence was read from.
    pub snapshot_digest: String,
}

/// Partner verdict closed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartnerVerdict {
    /// Proceed with the proposed action.
    Approve,
    /// Do not proceed.
    Reject,
    /// Proceed only when the listed conditions hold.
    Conditional,
    /// The partner cannot decide with the available information.
    InsufficientInfo,
}

impl PartnerVerdict {
    /// Stable snake_case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
            Self::Conditional => "conditional",
            Self::InsufficientInfo => "insufficient_info",
        }
    }

    /// Synthesis priority (`reject > conditional > insufficient_info > approve`).
    #[must_use]
    pub(crate) const fn priority(self) -> u8 {
        match self {
            Self::Approve => 1,
            Self::InsufficientInfo => 2,
            Self::Conditional => 3,
            Self::Reject => 4,
        }
    }
}

impl fmt::Display for PartnerVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Risk severity closed set; ordering is `low < medium < high`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskSeverity {
    /// Low impact.
    Low,
    /// Medium impact.
    Medium,
    /// High impact; also a blocking risk regardless of `blocking`.
    High,
}

impl RiskSeverity {
    /// Stable snake_case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

impl fmt::Display for RiskSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One risk reported by a partner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerRisk {
    /// Human-readable risk description.
    pub description: String,
    /// Severity.
    pub severity: RiskSeverity,
    /// Snapshot-anchored evidence for the risk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<EvidenceRef>,
}

/// Structured answer returned by one partner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartnerConsultResult {
    /// Verdict.
    pub verdict: PartnerVerdict,
    /// Guidance for the main agent; never a patch, always non-empty.
    pub guidance: String,
    /// Risks with evidence.
    pub risks: Vec<PartnerRisk>,
    /// Optional confidence in `0.0..=1.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Assumptions the partner made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// True when the partner considers the risk a blocker.
    #[serde(default)]
    pub blocking: bool,
    /// Information missing when the verdict is `insufficient_info`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested_info: Vec<String>,
}

impl PartnerConsultResult {
    /// Minimal result for tests/hosts.
    #[must_use]
    pub fn new(verdict: PartnerVerdict, guidance: impl Into<String>) -> Self {
        Self {
            verdict,
            guidance: guidance.into(),
            risks: Vec::new(),
            confidence: None,
            assumptions: Vec::new(),
            blocking: false,
            requested_info: Vec::new(),
        }
    }
}

/// Frozen snapshot reference carried by a consult request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRef {
    /// Snapshot id.
    pub id: String,
    /// Content digest that every evidence reference must match.
    pub digest: String,
}

/// Read scope of a consult.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsultScope {
    /// Paths the partner may read/consider.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Optional diff reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_ref: Option<String>,
    /// Engine Profile digest the consult was issued under.
    pub profile_digest: String,
}

/// Per-consult budget requested from the broker.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ConsultBudget {
    /// Maximum tokens the panel may spend.
    pub max_tokens: u64,
    /// Maximum USD the panel may spend.
    pub max_usd: f64,
}

impl Default for ConsultBudget {
    fn default() -> Self {
        Self {
            max_tokens: 32_000,
            max_usd: 1.0,
        }
    }
}

/// Consult request. `consult_id` is stable across retries; `decision_point_id`
/// folds concurrent consults onto one panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsultRequest {
    /// Consult id (UUID); reused when a caller retries the same consult.
    pub consult_id: Uuid,
    /// Decision point id used for broker de-duplication.
    pub decision_point_id: String,
    /// Requested partner id; the broker may fall back to other profiles.
    pub partner_id: String,
    /// The question shown to the partner.
    pub question: String,
    /// Frozen snapshot reference.
    pub snapshot: SnapshotRef,
    /// Read scope.
    pub scope: ConsultScope,
    /// Deadline in milliseconds; enforced by the caller/transport.
    pub deadline_ms: u64,
    /// Panel/consult budget.
    pub budget: ConsultBudget,
}

impl ConsultRequest {
    /// Builds a request with default deadline/budget and an empty scope.
    #[must_use]
    pub fn new(
        decision_point_id: impl Into<String>,
        partner_id: impl Into<String>,
        question: impl Into<String>,
        snapshot: SnapshotRef,
    ) -> Self {
        Self {
            consult_id: Uuid::now_v7(),
            decision_point_id: decision_point_id.into(),
            partner_id: partner_id.into(),
            question: question.into(),
            snapshot,
            scope: ConsultScope {
                paths: Vec::new(),
                diff_ref: None,
                profile_digest: String::new(),
            },
            deadline_ms: 60_000,
            budget: ConsultBudget::default(),
        }
    }

    /// Replaces the read scope.
    #[must_use]
    pub fn with_scope(mut self, scope: ConsultScope) -> Self {
        self.scope = scope;
        self
    }

    /// Replaces the deadline.
    #[must_use]
    pub fn with_deadline_ms(mut self, deadline_ms: u64) -> Self {
        self.deadline_ms = deadline_ms;
        self
    }

    /// Replaces the budget.
    #[must_use]
    pub fn with_budget(mut self, budget: ConsultBudget) -> Self {
        self.budget = budget;
        self
    }
}

/// Closed-set consult status. Every failure lands in an envelope; none may
/// abort the main loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsultStatus {
    /// A valid result was produced.
    Ok,
    /// Deadline elapsed.
    Timeout,
    /// Transport/partner could not be reached.
    Unavailable,
    /// The answer failed schema/semantic validation.
    InvalidOutput,
    /// The request or profile budget was exceeded before/while calling.
    BudgetExhausted,
    /// The host cancelled the consult.
    Cancelled,
}

impl ConsultStatus {
    /// Stable snake_case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Timeout => "timeout",
            Self::Unavailable => "unavailable",
            Self::InvalidOutput => "invalid_output",
            Self::BudgetExhausted => "budget_exhausted",
            Self::Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for ConsultStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How the envelope was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    /// First/primary consult for this decision point.
    Primary,
    /// Consult after a failed primary (timeout/unavailable/invalid output).
    Fallback,
}

impl TransportKind {
    /// Stable snake_case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Fallback => "fallback",
        }
    }
}

/// One auditable partner attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsultEnvelope {
    /// Request copied verbatim.
    pub request: ConsultRequest,
    /// Partner profile id that answered.
    pub partner_id: String,
    /// Profile id (mirrors `partner_id`; kept separate for future aliases).
    pub profile_id: String,
    /// Profile digest submitted with the request.
    pub profile_digest: String,
    /// Snapshot digest the result/evidence must match.
    pub snapshot_digest: String,
    /// Primary or fallback attempt.
    pub transport: TransportKind,
    /// Retry/fallback attempt counter (0 for the first primary consult).
    pub attempt: u32,
    /// Outcome.
    pub status: ConsultStatus,
    /// Result when `status == Ok`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<PartnerConsultResult>,
    /// Usage record for this attempt (zero usage is valid for synthetic
    /// budget/unavailable envelopes).
    pub usage: UsageRecord,
    /// Attempt start (UTC).
    pub started_at: DateTime<Utc>,
    /// Attempt end (UTC).
    pub ended_at: DateTime<Utc>,
    /// Validation diagnostics (unknown fields, invalid evidence, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_errors: Vec<String>,
}

impl ConsultEnvelope {
    /// Envelope with a zero synthetic usage record (budget/timeout/unavailable
    /// paths where no provider call happened).
    #[must_use]
    pub fn synthetic(
        request: ConsultRequest,
        profile: &super::PartnerProfile,
        status: ConsultStatus,
        validation_errors: Vec<String>,
    ) -> Self {
        let now = Utc::now();
        Self {
            request,
            partner_id: profile.id.clone(),
            profile_id: profile.id.clone(),
            profile_digest: String::new(),
            snapshot_digest: String::new(),
            transport: TransportKind::Primary,
            attempt: 0,
            status,
            result: None,
            usage: synthetic_usage(profile),
            started_at: now,
            ended_at: now,
            validation_errors,
        }
    }

    /// Successful envelope carrying a validated result and caller-provided
    /// usage.
    #[must_use]
    pub fn ok(
        request: ConsultRequest,
        profile: &super::PartnerProfile,
        result: PartnerConsultResult,
        usage: UsageRecord,
    ) -> Self {
        let now = Utc::now();
        Self {
            request,
            partner_id: profile.id.clone(),
            profile_id: profile.id.clone(),
            profile_digest: String::new(),
            snapshot_digest: String::new(),
            transport: TransportKind::Primary,
            attempt: 0,
            status: ConsultStatus::Ok,
            result: Some(result),
            usage,
            started_at: now,
            ended_at: now,
            validation_errors: Vec::new(),
        }
    }

    /// Sets the attempt counter.
    #[must_use]
    pub fn with_attempt(mut self, attempt: u32) -> Self {
        self.attempt = attempt;
        self
    }

    /// Sets the transport kind.
    #[must_use]
    pub fn with_transport(mut self, transport: TransportKind) -> Self {
        self.transport = transport;
        self
    }

    /// Replaces usage.
    #[must_use]
    pub fn with_usage(mut self, usage: UsageRecord) -> Self {
        self.usage = usage;
        self
    }

    /// Appends one validation diagnostic.
    #[must_use]
    pub fn with_validation_error(mut self, error: impl Into<String>) -> Self {
        self.validation_errors.push(error.into());
        self
    }
}

/// Zero-usage record for synthetic envelopes.
///
/// Real callers must replace this with the provider-reported/estimated
/// [`UsageRecord`] from their adapter.
#[must_use]
pub fn synthetic_usage(profile: &super::PartnerProfile) -> UsageRecord {
    UsageRecord {
        id: Uuid::now_v7().to_string(),
        session_id: String::new(),
        turn_id: String::new(),
        step_id: None,
        agent_id: format!("partner:{}", profile.id),
        agent_kind: AgentKind::Partner,
        parent_agent_id: None,
        profile_id: profile.id.clone(),
        profile_version: "p14".to_owned(),
        provider: "partner".to_owned(),
        model: profile.model.clone(),
        request_id: None,
        operation: Operation::PartnerConsult,
        usage: Usage::default(),
        usage_semantics: "partner.synthetic.v1".to_owned(),
        cost: Cost::zero("USD"),
        price_table_version: "p14".to_owned(),
        source: UsageSource::Estimated,
        latency_ms: None,
        ttft_ms: None,
        retry_count: 0,
        failover_from: None,
    }
}

/// Quorum kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuorumKind {
    /// At least `min` valid answers (default 1).
    Any,
    /// Strict majority of attempted partners.
    Majority,
    /// Every attempted partner.
    All,
}

impl QuorumKind {
    /// Stable snake_case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Majority => "majority",
            Self::All => "all",
        }
    }
}

/// Quorum configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Quorum {
    /// Quorum kind.
    pub kind: QuorumKind,
    /// Explicit minimum; raises the kind's baseline when larger.
    pub min: u32,
}

impl Default for Quorum {
    fn default() -> Self {
        Self::any()
    }
}

impl Quorum {
    /// `any` with `min = 1` (contract default).
    #[must_use]
    pub const fn any() -> Self {
        Self {
            kind: QuorumKind::Any,
            min: 1,
        }
    }

    /// Strict majority of the attempted partners.
    #[must_use]
    pub const fn majority() -> Self {
        Self {
            kind: QuorumKind::Majority,
            min: 0,
        }
    }

    /// Every attempted partner.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            kind: QuorumKind::All,
            min: 0,
        }
    }

    /// Required number of valid answers for `partners` attempted envelopes.
    #[must_use]
    pub fn required_for(self, partners: usize) -> usize {
        let baseline = match self.kind {
            QuorumKind::Any => 1,
            QuorumKind::Majority => partners / 2 + 1,
            QuorumKind::All => partners,
        };
        baseline.max(self.min as usize)
    }
}

/// Synthesis of a panel; present when at least one valid result exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsultSynthesis {
    /// Highest-priority verdict in the panel.
    pub verdict: PartnerVerdict,
    /// Guidance selected from the winning verdict(s).
    pub guidance: String,
    /// Guidance from valid results whose verdict differs from the synthesis.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dissent: Vec<String>,
    /// Blocking/high-severity risks across valid results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocking_risks: Vec<PartnerRisk>,
}

/// Aggregated panel for one decision point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsultPanel {
    /// Decision point id.
    pub decision_point_id: String,
    /// Quorum configuration used.
    pub quorum: Quorum,
    /// Whether the required number of valid answers was reached.
    pub quorum_met: bool,
    /// Every attempt, in call order (including failures/fallbacks).
    pub envelopes: Vec<ConsultEnvelope>,
    /// Aggregated synthesis, if any valid result exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthesis: Option<ConsultSynthesis>,
}

impl ConsultPanel {
    /// Valid results (`status == Ok` and `result.is_some()`).
    pub fn valid_results(&self) -> impl Iterator<Item = &PartnerConsultResult> {
        self.envelopes.iter().filter_map(|envelope| {
            if envelope.status == ConsultStatus::Ok {
                envelope.result.as_ref()
            } else {
                None
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn verdict_and_status_labels_are_stable() {
        assert_eq!(
            PartnerVerdict::InsufficientInfo.as_str(),
            "insufficient_info"
        );
        assert_eq!(RiskSeverity::High.as_str(), "high");
        assert_eq!(ConsultStatus::InvalidOutput.as_str(), "invalid_output");
        assert_eq!(TransportKind::Fallback.as_str(), "fallback");
        assert_eq!(QuorumKind::Majority.as_str(), "majority");
    }

    #[test]
    fn result_serializes_snake_case() {
        let result = PartnerConsultResult {
            verdict: PartnerVerdict::Conditional,
            guidance: "ship only after tests".to_owned(),
            risks: vec![PartnerRisk {
                description: "race".to_owned(),
                severity: RiskSeverity::High,
                evidence: vec![EvidenceRef {
                    path: "src/broker.rs".to_owned(),
                    start_line: Some(10),
                    end_line: Some(20),
                    excerpt: None,
                    snapshot_digest: "sha256:abc".to_owned(),
                }],
            }],
            confidence: Some(0.75),
            assumptions: vec!["single process".to_owned()],
            blocking: true,
            requested_info: vec!["test run".to_owned()],
        };
        let value = serde_json::to_value(&result).expect("serialize");
        assert_eq!(value["verdict"], json!("conditional"));
        assert_eq!(value["risks"][0]["severity"], json!("high"));
        assert_eq!(value["blocking"], json!(true));
        assert_eq!(value["requested_info"][0], json!("test run"));
    }

    #[test]
    fn quorum_thresholds_follow_kind_and_min() {
        assert_eq!(Quorum::any().required_for(3), 1);
        assert_eq!(Quorum::majority().required_for(3), 2);
        assert_eq!(Quorum::majority().required_for(4), 3);
        assert_eq!(Quorum::all().required_for(3), 3);
        let raised = Quorum {
            kind: QuorumKind::Any,
            min: 2,
        };
        assert_eq!(raised.required_for(3), 2);
    }
}

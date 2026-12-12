//! Approval closed-set data contracts (P9-A).
//!
//! Contract: `data/decisions/0009-p9-approval-contract.md` §1/§2/§6/§7.
//!
//! The policy *data shape* (mode / granular / exec_rules / capability_rules /
//! guardian_review) is owned by P8 (`crate::profile::schema`); 0008 §"后果"
//! requires P9 to consume that contract. This module re-exports those types so
//! callers can use `approval::types::ApprovalPolicy` without duplicating the
//! schema.
//!
//! Every decision-shaped enum here is a closed set. Unknown `mode`/`effect`/
//! `decision` values fail at deserialization; unknown answer values must be
//! mapped to `ApprovalOutcome::Unavailable` by the P9-B service, never to an
//! approval.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use crate::profile::schema::{
    ApprovalMode, ApprovalPolicy, Capability, CapabilityRule, ExecDecision, ExecRule,
    GranularPermissions, GuardianReview, PermissionMode, RuleEffect,
};

/// Closed set of outcomes a resolved approval request can have.
///
/// Only [`ApprovalOutcome::AllowedOnce`] permits the pending action. Every
/// other value fails closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalOutcome {
    /// The action may run exactly once.
    #[serde(alias = "allowed_once")]
    AllowedOnce,
    /// The user explicitly rejected the request.
    Rejected,
    /// The request was withdrawn, timed out, or the session was torn down.
    Cancelled,
    /// No answerer could produce a valid decision.
    Unavailable,
}

/// Closed set of answers an answerer may return.
///
/// The service maps these to [`ApprovalOutcome`]; unknown or malformed answers
/// map to `Unavailable` and must never be treated as approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Approve this one request.
    Approved,
    /// Approve this request and equivalent requests for the current session.
    ApprovedForSession,
    /// Approve and persist an exec policy rule (core owns the write path).
    ApprovedExecpolicyAmendment {
        /// Rule proposed by the answerer; the core validates and stores it.
        rule: ExecRule,
    },
    /// Explicit rejection with a reason that is fed back to the model.
    Denied {
        /// Rejection reason; UI copy must include "已拒绝，不要重试".
        rejection: String,
    },
    /// Abort the pending operation / turn.
    Abort,
}

impl ApprovalDecision {
    /// True for the three decision variants that grant one action.
    pub fn grants_once(&self) -> bool {
        matches!(
            self,
            Self::Approved | Self::ApprovedForSession | Self::ApprovedExecpolicyAmendment { .. }
        )
    }
}

/// What an approval request is about (SPEC §6.1, 0009 §1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalSubject {
    /// A structured tool call; only the summary is shown/audited.
    ToolCall {
        /// Provider call id used to bind streamed args to this request.
        call_id: String,
        /// Tool name as declared by the Profile.
        tool_name: String,
        /// Human-readable argument summary; never secrets or full bodies.
        args_summary: String,
    },
    /// A shell command.
    Command {
        /// argv form; already split by the caller.
        argv: Vec<String>,
        /// Working directory.
        cwd: String,
        /// Provider call id when the command came from a tool call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
}

impl ApprovalSubject {
    /// Call id when the subject originated from a provider tool call.
    pub fn call_id(&self) -> Option<&str> {
        match self {
            Self::ToolCall { call_id, .. } => Some(call_id),
            Self::Command { call_id, .. } => call_id.as_deref(),
        }
    }

    /// Capability implied by the subject shape.
    ///
    /// Commands are shell capability by construction. Tool calls cannot be
    /// classified from the name alone, so callers should set
    /// [`ApprovalRequest::capability`]; guessing here would let an unknown
    /// tool dodge capability rules.
    pub fn capability_hint(&self) -> Option<Capability> {
        match self {
            Self::Command { .. } => Some(Capability::Shell),
            Self::ToolCall { .. } => None,
        }
    }

    /// Text capability and exec rules match against.
    ///
    /// Commands use their argv joined by single spaces (P9 does not parse
    /// shell compound syntax; P10 owns that). Tool calls use the caller's
    /// `args_summary`, falling back to the tool name when the summary is empty.
    pub fn rule_target(&self) -> String {
        match self {
            Self::Command { argv, .. } => argv.join(" "),
            Self::ToolCall {
                tool_name,
                args_summary,
                ..
            } => {
                if args_summary.trim().is_empty() {
                    tool_name.clone()
                } else {
                    args_summary.clone()
                }
            }
        }
    }

    /// Stable SHA-256 over the canonical JSON form of this subject.
    ///
    /// Audit events store this hash instead of the raw subject so commands,
    /// paths and argument bodies do not leak into logs.
    pub fn subject_hash(&self) -> String {
        match serde_json::to_value(self) {
            Ok(value) => args_hash(&value),
            Err(_) => sha256_hex(b"unserializable-approval-subject"),
        }
    }
}

/// One pending approval request (0009 §1).
///
/// `capability` and `read_only` are additive, optional fields used by the P9
/// evaluator for capability rules and plan-mode blocking. They default to
/// `None`; when absent the subject's shape is used (`Command` → `Shell`,
/// read-only defaults to `false`, i.e. fail-closed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// Agent that initiated the request.
    pub agent_id: String,
    /// Request/response correlation id.
    pub correlation_id: String,
    /// Subject being approved.
    pub subject: ApprovalSubject,
    /// Audit/human-readable reason for asking.
    pub reason: String,
    /// SHA-256 binding of the complete arguments; approval is invalid once
    /// the arguments change.
    pub args_hash: String,
    /// Structured "must always ask" marker. No hook, rule, or mode may clear
    /// it; the evaluator skips allow rules and bypass when it is set.
    pub always_ask: bool,
    /// Capability used by capability rules; explicit beats the subject hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<Capability>,
    /// Whether the subject is read-only. Plan mode blocks anything not
    /// explicitly marked read-only; `None` means "not known to be read-only".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

impl ApprovalRequest {
    /// Builds a request and binds `args_hash` to the canonical subject JSON.
    ///
    /// The service should override the hash with the real argument hash once
    /// complete arguments are available.
    pub fn new(
        agent_id: impl Into<String>,
        correlation_id: impl Into<String>,
        subject: ApprovalSubject,
        reason: impl Into<String>,
    ) -> Self {
        let args_hash = subject.subject_hash();
        Self {
            agent_id: agent_id.into(),
            correlation_id: correlation_id.into(),
            subject,
            reason: reason.into(),
            args_hash,
            always_ask: false,
            capability: None,
            read_only: None,
        }
    }

    /// Replaces the argument hash.
    pub fn with_args_hash(mut self, args_hash: impl Into<String>) -> Self {
        self.args_hash = args_hash.into();
        self
    }

    /// Marks the request as impossible to auto-approve.
    pub fn with_always_ask(mut self) -> Self {
        self.always_ask = true;
        self
    }

    /// Sets the capability used by capability rules.
    pub fn with_capability(mut self, capability: Capability) -> Self {
        self.capability = Some(capability);
        self
    }

    /// Sets the read-only classification used by plan mode.
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = Some(read_only);
        self
    }

    /// Explicit capability, falling back to the subject shape.
    pub fn capability(&self) -> Option<Capability> {
        self.capability.or_else(|| self.subject.capability_hint())
    }

    /// Read-only classification; unknown is treated as writable (fail-closed).
    pub fn is_read_only(&self) -> bool {
        self.read_only.unwrap_or(false)
    }

    /// Text capability/exec rules match against.
    pub fn rule_target(&self) -> String {
        self.subject.rule_target()
    }

    /// Hash of the subject used in audit events.
    pub fn subject_hash(&self) -> String {
        self.subject.subject_hash()
    }

    /// True when `args_hash(value)` still equals the approved binding.
    pub fn args_match(&self, value: &Value) -> bool {
        args_hash(value) == self.args_hash
    }
}

/// Reference to the policy rule that produced a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleSource {
    /// `ApprovalPolicy::exec_rules`.
    Exec,
    /// `ApprovalPolicy::capability_rules`.
    Capability,
}

/// Audit-safe reference to a matched rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleRef {
    /// Which policy vector the rule came from.
    pub source: RuleSource,
    /// Original index inside that vector.
    pub index: usize,
    /// Normalized tier (1 = session … 5 = admin).
    pub tier: u8,
    /// Normalized priority inside the tier.
    pub priority: i32,
    /// Exec pattern or capability `match` glob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Capability for capability rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<Capability>,
}

impl RuleRef {
    /// Builds a reference to an exec rule.
    pub fn exec(index: usize, pattern: impl Into<String>, tier: u8, priority: i32) -> Self {
        Self {
            source: RuleSource::Exec,
            index,
            tier,
            priority,
            pattern: Some(pattern.into()),
            capability: None,
        }
    }

    /// Builds a reference to a capability rule.
    pub fn capability(
        index: usize,
        capability: Capability,
        pattern: Option<String>,
        tier: u8,
        priority: i32,
    ) -> Self {
        Self {
            source: RuleSource::Capability,
            index,
            tier,
            priority,
            pattern,
            capability: Some(capability),
        }
    }

    /// Stable human-readable description for audit reasons.
    pub fn describe(&self) -> String {
        match self.source {
            RuleSource::Exec => format!(
                "exec_rules[{}] pattern={:?} tier={} priority={}",
                self.index,
                self.pattern.as_deref().unwrap_or(""),
                self.tier,
                self.priority
            ),
            RuleSource::Capability => format!(
                "capability_rules[{}] capability={:?} match={:?} tier={} priority={}",
                self.index,
                self.capability,
                self.pattern.as_deref(),
                self.tier,
                self.priority
            ),
        }
    }
}

/// Audit event kind: one `approval/asked` per request, one `approval/decided`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalAuditKind {
    /// Appended when the request enters the approval channel.
    Asked,
    /// Appended once an outcome exists.
    Decided,
}

/// Log-safe approval audit event (0009 §6).
///
/// Deliberately excludes reason text, raw argv/paths, rejection text and
/// argument bodies. Only ids/hashes and the matched rule ref are recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAuditEvent {
    /// Asked or decided.
    pub event: ApprovalAuditKind,
    /// Request/response correlation id.
    pub correlation_id: String,
    /// Agent that requested approval.
    pub agent_id: String,
    /// SHA-256 of the canonical subject.
    pub subject_hash: String,
    /// SHA-256 binding of the complete arguments.
    pub args_hash: String,
    /// Outcome; present only on [`ApprovalAuditKind::Decided`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ApprovalOutcome>,
    /// Matched rule, when one was responsible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<RuleRef>,
}

impl ApprovalAuditEvent {
    /// Builds the `approval/asked` event.
    pub fn asked(request: &ApprovalRequest) -> Self {
        Self {
            event: ApprovalAuditKind::Asked,
            correlation_id: request.correlation_id.clone(),
            agent_id: request.agent_id.clone(),
            subject_hash: request.subject_hash(),
            args_hash: request.args_hash.clone(),
            outcome: None,
            matched_rule: None,
        }
    }

    /// Builds the `approval/decided` event.
    pub fn decided(
        request: &ApprovalRequest,
        outcome: ApprovalOutcome,
        matched_rule: Option<RuleRef>,
    ) -> Self {
        Self {
            event: ApprovalAuditKind::Decided,
            correlation_id: request.correlation_id.clone(),
            agent_id: request.agent_id.clone(),
            subject_hash: request.subject_hash(),
            args_hash: request.args_hash.clone(),
            outcome: Some(outcome),
            matched_rule,
        }
    }
}

/// The audit pair stored on [`ApprovalResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAudit {
    /// `approval/asked`.
    pub asked: ApprovalAuditEvent,
    /// `approval/decided`.
    pub decided: ApprovalAuditEvent,
}

/// Fully resolved approval result (P9-B service output).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalResult {
    /// Closed-set outcome; only `AllowedOnce` grants execution.
    pub outcome: ApprovalOutcome,
    /// Answerer decision when one was obtained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<ApprovalDecision>,
    /// Rule responsible for the outcome, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<RuleRef>,
    /// Audit pair that must be persisted.
    pub audit: ApprovalAudit,
}

/// Per-evaluation context (0009 §7).
///
/// The host supplies this on every call; nothing here is cached between
/// evaluations (live-guard).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalContext {
    /// No interactive/human answerer channel is available.
    pub headless: bool,
    /// Plan phase is active; non-read-only calls are blocked.
    pub plan_mode: bool,
    /// An interactive surface exists (informational; headless wins).
    pub interactive: bool,
    /// Permission mode from the Profile; bypass/yolo auto-allow only when
    /// the host explicitly selected them for this call.
    #[serde(default = "default_permission_mode")]
    pub permission_mode: PermissionMode,
}

impl Default for ApprovalContext {
    fn default() -> Self {
        Self {
            headless: false,
            plan_mode: false,
            interactive: true,
            permission_mode: PermissionMode::Default,
        }
    }
}

impl ApprovalContext {
    /// Context for a normal interactive desktop session.
    pub fn interactive() -> Self {
        Self::default()
    }

    /// Context without any answering surface; every would-be ask is rejected.
    pub fn headless() -> Self {
        Self {
            headless: true,
            interactive: false,
            ..Self::default()
        }
    }

    /// Context inside plan mode.
    pub fn plan() -> Self {
        Self {
            plan_mode: true,
            ..Self::default()
        }
    }

    /// Sets the permission mode.
    pub fn with_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }
}

fn default_permission_mode() -> PermissionMode {
    PermissionMode::Default
}

/// Hook verdict. Only `Deny`/`Ask` may tighten; `Allow` is ignored and can
/// never grant or clear anything (0009 §3 step 1).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookVerdict {
    /// No opinion.
    None,
    /// Ignored: hooks can only tighten, never loosen.
    Allow,
    /// Force the request into the approval channel.
    Ask {
        /// Why the hook wants to ask; logged with the decision.
        reason: String,
    },
    /// Reject deterministically.
    Deny {
        /// Why the hook denied; fed back as the rejection reason.
        reason: String,
    },
}

impl HookVerdict {
    /// Builds an `Ask` verdict.
    pub fn ask(reason: impl Into<String>) -> Self {
        Self::Ask {
            reason: reason.into(),
        }
    }

    /// Builds a `Deny` verdict.
    pub fn deny(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }

    /// True when the verdict tightens the outcome (`Ask` or `Deny`).
    pub fn is_tightening(&self) -> bool {
        matches!(self, Self::Ask { .. } | Self::Deny { .. })
    }

    /// Human-readable reason for `Ask`/`Deny`.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Ask { reason } | Self::Deny { reason } => Some(reason),
            Self::None | Self::Allow => None,
        }
    }
}

/// Synchronous approval hook. Hooks are host/plugin code and may be untrusted.
///
/// The evaluator runs each hook on a worker thread with [`Self::timeout`];
/// panics, timeouts and spawn failures all map to [`HookVerdict::Deny`].
pub trait ApprovalHook: Send + Sync {
    /// Stable hook id for logs and denial reasons.
    fn id(&self) -> &str {
        "approval-hook"
    }

    /// Maximum time the hook may take before it is treated as `Deny`.
    fn timeout(&self) -> Duration {
        Duration::from_millis(500)
    }

    /// Inspects the request; must be side-effect free for `Allow`/`None`.
    fn before(&self, request: &ApprovalRequest, ctx: &ApprovalContext) -> HookVerdict;
}

/// Shared hook handle consumed by the P9 evaluator.
pub type HookRef = Arc<dyn ApprovalHook>;

/// One answerer result (0009 §4).
///
/// Unknown or malformed values must be treated as [`Self::Unavailable`] by the
/// service, never as approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "decision", rename_all = "snake_case")]
pub enum AnswererResponse {
    /// A valid decision from this answerer; the first one wins the waterfall.
    Decision(ApprovalDecision),
    /// This answerer cannot answer; try the next one.
    Unavailable,
    /// The request was withdrawn (window closed, session torn down); stop the
    /// waterfall and resolve as `Cancelled`.
    Cancelled,
}

/// A channel that can answer a pending approval request (0009 §4).
///
/// Answerers are tried in registration order. An answerer either returns a
/// [`ApprovalDecision`], declines with [`AnswererResponse::Unavailable`], or
/// cancels the request. Answerers may be plugin/proxy code; the service treats
/// every `Decision` as untrusted input and maps unknown values to
/// `Unavailable`.
pub trait ApprovalAnswerer: Send + Sync {
    /// Stable answerer id for audit and diagnostics.
    fn id(&self) -> &str;

    /// Answers `request` within `deadline_ms` milliseconds.
    ///
    /// Implementations must not block forever; the waterfall treats timeouts
    /// as `Unavailable` and continues with the next answerer.
    fn answer(&self, request: &ApprovalRequest, deadline_ms: u64) -> AnswererResponse;
}

/// Errors produced by approval policy/grant/audit/service layers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApprovalError {
    /// Policy is malformed; evaluation fails closed.
    #[error("invalid approval policy: {reason}")]
    InvalidPolicy {
        /// What failed validation.
        reason: String,
    },
    /// Request is malformed (empty id, mismatched hash, …).
    #[error("invalid approval request: {reason}")]
    InvalidRequest {
        /// What failed validation.
        reason: String,
    },
    /// Answerer returned a value outside the closed set.
    #[error("invalid approval answer: {reason}")]
    InvalidAnswer {
        /// What was invalid.
        reason: String,
    },
    /// Audit sink rejected the event; the request must be rejected.
    #[error("approval audit failure: {reason}")]
    Audit {
        /// Underlying failure.
        reason: String,
    },
    /// Grant bookkeeping failed.
    #[error("approval grant failure: {reason}")]
    Grant {
        /// Underlying failure.
        reason: String,
    },
    /// Any other service-level failure.
    #[error("approval service failure: {reason}")]
    Service {
        /// Underlying failure.
        reason: String,
    },
}

impl ApprovalError {
    /// Convenience constructor for [`Self::InvalidPolicy`].
    pub fn invalid_policy(reason: impl Into<String>) -> Self {
        Self::InvalidPolicy {
            reason: reason.into(),
        }
    }
}

/// Lowercase hex SHA-256 over the canonical JSON serialization of `value`.
///
/// This is the P9 `args_hash` binding: any argument change produces a
/// different hash and invalidates a previous approval. Object keys are sorted
/// explicitly, so the hash does not depend on serde_json's map implementation
/// or on the insertion order of the original document.
pub fn args_hash(value: &Value) -> String {
    sha256_hex(canonical_json(value).as_bytes())
}

/// Canonical JSON text: no insignificant whitespace and object keys sorted
/// lexicographically at every nesting level.
///
/// Used for approval hashes and audit references; not intended as a general
/// JSON serializer (it never fails and does not preserve key order).
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_canonical_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical_string(key, out);
                out.push(':');
                if let Some(inner) = map.get(key.as_str()) {
                    write_canonical(inner, out);
                }
            }
            out.push('}');
        }
    }
}

fn write_canonical_string(text: &str, out: &mut String) {
    match serde_json::to_string(text) {
        Ok(escaped) => out.push_str(&escaped),
        // Serialising a `&str` cannot fail; keep the output valid JSON anyway.
        Err(_) => out.push_str("\"\""),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn args_hash_is_stable_hex_and_sensitive_to_changes() {
        let first = args_hash(&json!({"path": "src/main.rs", "n": 1}));
        let second = args_hash(&json!({"n": 1, "path": "src/main.rs"}));
        let changed = args_hash(&json!({"path": "src/main.rs", "n": 2}));

        assert_eq!(first, second, "canonical map order must not matter");
        assert_ne!(first, changed);
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn canonical_json_sorts_nested_keys_and_escapes_strings() {
        let first = json!({
            "z": [true, null, {"b": 2, "a": 1}],
            "a": {"y": "x", "b": false}
        });
        let second = json!({
            "a": {"b": false, "y": "x"},
            "z": [true, null, {"a": 1, "b": 2}]
        });

        assert_eq!(canonical_json(&first), canonical_json(&second));
        assert_eq!(canonical_json(&json!({"b": 1, "a": 2})), r#"{"a":2,"b":1}"#);
        assert_eq!(canonical_json(&json!({"k": "a\"b"})), r#"{"k":"a\"b"}"#);
    }

    #[test]
    fn hook_verdict_only_tightens_for_ask_and_deny() {
        assert!(!HookVerdict::None.is_tightening());
        assert!(!HookVerdict::Allow.is_tightening());
        assert!(HookVerdict::ask("needs review").is_tightening());
        assert!(HookVerdict::deny("blocked").is_tightening());
        assert_eq!(HookVerdict::ask("why").reason(), Some("why"));
        assert_eq!(HookVerdict::None.reason(), None);
    }

    #[test]
    fn answerer_response_round_trips() {
        let responses = [
            AnswererResponse::Decision(ApprovalDecision::ApprovedForSession),
            AnswererResponse::Unavailable,
            AnswererResponse::Cancelled,
        ];
        for response in responses {
            let value = serde_json::to_value(&response).unwrap();
            let back: AnswererResponse = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(back, response, "round trip failed for {value}");
        }

        let approved =
            serde_json::to_value(AnswererResponse::Decision(ApprovalDecision::Approved)).unwrap();
        assert_eq!(approved["status"], "decision");
        assert_eq!(approved["decision"]["kind"], "approved");
    }

    #[test]
    fn closed_sets_deserialize_and_reject_unknown_values() {
        let outcome: ApprovalOutcome = serde_json::from_str("\"allowed-once\"").unwrap();
        assert_eq!(outcome, ApprovalOutcome::AllowedOnce);
        assert!(serde_json::from_str::<ApprovalOutcome>("\"maybe\"").is_err());

        let decision: ApprovalDecision =
            serde_json::from_value(json!({"kind": "denied", "rejection": "no"})).unwrap();
        assert_eq!(
            decision,
            ApprovalDecision::Denied {
                rejection: "no".to_owned()
            }
        );
        assert!(serde_json::from_value::<ApprovalDecision>(json!({"kind": "always"})).is_err());
    }

    #[test]
    fn command_subject_is_shell_and_target_is_joined_argv() {
        let subject = ApprovalSubject::Command {
            argv: vec!["git".to_owned(), "status".to_owned()],
            cwd: "C:/ws".to_owned(),
            call_id: None,
        };
        assert_eq!(subject.capability_hint(), Some(Capability::Shell));
        assert_eq!(subject.rule_target(), "git status");
        assert_eq!(subject.call_id(), None);
        assert_eq!(subject.subject_hash().len(), 64);
    }

    #[test]
    fn request_capability_and_read_only_fall_back_to_safe_defaults() {
        let request = ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::ToolCall {
                call_id: "call-1".to_owned(),
                tool_name: "unknown_tool".to_owned(),
                args_summary: String::new(),
            },
            "test",
        );
        assert_eq!(request.capability(), None);
        assert!(!request.is_read_only(), "unknown must be writable");
        assert_eq!(request.rule_target(), "unknown_tool");
    }

    #[test]
    fn audit_event_excludes_raw_subject_text() {
        let request = ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::Command {
                argv: vec!["echo".to_owned(), "secret".to_owned()],
                cwd: "C:/secret/path".to_owned(),
                call_id: None,
            },
            "reason text",
        );
        let json = serde_json::to_value(ApprovalAuditEvent::asked(&request)).unwrap();
        let text = json.to_string();
        assert!(!text.contains("secret"));
        assert!(!text.contains("echo"));
        assert_eq!(json["correlation_id"], "corr");
        assert_eq!(json["args_hash"], request.args_hash);
    }
}

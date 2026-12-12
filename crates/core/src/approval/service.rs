//! Approval service: live policy guard, answerer waterfall, pending/cancel/
//! settle bookkeeping, session grants and fail-closed audit.
//!
//! Contract: `data/decisions/0009-p9-approval-contract.md` §3–§6.
//!
//! The evaluator ([`super::evaluate`]) owns policy/rule/hook semantics and
//! answers the pre-answer question. This service owns the state machine around
//! it: it never caches a policy decision, registers pending requests before
//! asking, lets exactly one answerer win, turns every unknown answer into
//! `Unavailable`, records the audit pair, and guarantees that cancellation
//! wins over any late answer.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use super::audit::{
    write_checked, write_invalid_checked, write_rule_added_checked, AuditSink, InvalidAnswerRecord,
    RuleAddedRecord,
};
use super::evaluate::{evaluate_pre_answer, PreAnswer};
use super::grants::{is_protected_path, GrantScope, GrantStore, SessionGrant};
use super::policy::glob_matches;
pub use super::types::{AnswererResponse, ApprovalAnswerer};
use super::types::{
    ApprovalAudit, ApprovalAuditEvent, ApprovalContext, ApprovalDecision, ApprovalMode,
    ApprovalOutcome, ApprovalPolicy, ApprovalRequest, ApprovalResult, ExecDecision, ExecRule,
    HookRef, RuleRef,
};

/// Reply text prefix required for every explicit rejection (SPEC §6.1).
pub const REJECTION_PREFIX: &str = "已拒绝，不要重试";
/// Additional sentence required when an edit/delete tool is denied.
pub const EDIT_NOT_MODIFIED: &str = "文件未修改";
/// Default per-answerer budget when the host does not configure one.
pub const DEFAULT_ANSWER_DEADLINE_MS: u64 = 60_000;

/// A request registered in the pending map while answerers are consulted.
#[derive(Debug, Clone)]
pub struct PendingApproval {
    request: ApprovalRequest,
    context: ApprovalContext,
}

impl PendingApproval {
    /// The pending request.
    pub fn request(&self) -> &ApprovalRequest {
        &self.request
    }

    /// Evaluation context captured when the request entered the channel.
    pub fn context(&self) -> &ApprovalContext {
        &self.context
    }

    /// Correlation id used by [`ApprovalService::cancel`].
    pub fn correlation_id(&self) -> &str {
        &self.request.correlation_id
    }
}

/// Result of mapping one answerer decision, before audit finalisation.
struct AppliedDecision {
    outcome: ApprovalOutcome,
    decision: ApprovalDecision,
    matched_rule: Option<RuleRef>,
}

/// Outcome of one hard-timeout answerer call.
enum AnswerOutcome {
    /// The answerer produced a response in time.
    Response(AnswererResponse),
    /// The answerer panicked or its worker died.
    Panicked,
    /// The per-answerer deadline elapsed; the worker is detached and ignored.
    TimedOut,
    /// The worker thread could not be started.
    NotStarted,
}

/// Host approval state machine.
pub struct ApprovalService {
    policy: RwLock<ApprovalPolicy>,
    answerers: Vec<Arc<dyn ApprovalAnswerer>>,
    grants: Mutex<GrantStore>,
    pending: Mutex<HashMap<String, PendingApproval>>,
    /// Cancellation results produced while an `evaluate` call is still inside
    /// an answerer. `evaluate` consumes this entry instead of writing a second
    /// `approval/decided` event when it finally returns.
    settled: Mutex<HashMap<String, ApprovalResult>>,
    audit: Arc<dyn AuditSink>,
    answer_deadline_ms: u64,
}

impl ApprovalService {
    /// Creates a service with the given starting policy and audit sink.
    pub fn new(policy: ApprovalPolicy, audit: Arc<dyn AuditSink>) -> Self {
        Self {
            policy: RwLock::new(policy),
            answerers: Vec::new(),
            grants: Mutex::new(GrantStore::new()),
            pending: Mutex::new(HashMap::new()),
            settled: Mutex::new(HashMap::new()),
            audit,
            answer_deadline_ms: DEFAULT_ANSWER_DEADLINE_MS,
        }
    }

    /// Creates a service with answerers registered in waterfall order.
    pub fn with_answerers(
        policy: ApprovalPolicy,
        answerers: Vec<Arc<dyn ApprovalAnswerer>>,
        audit: Arc<dyn AuditSink>,
    ) -> Self {
        let mut service = Self::new(policy, audit);
        service.answerers = answerers;
        service
    }

    /// Appends an answerer to the end of the waterfall.
    pub fn add_answerer(&mut self, answerer: Arc<dyn ApprovalAnswerer>) {
        self.answerers.push(answerer);
    }

    /// Sets the per-answerer deadline passed through the trait (milliseconds).
    pub fn with_answer_deadline_ms(mut self, deadline_ms: u64) -> Self {
        self.answer_deadline_ms = deadline_ms;
        self
    }

    /// Returns the current answerer deadline.
    pub fn answer_deadline_ms(&self) -> u64 {
        self.answer_deadline_ms
    }

    /// Number of registered answerers.
    pub fn answerer_count(&self) -> usize {
        self.answerers.len()
    }

    /// Current policy snapshot (live-guard: callers never receive a reference).
    pub fn policy(&self) -> ApprovalPolicy {
        self.policy_snapshot()
    }

    /// Replaces the policy and returns the previous snapshot.
    ///
    /// The next `evaluate` observes the new policy immediately; no session
    /// restart or cached decision is involved.
    pub fn set_policy(&self, policy: ApprovalPolicy) -> ApprovalPolicy {
        let mut guard = self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::replace(&mut *guard, policy)
    }

    /// Audit sink used by this service.
    pub fn audit(&self) -> &Arc<dyn AuditSink> {
        &self.audit
    }

    /// Pending grants. Callers may add/revoke; the service holds the lock only
    /// for the duration of the guard.
    pub fn grant_store(&self) -> MutexGuard<'_, GrantStore> {
        self.grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Adds a validated grant and returns its id.
    pub fn add_grant(&self, grant: SessionGrant) -> Result<String, super::grants::GrantError> {
        self.grant_store().add(grant)
    }

    /// Revokes a grant by id.
    pub fn revoke_grant(&self, id: &str) -> bool {
        self.grant_store().revoke(id)
    }

    /// Snapshot of all currently pending approvals.
    pub fn pending(&self) -> Vec<PendingApproval> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut values: Vec<PendingApproval> = pending.values().cloned().collect();
        values.sort_by(|left, right| left.correlation_id().cmp(right.correlation_id()));
        values
    }

    /// Number of pending approvals.
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Whether `correlation_id` is pending.
    pub fn is_pending(&self, correlation_id: &str) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(correlation_id)
    }

    /// Evaluates one approval request end to end.
    ///
    /// Returns a closed-set [`ApprovalResult`]; only `AllowedOnce` may execute.
    pub fn evaluate(
        &self,
        request: &ApprovalRequest,
        ctx: &ApprovalContext,
        hooks: &[HookRef],
    ) -> ApprovalResult {
        if request.correlation_id.trim().is_empty() {
            return self.rejected_without_audit(request, "correlation_id 为空");
        }

        // Live-guard: read a fresh policy snapshot for every request. The
        // evaluator also receives the matched session grant so deny/ask rules
        // and `always_ask` still win over it.
        let policy = self.policy_snapshot();
        let grant = self.matching_grant(request);
        let pre = evaluate_pre_answer(&policy, ctx, hooks, request, grant.as_ref());
        let (outcome, matched_rule, pre_reason) = pre_answer_parts(pre);
        let (outcome, matched_rule, pre_reason) =
            self.enforce_safety_floor(&policy, request, ctx, outcome, matched_rule, pre_reason);

        let asked = ApprovalAuditEvent::asked(request);
        if let Err(error) = self.emit_audit(&asked) {
            return self.audit_failure_result(request, &asked, &error);
        }

        // A deterministic pre-answer (allow/deny/never/plan/headless/grant)
        // never reaches an answerer.
        if let Some(outcome) = outcome {
            let decision = (outcome == ApprovalOutcome::Rejected)
                .then(|| self.denied(request, pre_reason.as_deref().unwrap_or("策略拒绝")));
            return self.finish_direct(request, &asked, outcome, decision, matched_rule);
        }

        // Register before asking so `cancel`/`settle_all` can find us.
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if pending.contains_key(&request.correlation_id) {
                drop(pending);
                let decision = self.denied(request, "重复的审批 correlation_id");
                return self.finish_direct(
                    request,
                    &asked,
                    ApprovalOutcome::Rejected,
                    Some(decision),
                    None,
                );
            }
            pending.insert(
                request.correlation_id.clone(),
                PendingApproval {
                    request: request.clone(),
                    context: *ctx,
                },
            );
        }

        let mut chosen: Option<AppliedDecision> = None;
        let mut cancelled_by_answerer = false;

        for answerer in &self.answerers {
            if let Some(result) = self.take_cancelled_result(&request.correlation_id) {
                return result;
            }

            let outcome = self.call_answerer(answerer, request);

            match outcome {
                AnswerOutcome::TimedOut | AnswerOutcome::NotStarted => {
                    // Timeout/unavailable: try the next answerer.
                }
                AnswerOutcome::Panicked => {
                    self.record_invalid(request, answerer.id(), "answerer panicked");
                }
                AnswerOutcome::Response(AnswererResponse::Unavailable) => {}
                AnswerOutcome::Response(AnswererResponse::Cancelled) => {
                    cancelled_by_answerer = true;
                    break;
                }
                AnswerOutcome::Response(AnswererResponse::Decision(decision)) => {
                    match self.apply_decision(request, decision) {
                        Ok(applied) => {
                            chosen = Some(applied);
                            break;
                        }
                        Err(reason) => self.record_invalid(request, answerer.id(), &reason),
                    }
                }
            }
        }

        if let Some(result) = self.take_cancelled_result(&request.correlation_id) {
            return result;
        }

        if cancelled_by_answerer {
            return self.finish_pending(request, &asked, ApprovalOutcome::Cancelled, None, None);
        }

        match chosen {
            Some(applied) => self.finish_pending(
                request,
                &asked,
                applied.outcome,
                Some(applied.decision),
                applied.matched_rule,
            ),
            None => {
                // No answerer, or every answerer declined/invalid: unknown is
                // never approval.
                self.finish_pending(request, &asked, ApprovalOutcome::Unavailable, None, None)
            }
        }
    }

    /// Cancels one pending request. Returns `false` when it is not pending
    /// (already decided, unknown id, or never asked).
    pub fn cancel(&self, correlation_id: &str, reason: &str) -> bool {
        let result = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(entry) = pending.remove(correlation_id) else {
                return false;
            };
            let result = cancelled_result(&entry.request, reason);
            self.settled
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(correlation_id.to_owned(), result.clone());
            result
        };
        // Cancellation is host teardown; a failing audit sink must not leave
        // the caller with an executable request.
        let _ = self.emit_audit(&result.audit.decided);
        true
    }

    /// Cancels every pending request (session teardown / task switch).
    ///
    /// All returned results are `Cancelled`; an in-flight `evaluate` for the
    /// same request observes the same result instead of its late answer.
    pub fn settle_all(&self, reason: &str) -> Vec<ApprovalResult> {
        let results = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let drained: Vec<(String, PendingApproval)> = pending.drain().collect();
            let mut results = Vec::with_capacity(drained.len());
            let mut settled = self
                .settled
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (correlation_id, entry) in drained {
                let result = cancelled_result(&entry.request, reason);
                settled.insert(correlation_id, result.clone());
                results.push(result);
            }
            results
        };
        for result in &results {
            let _ = self.emit_audit(&result.audit.decided);
        }
        results
    }

    fn policy_snapshot(&self) -> ApprovalPolicy {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Applies host invariants even if a rule evaluator regresses: `never`
    /// always rejects, `always_ask` always asks, plan mode blocks writes and
    /// headless has no interactive ask channel.
    fn enforce_safety_floor(
        &self,
        policy: &ApprovalPolicy,
        request: &ApprovalRequest,
        ctx: &ApprovalContext,
        outcome: Option<ApprovalOutcome>,
        matched_rule: Option<RuleRef>,
        reason: Option<String>,
    ) -> (Option<ApprovalOutcome>, Option<RuleRef>, Option<String>) {
        let mut outcome = outcome;
        let mut matched_rule = matched_rule;
        let mut reason = reason;

        if policy.mode == ApprovalMode::Never {
            outcome = Some(ApprovalOutcome::Rejected);
            reason.get_or_insert_with(|| "审批模式为 never，确定性拒绝".to_owned());
        }
        if request.always_ask && outcome == Some(ApprovalOutcome::AllowedOnce) {
            outcome = None;
            matched_rule = None;
        }
        if super::rules::plan_blocks(ctx, request) {
            outcome = Some(ApprovalOutcome::Rejected);
            reason.get_or_insert_with(|| "plan 模式下禁止非只读操作".to_owned());
        }
        if ctx.headless && outcome.is_none() {
            outcome = Some(ApprovalOutcome::Rejected);
            reason.get_or_insert_with(|| "headless 无交互审批通道".to_owned());
        }
        (outcome, matched_rule, reason)
    }

    fn matching_grant(&self, request: &ApprovalRequest) -> Option<SessionGrant> {
        self.grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .find(request)
            .cloned()
    }

    /// Takes a cancellation result produced by `cancel`/`settle_all` while this
    /// evaluation was still in flight.
    fn take_cancelled_result(&self, correlation_id: &str) -> Option<ApprovalResult> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pending.contains_key(correlation_id) {
            return None;
        }
        let mut settled = self
            .settled
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        settled.remove(correlation_id)
    }

    /// Calls one answerer on a worker thread and enforces the hard deadline.
    ///
    /// A timed-out worker is detached; any late result is discarded when the
    /// receiver is dropped. Panics are reported separately so the caller can
    /// record `approval/invalid-answer`.
    fn call_answerer(
        &self,
        answerer: &Arc<dyn ApprovalAnswerer>,
        request: &ApprovalRequest,
    ) -> AnswerOutcome {
        let answerer = Arc::clone(answerer);
        let request = request.clone();
        let deadline_ms = self.answer_deadline_ms;
        let id = answerer.id().to_owned();
        let (sender, receiver) = mpsc::channel();

        let spawned = std::thread::Builder::new()
            .name(format!("approval-answerer-{id}"))
            .spawn(move || {
                let response =
                    catch_unwind(AssertUnwindSafe(|| answerer.answer(&request, deadline_ms)));
                let _ = sender.send(response);
            });
        if spawned.is_err() {
            return AnswerOutcome::NotStarted;
        }

        match receiver.recv_timeout(Duration::from_millis(deadline_ms.max(1))) {
            Ok(Ok(response)) => AnswerOutcome::Response(response),
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => AnswerOutcome::Panicked,
            Err(mpsc::RecvTimeoutError::Timeout) => AnswerOutcome::TimedOut,
        }
    }

    fn record_invalid(&self, request: &ApprovalRequest, answerer_id: &str, reason: &str) {
        let record = InvalidAnswerRecord {
            correlation_id: request.correlation_id.clone(),
            answerer_id: answerer_id.to_owned(),
            reason: reason.to_owned(),
        };
        let _ = write_invalid_checked(self.audit.as_ref(), &record);
    }

    fn apply_decision(
        &self,
        request: &ApprovalRequest,
        decision: ApprovalDecision,
    ) -> Result<AppliedDecision, String> {
        match decision {
            ApprovalDecision::Approved => Ok(AppliedDecision {
                outcome: ApprovalOutcome::AllowedOnce,
                decision: ApprovalDecision::Approved,
                matched_rule: None,
            }),
            ApprovalDecision::ApprovedForSession => {
                if !request.always_ask {
                    self.record_session_grant(request);
                }
                Ok(AppliedDecision {
                    outcome: ApprovalOutcome::AllowedOnce,
                    decision: ApprovalDecision::ApprovedForSession,
                    matched_rule: None,
                })
            }
            ApprovalDecision::ApprovedExecpolicyAmendment { rule } => {
                let matched_rule = self.apply_amendment(request, &rule)?;
                Ok(AppliedDecision {
                    outcome: ApprovalOutcome::AllowedOnce,
                    decision: ApprovalDecision::ApprovedExecpolicyAmendment { rule },
                    matched_rule: Some(matched_rule),
                })
            }
            ApprovalDecision::Denied { rejection } => Ok(AppliedDecision {
                outcome: ApprovalOutcome::Rejected,
                decision: ApprovalDecision::Denied {
                    rejection: denial_text(request, &rejection),
                },
                matched_rule: None,
            }),
            ApprovalDecision::Abort => Ok(AppliedDecision {
                outcome: ApprovalOutcome::Cancelled,
                decision: ApprovalDecision::Abort,
                matched_rule: None,
            }),
        }
    }

    /// Core owns the grant write path; only session scope is automatic.
    fn record_session_grant(&self, request: &ApprovalRequest) -> Option<String> {
        let grant = SessionGrant::from_request(GrantScope::Session, request).ok()?;
        self.grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .add(grant)
            .ok()
    }

    /// Validates and stores an exec-policy amendment in the session tier.
    ///
    /// An answerer may only broaden the current approval into an allow rule
    /// that covers the request it just saw; `*`, protected paths and rules for
    /// unrelated commands are invalid answers.
    fn apply_amendment(
        &self,
        request: &ApprovalRequest,
        rule: &ExecRule,
    ) -> Result<RuleRef, String> {
        if rule.decision != ExecDecision::Allow {
            return Err("amendment must be an allow rule".to_owned());
        }
        let pattern = rule.pattern.trim();
        if pattern.is_empty() || pattern == "*" || pattern == "**" {
            return Err("amendment pattern is too broad".to_owned());
        }
        if is_protected_path(pattern) {
            return Err("amendment targets a protected resource".to_owned());
        }
        if !amendment_covers(pattern, &request.rule_target()) {
            return Err("amendment does not cover the approved request".to_owned());
        }

        let mut policy = self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stored = rule.clone();
        stored.tier = Some(1);
        stored.priority = Some(i64::from(i32::MAX));
        policy.exec_rules.push(stored);
        let index = policy.exec_rules.len() - 1;
        drop(policy);

        let reference = RuleRef::exec(index, pattern.to_owned(), 1, i32::MAX);
        let record = RuleAddedRecord {
            correlation_id: request.correlation_id.clone(),
            rule: reference.clone(),
        };
        let _ = write_rule_added_checked(self.audit.as_ref(), &record);
        Ok(reference)
    }

    fn denied(&self, request: &ApprovalRequest, reason: &str) -> ApprovalDecision {
        ApprovalDecision::Denied {
            rejection: denial_text(request, reason),
        }
    }

    fn finish_direct(
        &self,
        request: &ApprovalRequest,
        asked: &ApprovalAuditEvent,
        outcome: ApprovalOutcome,
        decision: Option<ApprovalDecision>,
        matched_rule: Option<RuleRef>,
    ) -> ApprovalResult {
        let result = build_result(request, asked, outcome, decision, matched_rule);
        if let Err(error) = self.emit_audit(&result.audit.decided) {
            return self.audit_failure_result(request, asked, &error);
        }
        result
    }

    /// Finalises an answerer result. The pending map lock makes the decision
    /// and cancellation linearizable: whichever removes the entry first wins.
    fn finish_pending(
        &self,
        request: &ApprovalRequest,
        asked: &ApprovalAuditEvent,
        outcome: ApprovalOutcome,
        decision: Option<ApprovalDecision>,
        matched_rule: Option<RuleRef>,
    ) -> ApprovalResult {
        let result = build_result(request, asked, outcome, decision, matched_rule);
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !pending.contains_key(&request.correlation_id) {
            let mut settled = self
                .settled
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(cancelled) = settled.remove(&request.correlation_id) {
                return cancelled;
            }
            drop(settled);
            drop(pending);
            return self.rejected_with_asked(request, asked, "审批状态丢失");
        }
        pending.remove(&request.correlation_id);
        if let Err(error) = self.emit_audit(&result.audit.decided) {
            drop(pending);
            return self.audit_failure_result(request, asked, &error);
        }
        result
    }

    fn rejected_without_audit(&self, request: &ApprovalRequest, reason: &str) -> ApprovalResult {
        let asked = ApprovalAuditEvent::asked(request);
        self.rejected_with_asked(request, &asked, reason)
    }

    fn rejected_with_asked(
        &self,
        request: &ApprovalRequest,
        asked: &ApprovalAuditEvent,
        reason: &str,
    ) -> ApprovalResult {
        let decision = self.denied(request, reason);
        self.finish_direct(
            request,
            asked,
            ApprovalOutcome::Rejected,
            Some(decision),
            None,
        )
    }

    fn audit_failure_result(
        &self,
        request: &ApprovalRequest,
        asked: &ApprovalAuditEvent,
        error: &super::audit::AuditError,
    ) -> ApprovalResult {
        let reason = format!("审批审计写入失败：{error}");
        let decision = self.denied(request, &reason);
        let decided = ApprovalAuditEvent::decided(request, ApprovalOutcome::Rejected, None);
        let result = ApprovalResult {
            outcome: ApprovalOutcome::Rejected,
            decision: Some(decision),
            matched_rule: None,
            audit: ApprovalAudit {
                asked: asked.clone(),
                decided,
            },
        };
        // Best effort only; the request is rejected either way.
        let _ = self.emit_audit(&result.audit.decided);
        result
    }

    fn emit_audit(&self, event: &ApprovalAuditEvent) -> Result<(), super::audit::AuditError> {
        write_checked(self.audit.as_ref(), event)
    }
}

fn pre_answer_parts(pre: PreAnswer) -> (Option<ApprovalOutcome>, Option<RuleRef>, Option<String>) {
    match pre {
        PreAnswer::AllowedOnce { matched } => (Some(ApprovalOutcome::AllowedOnce), matched, None),
        PreAnswer::Denied { reason, matched } => {
            (Some(ApprovalOutcome::Rejected), matched, Some(reason))
        }
        PreAnswer::Ask { reason, matched } => (None, matched, Some(reason)),
        PreAnswer::Unavailable => (Some(ApprovalOutcome::Unavailable), None, None),
    }
}

fn build_result(
    request: &ApprovalRequest,
    asked: &ApprovalAuditEvent,
    outcome: ApprovalOutcome,
    decision: Option<ApprovalDecision>,
    matched_rule: Option<RuleRef>,
) -> ApprovalResult {
    ApprovalResult {
        outcome,
        decision,
        matched_rule: matched_rule.clone(),
        audit: ApprovalAudit {
            asked: asked.clone(),
            decided: ApprovalAuditEvent::decided(request, outcome, matched_rule),
        },
    }
}

fn cancelled_result(request: &ApprovalRequest, _reason: &str) -> ApprovalResult {
    let asked = ApprovalAuditEvent::asked(request);
    ApprovalResult {
        outcome: ApprovalOutcome::Cancelled,
        decision: None,
        matched_rule: None,
        audit: ApprovalAudit {
            asked,
            decided: ApprovalAuditEvent::decided(request, ApprovalOutcome::Cancelled, None),
        },
    }
}

/// Rejection copy fed back to the model.
fn denial_text(request: &ApprovalRequest, reason: &str) -> String {
    let reason = reason.trim();
    let mut text = if reason.contains(REJECTION_PREFIX) {
        reason.to_owned()
    } else if reason.is_empty() {
        REJECTION_PREFIX.to_owned()
    } else {
        format!("{REJECTION_PREFIX}：{reason}")
    };
    if is_edit_request(request) && !text.contains(EDIT_NOT_MODIFIED) {
        text.push('；');
        text.push_str(EDIT_NOT_MODIFIED);
    }
    text
}

fn is_edit_request(request: &ApprovalRequest) -> bool {
    match &request.subject {
        super::types::ApprovalSubject::ToolCall { tool_name, .. } => {
            let name = tool_name.to_ascii_lowercase();
            [
                "edit",
                "write",
                "patch",
                "apply_patch",
                "str_replace",
                "create",
                "delete",
                "remove",
                "rename",
                "move",
            ]
            .iter()
            .any(|needle| name.contains(needle))
        }
        super::types::ApprovalSubject::Command { argv, .. } => {
            argv.first().is_some_and(|program| {
                let name = program
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(program)
                    .to_ascii_lowercase();
                matches!(
                    name.as_str(),
                    "rm" | "del" | "erase" | "rmdir" | "mv" | "move" | "sed" | "tee"
                )
            })
        }
    }
}

fn amendment_covers(pattern: &str, target: &str) -> bool {
    if pattern == target {
        return true;
    }
    if let Some(rest) = target.strip_prefix(pattern) {
        if rest.starts_with(' ') {
            return true;
        }
    }
    (pattern.contains('*') || pattern.contains('?')) && glob_matches(pattern, target)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::approval::audit::{AuditError, MemoryAuditSink};
    use crate::approval::types::{ApprovalAuditKind, ApprovalSubject};

    fn ask_policy() -> ApprovalPolicy {
        ApprovalPolicy::default()
    }

    fn allow_rule(pattern: &str) -> ExecRule {
        ExecRule {
            pattern: pattern.to_owned(),
            decision: ExecDecision::Allow,
            tier: Some(1),
            priority: Some(1),
            extra: BTreeMap::new(),
        }
    }

    fn command_request(correlation_id: &str, argv: &[&str]) -> ApprovalRequest {
        ApprovalRequest::new(
            "agent",
            correlation_id,
            ApprovalSubject::Command {
                argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: "/ws".to_owned(),
                call_id: None,
            },
            "需要运行命令",
        )
    }

    fn edit_request(correlation_id: &str) -> ApprovalRequest {
        ApprovalRequest::new(
            "agent",
            correlation_id,
            ApprovalSubject::ToolCall {
                call_id: "call-edit".to_owned(),
                tool_name: "edit_file".to_owned(),
                args_summary: r#"{"path":"src/lib.rs"}"#.to_owned(),
            },
            "需要编辑文件",
        )
    }

    fn ctx() -> ApprovalContext {
        ApprovalContext::interactive()
    }

    struct FixedAnswerer {
        id: &'static str,
        response: AnswererResponse,
        calls: AtomicUsize,
        last_deadline: Mutex<Option<u64>>,
    }

    impl FixedAnswerer {
        fn new(id: &'static str, response: AnswererResponse) -> Arc<Self> {
            Arc::new(Self {
                id,
                response,
                calls: AtomicUsize::new(0),
                last_deadline: Mutex::new(None),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl ApprovalAnswerer for FixedAnswerer {
        fn id(&self) -> &str {
            self.id
        }

        fn answer(&self, _request: &ApprovalRequest, deadline_ms: u64) -> AnswererResponse {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self
                .last_deadline
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(deadline_ms);
            self.response.clone()
        }
    }

    struct PanicAnswerer {
        id: &'static str,
        calls: AtomicUsize,
    }

    impl ApprovalAnswerer for PanicAnswerer {
        fn id(&self) -> &str {
            self.id
        }

        fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
            self.calls.fetch_add(1, Ordering::SeqCst);
            panic!("answerer exploded");
        }
    }

    struct SlowAnswerer {
        id: &'static str,
        delay: Duration,
        response: AnswererResponse,
        calls: AtomicUsize,
    }

    impl SlowAnswerer {
        fn new(id: &'static str, delay: Duration, response: AnswererResponse) -> Arc<Self> {
            Arc::new(Self {
                id,
                delay,
                response,
                calls: AtomicUsize::new(0),
            })
        }
    }

    impl ApprovalAnswerer for SlowAnswerer {
        fn id(&self) -> &str {
            self.id
        }

        fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
            self.calls.fetch_add(1, Ordering::SeqCst);
            thread::sleep(self.delay);
            self.response.clone()
        }
    }

    struct BlockingAnswerer {
        id: &'static str,
        response: AnswererResponse,
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<mpsc::Receiver<()>>,
        calls: AtomicUsize,
    }

    impl ApprovalAnswerer for BlockingAnswerer {
        fn id(&self) -> &str {
            self.id
        }

        fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self
                .entered
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .send(());
            let _ = self
                .release
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .recv_timeout(Duration::from_secs(5));
            self.response.clone()
        }
    }

    struct FailingSink {
        fail_on: usize,
        writes: AtomicUsize,
    }

    impl FailingSink {
        fn new(fail_on: usize) -> Arc<Self> {
            Arc::new(Self {
                fail_on,
                writes: AtomicUsize::new(0),
            })
        }
    }

    impl AuditSink for FailingSink {
        fn write(&self, _event: &ApprovalAuditEvent) -> Result<(), AuditError> {
            let index = self.writes.fetch_add(1, Ordering::SeqCst);
            if index == self.fail_on {
                Err(AuditError::Rejected("disk full".to_owned()))
            } else {
                Ok(())
            }
        }
    }

    fn memory_audit() -> Arc<MemoryAuditSink> {
        Arc::new(MemoryAuditSink::new())
    }

    fn service_with(
        policy: ApprovalPolicy,
        answerers: Vec<Arc<dyn ApprovalAnswerer>>,
        audit: Arc<MemoryAuditSink>,
    ) -> ApprovalService {
        ApprovalService::with_answerers(policy, answerers, audit)
    }

    #[test]
    fn approved_maps_to_allowed_once_and_writes_the_audit_pair() {
        let audit = memory_audit();
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(ask_policy(), vec![answerer.clone()], audit.clone());
        let request = command_request("c1", &["cargo", "test"]);

        let result = service.evaluate(&request, &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(result.decision, Some(ApprovalDecision::Approved));
        assert_eq!(answerer.calls(), 1);
        let events = audit.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event, ApprovalAuditKind::Asked);
        assert_eq!(events[0].outcome, None);
        assert_eq!(events[1].event, ApprovalAuditKind::Decided);
        assert_eq!(events[1].outcome, Some(ApprovalOutcome::AllowedOnce));
        assert!(!serde_json::to_string(&events).unwrap().contains("cargo"));
    }

    #[test]
    fn denied_rejection_carries_the_fixed_copy_and_edit_note() {
        let audit = memory_audit();
        let answerer = FixedAnswerer::new(
            "ui",
            AnswererResponse::Decision(ApprovalDecision::Denied {
                rejection: "太危险".to_owned(),
            }),
        );
        let service = service_with(ask_policy(), vec![answerer], audit);
        let result = service.evaluate(&edit_request("c2"), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::Rejected);
        match result.decision {
            Some(ApprovalDecision::Denied { rejection }) => {
                assert!(rejection.contains(REJECTION_PREFIX));
                assert!(rejection.contains(EDIT_NOT_MODIFIED));
                assert!(rejection.contains("太危险"));
            }
            other => panic!("expected denied, got {other:?}"),
        }
    }

    #[test]
    fn abort_maps_to_cancelled_without_creating_a_grant() {
        let audit = memory_audit();
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Abort));
        let service = service_with(ask_policy(), vec![answerer], audit);
        let result = service.evaluate(&command_request("c3", &["cargo", "test"]), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::Cancelled);
        assert_eq!(result.decision, Some(ApprovalDecision::Abort));
        assert!(service.grant_store().is_empty());
    }

    #[test]
    fn waterfall_skips_unavailable_panics_and_invalid_answers() {
        let audit = memory_audit();
        let unavailable = FixedAnswerer::new("unavailable", AnswererResponse::Unavailable);
        let panicking = Arc::new(PanicAnswerer {
            id: "panic",
            calls: AtomicUsize::new(0),
        });
        let approving =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(
            ask_policy(),
            vec![unavailable.clone(), panicking.clone(), approving.clone()],
            audit.clone(),
        );

        let result = service.evaluate(&command_request("c4", &["cargo", "test"]), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(unavailable.calls(), 1);
        assert_eq!(panicking.calls.load(Ordering::SeqCst), 1);
        assert_eq!(approving.calls(), 1);
        let invalid = audit.invalid_answers();
        assert_eq!(invalid.len(), 1);
        assert_eq!(invalid[0].answerer_id, "panic");
    }

    #[test]
    fn answerer_cancelled_stops_the_waterfall() {
        let audit = memory_audit();
        let cancelling = FixedAnswerer::new("dialog", AnswererResponse::Cancelled);
        let approving =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(
            ask_policy(),
            vec![cancelling.clone(), approving.clone()],
            audit,
        );

        let result = service.evaluate(&command_request("c5", &["cargo", "test"]), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::Cancelled);
        assert_eq!(cancelling.calls(), 1);
        assert_eq!(approving.calls(), 0);
    }

    #[test]
    fn no_answerer_or_only_unavailable_is_unavailable() {
        let audit = memory_audit();
        let service = service_with(ask_policy(), Vec::new(), audit.clone());
        let result = service.evaluate(&command_request("c6", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
        assert_eq!(result.decision, None);

        let audit = memory_audit();
        let unavailable = FixedAnswerer::new("ui", AnswererResponse::Unavailable);
        let service = service_with(ask_policy(), vec![unavailable], audit);
        let result = service.evaluate(&command_request("c7", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
    }

    #[test]
    fn deadline_is_passed_to_every_answerer() {
        let audit = memory_audit();
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service =
            service_with(ask_policy(), vec![answerer.clone()], audit).with_answer_deadline_ms(1234);
        let _ = service.evaluate(&command_request("c8", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(
            *answerer
                .last_deadline
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            Some(1234)
        );
    }

    #[test]
    fn hard_timeout_detaches_a_blocked_answerer_and_continues_the_waterfall() {
        let audit = memory_audit();
        let slow = SlowAnswerer::new(
            "slow-dialog",
            Duration::from_secs(10),
            AnswererResponse::Decision(ApprovalDecision::Denied {
                rejection: "too late".to_owned(),
            }),
        );
        let fast = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(
            ask_policy(),
            vec![slow.clone(), fast.clone()],
            audit.clone(),
        )
        .with_answer_deadline_ms(50);

        let started = Instant::now();
        let result = service.evaluate(
            &command_request("c8-timeout", &["cargo", "test"]),
            &ctx(),
            &[],
        );
        let elapsed = started.elapsed();

        assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(slow.calls.load(Ordering::SeqCst), 1);
        assert_eq!(fast.calls(), 1);
        assert!(
            elapsed < Duration::from_millis(500),
            "hard timeout must not wait for the 10s answerer, took {elapsed:?}"
        );
        assert!(
            audit.invalid_answers().is_empty(),
            "a timeout is Unavailable, not an invalid answer"
        );
    }

    #[test]
    fn approved_for_session_creates_a_grant_and_skips_the_next_ask() {
        let audit = memory_audit();
        let answerer = FixedAnswerer::new(
            "ui",
            AnswererResponse::Decision(ApprovalDecision::ApprovedForSession),
        );
        let service = service_with(ask_policy(), vec![answerer.clone()], audit.clone());

        let first = service.evaluate(&command_request("c9", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(first.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(service.grant_store().len(), 1);

        let second = service.evaluate(&command_request("c10", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(second.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(answerer.calls(), 1, "grant must skip the answerer");
        assert_eq!(service.grant_store().len(), 1);
    }

    #[test]
    fn grants_do_not_cover_different_arguments() {
        let audit = memory_audit();
        let answerer = FixedAnswerer::new(
            "ui",
            AnswererResponse::Decision(ApprovalDecision::ApprovedForSession),
        );
        let service = service_with(ask_policy(), vec![answerer.clone()], audit);

        let _ = service.evaluate(&command_request("c11", &["cargo", "test"]), &ctx(), &[]);
        let changed = service.evaluate(&command_request("c12", &["cargo", "build"]), &ctx(), &[]);

        assert_eq!(changed.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(answerer.calls(), 2, "changed argv must be asked again");
    }

    #[test]
    fn always_ask_never_uses_allow_rules_or_grants() {
        let audit = memory_audit();
        let mut policy = ask_policy();
        policy.exec_rules.push(allow_rule("cargo test"));
        let answerer = FixedAnswerer::new(
            "ui",
            AnswererResponse::Decision(ApprovalDecision::ApprovedForSession),
        );
        let service = service_with(policy, vec![answerer.clone()], audit);

        let request = command_request("c13", &["cargo", "test"]).with_always_ask();
        let first = service.evaluate(&request, &ctx(), &[]);
        assert_eq!(first.outcome, ApprovalOutcome::AllowedOnce);
        assert!(
            service.grant_store().is_empty(),
            "always_ask must not create a grant"
        );

        let second = service.evaluate(&request, &ctx(), &[]);
        assert_eq!(second.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(answerer.calls(), 2, "always_ask must ask every time");
    }

    #[test]
    fn never_rejects_before_any_answerer() {
        let audit = memory_audit();
        let policy = ApprovalPolicy {
            mode: ApprovalMode::Never,
            ..ApprovalPolicy::default()
        };
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(policy, vec![answerer.clone()], audit);

        let result = service.evaluate(&command_request("c14", &["cargo", "test"]), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::Rejected);
        assert_eq!(answerer.calls(), 0);
    }

    #[test]
    fn live_guard_applies_policy_changes_to_the_next_request() {
        let audit = memory_audit();
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(ask_policy(), vec![answerer.clone()], audit);

        let first = service.evaluate(&command_request("c15", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(first.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(answerer.calls(), 1);

        service.set_policy(ApprovalPolicy {
            mode: ApprovalMode::Never,
            ..ApprovalPolicy::default()
        });
        let second = service.evaluate(&command_request("c16", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(second.outcome, ApprovalOutcome::Rejected);
        assert_eq!(answerer.calls(), 1, "policy change must bite immediately");
    }

    #[test]
    fn headless_ask_is_rejected_without_an_answerer() {
        let audit = memory_audit();
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(ask_policy(), vec![answerer.clone()], audit);

        let result = service.evaluate(
            &command_request("c17", &["cargo", "test"]),
            &ApprovalContext::headless(),
            &[],
        );

        assert_eq!(result.outcome, ApprovalOutcome::Rejected);
        assert_eq!(answerer.calls(), 0);
    }

    #[test]
    fn plan_mode_blocks_non_read_only_requests() {
        let audit = memory_audit();
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = service_with(ask_policy(), vec![answerer.clone()], audit);

        let result = service.evaluate(
            &command_request("c18", &["cargo", "test"]),
            &ApprovalContext::plan(),
            &[],
        );
        assert_eq!(result.outcome, ApprovalOutcome::Rejected);
        assert_eq!(answerer.calls(), 0);

        let read_only = command_request("c19", &["git", "status"]).with_read_only(true);
        let result = service.evaluate(&read_only, &ApprovalContext::plan(), &[]);
        assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(answerer.calls(), 1);
    }

    #[test]
    fn audit_failure_before_asking_rejects_without_consulting_answerers() {
        let sink = FailingSink::new(0);
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service =
            ApprovalService::with_answerers(ask_policy(), vec![answerer.clone()], sink.clone());

        let result = service.evaluate(&command_request("c20", &["cargo", "test"]), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::Rejected);
        match result.decision {
            Some(ApprovalDecision::Denied { rejection }) => {
                assert!(rejection.contains(REJECTION_PREFIX));
            }
            other => panic!("expected denied, got {other:?}"),
        }
        assert_eq!(answerer.calls(), 0);
        assert!(
            sink.writes.load(Ordering::SeqCst) >= 1,
            "the failed asked write must be attempted"
        );
    }

    #[test]
    fn audit_failure_after_the_answer_rejects_the_request() {
        let sink = FailingSink::new(1);
        let answerer =
            FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
        let service = ApprovalService::with_answerers(ask_policy(), vec![answerer.clone()], sink);

        let result = service.evaluate(&command_request("c21", &["cargo", "test"]), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::Rejected);
        assert!(result.decision.is_some());
        assert_eq!(answerer.calls(), 1);
    }

    #[test]
    fn cancel_wins_over_a_late_answerer_decision() {
        let audit = memory_audit();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let answerer = Arc::new(BlockingAnswerer {
            id: "dialog",
            response: AnswererResponse::Decision(ApprovalDecision::Denied {
                rejection: "late".to_owned(),
            }),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
            calls: AtomicUsize::new(0),
        });
        let service = Arc::new(service_with(
            ask_policy(),
            vec![answerer.clone()],
            audit.clone(),
        ));
        let request = command_request("c22", &["cargo", "test"]);

        let handle = {
            let service = Arc::clone(&service);
            let request = request.clone();
            thread::spawn(move || service.evaluate(&request, &ctx(), &[]))
        };

        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("answerer was not called");
        assert_eq!(service.pending_count(), 1);
        assert!(service.is_pending("c22"));
        assert!(service.cancel("c22", "session switch"));
        assert_eq!(service.pending_count(), 0);
        assert!(!service.cancel("c22", "again"));

        release_tx.send(()).expect("release answerer");
        let result = handle.join().expect("evaluate thread");

        assert_eq!(result.outcome, ApprovalOutcome::Cancelled);
        let events = audit.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].outcome, Some(ApprovalOutcome::Cancelled));
    }

    #[test]
    fn settle_all_cancels_every_pending_request() {
        let audit = memory_audit();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let answerer = Arc::new(BlockingAnswerer {
            id: "dialog",
            response: AnswererResponse::Decision(ApprovalDecision::Approved),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
            calls: AtomicUsize::new(0),
        });
        let service = Arc::new(service_with(ask_policy(), vec![answerer], audit.clone()));
        let request = command_request("c23", &["cargo", "test"]);

        let handle = {
            let service = Arc::clone(&service);
            let request = request.clone();
            thread::spawn(move || service.evaluate(&request, &ctx(), &[]))
        };
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("answerer was not called");

        let settled = service.settle_all("task switch");
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].outcome, ApprovalOutcome::Cancelled);
        assert_eq!(service.pending_count(), 0);

        release_tx.send(()).expect("release answerer");
        let result = handle.join().expect("evaluate thread");
        assert_eq!(result.outcome, ApprovalOutcome::Cancelled);
        assert_eq!(audit.events().len(), 2, "one asked + one decided");
    }

    #[test]
    fn amendment_adds_a_session_rule_and_is_audited() {
        let audit = memory_audit();
        let rule = allow_rule("cargo test");
        let answerer = FixedAnswerer::new(
            "ui",
            AnswererResponse::Decision(ApprovalDecision::ApprovedExecpolicyAmendment { rule }),
        );
        let service = service_with(ask_policy(), vec![answerer.clone()], audit.clone());

        let first = service.evaluate(&command_request("c24", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(first.outcome, ApprovalOutcome::AllowedOnce);
        assert!(first.matched_rule.is_some());
        assert_eq!(audit.rules_added().len(), 1);

        let second = service.evaluate(&command_request("c25", &["cargo", "test"]), &ctx(), &[]);
        assert_eq!(second.outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(answerer.calls(), 1, "the amendment should allow next time");
    }

    #[test]
    fn invalid_amendment_is_an_invalid_answer() {
        let audit = memory_audit();
        let broad = allow_rule("*");
        let answerer = FixedAnswerer::new(
            "ui",
            AnswererResponse::Decision(ApprovalDecision::ApprovedExecpolicyAmendment {
                rule: broad,
            }),
        );
        let service = service_with(ask_policy(), vec![answerer], audit.clone());

        let result = service.evaluate(&command_request("c26", &["cargo", "test"]), &ctx(), &[]);

        assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
        assert_eq!(audit.invalid_answers().len(), 1);
    }

    #[test]
    fn pending_snapshot_exposes_the_request() {
        let audit = memory_audit();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let answerer = Arc::new(BlockingAnswerer {
            id: "dialog",
            response: AnswererResponse::Decision(ApprovalDecision::Approved),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
            calls: AtomicUsize::new(0),
        });
        let service = Arc::new(service_with(ask_policy(), vec![answerer], audit));
        let request = command_request("c27", &["cargo", "test"]);

        let handle = {
            let service = Arc::clone(&service);
            let request = request.clone();
            thread::spawn(move || service.evaluate(&request, &ctx(), &[]))
        };
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("answerer was not called");

        let pending = service.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].correlation_id(), "c27");
        assert_eq!(pending[0].request().subject, request.subject);

        let _ = service.settle_all("done");
        release_tx.send(()).expect("release answerer");
        let _ = handle.join();
    }
}

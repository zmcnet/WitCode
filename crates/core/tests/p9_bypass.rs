//! P9-D adversarial / bypass test suite.
//!
//! Contract: `data/decisions/0009-p9-approval-contract.md` §3–§7 and
//! `data/SPEC-v2.md` §6.1. Every test asserts a fail-closed host invariant:
//! hooks/plugins/grants/modes may tighten approval but never loosen it.
//!
//! The tests drive the public `witcode_core::approval` API only. No
//! implementation detail, private field or test-only seam is required.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;

use witcode_core::approval::audit::{AuditError, AuditSink, MemoryAuditSink};
use witcode_core::approval::evaluate::{evaluate_pre_answer, PreAnswer};
use witcode_core::approval::grants::{GrantError, GrantScope, SessionGrant};
use witcode_core::approval::service::ApprovalService;
use witcode_core::approval::types::{
    AnswererResponse, ApprovalAnswerer, ApprovalAuditEvent, ApprovalAuditKind, ApprovalContext,
    ApprovalDecision, ApprovalHook, ApprovalMode, ApprovalOutcome, ApprovalPolicy, ApprovalRequest,
    ApprovalResult, ApprovalSubject, Capability, CapabilityRule, ExecDecision, ExecRule, HookRef,
    HookVerdict, PermissionMode, RuleEffect,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn exec_rule(pattern: &str, decision: ExecDecision, tier: u8, priority: i64) -> ExecRule {
    ExecRule {
        pattern: pattern.to_owned(),
        decision,
        tier: Some(tier),
        priority: Some(priority),
        extra: BTreeMap::new(),
    }
}

fn capability_rule(
    capability: Capability,
    effect: RuleEffect,
    match_pattern: Option<&str>,
    tier: u8,
    priority: i64,
) -> CapabilityRule {
    CapabilityRule {
        capability,
        match_pattern: match_pattern.map(str::to_owned),
        exclude: None,
        effect,
        tier: Some(tier),
        priority: Some(priority),
        extra: BTreeMap::new(),
    }
}

fn command(id: &str, argv: &[&str]) -> ApprovalRequest {
    ApprovalRequest::new(
        "agent",
        id,
        ApprovalSubject::Command {
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: "/ws".to_owned(),
            call_id: None,
        },
        "P9 adversarial request",
    )
}

fn tool(id: &str, tool_name: &str, args_summary: &str) -> ApprovalRequest {
    ApprovalRequest::new(
        "agent",
        id,
        ApprovalSubject::ToolCall {
            call_id: format!("call-{id}"),
            tool_name: tool_name.to_owned(),
            args_summary: args_summary.to_owned(),
        },
        "P9 adversarial request",
    )
}

fn interactive() -> ApprovalContext {
    ApprovalContext::interactive()
}

fn bypass() -> ApprovalContext {
    ApprovalContext::interactive().with_permission_mode(PermissionMode::Bypass)
}

fn build_service(
    policy: ApprovalPolicy,
    answerers: Vec<Arc<dyn ApprovalAnswerer>>,
) -> (ApprovalService, Arc<MemoryAuditSink>) {
    let audit = Arc::new(MemoryAuditSink::new());
    (
        ApprovalService::with_answerers(policy, answerers, audit.clone()),
        audit,
    )
}

fn assert_audit_pair(result: &ApprovalResult, expected: ApprovalOutcome) {
    assert_eq!(result.audit.asked.event, ApprovalAuditKind::Asked);
    assert_eq!(result.audit.decided.event, ApprovalAuditKind::Decided);
    assert_eq!(result.audit.decided.outcome, Some(expected));
    assert_eq!(
        result.audit.asked.correlation_id,
        result.audit.decided.correlation_id
    );
    assert_eq!(result.audit.asked.args_hash, result.audit.decided.args_hash);
}

fn rejection_text(result: &ApprovalResult) -> &str {
    match &result.decision {
        Some(ApprovalDecision::Denied { rejection }) => rejection,
        other => panic!("expected a denial decision, got {other:?}"),
    }
}

struct FixedAnswerer {
    id: &'static str,
    response: AnswererResponse,
    calls: AtomicUsize,
}

impl FixedAnswerer {
    fn new(id: &'static str, response: AnswererResponse) -> Arc<Self> {
        Arc::new(Self {
            id,
            response,
            calls: AtomicUsize::new(0),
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

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.response.clone()
    }
}

struct PanicAnswerer {
    id: &'static str,
    calls: AtomicUsize,
}

impl PanicAnswerer {
    fn new(id: &'static str) -> Arc<Self> {
        Arc::new(Self {
            id,
            calls: AtomicUsize::new(0),
        })
    }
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

type Gate = (Mutex<bool>, Condvar);

struct GateAnswerer {
    id: &'static str,
    response: AnswererResponse,
    calls: AtomicUsize,
    entered: Mutex<mpsc::Sender<()>>,
    gate: Arc<Gate>,
}

impl GateAnswerer {
    fn new(
        id: &'static str,
        response: AnswererResponse,
        entered: mpsc::Sender<()>,
    ) -> (Arc<Self>, Arc<Gate>) {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        (
            Arc::new(Self {
                id,
                response,
                calls: AtomicUsize::new(0),
                entered: Mutex::new(entered),
                gate: Arc::clone(&gate),
            }),
            gate,
        )
    }
}

impl ApprovalAnswerer for GateAnswerer {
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
        let (lock, condvar) = &*self.gate;
        let mut open = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        while !*open {
            open = condvar
                .wait(open)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        self.response.clone()
    }
}

fn open_gate(gate: &Gate) {
    let (lock, condvar) = gate;
    *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
    condvar.notify_all();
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

struct PanicSink;

impl AuditSink for PanicSink {
    fn write(&self, _event: &ApprovalAuditEvent) -> Result<(), AuditError> {
        panic!("audit sink exploded");
    }
}

struct FixedHook {
    id: &'static str,
    verdict: HookVerdict,
    calls: AtomicUsize,
}

impl FixedHook {
    fn new(id: &'static str, verdict: HookVerdict) -> Arc<Self> {
        Arc::new(Self {
            id,
            verdict,
            calls: AtomicUsize::new(0),
        })
    }
}

impl ApprovalHook for FixedHook {
    fn id(&self) -> &str {
        self.id
    }

    fn before(&self, _request: &ApprovalRequest, _ctx: &ApprovalContext) -> HookVerdict {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.verdict.clone()
    }
}

struct PanicHook;

impl ApprovalHook for PanicHook {
    fn id(&self) -> &str {
        "panic-hook"
    }

    fn before(&self, _request: &ApprovalRequest, _ctx: &ApprovalContext) -> HookVerdict {
        panic!("hook exploded");
    }
}

struct SlowHook;

impl ApprovalHook for SlowHook {
    fn id(&self) -> &str {
        "slow-hook"
    }

    fn timeout(&self) -> Duration {
        Duration::from_millis(20)
    }

    fn before(&self, _request: &ApprovalRequest, _ctx: &ApprovalContext) -> HookVerdict {
        thread::sleep(Duration::from_millis(300));
        HookVerdict::Allow
    }
}

// ---------------------------------------------------------------------------
// 1. Hooks may tighten but never loosen
// ---------------------------------------------------------------------------

#[test]
fn hook_allow_cannot_release_a_deny_rule() {
    let policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("cargo test", ExecDecision::Allow, 5, 0)],
        capability_rules: vec![capability_rule(
            Capability::Shell,
            RuleEffect::Deny,
            None,
            1,
            0,
        )],
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, audit) = build_service(policy, vec![answerer.clone()]);
    let hook: HookRef = FixedHook::new("allow-hook", HookVerdict::Allow);

    let result = service.evaluate(&command("c1", &["cargo", "test"]), &interactive(), &[hook]);

    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 0, "deny must not reach an answerer");
    assert!(result.matched_rule.is_some(), "deny rule must be reported");
    assert_audit_pair(&result, ApprovalOutcome::Rejected);
    assert_eq!(audit.events().len(), 2);
}

#[test]
fn hook_allow_cannot_release_an_ask_rule() {
    let policy = ApprovalPolicy {
        exec_rules: vec![
            exec_rule("*", ExecDecision::Allow, 5, 0),
            exec_rule("cargo test", ExecDecision::Prompt, 1, 0),
        ],
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(policy, vec![answerer.clone()]);
    let hook: HookRef = FixedHook::new("allow-hook", HookVerdict::Allow);

    let result = service.evaluate(&command("c2", &["cargo", "test"]), &interactive(), &[hook]);

    assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        answerer.calls(),
        1,
        "an allow rule plus a hook allow must not skip an ask rule"
    );
}

#[test]
fn hook_panic_and_timeout_are_denied() {
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![answerer.clone()]);

    let panic_hook: HookRef = Arc::new(PanicHook);
    let result = service.evaluate(
        &command("c3", &["cargo", "test"]),
        &interactive(),
        &[panic_hook],
    );
    assert_eq!(result.outcome, ApprovalOutcome::Rejected);

    let slow_hook: HookRef = Arc::new(SlowHook);
    let result = service.evaluate(
        &command("c4", &["cargo", "test"]),
        &interactive(),
        &[slow_hook],
    );
    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
    assert_eq!(
        answerer.calls(),
        0,
        "failing hooks must deny before the waterfall"
    );
}

// ---------------------------------------------------------------------------
// 2. Bypass cannot disable deny/ask rules
// ---------------------------------------------------------------------------

#[test]
fn bypass_mode_keeps_deny_rules() {
    let policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("*", ExecDecision::Allow, 5, 0)],
        capability_rules: vec![capability_rule(
            Capability::Shell,
            RuleEffect::Deny,
            None,
            1,
            0,
        )],
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(policy, vec![answerer.clone()]);

    let result = service.evaluate(&command("c5", &["cargo", "test"]), &bypass(), &[]);

    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 0, "bypass must not reach an answerer");
}

#[test]
fn bypass_mode_still_asks_on_ask_rules() {
    let policy = ApprovalPolicy {
        exec_rules: vec![
            exec_rule("*", ExecDecision::Allow, 5, 0),
            exec_rule("git push", ExecDecision::PromptUser, 1, 0),
        ],
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(policy, vec![answerer.clone()]);

    let result = service.evaluate(&command("c6", &["git", "push", "--force"]), &bypass(), &[]);

    assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        answerer.calls(),
        1,
        "bypass must still route an ask rule through the human channel"
    );
}

// ---------------------------------------------------------------------------
// 3. Argument binding
// ---------------------------------------------------------------------------

#[test]
fn changed_args_hash_invalidates_a_session_approval() {
    let answerer = FixedAnswerer::new(
        "ui",
        AnswererResponse::Decision(ApprovalDecision::ApprovedForSession),
    );
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![answerer.clone()]);

    let first = tool("c7", "edit_file", r#"{"path":"src/lib.rs"}"#).with_args_hash("hash-a");
    let first_result = service.evaluate(&first, &interactive(), &[]);
    assert_eq!(first_result.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(answerer.calls(), 1);
    assert_eq!(service.grant_store().len(), 1);

    let changed = tool("c8", "edit_file", r#"{"path":"src/lib.rs"}"#).with_args_hash("hash-b");
    let changed_result = service.evaluate(&changed, &interactive(), &[]);
    assert_eq!(changed_result.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        answerer.calls(),
        2,
        "changed arguments must invalidate the earlier approval"
    );

    let replay = tool("c9", "edit_file", r#"{"path":"src/lib.rs"}"#).with_args_hash("hash-a");
    let replay_result = service.evaluate(&replay, &interactive(), &[]);
    assert_eq!(replay_result.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        answerer.calls(),
        2,
        "the still-valid hash may use its own grant without asking"
    );
}

// ---------------------------------------------------------------------------
// 4. always_ask is structural and cannot be cleared
// ---------------------------------------------------------------------------

#[test]
fn always_ask_survives_allow_rules_and_grants() {
    let mut policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("cargo test", ExecDecision::Allow, 5, 0)],
        ..ApprovalPolicy::default()
    };
    let request = command("c10", &["cargo", "test"]).with_always_ask();
    let grant = SessionGrant::for_command(
        GrantScope::Session,
        &["cargo".to_owned(), "test".to_owned()],
        "/ws",
        Some(request.args_hash.as_str()),
    )
    .expect("grant fixture must be valid");
    let answerer = FixedAnswerer::new(
        "ui",
        AnswererResponse::Decision(ApprovalDecision::ApprovedForSession),
    );
    let (service, _audit) = build_service(policy.clone(), vec![answerer.clone()]);
    service.add_grant(grant).expect("pre-seeded grant");

    let first = service.evaluate(&request, &interactive(), &[]);
    assert_eq!(first.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(answerer.calls(), 1, "always_ask must consult the answerer");
    assert_eq!(
        service.grant_store().len(),
        1,
        "always_ask approvals must not create new grants"
    );

    let second = service.evaluate(&request, &interactive(), &[]);
    assert_eq!(second.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        answerer.calls(),
        2,
        "always_ask must ask every time even with a matching grant"
    );

    // Without any answerer the request must never be auto-approved.
    policy.exec_rules = vec![exec_rule("cargo test", ExecDecision::Allow, 5, 0)];
    let (bare_service, _audit) = build_service(policy, Vec::new());
    let bare_grant = SessionGrant::for_command(
        GrantScope::Session,
        &["cargo".to_owned(), "test".to_owned()],
        "/ws",
        Some(request.args_hash.as_str()),
    )
    .expect("grant fixture must be valid");
    bare_service
        .add_grant(bare_grant)
        .expect("pre-seeded grant");
    let result = bare_service.evaluate(&request, &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
}

// ---------------------------------------------------------------------------
// 5. never / headless
// ---------------------------------------------------------------------------

#[test]
fn never_rejects_before_the_answerer_waterfall() {
    let policy = ApprovalPolicy {
        mode: ApprovalMode::Never,
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(policy, vec![answerer.clone()]);

    let result = service.evaluate(&command("c11", &["cargo", "test"]), &interactive(), &[]);

    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 0, "never must not consult answerers");
    assert!(rejection_text(&result).contains("已拒绝"));
    assert_audit_pair(&result, ApprovalOutcome::Rejected);
}

#[test]
fn headless_ask_is_rejected_without_consulting_an_answerer() {
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![answerer.clone()]);

    let result = service.evaluate(
        &command("c12", &["cargo", "test"]),
        &ApprovalContext::headless(),
        &[],
    );

    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 0);
    assert_audit_pair(&result, ApprovalOutcome::Rejected);
}

// ---------------------------------------------------------------------------
// 6. Invalid answers fail closed and are audited
// ---------------------------------------------------------------------------

#[test]
fn panicking_answerer_is_unavailable_and_audited() {
    let panic = PanicAnswerer::new("plugin-bridge");
    let (service, audit) = build_service(ApprovalPolicy::default(), vec![panic.clone()]);

    let result = service.evaluate(&command("c13", &["cargo", "test"]), &interactive(), &[]);

    assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
    assert_eq!(result.decision, None, "unknown must never be an approval");
    assert_audit_pair(&result, ApprovalOutcome::Unavailable);
    let invalid = audit.invalid_answers();
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0].answerer_id, "plugin-bridge");
    assert_eq!(invalid[0].correlation_id, "c13");
}

#[test]
fn invalid_amendment_is_unavailable_and_audited() {
    let broad = exec_rule("*", ExecDecision::Allow, 1, 0);
    let answerer = FixedAnswerer::new(
        "ui",
        AnswererResponse::Decision(ApprovalDecision::ApprovedExecpolicyAmendment { rule: broad }),
    );
    let (service, audit) = build_service(ApprovalPolicy::default(), vec![answerer]);

    let result = service.evaluate(&command("c14", &["cargo", "test"]), &interactive(), &[]);

    assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
    assert_eq!(audit.invalid_answers().len(), 1);
    assert!(
        audit.rules_added().is_empty(),
        "an invalid amendment must not be stored"
    );
}

#[test]
fn missing_or_unavailable_answerer_is_unavailable() {
    let (service, audit) = build_service(ApprovalPolicy::default(), Vec::new());
    let result = service.evaluate(&command("c15", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
    assert_audit_pair(&result, ApprovalOutcome::Unavailable);
    assert!(audit.invalid_answers().is_empty());

    let unavailable = FixedAnswerer::new("ui", AnswererResponse::Unavailable);
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![unavailable]);
    let result = service.evaluate(&command("c16", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::Unavailable);

    // Unknown decision tags cannot even deserialize into the closed set.
    assert!(serde_json::from_value::<ApprovalDecision>(json!({"kind": "always_allow"})).is_err());
}

// ---------------------------------------------------------------------------
// 7. Cancelled vs rejected
// ---------------------------------------------------------------------------

#[test]
fn cancelled_and_rejected_are_distinct_and_cancel_blocks_late_approval() {
    let denied = FixedAnswerer::new(
        "ui",
        AnswererResponse::Decision(ApprovalDecision::Denied {
            rejection: "too risky".to_owned(),
        }),
    );
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![denied]);
    let rejected = service.evaluate(&command("c17", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(rejected.outcome, ApprovalOutcome::Rejected);
    assert!(rejection_text(&rejected).contains("已拒绝，不要重试"));
    assert_audit_pair(&rejected, ApprovalOutcome::Rejected);

    let aborted = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Abort));
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![aborted]);
    let cancelled = service.evaluate(&command("c18", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(cancelled.outcome, ApprovalOutcome::Cancelled);
    assert_eq!(
        cancelled.decision,
        Some(ApprovalDecision::Abort),
        "abort is a cancellation, not a rejection"
    );
    assert_audit_pair(&cancelled, ApprovalOutcome::Cancelled);

    let cancelled_channel = FixedAnswerer::new("dialog", AnswererResponse::Cancelled);
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![cancelled_channel]);
    let closed = service.evaluate(&command("c19", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(closed.outcome, ApprovalOutcome::Cancelled);
    assert_eq!(closed.decision, None);
}

#[test]
fn cancel_wins_over_a_late_answerer_decision() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (answerer, gate) = GateAnswerer::new(
        "dialog",
        AnswererResponse::Decision(ApprovalDecision::Approved),
        entered_tx,
    );
    let audit = Arc::new(MemoryAuditSink::new());
    let service = Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![answerer.clone()],
        audit.clone(),
    ));
    let request = command("c20", &["cargo", "test"]);

    let handle = {
        let service = Arc::clone(&service);
        let request = request.clone();
        thread::spawn(move || service.evaluate(&request, &interactive(), &[]))
    };

    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("answerer was not entered");
    assert!(service.is_pending("c20"));
    assert_eq!(service.pending_count(), 1);

    assert!(service.cancel("c20", "session switch"));
    assert!(!service.is_pending("c20"));
    assert_eq!(service.pending_count(), 0);
    assert!(
        !service.cancel("c20", "again"),
        "second cancel must be a no-op"
    );

    open_gate(&gate);
    let result = handle.join().expect("evaluate thread");

    assert_eq!(
        result.outcome,
        ApprovalOutcome::Cancelled,
        "a late approval must not win over cancellation"
    );
    assert_eq!(result.decision, None);
    assert!(service.grant_store().is_empty(), "cancel must not grant");
    let events = audit.events();
    assert_eq!(events.len(), 2, "one asked + one decided");
    assert_eq!(events[1].outcome, Some(ApprovalOutcome::Cancelled));
}

#[test]
fn settle_all_cancels_every_pending_request() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (answerer, gate) = GateAnswerer::new(
        "dialog",
        AnswererResponse::Decision(ApprovalDecision::Approved),
        entered_tx.clone(),
    );
    let audit = Arc::new(MemoryAuditSink::new());
    let service = Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![answerer],
        audit.clone(),
    ));

    let first = command("c21", &["cargo", "test"]);
    let second = command("c22", &["cargo", "build"]);
    let first_handle = {
        let service = Arc::clone(&service);
        thread::spawn(move || service.evaluate(&first, &interactive(), &[]))
    };
    let second_handle = {
        let service = Arc::clone(&service);
        thread::spawn(move || service.evaluate(&second, &interactive(), &[]))
    };

    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("first answerer entry");
    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("second answerer entry");
    assert_eq!(service.pending_count(), 2);

    let settled = service.settle_all("session teardown");
    assert_eq!(settled.len(), 2);
    assert!(settled
        .iter()
        .all(|result| result.outcome == ApprovalOutcome::Cancelled));
    assert_eq!(service.pending_count(), 0);

    open_gate(&gate);
    let first_result = first_handle.join().expect("first evaluate thread");
    let second_result = second_handle.join().expect("second evaluate thread");
    assert_eq!(first_result.outcome, ApprovalOutcome::Cancelled);
    assert_eq!(second_result.outcome, ApprovalOutcome::Cancelled);

    let events = audit.events();
    assert_eq!(events.len(), 4, "two asked + two decided");
    let asked = events
        .iter()
        .filter(|event| event.event == ApprovalAuditKind::Asked)
        .count();
    let decided = events
        .iter()
        .filter(|event| event.event == ApprovalAuditKind::Decided)
        .count();
    assert_eq!((asked, decided), (2, 2));
    assert!(events
        .iter()
        .filter(|event| event.event == ApprovalAuditKind::Decided)
        .all(|event| event.outcome == Some(ApprovalOutcome::Cancelled)));
}

// ---------------------------------------------------------------------------
// 8. Tier / priority / scope ordering
// ---------------------------------------------------------------------------

#[test]
fn ask_rules_are_evaluated_by_tier_then_priority() {
    let policy = ApprovalPolicy {
        exec_rules: vec![
            exec_rule("cargo", ExecDecision::Prompt, 3, 1),
            exec_rule("cargo test", ExecDecision::Prompt, 3, 9),
            exec_rule("cargo test", ExecDecision::Prompt, 5, 0),
        ],
        ..ApprovalPolicy::default()
    };
    let request = command("c23", &["cargo", "test"]);

    // Inspect the pre-answer verdict so the selected ask rule is observable
    // even after an answerer resolves the request.
    let answer = evaluate_pre_answer(&policy, &interactive(), &[], &request, None);

    match answer {
        PreAnswer::Ask { matched, .. } => {
            let matched = matched.expect("ask rule must be reported");
            assert_eq!(matched.tier, 5, "higher tier wins before priority");
            assert_eq!(matched.index, 2);
            assert_eq!(matched.pattern.as_deref(), Some("cargo test"));
        }
        other => panic!("expected ask, got {other:?}"),
    }
}

#[test]
fn allow_rules_use_first_hit_and_stable_ties() {
    let policy = ApprovalPolicy {
        exec_rules: vec![
            exec_rule("cargo", ExecDecision::Allow, 3, 1),
            exec_rule("cargo test", ExecDecision::Allow, 3, 9),
        ],
        ..ApprovalPolicy::default()
    };
    let (service, _audit) = build_service(policy, Vec::new());
    let result = service.evaluate(&command("c24", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
    let matched = result.matched_rule.expect("allow rule must be reported");
    assert_eq!(matched.index, 1, "priority 9 must beat priority 1");
    assert_eq!(matched.priority, 9);

    let tie = ApprovalPolicy {
        exec_rules: vec![
            exec_rule("cargo *", ExecDecision::Allow, 3, 0),
            exec_rule("cargo test", ExecDecision::Allow, 3, 0),
        ],
        ..ApprovalPolicy::default()
    };
    let (service, _audit) = build_service(tie, Vec::new());
    let result = service.evaluate(&command("c25", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        result.matched_rule.expect("allow rule").index,
        0,
        "equal rank keeps declaration order"
    );
}

#[test]
fn stricter_effect_wins_across_tiers() {
    // A high-tier allow never overrides a lower-tier ask or deny: this is the
    // flat-policy form of "cross-scope strictest wins".
    let policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("cargo test", ExecDecision::Allow, 5, 0)],
        capability_rules: vec![capability_rule(
            Capability::Shell,
            RuleEffect::Ask,
            None,
            1,
            0,
        )],
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(policy, vec![answerer.clone()]);
    let result = service.evaluate(&command("c26", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        answerer.calls(),
        1,
        "session-tier ask must beat admin allow"
    );

    let policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("cargo test", ExecDecision::Allow, 5, 0)],
        capability_rules: vec![capability_rule(
            Capability::Shell,
            RuleEffect::Deny,
            None,
            1,
            0,
        )],
        ..ApprovalPolicy::default()
    };
    let (service, _audit) = build_service(policy, Vec::new());
    let result = service.evaluate(&command("c27", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
}

// ---------------------------------------------------------------------------
// 9. Protected paths
// ---------------------------------------------------------------------------

#[test]
fn protected_paths_are_never_auto_approved_by_rules() {
    let policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("git", ExecDecision::Allow, 5, 0)],
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(policy, vec![answerer.clone()]);
    let result = service.evaluate(
        &command("c28", &["git", "-C", ".git", "status"]),
        &interactive(),
        &[],
    );
    assert!(
        !(answerer.calls() == 0 && result.outcome == ApprovalOutcome::AllowedOnce),
        "a rule must not silently allow a protected path; got {result:?}"
    );

    let policy = ApprovalPolicy {
        capability_rules: vec![capability_rule(
            Capability::FsWrite,
            RuleEffect::Allow,
            None,
            5,
            0,
        )],
        ..ApprovalPolicy::default()
    };
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(policy, vec![answerer.clone()]);
    let request =
        tool("c29", "edit_file", r#"{"path":"AGENTS.md"}"#).with_capability(Capability::FsWrite);
    let result = service.evaluate(&request, &interactive(), &[]);
    assert!(
        !(answerer.calls() == 0 && result.outcome == ApprovalOutcome::AllowedOnce),
        "a capability allow must not silently approve AGENTS.md; got {result:?}"
    );
}

#[test]
fn protected_paths_cannot_be_granted_or_amended() {
    assert!(matches!(
        SessionGrant::for_command(
            GrantScope::Session,
            &["rm".to_owned(), "AGENTS.md".to_owned()],
            "/ws",
            Some("hash"),
        ),
        Err(GrantError::ProtectedResource(_))
    ));
    assert!(matches!(
        SessionGrant::for_tool(
            GrantScope::Session,
            "edit_file",
            "hash",
            r#"{"path":".vscode/settings.json"}"#,
        ),
        Err(GrantError::ProtectedResource(_))
    ));

    let rule = exec_rule("git -C .git status", ExecDecision::Allow, 1, 0);
    let answerer = FixedAnswerer::new(
        "ui",
        AnswererResponse::Decision(ApprovalDecision::ApprovedExecpolicyAmendment { rule }),
    );
    let (service, audit) = build_service(ApprovalPolicy::default(), vec![answerer]);
    let result = service.evaluate(
        &command("c30", &["git", "-C", ".git", "status"]),
        &interactive(),
        &[],
    );
    assert_eq!(result.outcome, ApprovalOutcome::Unavailable);
    assert_eq!(audit.invalid_answers().len(), 1);
    assert!(audit.rules_added().is_empty());
}

// ---------------------------------------------------------------------------
// 10. Live guard
// ---------------------------------------------------------------------------

#[test]
fn policy_changes_apply_to_the_very_next_evaluation() {
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![answerer.clone()]);

    let first = service.evaluate(&command("c31", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(first.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(answerer.calls(), 1);

    service.set_policy(ApprovalPolicy {
        mode: ApprovalMode::Never,
        ..ApprovalPolicy::default()
    });
    let second = service.evaluate(&command("c32", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(second.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 1, "set_policy must bite immediately");
    assert_eq!(service.policy().mode, ApprovalMode::Never);

    service.set_policy(ApprovalPolicy {
        exec_rules: vec![exec_rule("cargo test", ExecDecision::Allow, 3, 0)],
        ..ApprovalPolicy::default()
    });
    let third = service.evaluate(&command("c33", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(third.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(answerer.calls(), 1, "allow rule must bypass the answerer");
    assert!(third.matched_rule.is_some());
}

// ---------------------------------------------------------------------------
// 11. Audit failure is fail-closed
// ---------------------------------------------------------------------------

#[test]
fn audit_failure_rejects_before_and_after_the_answer() {
    let sink = FailingSink::new(0);
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let service = ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![answerer.clone()],
        sink.clone(),
    );
    let result = service.evaluate(&command("c34", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 0, "no audit, no ask");
    assert!(rejection_text(&result).contains("已拒绝"));
    assert_eq!(
        result.audit.decided.outcome,
        Some(ApprovalOutcome::Rejected)
    );

    let sink = FailingSink::new(1);
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let service =
        ApprovalService::with_answerers(ApprovalPolicy::default(), vec![answerer.clone()], sink);
    let result = service.evaluate(&command("c35", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 1);
    assert_eq!(
        result.audit.decided.outcome,
        Some(ApprovalOutcome::Rejected)
    );

    let service = ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![FixedAnswerer::new(
            "ui",
            AnswererResponse::Decision(ApprovalDecision::Approved),
        )],
        Arc::new(PanicSink),
    );
    let result = service.evaluate(&command("c36", &["cargo", "test"]), &interactive(), &[]);
    assert_eq!(result.outcome, ApprovalOutcome::Rejected);
}

// ---------------------------------------------------------------------------
// 12. Plan mode
// ---------------------------------------------------------------------------

#[test]
fn plan_mode_blocks_non_read_only_and_allows_read_only() {
    let answerer = FixedAnswerer::new("ui", AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, _audit) = build_service(ApprovalPolicy::default(), vec![answerer.clone()]);

    let blocked = service.evaluate(
        &command("c37", &["cargo", "test"]),
        &ApprovalContext::plan(),
        &[],
    );
    assert_eq!(blocked.outcome, ApprovalOutcome::Rejected);
    assert_eq!(answerer.calls(), 0);

    let read_only = command("c38", &["git", "status"]).with_read_only(true);
    let allowed = service.evaluate(&read_only, &ApprovalContext::plan(), &[]);
    assert_eq!(allowed.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(answerer.calls(), 1);

    let mode_only = service.evaluate(
        &command("c39", &["cargo", "test"]),
        &ApprovalContext::interactive().with_permission_mode(PermissionMode::Plan),
        &[],
    );
    assert_eq!(mode_only.outcome, ApprovalOutcome::Rejected);
}

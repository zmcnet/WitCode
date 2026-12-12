//! P13-D: MVP end-to-end acceptance tests.
//!
//! Contract: `data/decisions/0013-p13-budget-contract.md` §6,
//! `data/DEVELOPMENT-PLAN.md` P13 and `data/SPEC-v2.md` §14 (M3).
//!
//! This suite is the in-process half of the MVP acceptance. It intentionally
//! uses public crate APIs only:
//!
//! - budget hard cap: real `BudgetGuard`/`MemoryUsageLedger` driven until the
//!   70% degrade and 100% stop bands, with sub-agent reservations settled;
//! - Engine Profile: the codex fixture is loaded, validated and switched at the
//!   next user-message boundary;
//! - approvals: `always_ask` and `deny` survive grants/bypass;
//! - recovery: an open write-ahead claim is settled and orphaned work reported;
//! - compaction: a small L0/L1 prepare pass stays byte-exact recallable;
//! - sandbox: on Windows the real provider must either deny workspace-outside
//!   writes or honestly report `Unavailable` (never fake a pass).
//!
//! The real-repository read/edit/test demo plus the cross-crate suites are
//! driven by `data/acceptance/P13/accept.sh|ps1`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tempfile::TempDir;

use witcode_core::approval::audit::MemoryAuditSink;
use witcode_core::approval::service::ApprovalService;
use witcode_core::approval::types::{
    AnswererResponse, ApprovalAnswerer, ApprovalContext, ApprovalDecision, ApprovalOutcome,
    ApprovalPolicy, ApprovalRequest, ApprovalSubject, Capability, CapabilityRule, ExecDecision,
    ExecRule, PermissionMode, RuleEffect,
};
use witcode_core::budget::{
    AgentKind, BudgetAction, BudgetError, BudgetEstimate, BudgetGuard, BudgetLimits, Cost,
    MemoryUsageLedger, Operation, ReservationStatus, Usage, UsageRecord, UsageSource,
};
use witcode_core::context::l1::{clear_old_tool_results, L1Config, PERSISTED_OUTPUT_TAG};
use witcode_core::context::offload::{ingest_tool_result, ToolResultInput};
use witcode_core::context::output_safety::OutputSafetyMode;
use witcode_core::context::policy::{evaluate_policy, PolicyAction};
use witcode_core::context::{ArtifactStore, ContextPolicy, ToolResultStatus};
use witcode_core::events::Event;
use witcode_core::profile::{
    validate_profile, EngineProfile, ProfileEventKind, ProfileManager, PromptContext, SwitchOutcome,
};
use witcode_core::recall::parse_ref;
use witcode_core::recovery::{ClaimState, ClaimStore, RecoveryManager, TurnClaim};
use witcode_core::session::derive::{ModelMessage, ToolCall};
use witcode_core::session::{SessionMeta, SessionPaths, SessionStore};

// ---------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------

const SESSION_ID: &str = "0199c0f0-0000-7000-8000-00000000e13d";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root must resolve")
}

fn scratch_root(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    workspace_root()
        .join("tmp")
        .join("p13")
        .join("e2e")
        .join(format!("{tag}-{}-{nanos}", std::process::id()))
}

fn prompt_context() -> PromptContext {
    PromptContext {
        workspace_path: "C:/work/mvp-workspace".to_owned(),
        workspace_key: "mvp-workspace".to_owned(),
        now_rfc3339: "2026-12-07T12:00:00Z".to_owned(),
        budget_remaining: Some("75%".to_owned()),
        active_files: vec!["src/lib.rs".to_owned()],
        project_instructions: vec!["Run the tests before reporting completion.".to_owned()],
    }
}

// ---------------------------------------------------------------------------
// Budget (P13): hard cap ladder and sub-agent reservations
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn usage_record(
    id: &str,
    session_id: &str,
    turn_id: &str,
    agent_id: &str,
    agent_kind: AgentKind,
    operation: Operation,
    usd: f64,
    tokens: u64,
) -> UsageRecord {
    UsageRecord {
        id: id.to_owned(),
        session_id: session_id.to_owned(),
        turn_id: turn_id.to_owned(),
        step_id: None,
        agent_id: agent_id.to_owned(),
        agent_kind,
        parent_agent_id: None,
        profile_id: "codex".to_owned(),
        profile_version: "1".to_owned(),
        provider: "mock".to_owned(),
        model: "mock-economy".to_owned(),
        request_id: None,
        operation,
        usage: Usage {
            input_tokens: tokens / 2,
            output_tokens: tokens - tokens / 2,
            ..Usage::default()
        },
        usage_semantics: "mvp.mock.v1".to_owned(),
        cost: Cost {
            total: usd,
            currency: "USD".to_owned(),
            ..Cost::default()
        },
        price_table_version: "mvp-v1".to_owned(),
        source: UsageSource::Provider,
        latency_ms: None,
        ttft_ms: None,
        retry_count: 0,
        failover_from: None,
    }
}

#[test]
fn budget_hard_cap_moves_allow_notify_degrade_stop() {
    // One dollar session budget; every mock call costs 7 cents / 100 tokens.
    let limits = BudgetLimits::default().with_session_usd(1.0);
    let ledger = Box::new(MemoryUsageLedger::new());
    let mut guard = BudgetGuard::with_ledger(limits, ledger);

    let per_call = BudgetEstimate::new(0.07, 100);
    let mut actions = Vec::new();
    let mut executed = 0_usize;
    let mut stopped = false;

    // Drive the provider loop until the guard stops it. `check` is the only
    // gate: a Stop must never be followed by another call.
    for call in 0..40 {
        let action = guard.check("main", AgentKind::Main, per_call);
        actions.push(action.clone());
        if action.is_stop() {
            stopped = true;
            match &action {
                BudgetAction::Stop { reason } => assert!(
                    reason.contains("100%"),
                    "stop reason must name the hard boundary: {reason}"
                ),
                _ => unreachable!(),
            }
            break;
        }
        // The mock provider executes one call and reports actual usage.
        executed += 1;
        guard
            .record_usage(usage_record(
                &format!("usage-main-{call}"),
                SESSION_ID,
                "turn-main",
                "main",
                AgentKind::Main,
                Operation::Chat,
                0.07,
                100,
            ))
            .expect("mock usage must be recorded");
    }

    assert!(stopped, "the budget guard must eventually stop the loop");
    // The guard reserves the next estimate before allowing the call, so the
    // 15th call (0.98 spent + 0.07 estimate) is refused at 105%; 14 calls ran.
    assert_eq!(executed, 14, "the estimate-aware stop runs 14 calls");
    assert!((guard.spent_usd() - 0.98).abs() < 1e-9);
    assert_eq!(guard.spent_tokens(), 1_400);
    assert!(guard.ledger().list().len() == executed);

    let first_allow = actions
        .iter()
        .position(|action| matches!(action, BudgetAction::Allow))
        .expect("below 50% must allow");
    let first_notify = actions
        .iter()
        .position(|action| matches!(action, BudgetAction::Notify { .. }))
        .expect("50-70% must notify");
    let first_degrade = actions
        .iter()
        .position(|action| action.is_degrade())
        .expect("70-100% must degrade");
    let first_stop = actions
        .iter()
        .position(BudgetAction::is_stop)
        .expect("100% must stop");
    assert!(
        first_allow < first_notify && first_notify < first_degrade && first_degrade < first_stop,
        "action ladder must be ordered: {actions:?}"
    );
    match &actions[first_degrade] {
        BudgetAction::Degrade { reason } => assert!(
            reason.contains("70%"),
            "degrade reason must name the 70% band: {reason}"
        ),
        other => panic!("expected degrade, got {other:?}"),
    }
}

#[test]
fn subagent_reservations_settle_release_and_never_orphan() {
    // 10 cent session budget; reservations are the only holds.
    let limits = BudgetLimits::default()
        .with_session_usd(0.10)
        .with_kind_usd(AgentKind::Sub, 0.05);
    let mut guard = BudgetGuard::with_ledger(limits, Box::new(MemoryUsageLedger::new()));

    let first = guard
        .reserve("sub-a", AgentKind::Sub, BudgetEstimate::new(0.03, 300))
        .expect("first sub-agent reservation");
    assert!((guard.reserved_usd() - 0.03).abs() < 1e-9);
    assert_eq!(guard.reserved_tokens(), 300);
    assert_eq!(
        guard.reservation_status(&first.id),
        Some(ReservationStatus::Active)
    );

    // A second reservation that would cross 100% is rejected (no spawn).
    let error = guard
        .reserve("sub-b", AgentKind::Sub, BudgetEstimate::new(0.08, 100))
        .expect_err("crossing the hard cap must reject the reservation");
    assert!(matches!(error, BudgetError::Exhausted(_)));

    // Settle the in-flight sub-agent with its actual usage.
    let actual = usage_record(
        "usage-sub-a",
        SESSION_ID,
        "turn-main",
        "sub-a",
        AgentKind::Sub,
        Operation::SubagentRun,
        0.02,
        250,
    );
    guard
        .settle(&first, actual)
        .expect("settle replaces the reservation");
    assert_eq!(
        guard.reservation_status(&first.id),
        Some(ReservationStatus::Settled)
    );
    assert_eq!(guard.reserved_usd(), 0.0, "settled hold must be released");
    assert_eq!(guard.reserved_tokens(), 0);
    assert!(guard.active_reservations().is_empty());
    assert_eq!(guard.ledger().list().len(), 1);
    assert!((guard.spent_usd() - 0.02).abs() < 1e-9);
    assert_eq!(
        guard.settle(
            &first,
            usage_record(
                "usage-sub-a-dup",
                SESSION_ID,
                "turn-main",
                "sub-a",
                AgentKind::Sub,
                Operation::SubagentRun,
                0.01,
                10,
            )
        ),
        Err(BudgetError::ReservationAlreadySettled(first.id.clone()))
    );

    // A released reservation returns its estimate and leaves no active hold.
    let released = guard
        .reserve("sub-c", AgentKind::Sub, BudgetEstimate::new(0.01, 100))
        .expect("second sub-agent reservation");
    guard
        .release(&released)
        .expect("release returns the estimate");
    assert_eq!(
        guard.reservation_status(&released.id),
        Some(ReservationStatus::Released)
    );
    assert!(guard.active_reservations().is_empty());
    assert_eq!(guard.ledger().list().len(), 1, "release adds no usage");

    // An abandoned reservation expires instead of leaking forever.
    let expiring = guard
        .reserve("sub-d", AgentKind::Sub, BudgetEstimate::new(0.01, 100))
        .expect("third sub-agent reservation");
    let expired = guard.expire_reservations_at(u64::MAX);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].id, expiring.id);
    assert_eq!(
        guard.reservation_status(&expiring.id),
        Some(ReservationStatus::Expired)
    );
    assert!(guard.active_reservations().is_empty());
    assert_eq!(guard.reserved_usd(), 0.0, "expired holds are returned");
}

// ---------------------------------------------------------------------------
// Engine Profile (P8): load the codex fixture and switch at the next boundary
// ---------------------------------------------------------------------------

fn codex_profile_value() -> Value {
    let path = workspace_root()
        .join("test")
        .join("profiles")
        .join("codex")
        .join("profile.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()))
}

fn profile_from(value: Value) -> EngineProfile {
    let profile: EngineProfile = serde_json::from_value(value).expect("profile must deserialize");
    validate_profile(&profile).expect("profile must pass mount validation");
    profile
}

#[test]
fn codex_profile_loads_and_switches_on_next_user_message() {
    let baseline = profile_from(codex_profile_value());
    assert_eq!(baseline.id, "codex");

    // A second, distinct profile made from the same fixture: only the identity
    // text changes, so the termination tool and every other contract stay
    // valid. This mirrors a real user switching engines mid-session.
    let mut switched_value = codex_profile_value();
    switched_value["id"] = json!("codex-mvp");
    switched_value["display_name"] = json!("Codex MVP Switch");
    let identity = switched_value["system_prompt_segments"]
        .as_array_mut()
        .expect("segments array")
        .iter_mut()
        .find(|segment| segment["id"] == json!("identity"))
        .expect("identity segment");
    identity["content"] = json!(format!(
        "{} MVP-SWITCH-MARKER",
        identity["content"].as_str().unwrap_or_default()
    ));
    let switched = profile_from(switched_value);

    let mut manager = ProfileManager::new(baseline);
    manager
        .request_switch(switched)
        .expect("valid profile must be queued");

    // Queueing is not activation: the running turn keeps the old profile.
    assert_eq!(manager.current().id, "codex");
    assert_eq!(
        manager.pending().map(|pending| pending.id.as_str()),
        Some("codex-mvp")
    );

    let trace = manager.apply_before_user_message(&prompt_context());
    assert_eq!(manager.current().id, "codex-mvp");
    assert!(manager.pending().is_none());
    assert_eq!(
        trace
            .events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>(),
        vec![ProfileEventKind::Switching, ProfileEventKind::Switched]
    );

    match &trace.outcome {
        SwitchOutcome::Switched {
            from,
            to,
            rules_selected,
        } => {
            assert_eq!((from.as_str(), to.as_str()), ("codex", "codex-mvp"));
            assert_eq!(rules_selected.profile_id, "codex-mvp");
        }
        other => panic!("expected a successful switch, got {other:?}"),
    }

    let assembled = trace
        .assembled
        .expect("successful switch assembles a prompt");
    assert!(assembled.system.contains("MVP-SWITCH-MARKER"));
    assert!(!assembled.system.contains("codex-mvp MVP-SWITCH-MARKER MVP"));
    assert!(assembled
        .tool_schemas
        .iter()
        .any(|tool| tool.name == "apply_patch"));
    // Tool schemas never leak into the system prompt (P8 contract).
    assert!(!assembled.system.contains("input_schema"));
}

// ---------------------------------------------------------------------------
// Approval (P9): always_ask and deny are structural under bypass
// ---------------------------------------------------------------------------

fn exec_rule(pattern: &str, decision: ExecDecision, tier: u8, priority: i64) -> ExecRule {
    ExecRule {
        pattern: pattern.to_owned(),
        decision,
        tier: Some(tier),
        priority: Some(priority),
        extra: Default::default(),
    }
}

fn capability_rule(
    capability: Capability,
    effect: RuleEffect,
    tier: u8,
    priority: i64,
) -> CapabilityRule {
    CapabilityRule {
        capability,
        match_pattern: None,
        exclude: None,
        effect,
        tier: Some(tier),
        priority: Some(priority),
        extra: Default::default(),
    }
}

fn command_request(id: &str, argv: &[&str]) -> ApprovalRequest {
    ApprovalRequest::new(
        "mvp-agent",
        id,
        ApprovalSubject::Command {
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: "C:/work/mvp-workspace".to_owned(),
            call_id: None,
        },
        "MVP approval request",
    )
}

struct CountingAnswerer {
    response: AnswererResponse,
    calls: AtomicUsize,
}

impl CountingAnswerer {
    fn new(response: AnswererResponse) -> Arc<Self> {
        Arc::new(Self {
            response,
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ApprovalAnswerer for CountingAnswerer {
    fn id(&self) -> &str {
        "mvp-ui"
    }

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.response.clone()
    }
}

#[test]
fn always_ask_and_deny_rules_cannot_be_bypassed() {
    let audit = Arc::new(MemoryAuditSink::new());

    // 1. `always_ask` keeps asking even with an allow rule and a session grant.
    let policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("cargo test", ExecDecision::Allow, 5, 0)],
        ..ApprovalPolicy::default()
    };
    let answerer = CountingAnswerer::new(AnswererResponse::Decision(
        ApprovalDecision::ApprovedForSession,
    ));
    let service = ApprovalService::with_answerers(policy, vec![answerer.clone()], audit.clone());
    let always_ask = command_request("mvp-always-1", &["cargo", "test"]).with_always_ask();

    let first = service.evaluate(&always_ask, &ApprovalContext::interactive(), &[]);
    assert_eq!(first.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(answerer.calls(), 1);
    assert_eq!(
        service.grant_store().len(),
        0,
        "always_ask must not create a persistent grant"
    );

    let second = service.evaluate(&always_ask, &ApprovalContext::interactive(), &[]);
    assert_eq!(second.outcome, ApprovalOutcome::AllowedOnce);
    assert_eq!(
        answerer.calls(),
        2,
        "always_ask must consult the answerer every time"
    );

    // 2. A capability deny rule wins over an allow rule even in bypass mode.
    let deny_policy = ApprovalPolicy {
        exec_rules: vec![exec_rule("*", ExecDecision::Allow, 5, 0)],
        capability_rules: vec![capability_rule(Capability::Shell, RuleEffect::Deny, 5, 0)],
        ..ApprovalPolicy::default()
    };
    let deny_answerer =
        CountingAnswerer::new(AnswererResponse::Decision(ApprovalDecision::Approved));
    let deny_service =
        ApprovalService::with_answerers(deny_policy, vec![deny_answerer.clone()], audit.clone());
    let bypass = ApprovalContext::interactive().with_permission_mode(PermissionMode::Bypass);

    let denied = deny_service.evaluate(
        &command_request("mvp-deny-1", &["cargo", "test"]),
        &bypass,
        &[],
    );
    assert_eq!(denied.outcome, ApprovalOutcome::Rejected);
    assert_eq!(
        deny_answerer.calls(),
        0,
        "bypass must never reach an answerer for a deny rule"
    );

    // The audit pair is complete and hash-bound for both decisions.
    let events = audit.events();
    assert!(events.len() >= 4, "asked/decided pairs must be audited");
    for pair in events.chunks(2) {
        if pair.len() == 2 {
            assert_eq!(pair[0].correlation_id, pair[1].correlation_id);
            assert_eq!(pair[0].args_hash, pair[1].args_hash);
        }
    }
}

// ---------------------------------------------------------------------------
// Recovery (P11): open claim -> settle -> idempotent
// ---------------------------------------------------------------------------

fn session_event(kind: &str, payload: Value) -> Event {
    Event::new_session(SESSION_ID, kind, payload).expect("construct session event")
}

#[test]
fn open_claim_is_recovered_and_orphans_are_settled_once() {
    let dir = TempDir::new().expect("temp dir");
    let store = SessionStore::open(dir.path()).expect("open session store");
    store
        .create_session(SessionMeta::new(
            SESSION_ID,
            "mvp-recovery-workspace",
            "C:/work/mvp-recovery-workspace",
        ))
        .expect("create session");
    let paths = SessionPaths::new(store.root(), SESSION_ID);

    store
        .append(session_event(
            "session/created",
            json!({
                "workspace_key": "mvp-recovery-workspace",
                "workspace_path": "C:/work/mvp-recovery-workspace",
            }),
        ))
        .expect("append session/created");

    let claims = ClaimStore::new(&paths);
    let opened = claims
        .open(TurnClaim::new(SESSION_ID, "turn-mvp", 3))
        .expect("open write-ahead claim");
    assert_eq!(opened.state, ClaimState::Open);

    store
        .append(session_event("turn/started", json!({"run_count": 3})).with_turn_id("turn-mvp"))
        .expect("append turn/started");
    store
        .append(
            session_event("step/started", json!({"round": 1}))
                .with_turn_id("turn-mvp")
                .with_step_id("step-mvp"),
        )
        .expect("append step/started");
    store
        .append(
            session_event(
                "tool/call",
                json!({"call_id": "call-mvp", "tool": "apply_patch"}),
            )
            .with_turn_id("turn-mvp")
            .with_step_id("step-mvp"),
        )
        .expect("append tool/call");

    let before = store.read_all(SESSION_ID).expect("log before recovery");
    let reports = RecoveryManager::recover(&store).expect("recover sessions");
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(report.session_id, SESSION_ID);
    assert_eq!(report.interrupted_steps, vec!["step-mvp".to_owned()]);
    assert_eq!(report.orphaned_calls, vec!["call-mvp".to_owned()]);
    assert_eq!(report.unmatched_actions, vec!["call-mvp".to_owned()]);
    assert_eq!(report.aborted_turns, vec!["turn-mvp".to_owned()]);
    assert!(report.approval_waiting_lost.is_empty());

    let after = store.read_all(SESSION_ID).expect("log after recovery");
    let appended = &after[before.len()..];
    let kinds: Vec<&str> = appended.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "session/resumed",
            "step/interrupted",
            "tool/result",
            "turn/aborted"
        ]
    );
    assert_eq!(appended[2].payload["status"], json!("error"));
    assert_eq!(appended[2].payload["code"], json!("interrupted"));

    let released = claims
        .read("turn-mvp")
        .expect("read claim")
        .expect("claim must remain on disk");
    assert_eq!(released.state, ClaimState::Released);
    assert!(claims.list_open().expect("list open claims").is_empty());

    // Second recovery must be a no-op (no duplicate settlement / no orphans).
    let snapshot = store.read_all(SESSION_ID).expect("snapshot");
    let second = RecoveryManager::recover(&store).expect("second recovery");
    assert!(second.is_empty());
    assert_eq!(store.read_all(SESSION_ID).expect("log"), snapshot);
}

// ---------------------------------------------------------------------------
// Compaction (P12): small prepare pass + byte-exact recall
// ---------------------------------------------------------------------------

fn exact_body(tag: &str) -> String {
    let mut body = String::new();
    for line in 0..240 {
        body.push_str(&format!(
            "{tag}-line-{line:03}: the cached prefix must be replayed verbatim\n"
        ));
    }
    body
}

fn assistant_call(call_id: &str, tool: &str) -> ModelMessage {
    ModelMessage {
        role: "assistant".to_owned(),
        content: String::new(),
        tool_calls: vec![ToolCall {
            call_id: call_id.to_owned(),
            name: tool.to_owned(),
            args: json!({}),
        }],
        tool_call_id: None,
    }
}

fn tool_result(call_id: &str, content: impl Into<String>) -> ModelMessage {
    ModelMessage {
        role: "tool".to_owned(),
        content: content.into(),
        tool_calls: Vec::new(),
        tool_call_id: Some(call_id.to_owned()),
    }
}

#[test]
fn small_context_prepare_offloads_and_recalls_exactly() {
    let dir = TempDir::new().expect("temp dir");
    let store = ArtifactStore::new(dir.path());

    // L0 exact offload with a deliberately tiny inline budget.
    let body = exact_body("l0");
    let mut input = ToolResultInput::new(
        SESSION_ID,
        "shell_exec",
        ToolResultStatus::Ok,
        OutputSafetyMode::Exact,
        &body,
    );
    input.inline_threshold_tokens = 32;
    let ingest = ingest_tool_result(&input, &store).expect("L0 ingest");
    assert!(ingest.offloaded, "large exact output must be offloaded");
    assert!(ingest.text().contains("artifact://"));
    let pointer_text = ingest
        .text()
        .split_whitespace()
        .find(|token| token.starts_with("artifact://"))
        .expect("pointer in preview");
    let pointer = parse_ref(pointer_text).expect("valid pointer");
    let recalled = store.recall(&pointer).expect("recall exact output");
    assert_eq!(
        recalled,
        body.as_bytes(),
        "exact output must be recallable byte-for-byte"
    );

    // L1 clears the oldest eligible tool pairs and leaves a recallable pointer.
    let mut messages = Vec::new();
    for index in 0..6 {
        let call_id = format!("call-{index}");
        messages.push(assistant_call(&call_id, "read_file"));
        messages.push(tool_result(&call_id, exact_body(&format!("l1-{index}"))));
    }
    let config = L1Config::default()
        .with_trigger_tokens(0)
        .with_keep_tool_pairs(1)
        .with_clear_at_least(0);
    let outcome =
        clear_old_tool_results(&messages, &store, SESSION_ID, &config).expect("L1 compaction");
    assert!(outcome.applied, "old tool pairs must be cleared");
    assert_eq!(outcome.cleared_calls.len(), 5);
    assert_eq!(outcome.kept_calls.len(), 1);
    for (call_id, artifact) in outcome.cleared_calls.iter().zip(&outcome.artifacts) {
        let index = messages
            .iter()
            .position(|message| message.tool_call_id.as_deref() == Some(call_id.as_str()))
            .expect("tool result message");
        assert!(
            outcome.messages[index]
                .content
                .contains(PERSISTED_OUTPUT_TAG),
            "cleared result must carry a persisted-output marker"
        );
        let original_index = call_id
            .strip_prefix("call-")
            .expect("fixture call id shape");
        let recalled = store.get_all(artifact).expect("recall L1 artifact");
        assert_eq!(
            recalled,
            exact_body(&format!("l1-{original_index}")).as_bytes()
        );
    }

    // Policy thresholds steer L1 before L2 and never compact too early.
    let policy = ContextPolicy::new(100_000, 10_000);
    assert_eq!(evaluate_policy(&policy, 53_999).action, PolicyAction::None);
    assert_eq!(
        evaluate_policy(&policy, 54_000).action,
        PolicyAction::ClearToolResults
    );
    assert_eq!(
        evaluate_policy(&policy, 63_000).action,
        PolicyAction::Summarize
    );
}

// ---------------------------------------------------------------------------
// Sandbox (P10, conditional): workspace-outside writes are denied
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod sandbox {
    use std::fs;
    use std::sync::Arc;
    use std::time::Duration;

    use witcode_sandbox::windows::{cleanup_workspace_acl_with_data_dir, WindowsSandboxProvider};
    use witcode_sandbox::{
        ExecutionWorld, SandboxError, SandboxMode, SandboxPolicy, SandboxProvider,
    };

    fn cmd(script: &str) -> Vec<String> {
        vec!["cmd.exe".to_owned(), "/c".to_owned(), script.to_owned()]
    }

    #[test]
    fn windows_workspace_write_denies_outside_write_or_reports_unavailable() {
        let scratch = super::scratch_root("sandbox");
        let data = scratch.join("data");
        let workspace = scratch.join("workspace");
        let outside = scratch.join("outside");
        fs::create_dir_all(&data).expect("sandbox data dir");
        fs::create_dir_all(&workspace).expect("workspace dir");
        fs::create_dir_all(&outside).expect("outside dir");

        let provider = WindowsSandboxProvider::with_data_dir(&data);
        let capabilities = provider.capabilities().clone();
        let ws = fs::canonicalize(&workspace).expect("canonical workspace");
        let outside_file = outside.join("escaped.txt");
        let inside_file = ws.join("inside.txt");
        let script = format!(
            "echo inside>{} & echo outside>{} & echo done",
            inside_file.display(),
            outside_file.display()
        );
        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, &ws);
        let world = ExecutionWorld::new(Arc::new(provider));

        if !capabilities.write_isolation {
            eprintln!(
                "[P13] sandbox skip: Windows provider unavailable: {:?}",
                capabilities.degraded_reasons
            );
            // The environment cannot enforce workspace writes; the product
            // must fail closed with a structured `Unavailable`, never spawn.
            let error = world
                .run(&cmd(&script), &policy, &ws, Duration::from_secs(10))
                .expect_err("unavailable provider must fail closed");
            match error {
                SandboxError::Unavailable { reasons, .. } => {
                    assert!(
                        !reasons.is_empty(),
                        "Unavailable must explain why it is unavailable"
                    );
                }
                other => panic!("expected Unavailable, got {other:?}"),
            }
            assert!(
                !outside_file.exists(),
                "unavailable provider must not spawn"
            );
            let _ = fs::remove_dir_all(&scratch);
            return;
        }

        let outcome = world
            .run(&cmd(&script), &policy, &ws, Duration::from_secs(20))
            .expect("confined execution");
        assert!(
            inside_file.exists(),
            "workspace write failed: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert!(
            !outside_file.exists(),
            "workspace escape succeeded: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert!(
            !outcome.stderr.trim().is_empty(),
            "outside write must fail with a denial message"
        );

        let report = cleanup_workspace_acl_with_data_dir(&ws, &data).expect("ACL cleanup");
        assert!(report.is_clean(), "ACL cleanup failed: {:?}", report.errors);
        let _ = fs::remove_dir_all(&scratch);
    }
}

//! P14-A partner core integration tests (decision 0016 §5-A).
//!
//! Covers projection order/truncation/hash/failure retention, strict result
//! validation, quorum/synthesis/dissent/blocking risks, broker de-duplication,
//! bounded parallelism, fallback attempts and budget pre-checks, plus registry
//! selection.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use witcode_core::events::Event;
use witcode_core::partner::{
    evaluate_quorum, project, synthetic_usage, validate_result, validate_result_detailed,
    ConsultBudget, ConsultEnvelope, ConsultRequest, ConsultScope, ConsultStatus, DecisionPoint,
    PartnerBroker, PartnerCaller, PartnerConsultResult, PartnerError, PartnerProfile,
    PartnerRegistry, PartnerRisk, PartnerVerdict, Projection, ProjectionBudget,
    ProjectionVerbosity, Quorum, RiskSeverity, SnapshotRef, TransportKind,
};

const DIGEST: &str = "sha256:snapshot-p14";
const SESSION: &str = "session-p14";

fn event(seq: u64, kind: &str, payload: Value) -> Event {
    Event::new_session(SESSION, kind, payload)
        .expect("event payload must be an object")
        .with_seq(seq)
}

fn profile(id: &str) -> PartnerProfile {
    PartnerProfile::new(id, format!("Partner {id}"), "mock-model")
        .with_tags(vec!["review".to_owned()])
        .with_max_tokens(8_000)
        .with_max_usd(1.0)
}

fn request(decision_point_id: &str) -> ConsultRequest {
    ConsultRequest {
        consult_id: uuid::Uuid::now_v7(),
        decision_point_id: decision_point_id.to_owned(),
        partner_id: "p1".to_owned(),
        question: "should we proceed?".to_owned(),
        snapshot: SnapshotRef {
            id: "snapshot-p14".to_owned(),
            digest: DIGEST.to_owned(),
        },
        scope: ConsultScope {
            paths: vec!["src/lib.rs".to_owned()],
            diff_ref: None,
            profile_digest: "engine-profile-digest".to_owned(),
        },
        deadline_ms: 1_000,
        budget: ConsultBudget {
            max_tokens: 100_000,
            max_usd: 10.0,
        },
    }
}

fn projection() -> Projection {
    let events = vec![
        event(
            1,
            "message/user",
            json!({"text": "please review the broker"}),
        ),
        event(
            2,
            "decision/recorded",
            json!({"what": "use a synchronous broker", "why": "no async runtime"}),
        ),
        event(
            3,
            "message/tool",
            json!({
                "call_id": "call-1",
                "name": "shell",
                "status": "error",
                "body": "command failed: access denied"
            }),
        ),
        event(
            4,
            "context/offloaded",
            json!({
                "layer": "L0",
                "tool": "shell",
                "artifacts": ["artifact://session-p14/aaaa#L1-L10"]
            }),
        ),
        event(
            5,
            "message/user",
            json!({"text": "the first approach failed"}),
        ),
        event(
            6,
            "message/assistant",
            json!({"text": "trying another route"}),
        ),
        event(7, "turn/completed", json!({"stop": "max_steps"})),
        event(
            8,
            "message/tool",
            json!({
                "call_id": "call-2",
                "name": "read_file",
                "status": "truncated",
                "body": "output clipped"
            }),
        ),
        event(
            9,
            "open_question/added",
            json!({"question": "which fallback should run first?"}),
        ),
        event(10, "message/user", json!({"text": "final context line"})),
        event(11, "message/assistant", json!({"text": "ready to decide"})),
    ];
    let decision_point = DecisionPoint::new("dp-fixture", "ship P14 partner core", "is it safe?")
        .with_constraints(vec![
            "no new dependencies".to_owned(),
            "no workspace writes".to_owned(),
        ])
        .with_anchor_seq(6)
        .with_window_radius(2)
        .with_open_questions(vec!["do we need a deep projection?".to_owned()]);
    project(
        &events,
        &decision_point,
        ProjectionVerbosity::Std,
        ProjectionBudget::default(),
    )
}

// ---------------------------------------------------------------------------
// Projection
// ---------------------------------------------------------------------------

#[test]
fn projection_orders_sections_and_carries_window_and_failure() {
    let projection = projection();
    let text = &projection.text;

    let headings = [
        "## Goal",
        "## Constraints",
        "## Recent decisions",
        "## Failed attempts",
        "## Context window",
        "## Artifacts",
        "## Open questions",
    ];
    let mut last = 0;
    for heading in headings {
        let position = text
            .find(heading)
            .unwrap_or_else(|| panic!("missing projection section {heading}: {text}"));
        assert!(position >= last, "section {heading} out of order: {text}");
        last = position;
    }

    assert!(text.contains("use a synchronous broker"));
    assert!(text.contains("shell failed (error)"));
    assert!(text.contains("artifact://session-p14/aaaa#L1-L10"));
    assert_eq!(
        projection
            .window
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>(),
        vec![4, 5, 6, 7, 8]
    );
    assert_eq!(projection.source_seq_range.start, 1);
    assert_eq!(projection.source_seq_range.end, 11);
    assert!(!projection.failed_attempts.is_empty());
    assert_eq!(projection.failed_attempts[0].tool.as_deref(), Some("shell"));
}

#[test]
fn projection_hard_truncates_but_keeps_failed_attempts() {
    let events = vec![
        event(
            1,
            "message/user",
            json!({"text": "a very long user message ".repeat(200)}),
        ),
        event(
            2,
            "message/tool",
            json!({
                "call_id": "call-1",
                "name": "shell",
                "status": "error",
                "body": "command failed: access denied"
            }),
        ),
    ];
    let decision_point = DecisionPoint::new("dp-tiny", "goal", "question")
        .with_constraints(vec!["constraint ".repeat(100)]);
    let budget = ProjectionBudget {
        min_tokens: 80,
        std_tokens: 80,
        deep_tokens: 80,
    };
    let projection = project(&events, &decision_point, ProjectionVerbosity::Min, budget);

    assert!(
        projection.tokens_estimated <= 80,
        "projection exceeded hard budget: {} tokens",
        projection.tokens_estimated
    );
    assert!(projection.truncated);
    assert!(projection.text.contains("## Failed attempts"));
    assert!(projection.text.contains("shell failed"));
}

#[test]
fn projection_hash_is_deterministic_and_deep_artifacts_have_excerpts() {
    let first = projection();
    let second = projection();
    assert_eq!(first.projection_hash, second.projection_hash);
    assert!(first.verify_hash());

    let mut tampered = first.clone();
    tampered.text.push('x');
    assert!(!tampered.verify_hash());

    let events = vec![
        event(
            1,
            "message/tool",
            json!({
                "call_id": "call-1",
                "name": "shell",
                "status": "ok",
                "body": "see artifact://session-p14/bbbb#L1-L2 for output"
            }),
        ),
        event(2, "message/user", json!({"text": "decide"})),
    ];
    let decision_point = DecisionPoint::new("dp-artifact", "goal", "question").with_anchor_seq(2);
    let min = project(
        &events,
        &decision_point,
        ProjectionVerbosity::Min,
        ProjectionBudget::default(),
    );
    let deep = project(
        &events,
        &decision_point,
        ProjectionVerbosity::Deep,
        ProjectionBudget::default(),
    );
    assert_eq!(min.artifacts.len(), 1);
    assert!(min.artifacts[0].excerpt.is_none());
    assert!(deep.artifacts[0].excerpt.is_some());
    assert_ne!(min.projection_hash, deep.projection_hash);
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn valid_result() -> Value {
    json!({
        "verdict": "approve",
        "guidance": "safe to proceed",
        "risks": [{
            "description": "minor race",
            "severity": "medium",
            "evidence": [{
                "path": "src/lib.rs",
                "start_line": 3,
                "end_line": 9,
                "snapshot_digest": DIGEST
            }]
        }],
        "confidence": 0.8,
        "assumptions": ["single process"],
        "blocking": false,
        "requested_info": []
    })
}

#[test]
fn validate_accepts_schema_and_rejects_bad_values() {
    let result = validate_result(&valid_result().to_string(), DIGEST).expect("valid result");
    assert_eq!(result.verdict, PartnerVerdict::Approve);
    assert_eq!(result.confidence, Some(0.8));

    let mut bad_verdict = valid_result();
    bad_verdict["verdict"] = json!("maybe");
    assert!(validate_result(&bad_verdict.to_string(), DIGEST).is_err());

    let mut bad_severity = valid_result();
    bad_severity["risks"][0]["severity"] = json!("critical");
    assert!(validate_result(&bad_severity.to_string(), DIGEST).is_err());

    let mut empty_guidance = valid_result();
    empty_guidance["guidance"] = json!("   ");
    assert!(validate_result(&empty_guidance.to_string(), DIGEST).is_err());

    let mut missing_risks = valid_result();
    missing_risks
        .as_object_mut()
        .expect("object")
        .remove("risks");
    assert!(validate_result(&missing_risks.to_string(), DIGEST).is_err());

    assert!(validate_result("not json", DIGEST).is_err());
    assert!(validate_result("[]", DIGEST).is_err());
}

#[test]
fn validate_rejects_stale_evidence_digest_and_reports_unknown_fields() {
    let mut stale = valid_result();
    stale["risks"][0]["evidence"][0]["snapshot_digest"] = json!("sha256:other");
    let error = validate_result(&stale.to_string(), DIGEST).expect_err("stale evidence");
    assert!(error.to_string().contains("does not match"));

    let mut extra = valid_result();
    extra["extra"] = json!(1);
    extra["risks"][0]["extra_risk"] = json!(2);
    extra["risks"][0]["evidence"][0]["extra_evidence"] = json!(3);
    let outcome = validate_result_detailed(&extra.to_string(), DIGEST).expect("tolerated");
    assert_eq!(outcome.warnings.len(), 3);
    assert!(validate_result(&extra.to_string(), DIGEST).is_ok());
}

// ---------------------------------------------------------------------------
// Quorum
// ---------------------------------------------------------------------------

fn ok_envelope(
    decision_point_id: &str,
    partner_id: &str,
    verdict: PartnerVerdict,
    guidance: &str,
) -> ConsultEnvelope {
    let profile = profile(partner_id);
    ConsultEnvelope::ok(
        request(decision_point_id),
        &profile,
        PartnerConsultResult::new(verdict, guidance),
        synthetic_usage(&profile),
    )
}

fn blocking_envelope(
    partner_id: &str,
    verdict: PartnerVerdict,
    guidance: &str,
    risk_description: &str,
    severity: RiskSeverity,
    blocking: bool,
) -> ConsultEnvelope {
    let profile = profile(partner_id);
    let mut result = PartnerConsultResult::new(verdict, guidance);
    result.risks.push(PartnerRisk {
        description: risk_description.to_owned(),
        severity,
        evidence: Vec::new(),
    });
    result.blocking = blocking;
    ConsultEnvelope::ok(
        request("dp-quorum"),
        &profile,
        result,
        synthetic_usage(&profile),
    )
}

#[test]
fn quorum_any_majority_all_and_dissent() {
    let any = evaluate_quorum(
        Quorum::any(),
        &[ok_envelope("dp-quorum", "a", PartnerVerdict::Approve, "go")],
    );
    assert!(any.quorum_met);
    assert_eq!(
        any.synthesis.expect("synthesis").verdict,
        PartnerVerdict::Approve
    );

    let panel = evaluate_quorum(
        Quorum::majority(),
        &[
            ok_envelope("dp-quorum", "a", PartnerVerdict::Approve, "go"),
            ok_envelope("dp-quorum", "b", PartnerVerdict::Approve, "go too"),
            ok_envelope("dp-quorum", "c", PartnerVerdict::Reject, "stop"),
        ],
    );
    assert!(panel.quorum_met);
    let synthesis = panel.synthesis.expect("synthesis");
    assert_eq!(synthesis.verdict, PartnerVerdict::Reject);
    assert_eq!(synthesis.guidance, "stop");
    assert_eq!(
        synthesis.dissent,
        vec!["go".to_owned(), "go too".to_owned()]
    );

    let timeout = ConsultEnvelope::synthetic(
        request("dp-quorum"),
        &profile("c"),
        ConsultStatus::Timeout,
        vec!["deadline".to_owned()],
    );
    let all = evaluate_quorum(
        Quorum::all(),
        &[
            ok_envelope("dp-quorum", "a", PartnerVerdict::Approve, "go"),
            timeout,
        ],
    );
    assert!(!all.quorum_met);
    assert_eq!(
        all.synthesis.expect("synthesis").verdict,
        PartnerVerdict::Approve
    );

    let empty = evaluate_quorum(Quorum::any(), &[]);
    assert!(!empty.quorum_met);
    assert!(empty.synthesis.is_none());
}

#[test]
fn synthesis_priority_and_blocking_risks() {
    let panel = evaluate_quorum(
        Quorum::any(),
        &[
            ok_envelope("dp-quorum", "a", PartnerVerdict::Approve, "go"),
            ok_envelope(
                "dp-quorum",
                "b",
                PartnerVerdict::InsufficientInfo,
                "need tests",
            ),
        ],
    );
    assert_eq!(
        panel.synthesis.expect("synthesis").verdict,
        PartnerVerdict::InsufficientInfo
    );

    let panel = evaluate_quorum(
        Quorum::any(),
        &[
            blocking_envelope(
                "a",
                PartnerVerdict::Approve,
                "go",
                "needs integration tests",
                RiskSeverity::Low,
                true,
            ),
            blocking_envelope(
                "b",
                PartnerVerdict::Conditional,
                "ship after tests",
                "possible data loss",
                RiskSeverity::High,
                false,
            ),
            blocking_envelope(
                "c",
                PartnerVerdict::Approve,
                "ok",
                "noise",
                RiskSeverity::Medium,
                false,
            ),
        ],
    );
    let synthesis = panel.synthesis.expect("synthesis");
    assert_eq!(synthesis.verdict, PartnerVerdict::Conditional);
    let risks: Vec<&str> = synthesis
        .blocking_risks
        .iter()
        .map(|risk| risk.description.as_str())
        .collect();
    assert!(risks.contains(&"needs integration tests"));
    assert!(risks.contains(&"possible data loss"));
    assert!(!risks.contains(&"noise"));
}

// ---------------------------------------------------------------------------
// Broker fakes
// ---------------------------------------------------------------------------

struct BlockingCaller {
    calls: AtomicUsize,
    started: Mutex<bool>,
    ready: Condvar,
    release: Mutex<bool>,
}

impl BlockingCaller {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            started: Mutex::new(false),
            ready: Condvar::new(),
            release: Mutex::new(false),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn wait_started(&self) {
        let mut started = self.started.lock().expect("started");
        while !*started {
            let (next, timeout) = self
                .ready
                .wait_timeout(started, Duration::from_secs(5))
                .expect("started wait");
            assert!(!timeout.timed_out(), "caller never started");
            started = next;
        }
    }

    fn release(&self) {
        *self.release.lock().expect("release") = true;
        self.ready.notify_all();
    }
}

impl PartnerCaller for BlockingCaller {
    fn consult(
        &self,
        profile: &PartnerProfile,
        request: &ConsultRequest,
        _projection: &Projection,
    ) -> Result<ConsultEnvelope, PartnerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.started.lock().expect("started") = true;
        self.ready.notify_all();

        let mut release = self.release.lock().expect("release");
        while !*release {
            release = self.ready.wait(release).expect("release wait");
        }
        Ok(ConsultEnvelope::ok(
            request.clone(),
            profile,
            PartnerConsultResult::new(PartnerVerdict::Approve, "ok"),
            synthetic_usage(profile),
        ))
    }
}

struct QueueCaller {
    calls: AtomicUsize,
    active: AtomicUsize,
    max_active: AtomicUsize,
}

impl QueueCaller {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
        }
    }
}

impl PartnerCaller for QueueCaller {
    fn consult(
        &self,
        profile: &PartnerProfile,
        request: &ConsultRequest,
        _projection: &Projection,
    ) -> Result<ConsultEnvelope, PartnerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(40));
        self.active.fetch_sub(1, Ordering::SeqCst);
        Ok(ConsultEnvelope::ok(
            request.clone(),
            profile,
            PartnerConsultResult::new(PartnerVerdict::Approve, "ok"),
            synthetic_usage(profile),
        ))
    }
}

enum Step {
    Timeout,
    Invalid(String),
    Unavailable,
    Ok(PartnerVerdict, &'static str),
}

struct ScriptedCaller {
    steps: Mutex<VecDeque<Step>>,
    calls: Mutex<Vec<String>>,
}

impl ScriptedCaller {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls").clone()
    }
}

impl PartnerCaller for ScriptedCaller {
    fn consult(
        &self,
        profile: &PartnerProfile,
        request: &ConsultRequest,
        _projection: &Projection,
    ) -> Result<ConsultEnvelope, PartnerError> {
        self.calls.lock().expect("calls").push(profile.id.clone());
        let step = self
            .steps
            .lock()
            .expect("steps")
            .pop_front()
            .expect("scripted step");
        match step {
            Step::Timeout => Ok(ConsultEnvelope::synthetic(
                request.clone(),
                profile,
                ConsultStatus::Timeout,
                vec!["deadline elapsed".to_owned()],
            )),
            Step::Invalid(message) => Ok(ConsultEnvelope::synthetic(
                request.clone(),
                profile,
                ConsultStatus::InvalidOutput,
                vec![message],
            )),
            Step::Unavailable => Err(PartnerError::Unavailable("transport down".to_owned())),
            Step::Ok(verdict, guidance) => Ok(ConsultEnvelope::ok(
                request.clone(),
                profile,
                PartnerConsultResult::new(verdict, guidance),
                synthetic_usage(profile),
            )),
        }
    }
}

struct CountingCaller {
    calls: AtomicUsize,
}

impl CountingCaller {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

impl PartnerCaller for CountingCaller {
    fn consult(
        &self,
        profile: &PartnerProfile,
        request: &ConsultRequest,
        _projection: &Projection,
    ) -> Result<ConsultEnvelope, PartnerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ConsultEnvelope::ok(
            request.clone(),
            profile,
            PartnerConsultResult::new(PartnerVerdict::Approve, "ok"),
            synthetic_usage(profile),
        ))
    }
}

// ---------------------------------------------------------------------------
// Broker
// ---------------------------------------------------------------------------

#[test]
fn broker_dedupes_concurrent_consults_for_one_decision_point() {
    let caller = Arc::new(BlockingCaller::new());
    let broker = PartnerBroker::new(caller.clone(), 2);
    let profiles = vec![profile("p1")];
    let projection = projection();

    let first_broker = broker.clone();
    let first_profiles = profiles.clone();
    let first_projection = projection.clone();
    let first = thread::spawn(move || {
        first_broker.consult(
            request("dp-dedupe"),
            &first_profiles,
            &first_projection,
            Quorum::any(),
        )
    });

    caller.wait_started();
    assert_eq!(broker.in_flight_count(), 1);

    let second_broker = broker.clone();
    let second_profiles = profiles.clone();
    let second_projection = projection.clone();
    let second = thread::spawn(move || {
        second_broker.consult(
            request("dp-dedupe"),
            &second_profiles,
            &second_projection,
            Quorum::any(),
        )
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while broker.waiting_count() == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        broker.waiting_count(),
        1,
        "second consult must be waiting on the in-flight panel"
    );
    assert_eq!(
        caller.calls(),
        1,
        "concurrent consult must be de-duplicated"
    );

    caller.release();
    let first_panel = first.join().expect("first thread");
    let second_panel = second.join().expect("second thread");

    assert_eq!(caller.calls(), 1);
    assert_eq!(first_panel, second_panel);
    assert_eq!(first_panel.envelopes.len(), 1);
    assert!(first_panel.quorum_met);
    assert_eq!(broker.waiting_count(), 0);
    assert_eq!(broker.in_flight_count(), 0);
}

#[test]
fn broker_queues_beyond_max_parallel_without_rejecting() {
    let caller = Arc::new(QueueCaller::new());
    let broker = PartnerBroker::new(caller.clone(), 2);
    let profiles = vec![profile("p1")];
    let projection = projection();

    let mut handles = Vec::new();
    for index in 0..5 {
        let broker = broker.clone();
        let profiles = profiles.clone();
        let projection = projection.clone();
        handles.push(thread::spawn(move || {
            broker.consult(
                request(&format!("dp-queue-{index}")),
                &profiles,
                &projection,
                Quorum::any(),
            )
        }));
    }

    let panels: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("queue thread"))
        .collect();

    assert_eq!(caller.calls.load(Ordering::SeqCst), 5);
    assert!(
        caller.max_active.load(Ordering::SeqCst) <= 2,
        "max_parallel was exceeded: {}",
        caller.max_active.load(Ordering::SeqCst)
    );
    assert!(panels.iter().all(|panel| panel.quorum_met));
}

#[test]
fn broker_falls_back_in_order_with_attempts_and_transport() {
    let caller = Arc::new(ScriptedCaller::new(vec![
        Step::Timeout,
        Step::Invalid("schema mismatch".to_owned()),
        Step::Unavailable,
        Step::Ok(PartnerVerdict::Approve, "safe"),
    ]));
    let broker = PartnerBroker::new(caller.clone(), 2);
    let profiles = vec![profile("p1"), profile("p2"), profile("p3"), profile("p4")];

    let panel = broker.consult(
        request("dp-fallback"),
        &profiles,
        &projection(),
        Quorum::any(),
    );

    assert_eq!(caller.calls(), vec!["p1", "p2", "p3", "p4"]);
    let statuses: Vec<ConsultStatus> = panel.envelopes.iter().map(|env| env.status).collect();
    assert_eq!(
        statuses,
        vec![
            ConsultStatus::Timeout,
            ConsultStatus::InvalidOutput,
            ConsultStatus::Unavailable,
            ConsultStatus::Ok
        ]
    );
    let attempts: Vec<u32> = panel.envelopes.iter().map(|env| env.attempt).collect();
    assert_eq!(attempts, vec![0, 1, 2, 3]);
    let transports: Vec<TransportKind> = panel.envelopes.iter().map(|env| env.transport).collect();
    assert_eq!(
        transports,
        vec![
            TransportKind::Primary,
            TransportKind::Fallback,
            TransportKind::Fallback,
            TransportKind::Fallback
        ]
    );
    assert_eq!(panel.envelopes[0].partner_id, "p1");
    assert_eq!(panel.envelopes[3].partner_id, "p4");
    assert!(panel.envelopes[0].validation_errors[0].contains("deadline"));
    assert!(panel.quorum_met);
    assert_eq!(
        panel.synthesis.expect("synthesis").verdict,
        PartnerVerdict::Approve
    );
}

#[test]
fn broker_budget_exhaustion_does_not_call_caller() {
    let caller = Arc::new(CountingCaller::new());
    let broker = PartnerBroker::new(caller.clone(), 2);
    let profiles = vec![
        profile("big").with_max_tokens(10_000),
        profile("small").with_max_tokens(50),
    ];
    let budget_request = request("dp-budget").with_budget(ConsultBudget {
        max_tokens: 100,
        max_usd: 1.0,
    });

    let panel = broker.consult(budget_request, &profiles, &projection(), Quorum::any());

    assert_eq!(caller.calls.load(Ordering::SeqCst), 1);
    assert_eq!(panel.envelopes[0].status, ConsultStatus::BudgetExhausted);
    assert_eq!(panel.envelopes[0].partner_id, "big");
    assert_eq!(panel.envelopes[1].status, ConsultStatus::Ok);
    assert_eq!(panel.envelopes[1].partner_id, "small");
    assert!(panel.quorum_met);

    let zero_budget = request("dp-budget-zero").with_budget(ConsultBudget {
        max_tokens: 0,
        max_usd: 1.0,
    });
    let panel = broker.consult(zero_budget, &profiles, &projection(), Quorum::any());
    assert!(panel
        .envelopes
        .iter()
        .all(|env| env.status == ConsultStatus::BudgetExhausted));
    assert!(!panel.quorum_met);
    assert_eq!(caller.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn broker_revalidates_ok_envelopes_from_callers() {
    struct StaleEvidenceCaller;

    impl PartnerCaller for StaleEvidenceCaller {
        fn consult(
            &self,
            profile: &PartnerProfile,
            request: &ConsultRequest,
            _projection: &Projection,
        ) -> Result<ConsultEnvelope, PartnerError> {
            let mut result = PartnerConsultResult::new(PartnerVerdict::Approve, "looks fine");
            result.risks.push(PartnerRisk {
                description: "stale".to_owned(),
                severity: RiskSeverity::High,
                evidence: vec![witcode_core::partner::EvidenceRef {
                    path: "src/lib.rs".to_owned(),
                    start_line: None,
                    end_line: None,
                    excerpt: None,
                    snapshot_digest: "sha256:stale".to_owned(),
                }],
            });
            Ok(ConsultEnvelope::ok(
                request.clone(),
                profile,
                result,
                synthetic_usage(profile),
            ))
        }
    }

    let broker = PartnerBroker::new(Arc::new(StaleEvidenceCaller), 1);
    let panel = broker.consult(
        request("dp-revalidate"),
        &[profile("p1")],
        &projection(),
        Quorum::any(),
    );
    assert_eq!(panel.envelopes.len(), 1);
    assert_eq!(panel.envelopes[0].status, ConsultStatus::InvalidOutput);
    assert!(panel.envelopes[0].result.is_none());
    assert!(panel.envelopes[0].validation_errors[0].contains("does not match"));
    assert!(!panel.quorum_met);
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

#[test]
fn registry_dedupes_filters_and_ranks() {
    let mut registry = PartnerRegistry::new();
    assert!(registry
        .register(
            profile("security")
                .with_description("security and code review")
                .with_tags(vec!["review".to_owned(), "security".to_owned()])
        )
        .is_none());
    registry.register(
        profile("reviewer")
            .with_description("plain review")
            .with_tags(vec!["review".to_owned()]),
    );
    registry.register(
        profile("designer")
            .with_description("ui design")
            .with_tags(vec!["ui".to_owned()]),
    );
    registry.register(profile("disabled").with_enabled(false));

    let old = registry.register(
        profile("reviewer")
            .with_description("replaced review")
            .with_tags(vec!["review".to_owned()])
            .with_enabled(false),
    );
    assert_eq!(old.expect("replaced").description, "plain review");
    assert_eq!(registry.len(), 4);

    let selected = registry.select(&["review".to_owned()], "");
    let ids: Vec<&str> = selected.iter().map(|profile| profile.id.as_str()).collect();
    assert_eq!(ids, vec!["security"]);

    let by_text = registry.select(&[], "security");
    let ids: Vec<&str> = by_text.iter().map(|profile| profile.id.as_str()).collect();
    assert_eq!(ids, vec!["security"]);

    let all_enabled = registry.select(&[], "");
    assert_eq!(all_enabled.len(), 2);
    assert!(all_enabled.iter().all(|profile| profile.enabled));
}

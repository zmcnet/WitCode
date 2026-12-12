//! P16-A: external runtime descriptors, detection, state arbitration, screen
//! rules, resumable session metadata and event-kind registration.
//!
//! Contract: `data/decisions/0018-p16-external-runtime.md` §1–§3、§6、§9-A.
//! The tests use only public APIs and `tempfile`; no process is spawned and
//! no network is touched.

use std::collections::BTreeMap;

use serde_json::{json, Value};
use tempfile::TempDir;

use witcode_core::agent_runtime::{
    arbitrate, detect, plan_resume, validate_descriptor, validate_session_ref,
    AgentRuntimeDescriptor, CompiledScreenManifest, ResumeKind, ResumeOutcome,
    ResumeUnavailableReason, RuntimeCapabilities, RuntimeSessionMeta, RuntimeSessionStore,
    RuntimeStatus, ScreenManifest, ScreenRule, StateArbiter, StateSignal, StateSource,
    UpsertOutcome, SESSIONS_FILE_NAME, SESSION_REF_PLACEHOLDER, VISIBLE_APPROVAL_RULE_ID,
};
use witcode_core::events::{DispatchMode, EventDomain, EventRegistry};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn descriptor_json() -> Value {
    json!({
        "id": "mock-agent",
        "display_name": "Mock Agent",
        "tags": ["test"],
        "detect": {
            "process_names": ["mock-agent", "node"],
            "env_hint": "MOCK_AGENT_SESSION"
        },
        "launch": {
            "argv": ["mock-agent", "--interactive"],
            "cwd": "workspace"
        },
        "resume": {
            "kind": "id",
            "argv_template": ["mock-agent", "--resume", "{session_ref}", "--tag={session_ref}"]
        },
        "state_sources": ["hook", "osc", "screen", "process"],
        "screen_manifest": {
            "version": "1",
            "rules": [
                {"id": "approval-visible", "pattern": "Approve\\?.*", "status": "blocked"},
                {"id": "working-spinner", "pattern": "Working", "status": "working"}
            ]
        },
        "transcript": {
            "adapter_id": "mock-jsonl",
            "format": "jsonl",
            "locate": "session_path"
        },
        "capabilities": {
            "can_prompt": true,
            "can_approve": false,
            "can_resume": true,
            "can_stream_transcript": true
        }
    })
}

fn descriptor_from(value: &Value) -> AgentRuntimeDescriptor {
    serde_json::from_value(value.clone()).expect("descriptor shape")
}

fn invalid_fields(value: &Value) -> Vec<String> {
    validate_descriptor(&descriptor_from(value))
        .expect_err("descriptor must be rejected")
        .diagnostics
        .into_iter()
        .map(|diagnostic| diagnostic.field)
        .collect()
}

fn signal(source: StateSource, status: RuntimeStatus, observed_at_ms: u64) -> StateSignal {
    StateSignal::new(source, status, observed_at_ms)
}

fn resume_descriptor(kind: ResumeKind) -> AgentRuntimeDescriptor {
    let kind = match kind {
        ResumeKind::Id => "id",
        ResumeKind::Path => "path",
    };
    descriptor_from(&json!({
        "id": "mock-agent",
        "detect": {"process_names": ["mock-agent"]},
        "launch": {"argv": ["mock-agent"], "cwd": "workspace"},
        "resume": {
            "kind": kind,
            "argv_template": ["mock-agent", "--resume", "{session_ref}", "--tag={session_ref}"]
        },
        "state_sources": ["screen", "process"],
        "capabilities": {
            "can_prompt": true,
            "can_approve": false,
            "can_resume": true,
            "can_stream_transcript": false
        }
    }))
}

fn meta(pane: &str, runtime: &str) -> RuntimeSessionMeta {
    RuntimeSessionMeta::new(runtime, "workspace-key", "C:/workspace", pane)
}

// ---------------------------------------------------------------------------
// descriptor validation / detect
// ---------------------------------------------------------------------------

#[test]
fn descriptor_contract_shape_is_valid() {
    let value = descriptor_json();
    let descriptor = descriptor_from(&value);
    assert!(descriptor.validate().is_ok());
    assert_eq!(descriptor.label(), "Mock Agent");
    assert_eq!(descriptor.launch.cwd, "workspace");
    assert_eq!(descriptor.state_sources.len(), 4);
    assert_eq!(
        descriptor.resume.as_ref().expect("resume").kind,
        ResumeKind::Id
    );
    assert!(descriptor
        .resume
        .as_ref()
        .expect("resume")
        .argv_template
        .contains(&SESSION_REF_PLACEHOLDER.to_owned()));
    assert_eq!(
        descriptor
            .transcript
            .as_ref()
            .expect("transcript")
            .adapter_id,
        "mock-jsonl"
    );
}

#[test]
fn descriptor_validation_collects_every_problem() {
    let mut value = descriptor_json();
    value["id"] = json!("Bad_ID");
    value["launch"]["argv"] = json!([]);
    value["launch"]["cwd"] = json!("home");
    value["resume"]["argv_template"] = json!(["mock-agent", "--resume"]);
    value["state_sources"] = json!(["hook", "hook"]);
    value["capabilities"]["can_resume"] = json!(false);

    let fields = invalid_fields(&value);
    for expected in [
        "id",
        "launch.argv",
        "launch.cwd",
        "resume.argv_template",
        "state_sources[1]",
        "capabilities.can_resume",
    ] {
        assert!(
            fields.iter().any(|field| field == expected),
            "fields: {fields:?}"
        );
    }
}

#[test]
fn descriptor_validation_rejects_empty_detect_and_bad_screen_rules() {
    let mut value = descriptor_json();
    value["detect"] = json!({"process_names": [], "env_hint": null});
    value["screen_manifest"] = json!({
        "version": "1",
        "rules": [
            {"id": "same", "pattern": "a", "status": "idle"},
            {"id": "same", "pattern": "(", "status": "working"}
        ]
    });

    let fields = invalid_fields(&value);
    assert!(fields.iter().any(|field| field == "detect"));
    assert!(fields
        .iter()
        .any(|field| field == "screen_manifest.rules[1].id"));
    assert!(fields
        .iter()
        .any(|field| field == "screen_manifest.rules[1].pattern"));
}

#[test]
fn descriptor_validation_requires_capability_consistency() {
    let mut value = descriptor_json();
    value["transcript"] = Value::Null;
    let fields = invalid_fields(&value);
    assert_eq!(
        fields,
        vec!["capabilities.can_stream_transcript".to_owned()]
    );

    let mut value = descriptor_json();
    value["resume"] = Value::Null;
    let fields = invalid_fields(&value);
    assert!(fields
        .iter()
        .any(|field| field == "capabilities.can_resume"));
}

#[test]
fn detect_matches_names_case_insensitively_and_env_hint_by_presence() {
    let descriptor = descriptor_from(&descriptor_json());
    let empty = BTreeMap::new();

    assert!(detect(&descriptor, &["MOCK-AGENT.EXE".to_owned()], &empty));
    assert!(detect(
        &descriptor,
        &[r"C:\tools\Mock-Agent.exe".to_owned()],
        &empty
    ));
    assert!(detect(&descriptor, &["NODE".to_owned()], &empty));
    assert!(!detect(&descriptor, &["other-agent".to_owned()], &empty));

    let env = BTreeMap::from([("mock_agent_session".to_owned(), String::new())]);
    assert!(detect(&descriptor, &[], &env));
    let other_env = BTreeMap::from([("OTHER".to_owned(), "1".to_owned())]);
    assert!(!detect(&descriptor, &[], &other_env));
}

// ---------------------------------------------------------------------------
// state arbitration
// ---------------------------------------------------------------------------

#[test]
fn arbitration_priority_beats_recency() {
    let signals = [
        signal(StateSource::Process, RuntimeStatus::Working, 9_000),
        signal(StateSource::Screen, RuntimeStatus::Blocked, 500),
        signal(StateSource::Hook, RuntimeStatus::Idle, 1),
    ];
    let decision = arbitrate(&signals, true, false);
    assert_eq!(decision.status, RuntimeStatus::Idle);
    assert_eq!(decision.source, StateSource::Hook);
    assert!(!decision.fallback);

    let screen_over_process = [
        signal(StateSource::Process, RuntimeStatus::Working, 9_000),
        signal(StateSource::Screen, RuntimeStatus::Blocked, 1).with_rule_id("approval-visible"),
    ];
    let decision = arbitrate(&screen_over_process, true, false);
    assert_eq!(decision.status, RuntimeStatus::Blocked);
    assert_eq!(decision.source, StateSource::Screen);
    assert_eq!(decision.rule_id.as_deref(), Some("approval-visible"));
}

#[test]
fn same_priority_uses_latest_signal() {
    let signals = [
        signal(StateSource::Hook, RuntimeStatus::Working, 10),
        signal(StateSource::Osc, RuntimeStatus::Idle, 20),
    ];
    let decision = arbitrate(&signals, true, false);
    assert_eq!(decision.status, RuntimeStatus::Idle);
    assert_eq!(decision.source, StateSource::Osc);

    let tied = [
        signal(StateSource::Hook, RuntimeStatus::Working, 10),
        signal(StateSource::Osc, RuntimeStatus::Idle, 10),
    ];
    let decision = arbitrate(&tied, true, false);
    assert_eq!(decision.status, RuntimeStatus::Working);
    assert_eq!(decision.source, StateSource::Hook);
}

#[test]
fn visible_approval_promotes_to_blocked() {
    let promoted = arbitrate(
        &[signal(StateSource::Process, RuntimeStatus::Working, 1)],
        true,
        true,
    );
    assert_eq!(promoted.status, RuntimeStatus::Blocked);
    assert_eq!(promoted.source, StateSource::Screen);
    assert_eq!(promoted.rule_id.as_deref(), Some(VISIBLE_APPROVAL_RULE_ID));
    assert!(!promoted.fallback);

    let no_signal = arbitrate(&[], false, true);
    assert_eq!(no_signal.status, RuntimeStatus::Blocked);
    assert_eq!(no_signal.source, StateSource::Screen);

    let already_blocked = arbitrate(
        &[signal(StateSource::Hook, RuntimeStatus::Blocked, 1)],
        true,
        true,
    );
    assert_eq!(already_blocked.source, StateSource::Hook);
    assert_ne!(
        already_blocked.rule_id.as_deref(),
        Some(VISIBLE_APPROVAL_RULE_ID)
    );
}

#[test]
fn fallback_is_idle_for_known_and_unknown_for_unidentified() {
    let known = arbitrate(&[], true, false);
    assert_eq!(known.status, RuntimeStatus::Idle);
    assert!(known.fallback);
    assert_eq!(known.source, StateSource::Process);

    let unknown = arbitrate(&[], false, false);
    assert_eq!(unknown.status, RuntimeStatus::Unknown);
    assert!(!unknown.fallback);
}

#[test]
fn idle_and_unknown_never_authorize_sending() {
    for status in [
        RuntimeStatus::Idle,
        RuntimeStatus::Unknown,
        RuntimeStatus::Working,
        RuntimeStatus::Blocked,
    ] {
        assert!(!status.permits_auto_send(), "status {status:?}");
    }
}

#[test]
fn arbiter_explain_reports_the_decision_chain() {
    let mut arbiter = StateArbiter::new();
    let first = arbiter.observe(&[], true, false, 1);
    assert_eq!(first.change.expect("first change").to, RuntimeStatus::Idle);

    let second = arbiter.observe(
        &[signal(StateSource::Screen, RuntimeStatus::Blocked, 2)
            .with_rule_id("approval-visible")
            .with_evidence("Approve? [y/N]")],
        true,
        false,
        2,
    );
    assert_eq!(
        second.change.expect("second change"),
        witcode_core::agent_runtime::StateChange {
            from: Some(RuntimeStatus::Idle),
            to: RuntimeStatus::Blocked,
        }
    );

    let third = arbiter.observe(
        &[signal(StateSource::Screen, RuntimeStatus::Blocked, 3)],
        true,
        false,
        3,
    );
    assert!(third.change.is_none());

    let explanation = arbiter.explain();
    assert!(explanation.contains("[1] source=process"));
    assert!(explanation.contains("[2] source=screen rule=approval-visible"));
    assert!(explanation.contains("evidence=\"Approve? [y/N]\""));
    assert!(explanation.contains("-> blocked"));
    assert!(arbiter.current().is_some());
}

// ---------------------------------------------------------------------------
// screen manifest
// ---------------------------------------------------------------------------

#[test]
fn screen_manifest_matches_first_rule_and_extracts_evidence() {
    let manifest = ScreenManifest {
        version: "1".to_owned(),
        rules: vec![
            ScreenRule {
                id: "approval-visible".to_owned(),
                pattern: r"Approve\?".to_owned(),
                status: RuntimeStatus::Blocked,
            },
            ScreenRule {
                id: "working".to_owned(),
                pattern: "Working".to_owned(),
                status: RuntimeStatus::Working,
            },
        ],
        signature: Some("sig".to_owned()),
    };
    let compiled = CompiledScreenManifest::compile(&manifest).expect("compile");
    assert_eq!(compiled.rule_count(), 2);
    assert_eq!(compiled.version(), "1");
    assert_eq!(compiled.signature(), Some("sig"));

    let signal = compiled
        .evaluate_screen("header\nApprove? [y/N]\nfooter", 42)
        .expect("match");
    assert_eq!(signal.source, StateSource::Screen);
    assert_eq!(signal.status, RuntimeStatus::Blocked);
    assert_eq!(signal.rule_id.as_deref(), Some("approval-visible"));
    assert_eq!(signal.evidence.as_deref(), Some("Approve? [y/N]"));
    assert_eq!(signal.observed_at_ms, 42);

    assert!(compiled.evaluate_screen("header\nfooter", 1).is_none());
}

#[test]
fn screen_manifest_rejects_invalid_rules() {
    let manifest = ScreenManifest {
        version: "1".to_owned(),
        rules: vec![
            ScreenRule {
                id: "same".to_owned(),
                pattern: "a".to_owned(),
                status: RuntimeStatus::Idle,
            },
            ScreenRule {
                id: "same".to_owned(),
                pattern: "(".to_owned(),
                status: RuntimeStatus::Working,
            },
        ],
        signature: None,
    };
    let error = CompiledScreenManifest::compile(&manifest).expect_err("invalid");
    let fields: Vec<&str> = error
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.field.as_str())
        .collect();
    assert!(fields.contains(&"screen_manifest.rules[1].id"));
    assert!(fields.contains(&"screen_manifest.rules[1].pattern"));
}

// ---------------------------------------------------------------------------
// session metadata / store / resume
// ---------------------------------------------------------------------------

#[test]
fn store_upsert_list_get_remove_and_reload() {
    let temp = TempDir::new().expect("tempdir");
    let data_root = temp.path().join("data");
    let mut store = RuntimeSessionStore::open(&data_root).expect("open");
    assert!(store.is_empty());
    assert!(store.path().ends_with(SESSIONS_FILE_NAME));

    assert_eq!(
        store.upsert(meta("pane-2", "mock-agent")).expect("upsert"),
        UpsertOutcome::Inserted
    );
    let pane1 = meta("pane-1", "mock-agent");
    assert_eq!(
        store.upsert(pane1.clone()).expect("upsert"),
        UpsertOutcome::Inserted
    );
    assert_eq!(
        store.upsert(pane1).expect("upsert"),
        UpsertOutcome::Unchanged
    );
    assert_eq!(store.len(), 2);
    let panes: Vec<&str> = store.list().map(|meta| meta.pane_id.as_str()).collect();
    assert_eq!(panes, vec!["pane-1", "pane-2"]);
    assert!(store.get("pane-2").is_some());
    assert!(store.path().exists());

    let mut reopened = RuntimeSessionStore::open(&data_root).expect("reopen");
    assert_eq!(reopened.len(), 2);
    assert_eq!(
        reopened.get("pane-1").expect("pane-1").runtime_id,
        "mock-agent"
    );

    assert!(reopened.remove("pane-1").expect("remove").is_some());
    assert!(reopened.remove("pane-1").expect("remove").is_none());
    assert!(RuntimeSessionStore::open(&data_root)
        .expect("reopen after remove")
        .get("pane-1")
        .is_none());
}

#[test]
fn pinned_occupant_is_not_replaced_by_another_runtime() {
    let temp = TempDir::new().expect("tempdir");
    let mut store = RuntimeSessionStore::open(temp.path().join("data")).expect("open");
    store
        .upsert(meta("pane-1", "mock-agent").with_pinned(true))
        .expect("upsert pinned");

    assert_eq!(
        store
            .upsert(meta("pane-1", "other-agent"))
            .expect("upsert blocked"),
        UpsertOutcome::RejectedPinned
    );
    assert_eq!(store.get("pane-1").expect("pane").runtime_id, "mock-agent");

    let mut same_runtime = meta("pane-1", "mock-agent");
    same_runtime.resume_argv = vec!["mock-agent".to_owned(), "resume".to_owned()];
    assert_eq!(
        store.upsert(same_runtime).expect("same runtime update"),
        UpsertOutcome::Updated
    );
    assert!(store.get("pane-1").expect("pane").pinned);

    assert!(store.set_pinned("pane-1", false).expect("unpin"));
    assert_eq!(
        store
            .upsert(meta("pane-1", "other-agent"))
            .expect("replace after unpin"),
        UpsertOutcome::Updated
    );
}

#[test]
fn resume_plan_expands_template_and_keeps_pin() {
    let descriptor = resume_descriptor(ResumeKind::Id);
    let meta = meta("pane-1", "mock-agent")
        .with_native_session_ref("abc-123")
        .with_pinned(true);

    let outcome = plan_resume(&descriptor, &meta);
    assert!(outcome.is_ready());
    let ResumeOutcome::Ready(plan) = outcome else {
        panic!("expected ready resume");
    };
    assert_eq!(
        plan.argv,
        vec!["mock-agent", "--resume", "abc-123", "--tag=abc-123"]
    );
    assert_eq!(plan.session_ref, "abc-123");
    assert_eq!(plan.kind, ResumeKind::Id);
    assert_eq!(plan.cwd, std::path::PathBuf::from("C:/workspace"));
    assert!(plan.pinned);
}

#[test]
fn invalid_or_missing_refs_keep_the_pane() {
    let temp = TempDir::new().expect("tempdir");
    let mut store = RuntimeSessionStore::open(temp.path().join("data")).expect("open");
    store.upsert(meta("pane-1", "mock-agent")).expect("upsert");
    let descriptor = resume_descriptor(ResumeKind::Id);

    let outcome = store
        .resume_for_pane(&descriptor, "pane-1")
        .expect("stored pane");
    assert_eq!(
        outcome.unavailable_reason(),
        Some(ResumeUnavailableReason::MissingSessionRef)
    );
    assert!(store.get("pane-1").is_some());

    store
        .set_native_session_ref("pane-1", Some("bad ref".to_owned()))
        .expect("store bad ref");
    let outcome = store
        .resume_for_pane(&descriptor, "pane-1")
        .expect("stored pane");
    assert_eq!(
        outcome.unavailable_reason(),
        Some(ResumeUnavailableReason::InvalidSessionRef)
    );
    assert!(store.get("pane-1").is_some());

    let mut mismatch = meta("pane-1", "other-agent");
    mismatch.native_session_ref = Some("abc".to_owned());
    assert_eq!(
        plan_resume(&descriptor, &mismatch).unavailable_reason(),
        Some(ResumeUnavailableReason::RuntimeMismatch)
    );
}

#[test]
fn path_refs_reject_traversal_and_invalid_ids_are_rejected() {
    assert!(validate_session_ref(ResumeKind::Path, "sessions/abc.jsonl").is_ok());
    assert!(validate_session_ref(ResumeKind::Path, "C:/sessions/abc.jsonl").is_ok());
    assert!(validate_session_ref(ResumeKind::Path, "../escape.jsonl").is_err());
    assert!(validate_session_ref(ResumeKind::Id, "bad ref").is_err());
    assert!(validate_session_ref(ResumeKind::Id, "").is_err());

    let descriptor = resume_descriptor(ResumeKind::Path);
    let meta = meta("pane-1", "mock-agent").with_native_session_ref("../escape.jsonl");
    assert_eq!(
        plan_resume(&descriptor, &meta).unavailable_reason(),
        Some(ResumeUnavailableReason::InvalidSessionRef)
    );
}

#[test]
fn runtime_without_resume_support_is_unavailable() {
    let mut descriptor = resume_descriptor(ResumeKind::Id);
    descriptor.resume = None;
    descriptor.capabilities = RuntimeCapabilities {
        can_prompt: true,
        can_approve: false,
        can_resume: false,
        can_stream_transcript: false,
    };
    let meta = meta("pane-1", "mock-agent").with_native_session_ref("abc");
    assert_eq!(
        plan_resume(&descriptor, &meta).unavailable_reason(),
        Some(ResumeUnavailableReason::NoResumeSupport)
    );
}

// ---------------------------------------------------------------------------
// event registry
// ---------------------------------------------------------------------------

#[test]
fn runtime_event_kinds_are_registered_as_session_emit() {
    let registry = EventRegistry::v1();
    assert_eq!(EventRegistry::RUNTIME_KINDS.len(), 7);
    assert_eq!(EventRegistry::P16_KINDS, EventRegistry::RUNTIME_KINDS);

    for kind in EventRegistry::RUNTIME_KINDS {
        let spec = registry.spec(kind).expect("runtime kind registered");
        assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
        assert_eq!(spec.mode, DispatchMode::Emit, "kind {kind}");
    }

    assert_eq!(EventRegistry::RUNTIME_STARTED, "runtime/started");
    assert_eq!(EventRegistry::RUNTIME_EXITED, "runtime/exited");
    assert_eq!(
        EventRegistry::RUNTIME_STATE_CHANGED,
        "runtime/state-changed"
    );
    assert_eq!(EventRegistry::RUNTIME_OUTPUT, "runtime/output");
    assert_eq!(EventRegistry::RUNTIME_SEND_BLOCKED, "runtime/send_blocked");
    assert_eq!(EventRegistry::RUNTIME_RESUMED, "runtime/resumed");
    assert_eq!(
        EventRegistry::RUNTIME_RESUME_UNAVAILABLE,
        "runtime/resume_unavailable"
    );
}

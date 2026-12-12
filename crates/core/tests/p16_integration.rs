//! P16 external-runtime fixture integration (decision 0018 §7-A/§7-D).
//!
//! These tests only exercise pure core logic: descriptor parsing/validation,
//! detect, screen rules, state arbitration and resume planning. They never
//! spawn a process, open a PTY or send text to an external agent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use witcode_core::agent_runtime::{
    arbitrate, detect, plan_resume, validate_session_ref, AgentRuntimeDescriptor, ResumeKind,
    ResumeOutcome, ResumeUnavailableReason, RuntimeSessionMeta, RuntimeSessionStore, RuntimeStatus,
    StateArbiter, StateSignal, StateSource, TranscriptFormat,
};

const FIXTURES: [&str; 3] = [
    "test/runtimes/claude-code/descriptor.json",
    "test/runtimes/codex/descriptor.json",
    "test/runtimes/generic/descriptor.json",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn load_descriptor(relative: &str) -> AgentRuntimeDescriptor {
    let path = repo_root().join(relative);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

#[test]
fn bundled_descriptors_parse_and_validate() {
    let mut ids = Vec::new();
    for relative in FIXTURES {
        let descriptor = load_descriptor(relative);
        descriptor
            .validate()
            .unwrap_or_else(|error| panic!("{} is invalid: {error:?}", descriptor.id));
        assert_eq!(
            descriptor.launch.cwd, "workspace",
            "{} must launch in the workspace",
            descriptor.id
        );
        ids.push(descriptor.id.clone());
    }
    ids.sort();
    assert_eq!(ids, vec!["claude-code", "codex", "generic"]);
}

#[test]
fn bundled_descriptors_declare_contract_capabilities() {
    for relative in FIXTURES {
        let descriptor = load_descriptor(relative);
        assert!(descriptor.capabilities.can_prompt, "{}", descriptor.id);
        assert_eq!(
            descriptor.capabilities.can_resume,
            descriptor.resume.is_some(),
            "{} resume capability must match the resume spec",
            descriptor.id
        );
        assert_eq!(
            descriptor.capabilities.can_stream_transcript,
            descriptor.transcript.is_some(),
            "{} transcript capability must match the transcript spec",
            descriptor.id
        );

        if let Some(transcript) = descriptor.transcript.as_ref() {
            assert_eq!(transcript.format, TranscriptFormat::Jsonl);
        }
        if let Some(resume) = descriptor.resume.as_ref() {
            assert!(
                resume
                    .argv_template
                    .iter()
                    .any(|argument| argument.contains("{session_ref}")),
                "{} resume template must include {{session_ref}}",
                descriptor.id
            );
        }
    }
}

#[test]
fn claude_code_screen_rules_recognize_blocked_and_working() {
    let descriptor = load_descriptor(FIXTURES[0]);
    let manifest = descriptor.screen_manifest.expect("screen manifest");
    let compiled = manifest.compile().expect("compile claude-code rules");

    let blocked = compiled
        .evaluate_screen("Do you want to proceed?\n", 10)
        .expect("blocked rule");
    assert_eq!(blocked.status, RuntimeStatus::Blocked);
    assert_eq!(blocked.rule_id.as_deref(), Some("visible-approval"));
    assert_eq!(blocked.source, StateSource::Screen);

    let working = compiled
        .evaluate_screen("Thinking about the next step", 20)
        .expect("working rule");
    assert_eq!(working.status, RuntimeStatus::Working);
    assert_eq!(working.rule_id.as_deref(), Some("busy-spinner"));

    assert!(compiled.evaluate_screen("[echo] plain text", 30).is_none());
}

#[test]
fn codex_screen_rules_recognize_approval_and_idle() {
    let descriptor = load_descriptor(FIXTURES[1]);
    let compiled = descriptor
        .screen_manifest
        .expect("screen manifest")
        .compile()
        .expect("compile codex rules");

    let blocked = compiled
        .evaluate_screen("Allow command?\n", 10)
        .expect("approval rule");
    assert_eq!(blocked.status, RuntimeStatus::Blocked);
    assert_eq!(blocked.rule_id.as_deref(), Some("approval-box"));

    let idle = compiled.evaluate_screen("> ", 20).expect("idle rule");
    assert_eq!(idle.status, RuntimeStatus::Idle);
    assert_eq!(idle.rule_id.as_deref(), Some("composer-idle"));
}

#[test]
fn generic_mock_screen_rules_follow_the_mock_protocol() {
    let descriptor = load_descriptor(FIXTURES[2]);
    let compiled = descriptor
        .screen_manifest
        .expect("screen manifest")
        .compile()
        .expect("compile generic rules");

    for (text, status, rule_id) in [
        ("[state] working\n", RuntimeStatus::Working, "mock-working"),
        ("[state] blocked\n", RuntimeStatus::Blocked, "mock-blocked"),
        ("[state] idle\n", RuntimeStatus::Idle, "mock-idle"),
    ] {
        let signal = compiled
            .evaluate_screen(text, 1)
            .unwrap_or_else(|| panic!("{rule_id} must match {text:?}"));
        assert_eq!(signal.status, status);
        assert_eq!(signal.rule_id.as_deref(), Some(rule_id));
        assert_eq!(signal.source, StateSource::Screen);
    }

    assert!(compiled.evaluate_screen("[echo] hello", 1).is_none());
}

#[test]
fn detect_matches_process_names_and_env_hints() {
    let generic = load_descriptor(FIXTURES[2]);
    let empty_env = BTreeMap::new();

    assert!(detect(
        &generic,
        &["C:\\tools\\Mock-Agent.EXE".to_owned()],
        &empty_env
    ));
    assert!(detect(&generic, &["mock-agent.cmd".to_owned()], &empty_env));
    assert!(!detect(&generic, &["claude.exe".to_owned()], &empty_env));

    let env = BTreeMap::from([("witcode_mock_agent".to_owned(), "1".to_owned())]);
    assert!(detect(&generic, &[], &env));

    let claude = load_descriptor(FIXTURES[0]);
    let env = BTreeMap::from([("CLAUDE_CODE_ENTRYPOINT".to_owned(), String::new())]);
    assert!(detect(&claude, &[], &env));
    assert!(!detect(&claude, &["generic".to_owned()], &BTreeMap::new()));
}

#[test]
fn arbitration_prefers_strong_sources_and_newest_signal() {
    let hook = StateSignal::new(StateSource::Hook, RuntimeStatus::Working, 10);
    let screen = StateSignal::new(StateSource::Screen, RuntimeStatus::Blocked, 100);
    let process = StateSignal::new(StateSource::Process, RuntimeStatus::Idle, 200);

    let decision = arbitrate(&[process.clone(), screen.clone(), hook], true, false);
    assert_eq!(decision.status, RuntimeStatus::Working);
    assert_eq!(decision.source, StateSource::Hook);
    assert!(!decision.fallback);

    let older_osc = StateSignal::new(StateSource::Osc, RuntimeStatus::Working, 10);
    let newer_hook = StateSignal::new(StateSource::Hook, RuntimeStatus::Blocked, 20);
    let decision = arbitrate(&[older_osc, newer_hook], true, false);
    assert_eq!(decision.status, RuntimeStatus::Blocked);
    assert_eq!(decision.source, StateSource::Hook);

    let decision = arbitrate(&[screen, process], true, false);
    assert_eq!(decision.status, RuntimeStatus::Blocked);
    assert_eq!(decision.source, StateSource::Screen);
}

#[test]
fn visible_approval_promotes_non_blocked_to_blocked() {
    let working = StateSignal::new(StateSource::Hook, RuntimeStatus::Working, 10);
    let decision = arbitrate(&[working], true, true);
    assert_eq!(decision.status, RuntimeStatus::Blocked);
    assert_eq!(decision.source, StateSource::Screen);
    assert_eq!(decision.rule_id.as_deref(), Some("visible-approval"));
    assert!(!decision.permits_auto_send());

    let already_blocked = StateSignal::new(StateSource::Screen, RuntimeStatus::Blocked, 10)
        .with_rule_id("mock-blocked");
    let decision = arbitrate(&[already_blocked], true, true);
    assert_eq!(decision.status, RuntimeStatus::Blocked);
    assert_eq!(decision.rule_id.as_deref(), Some("mock-blocked"));

    let decision = arbitrate(&[], true, true);
    assert_eq!(decision.status, RuntimeStatus::Blocked);
    assert_eq!(decision.rule_id.as_deref(), Some("visible-approval"));
}

#[test]
fn missing_signals_fall_back_to_idle_only_for_known_agents() {
    let decision = arbitrate(&[], true, false);
    assert_eq!(decision.status, RuntimeStatus::Idle);
    assert!(decision.fallback);
    assert!(!decision.permits_auto_send());

    let decision = arbitrate(&[], false, false);
    assert_eq!(decision.status, RuntimeStatus::Unknown);
    assert!(!decision.fallback);
    assert!(!decision.permits_auto_send());

    for status in [
        RuntimeStatus::Idle,
        RuntimeStatus::Working,
        RuntimeStatus::Blocked,
        RuntimeStatus::Unknown,
    ] {
        assert!(
            !status.permits_auto_send(),
            "{status:?} must never authorize sending text"
        );
    }
}

#[test]
fn arbiter_explains_the_decision_chain() {
    let mut arbiter = StateArbiter::new();
    assert!(arbiter.explain().is_empty());

    let first = arbiter.observe(
        &[StateSignal::new(
            StateSource::Hook,
            RuntimeStatus::Working,
            100,
        )],
        true,
        false,
        100,
    );
    assert_eq!(first.decision.status, RuntimeStatus::Working);
    let change = first.change.expect("first observation changes state");
    assert_eq!(change.from, None);
    assert_eq!(change.to, RuntimeStatus::Working);

    let second = arbiter.observe(
        &[
            StateSignal::new(StateSource::Screen, RuntimeStatus::Blocked, 200)
                .with_rule_id("mock-blocked")
                .with_evidence("[state] blocked"),
        ],
        true,
        false,
        200,
    );
    assert_eq!(second.decision.status, RuntimeStatus::Blocked);
    assert_eq!(
        second.change.expect("transition").from,
        Some(RuntimeStatus::Working)
    );

    let explain = arbiter.explain();
    assert!(explain.contains("source=hook"), "{explain}");
    assert!(explain.contains("source=screen"), "{explain}");
    assert!(explain.contains("rule=mock-blocked"), "{explain}");
    assert!(explain.contains("-> working"), "{explain}");
    assert!(explain.contains("-> blocked"), "{explain}");
}

#[test]
fn generic_resume_template_expands_the_session_ref() {
    let descriptor = load_descriptor(FIXTURES[2]);
    let meta = RuntimeSessionMeta::new("generic", "workspace-key", "C:/workspace", "pane-1")
        .with_native_session_ref("abc-123");

    let ResumeOutcome::Ready(plan) = plan_resume(&descriptor, &meta) else {
        panic!("expected a ready resume plan");
    };
    assert_eq!(
        plan.argv,
        vec!["mock-agent.cmd", "--resume", "abc-123"],
        "resume must substitute every placeholder"
    );
    assert_eq!(plan.kind, ResumeKind::Id);
    assert_eq!(plan.pane_id, "pane-1");
    assert_eq!(plan.workspace_key, "workspace-key");
}

#[test]
fn invalid_resume_refs_keep_the_pane_entry() {
    let temp = tempfile::TempDir::new().expect("tempdir");
    let mut store =
        RuntimeSessionStore::open(temp.path().join("data")).expect("open runtime session store");
    let descriptor = load_descriptor(FIXTURES[2]);
    let meta = RuntimeSessionMeta::new("generic", "workspace-key", "C:/workspace", "pane-1");
    store.upsert(meta).expect("insert pane");

    let outcome = store
        .resume_for_pane(&descriptor, "pane-1")
        .expect("stored pane");
    assert_eq!(
        outcome.unavailable_reason(),
        Some(ResumeUnavailableReason::MissingSessionRef)
    );
    assert!(
        store.get("pane-1").is_some(),
        "missing ref must keep the pane"
    );

    store
        .set_native_session_ref("pane-1", Some("forged ref with spaces".to_owned()))
        .expect("store forged ref");
    let outcome = store
        .resume_for_pane(&descriptor, "pane-1")
        .expect("stored pane");
    assert_eq!(
        outcome.unavailable_reason(),
        Some(ResumeUnavailableReason::InvalidSessionRef)
    );
    assert!(
        store.get("pane-1").is_some(),
        "invalid ref must keep the pane"
    );

    assert_eq!(
        validate_session_ref(ResumeKind::Id, "forged ref with spaces"),
        Err("session id ref contains an unsupported character")
    );
    assert!(validate_session_ref(ResumeKind::Id, "abc-123").is_ok());
    assert!(validate_session_ref(ResumeKind::Path, "../escape").is_err());
}

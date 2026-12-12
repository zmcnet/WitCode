//! P8-C 切换语义集成测试。
//!
//! 契约：`data/decisions/0008-p8-profile-contract.md` §5。
//!
//! 覆盖：入队不立即生效、下一个 user message 生效、失败回滚、重复请求
//! 覆盖 pending、无 pending 空操作、`rules-selected`、事件顺序与 payload、
//! 以及切换不触碰外部历史。

use pretty_assertions::assert_eq;
use serde_json::json;
use witcode_core::events::Event;
use witcode_core::profile::{
    validate_profile, EngineProfile, ProfileEventKind, ProfileManager, PromptContext,
    SwitchOutcome, SwitchRequest,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// 一个可通过挂载期校验的最小 Profile；每个 id 生成不同的 system 段与
/// 工具名，便于断言切换后确实使用了新 Profile。
fn profile_json(id: &str) -> serde_json::Value {
    json!({
        "id": id,
        "display_name": format!("Profile {id}"),
        "tags": ["test"],
        "description": "P8-C switch fixture",
        "source": "user",
        "system_prompt_segments": [{
            "id": format!("identity-{id}"),
            "priority": 10.0,
            "content": format!("You are {id}."),
            "source": "built-in",
            "source_digest": format!("sha256:{id}"),
            "activation": "always",
            "precedence": 5,
            "enforced": true,
            "injection_target": "system",
            "cache_hint": "stable"
        }],
        "tool_declarations": [{
            "name": format!("finish_{id}"),
            "description": "Finish the task.",
            "channel": "function_call",
            "signature": format!("finish_{id}({{answer}})"),
            "args": [{"name": "answer", "required": true}],
            "parser_ref": "parser.function_call.v1",
            "normalizer_ref": "normalizer.function_call.v1",
            "terminating": true,
            "input_schema": {
                "type": "object",
                "properties": {"answer": {"type": "string"}},
                "required": ["answer"]
            },
            "side_effect_scope": "none",
            "risk_level": "low",
            "read_only": true
        }],
        "loop_policy": {
            "max_rounds": 8,
            "termination": {
                "root": {"kind": "submit_signal", "signal": format!("finish_{id}")},
                "evaluate_on": "after_round",
                "reset_on": "run_start",
                "hard_guards": {
                    "max_rounds": 16,
                    "max_tokens": 100000,
                    "max_cost_usd": 1.0,
                    "max_wall_clock_ms": 60000
                }
            }
        },
        "approval_policy": {"mode": "on-request"},
        "persona": {"role": "test"}
    })
}

fn profile(id: &str) -> EngineProfile {
    let profile: EngineProfile =
        serde_json::from_value(profile_json(id)).expect("switch fixture must parse");
    validate_profile(&profile).expect("switch fixture must pass mount validation");
    profile
}

/// 解析成功但挂载校验失败（重复 segment id）的 Profile。
fn broken_profile(id: &str) -> EngineProfile {
    let mut value = profile_json(id);
    let duplicate = value["system_prompt_segments"][0].clone();
    value["system_prompt_segments"]
        .as_array_mut()
        .expect("segments array")
        .push(duplicate);
    serde_json::from_value(value).expect("broken fixture must still parse")
}

fn ctx() -> PromptContext {
    PromptContext {
        workspace_path: "C:/work/ws".to_owned(),
        workspace_key: "ws-key".to_owned(),
        now_rfc3339: "2026-12-07T00:00:00Z".to_owned(),
        budget_remaining: Some("90%".to_owned()),
        active_files: vec!["src/lib.rs".to_owned()],
        project_instructions: vec!["Follow AGENTS.md.".to_owned()],
    }
}

fn event_kinds(trace: &witcode_core::profile::ProfileSwitchTrace) -> Vec<ProfileEventKind> {
    trace.events.iter().map(|event| event.kind).collect()
}

// ---------------------------------------------------------------------------
// Queue and apply
// ---------------------------------------------------------------------------

#[test]
fn request_is_queued_and_applied_before_next_user_message() {
    let mut manager = ProfileManager::new(profile("alpha"));

    manager
        .request_switch(profile("beta"))
        .expect("valid profile must be accepted");

    // 入队不等于生效：执行中的 turn 仍使用旧 Profile。
    assert_eq!(manager.current().id, "alpha");
    assert_eq!(
        manager.pending().map(|pending| pending.id.as_str()),
        Some("beta")
    );

    let trace = manager.apply_before_user_message(&ctx());

    assert_eq!(manager.current().id, "beta");
    assert!(manager.pending().is_none());
    assert_eq!(
        event_kinds(&trace),
        vec![ProfileEventKind::Switching, ProfileEventKind::Switched]
    );

    match &trace.outcome {
        SwitchOutcome::Switched {
            from,
            to,
            rules_selected,
        } => {
            assert_eq!((from.as_str(), to.as_str()), ("alpha", "beta"));
            assert_eq!(rules_selected.profile_id, "beta");
            assert_eq!(rules_selected.selected.len(), 1);
            assert_eq!(rules_selected.selected[0].id, "identity-beta");
        }
        other => panic!("expected Switched, got {other:?}"),
    }

    let assembled = trace.assembled.expect("successful switch returns prompt");
    assert!(assembled.system.contains("You are beta."));
    assert_eq!(assembled.tool_schemas.len(), 1);
    assert_eq!(assembled.tool_schemas[0].name, "finish_beta");
}

#[test]
fn apply_without_pending_is_a_noop() {
    let mut manager = ProfileManager::new(profile("alpha"));

    let trace = manager.apply_before_user_message(&ctx());

    assert_eq!(trace.outcome, SwitchOutcome::None);
    assert!(trace.events.is_empty());
    assert!(trace.assembled.is_none());
    assert_eq!(manager.current().id, "alpha");
    assert!(manager.pending().is_none());
}

#[test]
fn repeated_request_overwrites_pending() {
    let mut manager = ProfileManager::new(profile("alpha"));

    manager
        .request_switch(profile("beta"))
        .expect("first request");
    manager
        .request_switch(profile("gamma"))
        .expect("second request");

    assert_eq!(
        manager.pending().map(|pending| pending.id.as_str()),
        Some("gamma")
    );

    let trace = manager.apply_before_user_message(&ctx());

    assert_eq!(manager.current().id, "gamma");
    assert!(manager.pending().is_none());

    let rules = trace.outcome.rules_selected().expect("switched rules");
    assert_eq!(rules.profile_id, "gamma");
    assert_eq!(rules.selected[0].id, "identity-gamma");

    for event in &trace.events {
        assert_eq!(event.from, "alpha");
        assert_eq!(event.to, "gamma");
    }
}

// ---------------------------------------------------------------------------
// Validation failure (request time)
// ---------------------------------------------------------------------------

#[test]
fn invalid_request_is_rejected_without_touching_current_or_pending() {
    let mut manager = ProfileManager::new(profile("alpha"));
    manager
        .request_switch(profile("beta"))
        .expect("valid profile must be accepted");

    let error = manager
        .request_switch(broken_profile("broken"))
        .expect_err("invalid profile must be rejected");
    assert!(error
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.reason.contains("duplicate segment id")));

    // 当前 Profile 与已有 pending 都不受失败请求影响。
    assert_eq!(manager.current().id, "alpha");
    assert_eq!(
        manager.pending().map(|pending| pending.id.as_str()),
        Some("beta")
    );

    manager.apply_before_user_message(&ctx());
    assert_eq!(manager.current().id, "beta");

    // 没有旧 pending 时，失败请求不会留下任何待切换项。
    let mut fresh = ProfileManager::new(profile("alpha"));
    assert!(fresh.request_switch(broken_profile("broken")).is_err());
    assert!(fresh.pending().is_none());
    assert_eq!(fresh.current().id, "alpha");
}

// ---------------------------------------------------------------------------
// Application failure and rollback
// ---------------------------------------------------------------------------

#[test]
fn failed_apply_rolls_back_and_emits_failed_event_after_switching() {
    let mut manager = ProfileManager::new(profile("alpha"));
    // 模拟 pending 队列被绕过校验写入（持久化恢复/被篡改）。
    manager.inject_pending_unchecked(broken_profile("broken"));

    let trace = manager.apply_before_user_message(&ctx());

    // 失败回滚：current 不变，pending 被消费。
    assert_eq!(manager.current().id, "alpha");
    assert!(manager.pending().is_none());
    assert!(trace.assembled.is_none());
    assert_eq!(
        event_kinds(&trace),
        vec![ProfileEventKind::Switching, ProfileEventKind::Failed]
    );

    let failed_event = &trace.events[1];
    assert_eq!(failed_event.from, "alpha");
    assert_eq!(failed_event.to, "broken");
    assert!(!failed_event.diagnostics.is_empty());
    assert!(failed_event
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.contains("duplicate segment id")));

    match &trace.outcome {
        SwitchOutcome::Failed {
            from,
            to,
            diagnostics,
        } => {
            assert_eq!((from.as_str(), to.as_str()), ("alpha", "broken"));
            assert_eq!(diagnostics, &failed_event.diagnostics);
        }
        other => panic!("expected Failed, got {other:?}"),
    }

    // pending 是一次性的：没有新的 request 时，下一个 user message 不再重试。
    let retry = manager.apply_before_user_message(&ctx());
    assert_eq!(retry.outcome, SwitchOutcome::None);
    assert!(retry.events.is_empty());
}

// ---------------------------------------------------------------------------
// Events and payloads
// ---------------------------------------------------------------------------

#[test]
fn switching_and_switched_events_carry_p2_payloads() {
    let mut manager = ProfileManager::new(profile("alpha"));
    manager
        .request_switch(profile("beta"))
        .expect("valid profile must be accepted");

    let trace = manager.apply_before_user_message(&ctx());

    assert_eq!(trace.events[0].kind, ProfileEventKind::Switching);
    assert_eq!(
        trace.events[0].payload(),
        json!({"from": "alpha", "to": "beta"})
    );
    assert_eq!(trace.events[1].kind, ProfileEventKind::Switched);
    assert_eq!(
        trace.events[1].payload(),
        json!({"from": "alpha", "to": "beta"})
    );
}

#[test]
fn failed_event_payload_includes_diagnostics() {
    let mut manager = ProfileManager::new(profile("alpha"));
    manager.inject_pending_unchecked(broken_profile("broken"));

    let trace = manager.apply_before_user_message(&ctx());
    let payload = trace.events[1].payload();

    assert_eq!(payload["from"], json!("alpha"));
    assert_eq!(payload["to"], json!("broken"));
    assert!(payload["diagnostics"]
        .as_array()
        .is_some_and(|diagnostics| !diagnostics.is_empty()));
}

// ---------------------------------------------------------------------------
// History is external and immutable
// ---------------------------------------------------------------------------

#[test]
fn switching_does_not_rewrite_external_history() {
    let history = vec![
        Event::new_session("session-1", "message/user", json!({"text": "hello"}))
            .expect("user event"),
        Event::new_session("session-1", "message/assistant", json!({"text": "working"}))
            .expect("assistant event"),
    ];
    let snapshot = history.clone();

    let mut manager = ProfileManager::new(profile("alpha"));
    manager
        .request_switch(profile("beta"))
        .expect("valid switch");
    let trace = manager.apply_before_user_message(&ctx());
    assert!(trace.outcome.rules_selected().is_some());

    // manager 不持有历史：外部事件切片逐字节保持不变。
    assert_eq!(history, snapshot);
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].kind, "message/user");
    assert_eq!(history[1].kind, "message/assistant");
}

// ---------------------------------------------------------------------------
// IPC shape
// ---------------------------------------------------------------------------

#[test]
fn switch_request_roundtrips_through_json() {
    let request = SwitchRequest::Apply(profile("beta"));

    let encoded = serde_json::to_value(&request).expect("request must serialize");
    assert!(encoded.get("apply").is_some());

    let decoded: SwitchRequest = serde_json::from_value(encoded).expect("request must deserialize");
    assert_eq!(decoded, request);
}

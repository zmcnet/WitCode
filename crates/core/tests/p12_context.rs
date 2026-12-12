//! P12-C: context policy, output safety and L0–L3 integration tests.
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §1–§5, §8 and
//! `data/SPEC-v2.md` §10.1–§10.3.
//!
//! The canonical transcript is never modified by these tests; every layer
//! returns a projection and the input vectors are compared before/after where
//! relevant. L0 uses the real content-addressed store so "exact" fidelity is
//! checked by recalling bytes, not by trusting the preview text.

use tempfile::TempDir;
use witcode_core::context::l1::{clear_old_tool_results, L1Config, PERSISTED_OUTPUT_TAG};
use witcode_core::context::l2::{apply_l2_with_settings, plan_l2, L2Outcome, L2Settings};
use witcode_core::context::l3::{
    rebuild_from_snapshot, FakeSnapshotProvider, SessionSnapshot, SnapshotDigest,
};
use witcode_core::context::offload::{
    classify_tool, ingest_tool_result, ToolCategory, ToolResultInput,
};
use witcode_core::context::output_safety::{
    prepare_tool_output, prepare_tool_output_with_limits, OutputSafetyLimits, OutputSafetyMode,
    ProtectionReason, ToolKind, ToolOutputContent,
};
use witcode_core::context::policy::{
    clear_at_least, evaluate_policy, hysteresis_threshold, PolicyAction, PolicyReason,
};
use witcode_core::context::summary::{
    ArtifactKind, ArtifactStatus, ArtifactSummary, ContextSummary, CoveredRange, DecisionSummary,
    FakeSummarizer, SummaryError, SummaryMessage, VerbatimItem,
};
use witcode_core::context::{
    estimate_text_tokens, ArtifactStore, CompactionSkipReason, ContextError, ContextPolicy,
    ContextState, Layer, ToolResultStatus,
};
use witcode_core::session::derive::{ModelMessage, ToolCall};

const SESSION: &str = "0199c0f0-0000-7000-8000-00000000e12d";

fn store() -> (TempDir, ArtifactStore) {
    let temp = tempfile::tempdir().expect("tempdir");
    let store = ArtifactStore::new(temp.path());
    (temp, store)
}

fn message(seq: u64, id: &str, role: &str, content: &str) -> SummaryMessage {
    SummaryMessage::new(seq, id, role, content)
}

/// Three user turns: (user, assistant, tool) x3.
fn three_turns() -> Vec<SummaryMessage> {
    vec![
        message(1, "m1", "user", "first request"),
        message(2, "m2", "assistant", "first answer"),
        message(3, "m3", "tool", "first result"),
        message(4, "m4", "user", "second request"),
        message(5, "m5", "assistant", "second answer"),
        message(6, "m6", "user", "third request"),
    ]
}

fn summary_for(covered: CoveredRange) -> ContextSummary {
    let mut summary = ContextSummary::new(covered, "finish P12 context work");
    summary
        .constraints
        .push("fail closed on compaction errors".to_owned());
    summary.decisions.push(DecisionSummary {
        what: "use artifact pointers".to_owned(),
        why: "exact output must stay recallable".to_owned(),
        alternatives: vec!["inline everything".to_owned()],
    });
    summary.artifacts.push(ArtifactSummary {
        r#ref: "crates/core/src/lib.rs".to_owned(),
        kind: ArtifactKind::File,
        status: ArtifactStatus::Modified,
        note: Some("edited".to_owned()),
    });
    summary.verbatim.push(VerbatimItem {
        label: "command".to_owned(),
        text: "cargo test -p witcode-core --test p12_context".to_owned(),
    });
    summary
}

fn assistant_call(call_id: &str, tool: &str) -> ModelMessage {
    ModelMessage {
        role: "assistant".to_owned(),
        content: String::new(),
        tool_calls: vec![ToolCall {
            call_id: call_id.to_owned(),
            name: tool.to_owned(),
            args: serde_json::json!({}),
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

/// Builds `count` assistant-call/tool-result pairs with `body_chars` of output.
fn tool_history(count: usize, body_chars: usize) -> Vec<ModelMessage> {
    let mut messages = Vec::with_capacity(count * 2);
    for index in 1..=count {
        let call_id = format!("call-{index}");
        messages.push(assistant_call(&call_id, "read_file"));
        let body = format!("result-{index} {} end-{index}\n", "x".repeat(body_chars));
        messages.push(tool_result(&call_id, body));
    }
    messages
}

// ---------------------------------------------------------------------------
// ContextPolicy: thresholds, hysteresis, cooldown, worthiness
// ---------------------------------------------------------------------------

#[test]
fn default_policy_matches_the_frozen_contract() {
    let policy = ContextPolicy::default();
    assert_eq!(policy.context_window, 128_000);
    assert_eq!(policy.max_output_tokens, 8_192);
    assert_eq!(policy.input_budget(), 119_808);
    assert_eq!(policy.inline_tool_result_tokens, 8_192);
    assert_eq!(policy.tool_clear_trigger_pct, 60);
    assert_eq!(policy.summary_trigger_pct, 70);
    assert_eq!(policy.keep_tool_pairs, 5);
    assert_eq!(policy.keep_recent_turns, 4);
    assert_eq!(policy.clear_at_least_tokens, 6_400);
    assert_eq!(policy.hysteresis_pct, 5);
    assert_eq!(policy.hysteresis_min_tokens, 4_096);
    assert_eq!(policy.cooldown_rounds, 2);
    assert_eq!(policy.target_pct, 70);
    policy.validate().expect("defaults are valid");
}

#[test]
fn policy_triggers_l1_before_l2_and_rebuilds_on_window_overflow() {
    let policy = ContextPolicy::new(100_000, 10_000);
    let input_budget = policy.input_budget();
    assert_eq!(input_budget, 90_000);
    assert_eq!(policy.tool_clear_trigger_tokens(), 54_000);
    assert_eq!(policy.summary_trigger_tokens(), 63_000);

    let below = evaluate_policy(&policy, 53_999);
    assert_eq!(below.action, PolicyAction::None);
    assert_eq!(below.reason, PolicyReason::BelowThreshold);

    let clear = evaluate_policy(&policy, 54_000);
    assert_eq!(clear.action, PolicyAction::ClearToolResults);
    assert_eq!(clear.layer(), Some(Layer::L1));
    assert_eq!(clear.reason, PolicyReason::ToolClearThreshold);

    let summarize = evaluate_policy(&policy, 63_000);
    assert_eq!(summarize.action, PolicyAction::Summarize);
    assert_eq!(summarize.layer(), Some(Layer::L2));

    let rebuild = evaluate_policy(&policy, input_budget + 1);
    assert_eq!(rebuild.action, PolicyAction::Rebuild);
    assert_eq!(rebuild.layer(), Some(Layer::L3));
    assert_eq!(rebuild.reason, PolicyReason::WindowExceeded);
}

#[test]
fn hysteresis_requires_growth_of_max_five_percent_or_4k() {
    let policy = ContextPolicy::new(100_000, 10_000);
    assert_eq!(hysteresis_threshold(&policy), 5_000);

    let mut state = ContextState::new();
    state.record_compaction(1, 54_000, Layer::L1, 0);

    // 4_999 tokens of growth is inside the band: no new compaction.
    let blocked = policy.evaluate(&state, 58_999);
    assert_eq!(blocked.action, PolicyAction::None);
    assert_eq!(blocked.reason, PolicyReason::Hysteresis);

    // Exactly the band width is enough to allow compaction again.
    let allowed = policy.evaluate(&state, 59_000);
    assert_eq!(allowed.action, PolicyAction::ClearToolResults);

    // A bigger window uses 5% of the window, not 5% of the input budget.
    let wide = ContextPolicy::new(400_000, 20_000);
    assert_eq!(hysteresis_threshold(&wide), 20_000);
    let mut wide_state = ContextState::new();
    wide_state.record_compaction(1, 100_000, Layer::L1, 0);
    assert!(wide_state.hysteresis_blocks(119_999, &wide));
    assert!(!wide_state.hysteresis_blocks(120_000, &wide));
}

#[test]
fn cooldown_suppresses_compaction_for_configured_rounds() {
    let policy = ContextPolicy::new(100_000, 10_000);
    let mut state = ContextState::new();
    state.record_compaction_with_policy(7, 60_000, Layer::L2, &policy);
    assert_eq!(state.cooldown_remaining, 2);
    assert_eq!(state.last_compaction_round, Some(7));
    assert_eq!(state.last_layer, Some(Layer::L2));

    for _ in 0..2 {
        let decision = policy.evaluate(&state, 80_000);
        assert_eq!(decision.action, PolicyAction::None);
        assert_eq!(decision.reason, PolicyReason::Cooldown);
        assert!(state.in_cooldown());
        state.tick_round();
    }
    assert!(!state.in_cooldown());

    let decision = policy.evaluate(&state, 80_000);
    assert_eq!(decision.action, PolicyAction::Summarize);
    assert_eq!(decision.reason, PolicyReason::SummaryThreshold);

    state.reset();
    assert_eq!(state, ContextState::new());
    assert!(!state.hysteresis_blocks(1_000_000, &policy));
}

#[test]
fn l1_worthiness_skips_cache_breaks_that_free_too_little() {
    let policy = ContextPolicy::new(128_000, 8_192);
    assert_eq!(clear_at_least(&policy), 6_400);

    let state = ContextState::new();
    assert!(!policy.should_clear_tools(&state, 80_000, 6_399));
    assert!(policy.should_clear_tools(&state, 80_000, 6_400));
    // The token trigger still gates the worthiness check.
    assert!(!policy.should_clear_tools(&state, 1_000, 100_000));

    let mut custom = ContextPolicy::new(128_000, 8_192);
    custom.clear_at_least_tokens = 20_000;
    assert_eq!(clear_at_least(&custom), 20_000);
    assert!(!custom.should_clear_tools(&state, 80_000, 19_999));

    let mut in_cooldown = ContextState::new();
    in_cooldown.record_compaction(1, 80_000, Layer::L1, 2);
    assert!(!policy.should_clear_tools(&in_cooldown, 100_000, 50_000));
}

#[test]
fn invalid_policies_are_rejected_not_clamped() {
    let zero_window = ContextPolicy {
        context_window: 0,
        ..ContextPolicy::default()
    };
    assert!(matches!(
        zero_window.validate(),
        Err(ContextError::InvalidPolicy(_))
    ));

    let output_equals_window = ContextPolicy {
        max_output_tokens: ContextPolicy::default().context_window,
        ..ContextPolicy::default()
    };
    assert!(output_equals_window.validate().is_err());

    let bad_l1_trigger = ContextPolicy {
        tool_clear_trigger_pct: 101,
        ..ContextPolicy::default()
    };
    assert!(bad_l1_trigger.validate().is_err());

    let bad_l2_trigger = ContextPolicy {
        summary_trigger_pct: 101,
        ..ContextPolicy::default()
    };
    assert!(bad_l2_trigger.validate().is_err());

    let bad_hysteresis = ContextPolicy {
        hysteresis_pct: 101,
        ..ContextPolicy::default()
    };
    assert!(bad_hysteresis.validate().is_err());

    let bad_target = ContextPolicy {
        target_pct: 101,
        ..ContextPolicy::default()
    };
    assert!(bad_target.validate().is_err());
}

#[test]
fn token_estimation_is_deterministic_ceil_four_chars() {
    assert_eq!(estimate_text_tokens(""), 0);
    assert_eq!(estimate_text_tokens("a"), 1);
    assert_eq!(estimate_text_tokens("abcd"), 1);
    assert_eq!(estimate_text_tokens("abcde"), 2);
    assert_eq!(estimate_text_tokens("错误文本"), 1);
    assert_eq!(estimate_text_tokens("错误文本x"), 2);
}

// ---------------------------------------------------------------------------
// L0 output safety
// ---------------------------------------------------------------------------

#[test]
fn l0_exact_offloads_full_output_and_keeps_head_tail() {
    let (_temp, store) = store();
    let text: String = (1..=1_000)
        .map(|index| format!("line-{index:04}\n"))
        .collect();
    let content = ToolOutputContent::ok(SESSION, "read_file", text.clone());
    let limits = OutputSafetyLimits {
        inline_chars: 256,
        exact_head_lines: 3,
        exact_tail_lines: 2,
        ..OutputSafetyLimits::default()
    };

    let prepared = prepare_tool_output_with_limits(
        OutputSafetyMode::Exact,
        ToolKind::ReadFile,
        &content,
        &store,
        limits,
    )
    .expect("exact prepare");

    assert!(prepared.truncated);
    assert_eq!(prepared.artifact_refs.len(), 1);
    assert!(prepared.text.contains("line-0001"));
    assert!(prepared.text.contains("line-1000"));
    assert!(
        prepared.text.contains("omitted"),
        "preview must mark elided content"
    );
    assert!(prepared.text.contains("artifact://"));
    assert!(!prepared.text.contains("line-0500"));

    let recalled = store.recall(&prepared.artifact_refs[0]).expect("recall");
    assert_eq!(recalled, text.as_bytes());
    // Projection-only: the input observation is unchanged.
    assert_eq!(content.text, text);
}

#[test]
fn l0_output_below_the_budget_is_untouched_in_every_mode() {
    let (_temp, store) = store();
    let text = "small enough\n";
    let content = ToolOutputContent::ok(SESSION, "read_file", text);
    for mode in [
        OutputSafetyMode::Exact,
        OutputSafetyMode::Compact,
        OutputSafetyMode::Passthrough,
    ] {
        let prepared =
            prepare_tool_output(mode, ToolKind::ReadFile, &content, &store).expect("prepare");
        assert_eq!(prepared.text, text, "{mode}");
        assert!(!prepared.truncated, "{mode}");
        assert!(prepared.artifact_refs.is_empty(), "{mode}");
    }
}

#[test]
fn l0_compact_differs_by_tool_and_passthrough_never_compacts() {
    let (_temp, store) = store();
    let text: String = (1..=200).map(|index| format!("row-{index:03}\n")).collect();
    let content = ToolOutputContent::ok(SESSION, "shell", text.clone())
        .with_target("cargo test -p witcode-core")
        .with_exit_code(101);
    let limits = OutputSafetyLimits {
        inline_chars: 128,
        compact_head_lines: 2,
        compact_tail_lines: 3,
        ..OutputSafetyLimits::default()
    };

    let compact = prepare_tool_output_with_limits(
        OutputSafetyMode::Compact,
        ToolKind::Shell,
        &content,
        &store,
        limits,
    )
    .expect("compact");
    assert!(compact.truncated);
    assert_eq!(compact.artifact_refs.len(), 1);
    assert!(compact.text.contains("exit_code=101"));
    assert!(compact.text.contains("command: cargo test -p witcode-core"));
    assert!(compact.text.contains("row-200"));
    assert!(compact.text.contains("artifact://"));

    let passthrough = prepare_tool_output_with_limits(
        OutputSafetyMode::Passthrough,
        ToolKind::Shell,
        &content,
        &store,
        limits,
    )
    .expect("passthrough");
    assert_eq!(passthrough.text, text);
    assert!(!passthrough.truncated);
    assert!(passthrough.artifact_refs.is_empty());

    // `exact` keeps character head/tail without a tool-specific summary.
    let exact = prepare_tool_output_with_limits(
        OutputSafetyMode::Exact,
        ToolKind::Shell,
        &content,
        &store,
        limits,
    )
    .expect("exact");
    assert!(exact.text.contains("head/tail preview"));
    assert!(!exact.text.contains("exit_code=101"));
}

#[test]
fn l0_compact_read_file_keeps_path_line_count_and_hash() {
    let (_temp, store) = store();
    let text: String = (1..=50)
        .map(|index| format!("fn f{index}() {{}}\n"))
        .collect();
    let content =
        ToolOutputContent::ok(SESSION, "read_file", text.clone()).with_target("src/lib.rs");
    let limits = OutputSafetyLimits {
        inline_chars: 16,
        compact_head_lines: 1,
        compact_tail_lines: 1,
        ..OutputSafetyLimits::default()
    };
    let prepared = prepare_tool_output_with_limits(
        OutputSafetyMode::Compact,
        ToolKind::ReadFile,
        &content,
        &store,
        limits,
    )
    .expect("prepare");

    assert!(prepared.text.contains("[read_file summary: 50 lines"));
    assert!(prepared.text.contains("path: src/lib.rs"));
    assert!(prepared.text.contains("fn f1()"));
    assert!(prepared.text.contains("fn f50()"));
    assert_eq!(
        store.recall(&prepared.artifact_refs[0]).unwrap(),
        text.as_bytes()
    );
}

#[test]
fn l0_failed_output_keeps_error_segments_not_a_pure_pointer() {
    let (_temp, store) = store();
    let mut text = String::new();
    for index in 1..=300 {
        text.push_str(&format!("noise {index}\n"));
    }
    text.push_str("error[E0433]: failed to resolve: use of undeclared crate `x`\n");
    text.push_str("  --> crates/core/src/lib.rs:42:9\n");
    text.push_str("thread 'main' panicked at 'boom'\n");

    let content = ToolOutputContent::error(SESSION, "shell", text.clone()).with_exit_code(101);
    let limits = OutputSafetyLimits {
        inline_chars: 64,
        ..OutputSafetyLimits::default()
    };
    for mode in [OutputSafetyMode::Exact, OutputSafetyMode::Compact] {
        let prepared =
            prepare_tool_output_with_limits(mode, ToolKind::Shell, &content, &store, limits)
                .expect("prepare");

        assert!(prepared.truncated, "{mode}");
        assert_eq!(prepared.artifact_refs.len(), 1, "{mode}");
        assert!(prepared.text.contains("[failed output"), "{mode}");
        assert!(prepared.text.contains("error[E0433]"), "{mode}");
        assert!(
            prepared.text.contains("crates/core/src/lib.rs:42:9"),
            "{mode}"
        );
        assert!(prepared.text.contains("panicked at 'boom'"), "{mode}");
        // Not a pure pointer: there is inline context before the pointer line.
        let before_pointer = prepared.text.split("artifact://").next().unwrap();
        assert!(before_pointer.lines().count() > 3, "{mode}");
        assert_eq!(
            store.recall(&prepared.artifact_refs[0]).unwrap(),
            text.as_bytes(),
            "{mode}"
        );
    }
}

#[test]
fn l0_excluded_classes_are_never_automatically_compacted() {
    let (_temp, store) = store();
    let text = "sensitive payload\n".repeat(200);
    let limits = OutputSafetyLimits {
        inline_chars: 16,
        ..OutputSafetyLimits::default()
    };

    let cases = [
        ("approval_gate", ProtectionReason::ApprovalSummary),
        ("user_instruction", ProtectionReason::UserInstruction),
        ("partner_conclusion", ProtectionReason::PartnerConclusion),
        ("subagent_conclusion", ProtectionReason::PartnerConclusion),
    ];
    for (tool, expected) in cases {
        let content = ToolOutputContent::ok(SESSION, tool, text.clone());
        assert_eq!(content.protection(), Some(expected), "{tool}");
        for mode in [OutputSafetyMode::Exact, OutputSafetyMode::Compact] {
            let prepared =
                prepare_tool_output_with_limits(mode, ToolKind::Generic, &content, &store, limits)
                    .expect("prepare");
            assert_eq!(prepared.text, text, "{tool}/{mode}");
            assert!(!prepared.truncated, "{tool}/{mode}");
            assert!(prepared.artifact_refs.is_empty(), "{tool}/{mode}");
        }
    }

    let failed = ToolOutputContent::error(SESSION, "read_file", "Error: missing file\n");
    assert_eq!(failed.protection(), Some(ProtectionReason::ErrorOrStack));
    let stack = ToolOutputContent::ok(
        SESSION,
        "read_file",
        "thread 'main' panicked at src/main.rs:1\n",
    );
    assert_eq!(stack.protection(), Some(ProtectionReason::ErrorOrStack));
}

#[test]
fn l0_unknown_tool_declaration_defaults_to_exact() {
    assert_eq!(
        OutputSafetyMode::from_declaration("lossy?"),
        OutputSafetyMode::Exact
    );
    assert_eq!(
        OutputSafetyMode::from_declaration("compact"),
        OutputSafetyMode::Compact
    );
    assert_eq!(
        OutputSafetyMode::from_declaration("Passthrough"),
        OutputSafetyMode::Passthrough
    );
    assert_eq!(ToolKind::from_tool_name("read_file"), ToolKind::ReadFile);
    assert_eq!(ToolKind::from_tool_name("mcp_github.issue"), ToolKind::Mcp);
    assert_eq!(ToolKind::from_tool_name("unknown_tool"), ToolKind::Generic);
}

#[test]
fn l0_ingest_uses_token_budget_and_recalls_full_output() {
    let (_temp, store) = store();
    let text: String = (1..=500).map(|index| format!("out-{index:04}\n")).collect();
    let input = ToolResultInput::new(
        SESSION,
        "shell",
        ToolResultStatus::Ok,
        OutputSafetyMode::Compact,
        &text,
    )
    .with_target("cargo test")
    .with_exit_code(101)
    .with_threshold(10);

    let outcome = ingest_tool_result(&input, &store).expect("ingest");
    assert_eq!(outcome.category, ToolCategory::Shell);
    assert_eq!(outcome.mode, OutputSafetyMode::Compact);
    assert_eq!(outcome.status, ToolResultStatus::Ok);
    assert!(outcome.offloaded);
    assert!(outcome.tokens_before > outcome.tokens_after);
    assert!(outcome.tokens_saved() > 0);
    assert!(outcome.text().contains("exit_code=101"));
    assert!(outcome.text().contains("out-0500"));
    assert_eq!(outcome.artifacts().len(), 1);
    assert_eq!(
        store.recall(&outcome.artifacts()[0]).unwrap(),
        text.as_bytes()
    );
}

#[test]
fn l0_ingest_leaves_under_budget_and_passthrough_untouched() {
    let (_temp, store) = store();
    let text = "short output\n";
    let under = ToolResultInput::ok(SESSION, "read_file", text).with_threshold(1_000);
    let outcome = ingest_tool_result(&under, &store).expect("under budget");
    assert!(!outcome.offloaded);
    assert_eq!(outcome.text(), text);
    assert!(outcome.artifacts().is_empty());

    let large = "base64 ".repeat(1_000);
    let passthrough = ToolResultInput::new(
        SESSION,
        "screenshot",
        ToolResultStatus::Ok,
        OutputSafetyMode::Passthrough,
        &large,
    )
    .with_threshold(1);
    let outcome = ingest_tool_result(&passthrough, &store).expect("passthrough");
    assert!(!outcome.offloaded);
    assert_eq!(outcome.text(), large);
    assert!(outcome.artifacts().is_empty());
}

#[test]
fn l0_ingest_keeps_failed_output_segments() {
    let (_temp, store) = store();
    let mut text = "noise\n".repeat(1_000);
    text.push_str("error[E0433]: failed to resolve `witcode_core`\n");
    text.push_str("  --> crates/core/src/lib.rs:10:5\n");
    let input = ToolResultInput::error(SESSION, "shell", &text).with_threshold(10);

    let outcome = ingest_tool_result(&input, &store).expect("ingest");
    assert!(outcome.offloaded);
    assert_eq!(outcome.status, ToolResultStatus::Error);
    assert!(outcome.text().contains("error[E0433]"));
    assert!(outcome.text().contains("crates/core/src/lib.rs:10:5"));
    assert!(outcome.text().contains("artifact://"));
    assert_eq!(
        store.recall(&outcome.artifacts()[0]).unwrap(),
        text.as_bytes()
    );
}

#[test]
fn l0_classification_covers_specialized_and_unknown_tools() {
    assert_eq!(classify_tool("read_text_file"), ToolCategory::ReadFile);
    assert_eq!(classify_tool("shell_exec"), ToolCategory::Shell);
    assert_eq!(classify_tool("grep_search"), ToolCategory::Search);
    assert_eq!(classify_tool("web_fetch"), ToolCategory::Web);
    assert_eq!(classify_tool("mcp_github.issue"), ToolCategory::Mcp);
    assert_eq!(classify_tool("do_something_else"), ToolCategory::Generic);
}

// ---------------------------------------------------------------------------
// L1: clear old paired tool results
// ---------------------------------------------------------------------------

#[test]
fn l1_clears_oldest_pairs_but_keeps_recent_pairs_and_pairing() {
    let (_temp, store) = store();
    let messages = tool_history(8, 1_200);
    let original = messages.clone();
    let config = L1Config::from_policy(&ContextPolicy::default())
        .with_keep_tool_pairs(2)
        .with_trigger_tokens(0)
        .with_clear_at_least(100);

    let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("clear");
    assert!(outcome.applied);
    assert!(outcome.skipped_reason.is_none());
    assert_eq!(
        outcome
            .cleared_calls
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["call-1", "call-2", "call-3", "call-4", "call-5", "call-6"]
    );
    assert_eq!(
        outcome
            .kept_calls
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["call-7", "call-8"]
    );
    assert_eq!(outcome.artifacts.len(), 6);
    assert!(outcome.tokens_saved > 0);
    assert_eq!(outcome.messages.len(), original.len());

    // Assistant tool calls are never removed; only result bodies change.
    for (index, message) in original.iter().enumerate() {
        if message.role == "assistant" {
            assert_eq!(outcome.messages[index], *message);
        }
    }
    for pair in 0..6 {
        let result = &outcome.messages[pair * 2 + 1];
        assert!(
            result
                .content
                .trim_start()
                .starts_with(PERSISTED_OUTPUT_TAG),
            "pair {pair} must become a pointer: {}",
            result.content
        );
        assert!(result.content.contains("artifact://"));
        assert_eq!(result.tool_call_id, original[pair * 2 + 1].tool_call_id);
    }
    for pair in 6..8 {
        assert_eq!(
            outcome.messages[pair * 2 + 1].content,
            original[pair * 2 + 1].content,
            "recent pair {pair} must stay verbatim"
        );
    }

    // Every assistant call still has exactly one result: pairing is intact.
    for call in 1..=8 {
        let call_id = format!("call-{call}");
        let results = outcome
            .messages
            .iter()
            .filter(|message| message.tool_call_id.as_deref() == Some(call_id.as_str()))
            .count();
        assert_eq!(results, 1, "{call_id}");
    }

    for (artifact, pair) in outcome.artifacts.iter().zip(0..6) {
        assert_eq!(
            store.recall(artifact).unwrap(),
            original[pair * 2 + 1].content.as_bytes()
        );
    }
    let cache = outcome.cache_break.expect("cache break");
    assert_eq!(cache.layer, Layer::L1);
    assert_eq!(cache.before_tokens, outcome.tokens_before);
    assert_eq!(cache.after_tokens, outcome.tokens_after);
    assert!(cache.estimated_invalidated_tokens > 0);
    assert_eq!(messages, original, "input transcript must not change");
}

#[test]
fn l1_never_clears_failures_approval_or_protected_tools() {
    let (_temp, store) = store();
    let messages = tool_history(6, 1_200);
    let original = messages.clone();
    let config = L1Config::from_policy(&ContextPolicy::default())
        .with_keep_tool_pairs(1)
        .with_trigger_tokens(0)
        .with_clear_at_least(1)
        .with_status("call-1", ToolResultStatus::Error)
        .with_status("call-2", ToolResultStatus::Truncated)
        .with_tool_name("call-3", "approval_gate");

    let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("clear");
    assert!(outcome.applied);
    assert_eq!(
        outcome
            .cleared_calls
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["call-4", "call-5"]
    );
    for pair in 0..3 {
        let result = &outcome.messages[pair * 2 + 1];
        assert_eq!(result.content, original[pair * 2 + 1].content);
        assert!(!result.content.contains("artifact://"));
    }
    for pair in 3..5 {
        assert!(outcome.messages[pair * 2 + 1]
            .content
            .trim_start()
            .starts_with(PERSISTED_OUTPUT_TAG));
    }
    assert_eq!(messages, original);
}

#[test]
fn l1_infers_failure_text_and_honours_exclude_tools() {
    let (_temp, store) = store();
    let mut messages = tool_history(4, 1_200);
    messages[1].content = format!("Error: inferred failure\n{}", "y".repeat(1_200));
    let original = messages.clone();
    let config = L1Config::from_policy(&ContextPolicy::default())
        .with_keep_tool_pairs(1)
        .with_trigger_tokens(0)
        .with_clear_at_least(1)
        .with_tool_name("call-2", "sensitive_tool")
        .exclude_tool("sensitive_tool");

    let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("clear");
    assert!(outcome.applied);
    assert_eq!(
        outcome
            .cleared_calls
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["call-3"]
    );
    assert_eq!(outcome.messages[1].content, original[1].content);
    assert_eq!(outcome.messages[3].content, original[3].content);
    assert_eq!(messages, original);
}

#[test]
fn l1_skips_when_recoverable_tokens_are_not_worth_a_cache_break() {
    let (_temp, store) = store();
    let messages = tool_history(3, 400);
    let original = messages.clone();
    let config = L1Config::from_policy(&ContextPolicy::default())
        .with_keep_tool_pairs(1)
        .with_trigger_tokens(0)
        .with_clear_at_least(10_000);

    let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("clear");
    assert!(!outcome.applied);
    assert_eq!(
        outcome.skipped_reason,
        Some(CompactionSkipReason::NotWorthwhile)
    );
    assert!(outcome.estimated_recoverable_tokens > 0);
    assert!(outcome.artifacts.is_empty());
    assert_eq!(messages, original);
}

#[test]
fn l1_reports_below_threshold_and_no_candidates() {
    let (_temp, store) = store();
    let messages = tool_history(2, 10);
    let config = L1Config::from_policy(&ContextPolicy::default())
        .with_keep_tool_pairs(5)
        .with_trigger_tokens(1_000_000);
    let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("clear");
    assert!(!outcome.applied);
    assert_eq!(
        outcome.skipped_reason,
        Some(CompactionSkipReason::BelowThreshold)
    );

    let plain = vec![ModelMessage {
        role: "user".to_owned(),
        content: "no tools yet".to_owned(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }];
    let outcome = clear_old_tool_results(&plain, &store, SESSION, &config).expect("clear");
    assert!(!outcome.applied);
    assert_eq!(
        outcome.skipped_reason,
        Some(CompactionSkipReason::NoCandidates)
    );
}

#[test]
fn l1_does_not_nest_pointers() {
    let (_temp, store) = store();
    let mut messages = tool_history(3, 1_200);
    let pointer = format!(
        "{PERSISTED_OUTPUT_TAG} ref=\"artifact://{SESSION}/{}/>",
        "a".repeat(64)
    );
    messages[1].content = pointer.clone();
    let config = L1Config::from_policy(&ContextPolicy::default())
        .with_keep_tool_pairs(1)
        .with_trigger_tokens(0)
        .with_clear_at_least(1);

    let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("clear");
    assert!(outcome.applied);
    assert_eq!(
        outcome
            .cleared_calls
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["call-2"]
    );
    assert_eq!(outcome.messages[1].content, pointer);
    assert_eq!(outcome.artifacts.len(), 1);
}

// ---------------------------------------------------------------------------
// L2: structured summary + L3 fallback
// ---------------------------------------------------------------------------

#[test]
fn l2_plan_folds_older_turns_and_keeps_recent_user_turns_verbatim() {
    let messages = three_turns();
    let plan = plan_l2(&messages, 2);

    assert!(!plan.is_noop());
    assert_eq!(
        plan.folded
            .iter()
            .map(|m| m.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2", "m3"]
    );
    assert_eq!(
        plan.retained
            .iter()
            .map(|m| m.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m4", "m5", "m6"]
    );
    assert_eq!(plan.covered.from_seq, 1);
    assert_eq!(plan.covered.to_seq, 3);
    assert_eq!(plan.covered.message_ids, vec!["m1", "m2", "m3"]);

    let noop = plan_l2(&messages, 10);
    assert!(noop.is_noop());
    assert!(noop.folded.is_empty());
    assert_eq!(noop.retained.len(), messages.len());

    let all_folded = plan_l2(&messages, 0);
    assert_eq!(all_folded.folded.len(), messages.len());
    assert!(all_folded.retained.is_empty());
}

#[test]
fn l2_summary_produces_traceable_projection_and_reload_plan() {
    let messages = three_turns();
    let plan = plan_l2(&messages, 2);
    let summarizer = FakeSummarizer::succeeding(summary_for(plan.covered.clone()));
    let snapshots = FakeSnapshotProvider::default();
    let settings = L2Settings {
        keep_recent_turns: 2,
        target_window_tokens: 100_000,
    };
    let whitelist = witcode_core::context::l2::ReloadWhitelist::default();

    let outcome = apply_l2_with_settings(&messages, settings, &summarizer, &snapshots, &whitelist)
        .expect("L2 applies")
        .expect("not a no-op");

    let prepared = outcome.to_prepared_context();
    let applied = match &outcome {
        L2Outcome::Summarized(applied) => applied,
        L2Outcome::Snapshot(_) => panic!("expected a summary, got L3 fallback"),
    };
    assert_eq!(applied.attempts, 1);
    assert_eq!(applied.provenance.summary_model, "fake-summarizer");
    assert_eq!(applied.provenance.covered, plan.covered);
    assert_eq!(applied.covered.message_ids, vec!["m1", "m2", "m3"]);
    assert_eq!(applied.summary.goal, "finish P12 context work");
    assert!(applied
        .summary
        .verbatim
        .iter()
        .any(|item| item.text.contains("p12_context")));

    let reloads: Vec<_> = applied
        .reload_plan
        .iter()
        .map(|request| (request.path.as_str(), request.kind))
        .collect();
    assert!(reloads.contains(&(
        "AGENTS.md",
        witcode_core::context::l2::ReloadKind::Instruction
    )));
    assert!(reloads.contains(&(
        "data/DEVELOPMENT-PLAN.md",
        witcode_core::context::l2::ReloadKind::Plan
    )));
    assert!(reloads
        .iter()
        .any(|(path, kind)| *path == "crates/core/src/lib.rs"
            && *kind == witcode_core::context::l2::ReloadKind::RecentFileAnchor));

    assert_eq!(prepared.applied_layers, vec![Layer::L2]);
    assert_eq!(
        prepared.summary.as_ref().map(|s| s.covered.clone()),
        Some(plan.covered.clone())
    );
    assert_eq!(prepared.messages.len(), plan.retained.len() + 1);
    assert_eq!(prepared.messages[0].role, "user");
    assert!(prepared.messages[0].content.contains("[context-summary"));
    assert!(prepared.messages[0].content.contains("p12_context"));
    assert_eq!(
        prepared.cache_break_estimate,
        applied.cache_break.estimated_invalidated_tokens
    );
    assert_eq!(applied.to_compaction_outcome().layer, Layer::L2);

    // The input transcript is untouched.
    assert_eq!(messages, three_turns());
}

#[test]
fn l2_invalid_summary_retries_once_then_rebuilds_from_snapshot() {
    let messages = three_turns();
    let wrong_covered = summary_for(CoveredRange::new(1, 2, vec!["m1".to_owned()]));
    let summarizer = FakeSummarizer::new([Ok(wrong_covered.clone()), Ok(wrong_covered)]);
    let snapshot =
        SessionSnapshot::new("snap-1", 6, "log:file@100").with_digests(vec![SnapshotDigest {
            path: "crates/core/src/lib.rs".to_owned(),
            sha256: "abc".to_owned(),
            note: None,
        }]);
    let snapshots = FakeSnapshotProvider::single(snapshot);
    let settings = L2Settings {
        keep_recent_turns: 2,
        target_window_tokens: 100_000,
    };

    let outcome = apply_l2_with_settings(
        &messages,
        settings,
        &summarizer,
        &snapshots,
        &witcode_core::context::l2::ReloadWhitelist::default(),
    )
    .expect("fallback succeeds")
    .expect("not a no-op");

    assert_eq!(summarizer.calls().len(), 2, "must retry exactly once");
    let rebuilt = match &outcome {
        L2Outcome::Snapshot(rebuilt) => rebuilt,
        L2Outcome::Summarized(_) => panic!("invalid summary must fall back to L3"),
    };
    assert_eq!(rebuilt.snapshot_id(), "snap-1");
    assert_eq!(
        rebuilt.covered.message_ids,
        vec!["m1", "m2", "m3", "m4", "m5", "m6"]
    );
    assert_eq!(rebuilt.projection[0].message_id, "snapshot:snap-1");
    assert_eq!(rebuilt.applied_layers, vec![Layer::L3]);
    assert_eq!(rebuilt.cache_break.layer, Layer::L3);
    assert!(rebuilt.cache_break.estimated_invalidated_tokens > 0);

    let prepared = match outcome {
        L2Outcome::Snapshot(ref rebuilt) => rebuilt.to_prepared_context(),
        L2Outcome::Summarized(_) => unreachable!(),
    };
    assert!(prepared.summary.is_none());
    assert_eq!(prepared.applied_layers, vec![Layer::L3]);
    assert!(prepared.messages[0]
        .content
        .contains("history_ref=log:file@100"));
    assert_eq!(messages, three_turns());
}

#[test]
fn l2_over_budget_summary_falls_back_and_keeps_history() {
    let messages = three_turns();
    let plan = plan_l2(&messages, 2);
    let mut oversized = summary_for(plan.covered.clone());
    oversized.goal = "x".repeat(200_000);
    let summarizer = FakeSummarizer::new([Ok(oversized.clone()), Ok(oversized)]);
    let snapshots = FakeSnapshotProvider::single(SessionSnapshot::new("snap-2", 6, "log:2"));
    let settings = L2Settings {
        keep_recent_turns: 2,
        target_window_tokens: 10_000,
    };

    let outcome = apply_l2_with_settings(
        &messages,
        settings,
        &summarizer,
        &snapshots,
        &witcode_core::context::l2::ReloadWhitelist::default(),
    )
    .expect("fallback succeeds")
    .expect("not a no-op");

    assert_eq!(summarizer.calls().len(), 2);
    assert!(matches!(&outcome, L2Outcome::Snapshot(_)));
    assert_eq!(outcome.layer(), Layer::L3);
    assert_eq!(messages, three_turns());
}

#[test]
fn l2_summarizer_backend_failure_fails_closed_to_l3() {
    let messages = three_turns();
    let summarizer = FakeSummarizer::new([
        Err(SummaryError::Backend("adapter down".to_owned())),
        Err(SummaryError::Backend("adapter down".to_owned())),
    ]);
    let snapshots = FakeSnapshotProvider::single(SessionSnapshot::new("snap-3", 6, "log:3"));
    let settings = L2Settings {
        keep_recent_turns: 2,
        target_window_tokens: 100_000,
    };

    let outcome = apply_l2_with_settings(
        &messages,
        settings,
        &summarizer,
        &snapshots,
        &witcode_core::context::l2::ReloadWhitelist::default(),
    )
    .expect("fallback succeeds")
    .expect("not a no-op");
    assert_eq!(summarizer.calls().len(), 2);
    assert!(matches!(outcome, L2Outcome::Snapshot(_)));
}

#[test]
fn l2_noop_when_there_is_nothing_old_enough_to_fold() {
    let messages = three_turns();
    let summarizer = FakeSummarizer::succeeding(summary_for(CoveredRange::new(
        1,
        2,
        vec!["m1".to_owned(), "m2".to_owned()],
    )));
    let settings = L2Settings {
        keep_recent_turns: 3,
        target_window_tokens: 100_000,
    };
    let outcome = apply_l2_with_settings(
        &messages,
        settings,
        &summarizer,
        &FakeSnapshotProvider::default(),
        &witcode_core::context::l2::ReloadWhitelist::default(),
    )
    .expect("no-op is not an error");
    assert!(outcome.is_none());
    assert!(summarizer.calls().is_empty());
}

// ---------------------------------------------------------------------------
// L3 snapshot rebuild
// ---------------------------------------------------------------------------

#[test]
fn l3_rebuild_retains_the_post_snapshot_tail_and_never_deletes_history() {
    let fill = "x".repeat(400);
    let messages = vec![
        message(1, "m1", "user", &format!("old question {fill}")),
        message(2, "m2", "assistant", &format!("old answer {fill}")),
        message(3, "m3", "tool", &format!("old tool result {fill}")),
        message(4, "m4", "user", &format!("current question {fill}")),
        message(5, "m5", "assistant", &format!("current answer {fill}")),
    ];
    let original = messages.clone();
    let snapshot = SessionSnapshot::new("snap-7", 2, "log:file@7");
    let provider = FakeSnapshotProvider::single(snapshot);

    let outcome = rebuild_from_snapshot(&messages, 5, &provider).expect("rebuild");
    assert_eq!(outcome.projection.len(), 4);
    assert_eq!(outcome.projection[0].message_id, "snapshot:snap-7");
    assert_eq!(outcome.projection[1].message_id, "m3");
    assert_eq!(outcome.projection[3].message_id, "m5");
    assert_eq!(outcome.covered.message_ids, vec!["m1", "m2"]);
    assert_eq!(outcome.cache_break.layer, Layer::L3);
    assert_eq!(
        outcome.cache_break.estimated_invalidated_tokens,
        outcome.cache_break.before_tokens
    );
    assert!(outcome.cache_break.before_tokens > outcome.cache_break.after_tokens);
    assert_eq!(outcome.to_compaction_outcome().layer, Layer::L3);
    assert!(outcome.to_compaction_outcome().applied);
    assert_eq!(messages, original, "canonical history must not change");
}

#[test]
fn l3_missing_snapshot_is_an_explicit_error() {
    let messages = vec![message(1, "m1", "user", "hi")];
    let error = rebuild_from_snapshot(&messages, 1, &FakeSnapshotProvider::default())
        .expect_err("missing snapshot must fail closed");
    assert!(matches!(error, ContextError::Snapshot(_)));
}

#[test]
fn l3_ignores_snapshots_after_the_cursor() {
    let messages = vec![
        message(1, "m1", "user", "one"),
        message(2, "m2", "assistant", "two"),
        message(3, "m3", "user", "three"),
    ];
    let provider = FakeSnapshotProvider::new([
        SessionSnapshot::new("snap-old", 1, "log:1"),
        SessionSnapshot::new("snap-future", 9, "log:9"),
    ]);
    let outcome = rebuild_from_snapshot(&messages, 2, &provider).expect("rebuild");
    assert_eq!(outcome.snapshot_id(), "snap-old");
    assert_eq!(outcome.covered.message_ids, vec!["m1"]);
    assert_eq!(
        outcome
            .projection
            .iter()
            .map(|m| m.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["snapshot:snap-old", "m2", "m3"]
    );
}

// ---------------------------------------------------------------------------
// schema validation integration
// ---------------------------------------------------------------------------

#[test]
fn summary_schema_rejects_version_coverage_and_empty_required_fields() {
    let covered = CoveredRange::new(1, 2, vec!["m1".to_owned(), "m2".to_owned()]);

    let mut wrong_version = ContextSummary::new(covered.clone(), "goal");
    wrong_version.v = 2;
    assert!(wrong_version.validate().is_err());

    let empty_goal = ContextSummary::new(covered.clone(), " ");
    assert!(empty_goal.validate().is_err());

    let empty_covered = ContextSummary::new(CoveredRange::new(0, 0, Vec::new()), "goal");
    assert!(empty_covered.validate().is_err());

    let mut duplicate = summary_for(covered.clone());
    duplicate.covered.message_ids.push("m1".to_owned());
    assert!(duplicate.validate().is_err());

    let valid = summary_for(covered.clone());
    valid.validate().expect("summary is valid");
    valid.validate_for(&covered).expect("covered range matches");
    assert!(valid
        .validate_for(&CoveredRange::new(1, 3, vec!["m1".to_owned()]))
        .is_err());
}

#[test]
fn summary_estimated_tokens_and_budget_are_enforced() {
    let covered = CoveredRange::new(1, 1, vec!["m1".to_owned()]);
    let summary = summary_for(covered);
    assert!(summary.estimated_tokens() > 0);
    assert!(!summary.is_over_budget(1_000_000));
    assert!(summary.is_over_budget(20));
    assert!(summary.check_budget(20).is_err());
}

// Ensure the status helper is exercised from the public surface too.
#[test]
fn failure_statuses_are_never_auto_clearable() {
    assert!(ToolResultStatus::Error.is_failure());
    assert!(ToolResultStatus::Truncated.is_failure());
    assert!(!ToolResultStatus::Ok.is_failure());
    assert!(!ToolResultStatus::Empty.is_failure());
}

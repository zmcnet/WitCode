//! P8-D integration tests: codex-style profile fixture, mount-time validation,
//! prompt assembly and `rules-selected` auditing.
//!
//! Contract: `data/decisions/0008-p8-profile-contract.md` §3, §4, §6 and §7.
//!
//! The fixture lives at `test/profiles/codex/profile.json` and is located from
//! `CARGO_MANIFEST_DIR`, never from the process working directory. Negative
//! cases mutate a parsed JSON value and then validate the result; they do not
//! touch the fixture on disk.

use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use serde_json::{json, Value};

use witcode_core::profile::prompt::{assemble, PromptContext};
use witcode_core::profile::schema::{
    Activation, ApprovalMode, CacheHint, Channel, EngineProfile, InjectionTarget, MaxRounds,
    PendingInputDelivery, PromptSegment, Source, ToolDeclaration,
};
use witcode_core::profile::{validate_profile, ProfileError};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test")
        .join("profiles")
        .join("codex")
        .join("profile.json")
}

fn fixture_value() -> Value {
    let path = fixture_path();
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()))
}

fn profile_from(value: Value) -> EngineProfile {
    serde_json::from_value(value).expect("fixture value must deserialize into EngineProfile")
}

fn codex_profile() -> EngineProfile {
    profile_from(fixture_value())
}

fn sample_context() -> PromptContext {
    PromptContext {
        workspace_path: "C:/work/witcode-demo".to_owned(),
        workspace_key: "witcode-demo".to_owned(),
        now_rfc3339: "2026-12-07T09:30:00Z".to_owned(),
        budget_remaining: Some("$1.20".to_owned()),
        active_files: vec!["src/main.rs".to_owned(), "README.md".to_owned()],
        project_instructions: vec![
            "# Project instructions\nRun `cargo test` before reporting completion.".to_owned(),
        ],
    }
}

fn segment<'a>(profile: &'a EngineProfile, id: &str) -> &'a PromptSegment {
    profile
        .system_prompt_segments
        .iter()
        .find(|segment| segment.id == id)
        .unwrap_or_else(|| panic!("segment {id:?} is missing"))
}

fn segment_content<'a>(profile: &'a EngineProfile, id: &str) -> &'a str {
    &segment(profile, id).content
}

fn tool<'a>(profile: &'a EngineProfile, name: &str) -> &'a ToolDeclaration {
    profile
        .tool_declarations
        .iter()
        .find(|tool| tool.name == name)
        .unwrap_or_else(|| panic!("tool {name:?} is missing"))
}

fn tool_index_in(value: &Value, name: &str) -> usize {
    value["tool_declarations"]
        .as_array()
        .expect("tool_declarations must be an array")
        .iter()
        .position(|tool| tool["name"] == name)
        .unwrap_or_else(|| panic!("tool {name:?} is missing from fixture"))
}

fn has_diagnostic(error: &ProfileError, field: &str, reason_fragment: &str) -> bool {
    error
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.field == field && diagnostic.reason.contains(reason_fragment))
}

fn expect_invalid(value: Value) -> ProfileError {
    let profile = profile_from(value);
    validate_profile(&profile).expect_err("mutated profile must fail validation")
}

// ---------------------------------------------------------------------------
// Positive: fixture contract
// ---------------------------------------------------------------------------

#[test]
fn codex_profile_parses_and_mounts() {
    let profile = codex_profile();

    assert_eq!(profile.id, "codex");
    assert_eq!(profile.display_name, "Codex-style Coding Agent");
    assert_eq!(profile.source, Source::BuiltIn);
    assert!(profile.tags.contains(&"codex".to_owned()));
    assert!(profile.tags.contains(&"default".to_owned()));
    assert!(!profile.description.trim().is_empty());

    if let Err(error) = validate_profile(&profile) {
        panic!("codex fixture must pass mount-time validation: {error}");
    }

    assert_eq!(profile.system_prompt_segments.len(), 4);
    assert_eq!(profile.tool_declarations.len(), 6);
    assert_eq!(profile.loop_policy.max_rounds, MaxRounds::Infinite);
    assert_eq!(profile.loop_policy.termination.hard_guards.max_rounds, 200);
    assert_eq!(
        profile.loop_policy.pending_input_delivery,
        PendingInputDelivery::StepBoundary
    );
    assert_eq!(profile.approval_policy.mode, ApprovalMode::OnRequest);
    assert_eq!(
        profile.persona.fields.get("role"),
        Some(&json!("coding-agent"))
    );
}

#[test]
fn codex_segments_match_the_contracted_layout() {
    let profile = codex_profile();

    let identity = segment(&profile, "identity");
    assert_eq!(identity.injection_target, InjectionTarget::System);
    assert_eq!(identity.cache_hint, CacheHint::Stable);
    assert!(identity.enforced);
    assert_eq!(identity.activation, Activation::Always);

    let environment = segment(&profile, "environment");
    assert_eq!(environment.injection_target, InjectionTarget::System);
    assert_eq!(environment.cache_hint, CacheHint::Dynamic);

    let tool_guidance = segment(&profile, "tool-guidance");
    assert_eq!(tool_guidance.injection_target, InjectionTarget::System);
    assert_eq!(tool_guidance.cache_hint, CacheHint::Stable);

    let conventions = segment(&profile, "project-conventions");
    assert_eq!(conventions.injection_target, InjectionTarget::MetaUser);
    assert_eq!(conventions.cache_hint, CacheHint::Stable);

    for segment in &profile.system_prompt_segments {
        assert!(!segment.content.trim().is_empty());
        assert!(segment.source_digest.starts_with("sha256:"));
        assert_eq!(
            segment.source_digest.len(),
            "sha256:".len() + 64,
            "digest for {:?} must be a sha256 hex string",
            segment.id
        );
        assert!(
            !segment.source_digest.contains("0000000000000000"),
            "digest placeholder was not replaced for {:?}",
            segment.id
        );
    }
}

#[test]
fn codex_tool_declarations_match_the_contracted_set() {
    let profile = codex_profile();

    let expected = [
        "exec_command",
        "write_stdin",
        "apply_patch",
        "update_plan",
        "view_image",
        "request_permissions",
    ];
    let names: Vec<&str> = profile
        .tool_declarations
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(names, expected);

    let exec = tool(&profile, "exec_command");
    assert_eq!(exec.channel, Channel::Command);
    assert!(!exec.terminating);
    assert_eq!(
        exec.side_effect_scope,
        witcode_core::profile::SideEffectScope::System
    );
    assert!(!exec.input_schema.is_null());

    assert_eq!(tool(&profile, "write_stdin").channel, Channel::FunctionCall);
    assert_eq!(tool(&profile, "apply_patch").channel, Channel::Text);
    assert_eq!(tool(&profile, "update_plan").channel, Channel::FunctionCall);
    assert_eq!(tool(&profile, "view_image").channel, Channel::FunctionCall);
    assert_eq!(
        tool(&profile, "request_permissions").channel,
        Channel::FunctionCall
    );

    assert!(tool(&profile, "view_image").read_only);
    assert!(tool(&profile, "request_permissions").always_ask);

    let listed: Vec<&str> = profile
        .tools
        .as_ref()
        .expect("fixture declares a tool allowlist")
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(listed, expected);
}

// ---------------------------------------------------------------------------
// Positive: assembly
// ---------------------------------------------------------------------------

#[test]
fn assembly_keeps_stable_prefix_before_dynamic_content() {
    let profile = codex_profile();
    let assembled = assemble(&profile, &sample_context()).expect("assembly must succeed");

    assert!(!assembled.system.trim().is_empty());

    let identity = segment_content(&profile, "identity");
    let guidance = segment_content(&profile, "tool-guidance");
    let environment = segment_content(&profile, "environment");

    let identity_at = assembled
        .system
        .find(identity)
        .expect("identity content must be in system");
    let guidance_at = assembled
        .system
        .find(guidance)
        .expect("tool-guidance content must be in system");
    let environment_at = assembled
        .system
        .find(environment)
        .expect("environment content must be in system");
    let facts_at = assembled
        .system
        .find("## Environment")
        .expect("host environment facts must be appended to system");

    assert!(
        identity_at < guidance_at,
        "identity (precedence 100) must precede tool-guidance (precedence 90)"
    );
    assert!(
        guidance_at < environment_at,
        "all stable segments must precede the dynamic environment segment"
    );
    assert!(
        environment_at < facts_at,
        "host environment facts must come last"
    );
    assert!(assembled.system.contains("C:/work/witcode-demo"));
    assert!(assembled.system.contains("2026-12-07T09:30:00Z"));
}

#[test]
fn meta_user_carries_project_conventions_and_never_leaks_into_system() {
    let profile = codex_profile();
    let context = sample_context();
    let assembled = assemble(&profile, &context).expect("assembly must succeed");

    let conventions = segment_content(&profile, "project-conventions");
    let meta_user = assembled
        .meta_user
        .as_deref()
        .expect("meta_user attachment must exist");

    assert!(meta_user.contains(conventions));
    assert!(meta_user.contains("Run `cargo test` before reporting completion."));
    assert!(
        !assembled.system.contains(conventions),
        "meta_user content must not be written into system"
    );
    assert!(
        !assembled.system.contains("Run `cargo test`"),
        "project instructions must stay on the user side"
    );
}

#[test]
fn tool_schemas_are_announced_only_through_tool_schemas() {
    let profile = codex_profile();
    let assembled = assemble(&profile, &sample_context()).expect("assembly must succeed");

    let names: Vec<&str> = assembled
        .tool_schemas
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(names.len(), 6);
    assert!(names.contains(&"exec_command"));
    assert!(names.contains(&"apply_patch"));

    for marker in [
        "\"input_schema\"",
        "\"properties\"",
        "\"additionalProperties\"",
    ] {
        assert!(
            !assembled.system.contains(marker),
            "system prompt must not embed tool schema marker {marker}"
        );
    }
    for tool in &assembled.tool_schemas {
        assert!(
            !assembled.system.contains(&tool.description),
            "system prompt must not embed the description of tool {:?}",
            tool.name
        );
    }
}

// ---------------------------------------------------------------------------
// Positive: rules-selected audit
// ---------------------------------------------------------------------------

#[test]
fn rules_selected_records_the_selected_order() {
    let profile = codex_profile();
    let assembled = assemble(&profile, &sample_context()).expect("assembly must succeed");
    let rules = &assembled.rules_selected;

    assert_eq!(rules.profile_id, "codex");

    let ids: Vec<&str> = rules.selected.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "identity",
            "tool-guidance",
            "environment",
            "project-conventions"
        ],
        "selected order must be stable → dynamic → meta_user"
    );

    assert!(
        rules.selected[0].reason.contains("enforced=true"),
        "enforced identity must be auditable"
    );
    assert!(rules.skipped.is_empty());
    assert!(rules.overridden.is_empty());

    let payload = serde_json::to_value(rules).expect("rules-selected must serialize");
    assert_eq!(payload["profile_id"], "codex");
    for key in ["selected", "skipped", "overridden"] {
        assert!(payload[key].is_array(), "{key} must be an array");
    }
    assert_eq!(payload["selected"][0]["id"], "identity");
    assert_eq!(payload["selected"][0]["precedence"], 100);
}

#[test]
fn assembly_audits_skipped_and_overridden_segments() {
    let mut value = fixture_value();

    let mut manual = value["system_prompt_segments"][1].clone();
    manual["id"] = json!("manual-notes");
    manual["activation"] = json!("manual");
    manual["content"] = json!("Notes activated by the host on demand.");
    value["system_prompt_segments"]
        .as_array_mut()
        .unwrap()
        .push(manual);

    let mut duplicate = value["system_prompt_segments"][2].clone();
    duplicate["precedence"] = json!(1);
    duplicate["content"] = json!("A weaker duplicate that must be overridden.");
    value["system_prompt_segments"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);

    let profile = profile_from(value);
    let assembled = assemble(&profile, &sample_context()).expect("assembly must succeed");
    let rules = &assembled.rules_selected;

    let skipped = rules
        .skipped
        .iter()
        .find(|item| item.id == "manual-notes")
        .expect("manual segment must be reported as skipped");
    assert!(skipped.reason.contains("manual"));

    assert!(
        !rules.selected.iter().any(|item| item.id == "manual-notes"),
        "skipped segment must not be selected"
    );

    assert_eq!(rules.overridden.len(), 1);
    assert_eq!(rules.overridden[0].id, "tool-guidance");
    assert_eq!(rules.overridden[0].by, "tool-guidance");
    assert!(
        !assembled.system.contains("A weaker duplicate"),
        "weaker duplicate content must not be assembled"
    );
}

// ---------------------------------------------------------------------------
// Negative: mount-time validation
// ---------------------------------------------------------------------------

#[test]
fn empty_display_name_is_rejected() {
    let mut value = fixture_value();
    value["display_name"] = json!("   ");

    let error = expect_invalid(value);
    assert!(has_diagnostic(&error, "display_name", "must not be empty"));
}

#[test]
fn signature_placeholder_mismatch_is_rejected() {
    let mut value = fixture_value();
    let index = tool_index_in(&value, "apply_patch");
    value["tool_declarations"][index]["signature"] = json!("apply_patch({other})");

    let error = expect_invalid(value);
    assert!(
        has_diagnostic(
            &error,
            &format!("tool_declarations[{index}].signature"),
            "exactly match"
        ),
        "expected a signature mismatch diagnostic, got: {:?}",
        error.diagnostics
    );
}

#[test]
fn project_profile_with_yolo_permission_mode_is_rejected() {
    let mut value = fixture_value();
    value["source"] = json!("project");
    value["permission_mode"] = json!("yolo");

    let error = expect_invalid(value);
    assert!(has_diagnostic(
        &error,
        "permission_mode",
        "must not use the escalating mode"
    ));
}

#[test]
fn terminating_tool_with_side_effects_is_rejected() {
    let mut value = fixture_value();
    let index = tool_index_in(&value, "apply_patch");
    value["tool_declarations"][index]["terminating"] = json!(true);

    let error = expect_invalid(value);
    assert!(has_diagnostic(
        &error,
        &format!("tool_declarations[{index}].side_effect_scope"),
        "terminating tools must have side_effect_scope"
    ));
}

#[test]
fn meta_user_segment_embedding_tool_schema_is_rejected() {
    let mut value = fixture_value();
    value["system_prompt_segments"][3]["content"] =
        json!("Copy the input_schema block into the first user message.");

    let error = expect_invalid(value);
    assert!(
        error.diagnostics.iter().any(|diagnostic| {
            diagnostic.field == "system_prompt_segments[3].content"
                && diagnostic.reason.contains("must not embed tool schema")
        }),
        "expected a meta_user tool-schema diagnostic, got: {:?}",
        error.diagnostics
    );
}

// ---------------------------------------------------------------------------
// Forward compatibility
// ---------------------------------------------------------------------------

#[test]
fn unknown_fields_survive_a_serde_round_trip() {
    let mut value = fixture_value();
    value["vendor_extension"] = json!({ "beta": true });
    value["system_prompt_segments"][0]["vendor_note"] = json!("kept for forward compatibility");

    let profile = profile_from(value);
    let encoded = serde_json::to_value(&profile).expect("profile must serialize");

    assert_eq!(encoded["vendor_extension"]["beta"], json!(true));
    assert_eq!(
        encoded["system_prompt_segments"][0]["vendor_note"],
        json!("kept for forward compatibility")
    );
    validate_profile(&profile).expect("unknown fields must not break validation");
}

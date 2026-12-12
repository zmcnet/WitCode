//! P15-B integration tests: three Engine Profiles and restrict-only validation.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §7 and §9-B.
//!
//! The zcode/dsh fixtures are self-authored for this project; this test asserts
//! their digests are real and their text is not copied from the codex fixture.
//! Negative cases mutate parsed JSON values and never touch fixture files.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use witcode_core::plugin::manifest::{parse_manifest, validate_plugin_dir};
use witcode_core::profile::schema::{
    ApprovalMode, EngineProfile, MaxRounds, PermissionMode, SideEffectScope, Source,
};
use witcode_core::profile::validate::{
    permission_mode_rank, validate_profile, validate_profile_against_parent, ProfileError,
};

const PROFILE_IDS: [&str; 3] = ["codex", "zcode", "dsh"];

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn fixture_path(id: &str) -> PathBuf {
    repo_root()
        .join("test")
        .join("profiles")
        .join(id)
        .join("profile.json")
}

fn fixture_value(id: &str) -> Value {
    let path = fixture_path(id);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()))
}

fn profile_from(value: Value) -> EngineProfile {
    serde_json::from_value(value).expect("fixture value must deserialize into EngineProfile")
}

fn load_profile(id: &str) -> EngineProfile {
    profile_from(fixture_value(id))
}

fn assert_diagnostic(error: &ProfileError, field: &str, needle: &str) {
    assert!(
        error
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.field == field && diagnostic.reason.contains(needle)),
        "expected diagnostic at {field:?} containing {needle:?}, got {:#?}",
        error.diagnostics
    );
}

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn restricted(value: &mut Value) {
    value["source"] = json!("plugin");
    value["restrict_only"] = json!(true);
    value["permission_mode"] = json!("default");
}

fn zcode_child() -> EngineProfile {
    let mut value = fixture_value("zcode");
    restricted(&mut value);
    profile_from(value)
}

// ---------------------------------------------------------------------------
// Positive: three self-authored profiles
// ---------------------------------------------------------------------------

#[test]
fn all_three_profiles_parse_and_validate() {
    for id in PROFILE_IDS {
        let profile = load_profile(id);
        assert_eq!(profile.id, id);
        assert_eq!(profile.source, Source::BuiltIn);
        assert!(!profile.restrict_only);
        assert!(
            !profile.system_prompt_segments.is_empty(),
            "{id} must declare prompt segments"
        );
        assert!(
            !profile.tool_declarations.is_empty(),
            "{id} must declare tools"
        );
        assert_eq!(
            profile.approval_policy.mode,
            ApprovalMode::OnRequest,
            "{id} must use the host approval pipeline"
        );
        assert_eq!(
            profile.persona.fields.get("role"),
            Some(&json!("coding-agent")),
            "{id} must declare its role"
        );

        validate_profile(&profile)
            .unwrap_or_else(|error| panic!("{id} fixture must validate: {error}"));
    }
}

#[test]
fn zcode_and_dsh_segments_have_real_digests_and_original_text() {
    let codex = load_profile("codex");
    let codex_contents: Vec<&str> = codex
        .system_prompt_segments
        .iter()
        .map(|segment| segment.content.as_str())
        .collect();

    for id in ["zcode", "dsh"] {
        let profile = load_profile(id);
        assert!(
            profile.description.contains("original"),
            "{id} must document that its prompt text is self-authored"
        );

        for segment in &profile.system_prompt_segments {
            let expected = format!("sha256:{}", sha256_hex(&segment.content));
            assert_eq!(
                segment.source_digest, expected,
                "{id} segment {:?} digest must cover its content",
                segment.id
            );
            assert!(
                !codex_contents.contains(&segment.content.as_str()),
                "{id} segment {:?} must not copy codex prompt text",
                segment.id
            );
        }
    }
}

#[test]
fn zcode_and_dsh_declare_distinct_tool_surfaces() {
    let zcode = load_profile("zcode");
    let zcode_tools: Vec<&str> = zcode
        .tool_declarations
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(
        zcode_tools,
        [
            "Bash",
            "Read",
            "Edit",
            "Write",
            "Glob",
            "Grep",
            "TodoWrite",
            "WebFetch",
            "WebSearch"
        ]
    );
    assert_eq!(zcode.loop_policy.max_rounds, MaxRounds::Infinite);
    assert_eq!(zcode.loop_policy.termination.hard_guards.max_rounds, 160);

    let dsh = load_profile("dsh");
    let dsh_tools: Vec<&str> = dsh
        .tool_declarations
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(
        dsh_tools,
        [
            "execute",
            "read_text",
            "write_text",
            "apply_edit",
            "search",
            "list_dir",
            "update_todos",
            "task_complete"
        ]
    );
    assert_eq!(dsh.loop_policy.max_rounds, MaxRounds::Finite(64));

    let complete = dsh
        .tool_declarations
        .iter()
        .find(|tool| tool.name == "task_complete")
        .expect("dsh must declare task_complete");
    assert!(complete.terminating);
    assert_eq!(complete.side_effect_scope, SideEffectScope::None);
}

// ---------------------------------------------------------------------------
// Positive: restrict_only field shape
// ---------------------------------------------------------------------------

#[test]
fn restrict_only_defaults_to_false_and_survives_round_trips() {
    let profile = load_profile("zcode");
    assert!(!profile.restrict_only);
    let encoded = serde_json::to_value(&profile).expect("serialize profile");
    assert!(
        encoded.get("restrict_only").is_none(),
        "false must be omitted from the wire shape"
    );

    let mut value = fixture_value("zcode");
    value["restrict_only"] = json!(true);
    let profile = profile_from(value);
    assert!(profile.restrict_only);
    let encoded = serde_json::to_value(&profile).expect("serialize profile");
    assert_eq!(encoded["restrict_only"], json!(true));
}

// ---------------------------------------------------------------------------
// Negative: intrinsic restrict-only checks
// ---------------------------------------------------------------------------

#[test]
fn plugin_profiles_must_set_restrict_only() {
    let mut value = fixture_value("zcode");
    value["source"] = json!("plugin");
    let profile = profile_from(value);

    let error = validate_profile(&profile).expect_err("plugin profile must restrict");
    assert_diagnostic(&error, "restrict_only", "restrict_only=true");

    let mut value = fixture_value("zcode");
    restricted(&mut value);
    validate_profile(&profile_from(value)).expect("restricted plugin profile is valid");
}

#[test]
fn restrict_only_profiles_must_not_contribute_allow_rules() {
    let mut value = fixture_value("zcode");
    restricted(&mut value);
    value["approval_policy"]["exec_rules"] = json!([
        {"pattern": "git status", "decision": "allow"}
    ]);
    let error = validate_profile(&profile_from(value)).expect_err("allow exec rule must fail");
    assert_diagnostic(
        &error,
        "approval_policy.exec_rules[0].decision",
        "must not contribute allow rules",
    );

    let mut value = fixture_value("zcode");
    restricted(&mut value);
    value["approval_policy"]["capability_rules"] = json!([
        {"capability": "fs_read", "effect": "allow"}
    ]);
    let error =
        validate_profile(&profile_from(value)).expect_err("allow capability rule must fail");
    assert_diagnostic(
        &error,
        "approval_policy.capability_rules[0].effect",
        "must not contribute allow rules",
    );

    // ask/deny 是允许的收紧方向。
    let mut value = fixture_value("zcode");
    restricted(&mut value);
    value["approval_policy"]["exec_rules"] = json!([
        {"pattern": "git push", "decision": "prompt"},
        {"pattern": "rm -rf", "decision": "prompt_user"}
    ]);
    value["approval_policy"]["capability_rules"] = json!([
        {"capability": "fs_write", "effect": "ask"},
        {"capability": "shell", "effect": "deny"}
    ]);
    validate_profile(&profile_from(value)).expect("ask/deny rules are allowed");
}

#[test]
fn escalating_permission_modes_are_rejected_and_stricter_modes_are_allowed() {
    for mode in ["auto", "yolo", "bypass"] {
        let mut value = fixture_value("zcode");
        restricted(&mut value);
        value["permission_mode"] = json!(mode);
        let profile = profile_from(value);
        let error =
            validate_profile(&profile).expect_err(&format!("mode {mode} must fail validation"));
        assert_diagnostic(&error, "permission_mode", "escalating mode");
    }

    for mode in ["plan", "guarded", "default", "accept-edits"] {
        let mut value = fixture_value("zcode");
        restricted(&mut value);
        value["permission_mode"] = json!(mode);
        validate_profile(&profile_from(value))
            .unwrap_or_else(|error| panic!("mode {mode} must be accepted: {error}"));
    }

    assert!(
        permission_mode_rank(PermissionMode::Plan) < permission_mode_rank(PermissionMode::Default)
    );
    assert!(
        permission_mode_rank(PermissionMode::Default)
            < permission_mode_rank(PermissionMode::Bypass)
    );
}

// ---------------------------------------------------------------------------
// Negative: restrict-only relative to a parent profile
// ---------------------------------------------------------------------------

#[test]
fn restricted_child_matching_the_parent_is_valid() {
    let parent = load_profile("zcode");
    let child = zcode_child();
    validate_profile_against_parent(&child, &parent).expect("matching child must validate");
}

#[test]
fn restricted_child_must_not_escalate_permission_mode() {
    let parent = load_profile("zcode");
    let mut value = fixture_value("zcode");
    restricted(&mut value);
    value["permission_mode"] = json!("accept-edits");
    let child = profile_from(value);

    let error = validate_profile_against_parent(&child, &parent)
        .expect_err("accept-edits is less restrictive than the parent default");
    assert_diagnostic(&error, "permission_mode", "less restrictive");
}

#[test]
fn restricted_child_must_not_add_tool_declarations() {
    let parent = load_profile("zcode");
    let mut value = fixture_value("zcode");
    restricted(&mut value);

    let mut extra = value["tool_declarations"][0].clone();
    extra["name"] = json!("BashExtra");
    extra["signature"] = json!("BashExtra({command}, {workdir}, {timeout_ms})");
    value["tool_declarations"]
        .as_array_mut()
        .expect("tool declarations")
        .push(extra);

    let child = profile_from(value);
    validate_profile(&child).expect("added declaration is internally well-formed");
    let error = validate_profile_against_parent(&child, &parent)
        .expect_err("adding a tool must be rejected");
    assert_diagnostic(&error, "tool_declarations[9].name", "must not add tool");
}

#[test]
fn restricted_child_tool_allowlist_must_stay_within_the_parent_allowlist() {
    let mut parent_value = fixture_value("zcode");
    let parent_tools = parent_value["tools"]
        .as_array_mut()
        .expect("zcode tools allowlist");
    parent_tools.retain(|tool| tool != &json!("WebSearch"));
    let parent = profile_from(parent_value);

    let mut child_value = fixture_value("zcode");
    restricted(&mut child_value);
    let child = profile_from(child_value);

    let error = validate_profile_against_parent(&child, &parent)
        .expect_err("WebSearch is not in the parent allowlist");
    assert_diagnostic(&error, "tools[8]", "not available in the parent");
}

#[test]
fn restricted_child_must_not_add_skill_or_mcp_allowlist_entries() {
    let mut parent_value = fixture_value("zcode");
    parent_value["skills"] = json!(["base-skill"]);
    parent_value["mcp_servers"] = json!(["base-server"]);
    let parent = profile_from(parent_value);

    let mut child_value = fixture_value("zcode");
    restricted(&mut child_value);
    child_value["skills"] = json!(["base-skill", "extra-skill"]);
    child_value["mcp_servers"] = json!(["base-server", "extra-server"]);
    let child = profile_from(child_value);

    let error = validate_profile_against_parent(&child, &parent)
        .expect_err("allowlist expansion must fail");
    assert_diagnostic(&error, "skills[1]", "must not add");
    assert_diagnostic(&error, "mcp_servers[1]", "must not add");
}

#[test]
fn restricted_child_may_narrow_tools_and_add_denials() {
    let parent = load_profile("zcode");
    let mut value = fixture_value("zcode");
    restricted(&mut value);
    value["tools"]
        .as_array_mut()
        .expect("tools")
        .retain(|tool| tool != &json!("Read"));
    value["disallowed_tools"] = json!(["Read"]);

    let child = profile_from(value);
    validate_profile(&child).expect("narrowing child validates");
    validate_profile_against_parent(&child, &parent).expect("narrowing child is allowed");
}

#[test]
fn parent_aware_validation_requires_the_restrict_flag() {
    let parent = load_profile("zcode");
    let mut value = fixture_value("zcode");
    value["source"] = json!("plugin");
    // restrict_only intentionally omitted.
    let child = profile_from(value);

    let error = validate_profile_against_parent(&child, &parent)
        .expect_err("missing restrict flag must fail");
    assert_diagnostic(&error, "restrict_only", "restrict_only=true");
}

// ---------------------------------------------------------------------------
// Web endpoint plugin declaration
// ---------------------------------------------------------------------------

#[test]
fn web_endpoint_contribution_manifest_is_loadable_and_read_only() {
    let path = repo_root()
        .join("plugins")
        .join("web-endpoint")
        .join("plugin.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    let value: Value = serde_json::from_str(&raw).expect("plugin.json must parse");

    assert_eq!(value["name"], json!("web-endpoint"));
    assert_eq!(value["version"], json!("0.1.0"));
    assert_eq!(
        value["extension"]["engines"]["witcode"],
        json!("^0.1.0"),
        "engine range must match the other local plugin manifests"
    );
    assert!(
        value["extension"].get("main").is_none(),
        "the web endpoint is served by the host core, not by plugin code"
    );
    assert_eq!(
        value["extension"]["contributes"]["web_endpoint"]["id"],
        json!("web-endpoint.share")
    );
    assert_eq!(
        value["extension"]["contributes"]["web_endpoint"]["slot"],
        json!("main.web.readonly")
    );
    assert_eq!(
        value["extension"]["contributes"]["web_endpoint"]["endpoint"],
        json!("/share")
    );
    assert_eq!(
        value["extension"]["contributes"]["web_endpoint"]["readOnly"],
        json!(true)
    );

    // P3 两步校验：engines 兼容后才做全量语义校验；目录名必须等于 name。
    let manifest = parse_manifest(&raw).expect("manifest must pass P3 validation");
    let plugin_dir = path.parent().expect("plugin directory");
    validate_plugin_dir(plugin_dir, &manifest).expect("directory name must equal manifest name");
    assert!(
        manifest
            .extension
            .as_ref()
            .expect("extension")
            .main
            .is_none(),
        "no executable main"
    );
    assert_eq!(
        manifest
            .extension
            .as_ref()
            .expect("extension")
            .contributes
            .extra["web_endpoint"]["id"],
        json!("web-endpoint.share")
    );
    let encoded = serde_json::to_value(&manifest).expect("manifest must serialize");
    assert_eq!(
        encoded["extension"]["contributes"]["web_endpoint"]["slot"],
        json!("main.web.readonly"),
        "unknown contribution fields must survive the extra map"
    );
    assert_eq!(
        encoded["extension"]["contributes"]["web_endpoint"]["endpoint"],
        json!("/share")
    );
}

//! P3-D 插件负例测试。
//!
//! 直接使用 P3-A 的公开 `parse_manifest` 两步校验 API 读取
//! `test/fixtures/plugins/<case>/plugin.json`，不依赖 loader 内部实现。
//! fixture 语义见同目录 `README.md` 与 `test/fixtures/plugins/README.md`。

use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use serde_json::{json, Value};
use witcode_core::plugin::error::PluginError;
use witcode_core::plugin::loader::PluginManager;
use witcode_core::plugin::manifest::{host_version, parse_manifest};
use witcode_core::plugin::registry::ContributionCounts;
use witcode_plugin_api::PluginManifest;

fn fixture_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test")
        .join("fixtures")
        .join("plugins")
        .join(case)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .to_path_buf()
}

fn fixture_json(case: &str) -> String {
    let path = fixture_dir(case).join("plugin.json");
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read fixture {}: {error}", path.display()))
}

fn parse_fixture(case: &str) -> Result<PluginManifest, PluginError> {
    parse_manifest(&fixture_json(case))
}

fn expect_invalid(case: &str) -> Vec<String> {
    match parse_fixture(case) {
        Err(PluginError::Invalid { diagnostics }) => {
            assert!(
                !diagnostics.is_empty(),
                "{case}: Invalid must carry at least one diagnostic"
            );
            diagnostics
        }
        other => panic!("{case}: expected PluginError::Invalid, got {other:?}"),
    }
}

#[test]
fn bad_json_is_invalid() {
    let diagnostics = expect_invalid("bad-json");
    assert!(
        diagnostics.iter().any(|line| line.contains("JSON")),
        "bad-json diagnostics should mention JSON: {diagnostics:?}"
    );
}

#[test]
fn missing_name_is_invalid() {
    let diagnostics = expect_invalid("missing-name");
    assert!(
        diagnostics.iter().any(|line| line.contains("name")),
        "missing-name diagnostics should mention name: {diagnostics:?}"
    );
}

#[test]
fn bad_engines_is_invalid() {
    let diagnostics = expect_invalid("bad-engines");
    assert!(
        diagnostics.iter().any(|line| line.contains("not-a-range")),
        "bad-engines diagnostics should quote the range: {diagnostics:?}"
    );
}

#[test]
fn incompatible_engines_report_required_and_host() {
    match parse_fixture("incompatible") {
        Err(PluginError::Incompatible { required, host }) => {
            assert_eq!(required, "^9.0.0");
            assert_eq!(host, host_version().to_string());
        }
        other => panic!("incompatible: expected PluginError::Incompatible, got {other:?}"),
    }
}

#[test]
fn unknown_activation_event_is_invalid() {
    let diagnostics = expect_invalid("unknown-activation");
    assert!(
        diagnostics.iter().any(|line| line.contains("onWhatever")),
        "unknown-activation diagnostics should quote onWhatever: {diagnostics:?}"
    );
}

#[test]
fn duplicate_tool_manifest_is_valid_on_its_own() {
    let manifest = parse_fixture("duplicate-tool")
        .expect("duplicate-tool fixture must be structurally valid on its own");

    assert_eq!(manifest.name, "duplicate-tool");
    let tool = &manifest
        .extension
        .as_ref()
        .expect("duplicate-tool has extension")
        .contributes
        .tools[0];
    assert_eq!(tool.id, "duplicate-tool.echo");
    // 与 plugins/hello 冲突的是模型可见名，不是贡献 id。
    assert_eq!(tool.name, "hello_echo");
}

#[test]
fn unknown_keys_survive_roundtrip() {
    let text = fixture_json("unknown-keys");
    let original: Value = serde_json::from_str(&text).expect("fixture must be valid JSON");
    let manifest = parse_manifest(&text).expect("unknown keys must not fail validation");
    let serialized = serde_json::to_value(&manifest).expect("manifest must serialize");

    assert_eq!(
        serialized["x-top-level"], original["x-top-level"],
        "unknown top-level key must survive roundtrip"
    );
    assert_eq!(
        serialized["extension"]["x-extension-unknown"],
        original["extension"]["x-extension-unknown"],
        "unknown extension key must survive roundtrip"
    );
    assert_eq!(
        serialized["extension"]["contributes"]["x-contributes-unknown"],
        json!({ "keep": "me" }),
        "unknown contributes key must survive roundtrip"
    );
    assert_eq!(
        serialized["extension"]["engines"], original["extension"]["engines"],
        "known engines must survive roundtrip"
    );

    let reparsed: PluginManifest =
        serde_json::from_value(serialized).expect("serialized manifest must reparse");
    assert_eq!(reparsed, manifest);
}

#[test]
fn duplicate_tool_name_is_rejected_after_hello_without_unloading_hello() {
    let mut manager = PluginManager::new(host_version(), None);
    let hello_dir = repo_root().join("plugins").join("hello");

    manager
        .load(&hello_dir)
        .expect("hello sample plugin must load");
    assert_eq!(
        manager.registry().counts(),
        ContributionCounts {
            tools: 1,
            slots: 1,
            hooks: 1
        }
    );

    let error = manager
        .load(&fixture_dir("duplicate-tool"))
        .expect_err("duplicate model-visible tool name must fail activation");
    match error {
        PluginError::DuplicateContribution { kind, id } => {
            assert_eq!(kind, "tool_name");
            // 冲突信息指向已注册的那一条贡献。
            assert_eq!(id, "hello.echo");
        }
        other => panic!("expected PluginError::DuplicateContribution, got {other:?}"),
    }

    // 失败的插件没有留下任何注册，hello 保持加载。
    assert_eq!(
        manager.registry().counts(),
        ContributionCounts {
            tools: 1,
            slots: 1,
            hooks: 1
        },
        "duplicate-tool activation must not leak partial registrations"
    );
    assert!(manager.registry().tool("hello.echo").is_some());
    assert!(manager.registry().tool_by_name("hello_echo").is_some());
    assert!(manager.registry().tool("duplicate-tool.echo").is_none());
    assert!(manager.is_loaded("hello"));
    assert!(!manager.is_loaded("duplicate-tool"));
    assert_eq!(
        manager
            .list()
            .iter()
            .map(|plugin| plugin.name.as_str())
            .collect::<Vec<_>>(),
        vec!["hello"]
    );
}

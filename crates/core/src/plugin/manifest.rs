//! 插件清单解析与两步校验。
//!
//! 契约来源：`data/decisions/0003-p3-plugin-v0-contract.md` §2–§4。
//!
//! 校验顺序固定，且前一步失败不得进入后一步：
//! 1. JSON 解析（语法/类型错误 → [`PluginError::Invalid`]）。
//! 2. 只读 `extension.engines.witcode`：格式非法 → `Invalid`；与宿主版本
//!    不兼容 → [`PluginError::Incompatible`]。
//! 3. 全量语义校验（仅在兼容后执行）：插件名/版本/id/工具名格式、
//!    activationEvents 白名单、清单内贡献点唯一性。
//!
//! `extension` 缺失表示纯声明资源包，v0 允许，且不执行引擎检查。

use std::collections::HashSet;
use std::path::Path;

use witcode_plugin_api::manifest::PluginManifest;
use witcode_plugin_api::version::{is_compatible, parse_version, Version};

use super::error::PluginError;

/// v0 支持的激活事件。空数组合法，等价于 `onStartup`。
pub const SUPPORTED_ACTIVATION_EVENTS: &[&str] = &["onStartup"];

/// 当前宿主版本；取自本 crate 的 `CARGO_PKG_VERSION`。
pub fn host_version() -> Version {
    parse_version(env!("CARGO_PKG_VERSION"))
        .expect("CARGO_PKG_VERSION must be a MAJOR.MINOR.PATCH version")
}

/// 解析并校验 `plugin.json` 文本。
///
/// JSON 语法/类型错误与语义错误都返回 [`PluginError::Invalid`]；仅当
/// 清单语法合法、`engines` 格式合法且与宿主不兼容时返回
/// [`PluginError::Incompatible`]。
pub fn parse_manifest(json: &str) -> Result<PluginManifest, PluginError> {
    let manifest =
        serde_json::from_str::<PluginManifest>(json).map_err(|error| PluginError::Invalid {
            diagnostics: vec![format!("plugin manifest JSON is invalid: {error}")],
        })?;

    check_engine_compatibility(&manifest)?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// 校验插件目录名与清单 `name` 一致。
///
/// v0 约定插件目录为 `plugins/<plugin-id>/`，目录名即插件 id。该函数只
/// 检查路径最后一段的名称，不要求目录必须存在（存在性由加载器负责）。
pub fn validate_plugin_dir(dir: &Path, manifest: &PluginManifest) -> Result<(), PluginError> {
    let Some(actual) = dir.file_name().and_then(|name| name.to_str()) else {
        return Err(PluginError::Invalid {
            diagnostics: vec![format!(
                "plugin directory {} must have a UTF-8 name equal to manifest name {:?}",
                dir.display(),
                manifest.name
            )],
        });
    };

    if actual != manifest.name {
        return Err(PluginError::Invalid {
            diagnostics: vec![format!(
                "plugin directory name {actual:?} must equal manifest name {:?}",
                manifest.name
            )],
        });
    }

    Ok(())
}

/// 第二步：只读 engines，先区分 invalid 与 incompatible。
fn check_engine_compatibility(manifest: &PluginManifest) -> Result<(), PluginError> {
    let Some(extension) = &manifest.extension else {
        return Ok(());
    };

    let required = extension.engines.witcode.trim();
    if required.is_empty() {
        return Err(PluginError::Invalid {
            diagnostics: vec!["extension.engines.witcode must not be empty".to_string()],
        });
    }

    let host = host_version();
    let compatible = is_compatible(&host, required).map_err(|error| PluginError::Invalid {
        diagnostics: vec![format!(
            "extension.engines.witcode {required:?} is not a supported version range: {error}"
        )],
    })?;

    if !compatible {
        return Err(PluginError::Incompatible {
            required: required.to_string(),
            host: host.to_string(),
        });
    }

    Ok(())
}

/// 第三步：全量语义校验（兼容后才执行）。
fn validate_manifest(manifest: &PluginManifest) -> Result<(), PluginError> {
    let mut validator = ManifestValidator::new(&manifest.name);

    if !is_valid_plugin_name(&manifest.name) {
        validator.diagnostics.push(format!(
            "plugin name {:?} must match ^[a-z0-9][a-z0-9-]{{0,63}}$",
            manifest.name
        ));
    }

    if let Err(error) = parse_version(&manifest.version) {
        validator.diagnostics.push(format!(
            "plugin version {:?} must be MAJOR.MINOR.PATCH: {error}",
            manifest.version
        ));
    }

    if let Some(extension) = &manifest.extension {
        for event in &extension.activation_events {
            validator.check_activation_event(event);
        }
        for tool in &extension.contributes.tools {
            validator.check_tool(tool);
        }
        for slot in &extension.contributes.ui_slots {
            validator.check_slot(slot);
        }
        for hook in &extension.contributes.hooks {
            validator.check_hook(hook);
        }
    }

    validator.finish()
}

struct ManifestValidator<'a> {
    plugin_name: &'a str,
    diagnostics: Vec<String>,
    contribution_ids: HashSet<&'a str>,
    tool_names: HashSet<&'a str>,
    duplicate: Option<(String, String)>,
}

impl<'a> ManifestValidator<'a> {
    fn new(plugin_name: &'a str) -> Self {
        Self {
            plugin_name,
            diagnostics: Vec::new(),
            contribution_ids: HashSet::new(),
            tool_names: HashSet::new(),
            duplicate: None,
        }
    }

    fn check_activation_event(&mut self, event: &str) {
        if !SUPPORTED_ACTIVATION_EVENTS.contains(&event) {
            self.diagnostics.push(format!(
                "activation event {event:?} is not supported in v0; \
                 supported events: onStartup (an empty array is equivalent)"
            ));
        }
    }

    fn check_tool(&mut self, tool: &'a witcode_plugin_api::ToolContribution) {
        self.check_contribution_id("tool", &tool.id);

        if !is_valid_tool_name(&tool.name) {
            self.diagnostics.push(format!(
                "tool {:?} name {:?} must match ^[a-z][a-z0-9_]*$",
                tool.id, tool.name
            ));
        }

        if !self.tool_names.insert(&tool.name) {
            self.record_duplicate("tool_name", &tool.name);
        }
    }

    fn check_slot(&mut self, slot: &'a witcode_plugin_api::SlotContribution) {
        self.check_contribution_id("slot", &slot.id);
    }

    fn check_hook(&mut self, hook: &'a witcode_plugin_api::HookContribution) {
        self.check_contribution_id("hook", &hook.id);
    }

    fn check_contribution_id(&mut self, kind: &str, id: &'a str) {
        if !is_contribution_id_for(self.plugin_name, id) {
            self.diagnostics.push(format!(
                "{kind} id {id:?} must be \"{}.<local-id>\" with local-id matching \
                 ^[a-z0-9][a-z0-9._-]*$",
                self.plugin_name
            ));
        }

        if !self.contribution_ids.insert(id) {
            self.record_duplicate(kind, id);
        }
    }

    fn record_duplicate(&mut self, kind: &str, id: &str) {
        if self.duplicate.is_none() {
            self.duplicate = Some((kind.to_string(), id.to_string()));
        }
    }

    fn finish(self) -> Result<(), PluginError> {
        if !self.diagnostics.is_empty() {
            Err(PluginError::Invalid {
                diagnostics: self.diagnostics,
            })
        } else if let Some((kind, id)) = self.duplicate {
            Err(PluginError::DuplicateContribution { kind, id })
        } else {
            Ok(())
        }
    }
}

/// 插件名：`^[a-z0-9][a-z0-9-]{0,63}$`。
///
/// P15 索引/安装器复用该规则，保证 index id 与清单 `name` 使用同一闭集。
#[must_use]
pub fn is_valid_plugin_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !is_lower_alnum(bytes[0]) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|byte| is_lower_alnum(*byte) || *byte == b'-')
}

/// 贡献 id：`<plugin-name>.<local-id>`，local-id 首段由小写字母/数字开头。
fn is_contribution_id_for(plugin_name: &str, id: &str) -> bool {
    let Some((prefix, local_id)) = id.split_once('.') else {
        return false;
    };
    prefix == plugin_name && is_valid_local_id(local_id)
}

/// local-id：`^[a-z0-9][a-z0-9._-]*$`。
fn is_valid_local_id(local_id: &str) -> bool {
    let bytes = local_id.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    if !is_lower_alnum(first) {
        return false;
    }
    rest.iter()
        .all(|byte| is_lower_alnum(*byte) || matches!(*byte, b'.' | b'_' | b'-'))
}

/// 工具名：`^[a-z][a-z0-9_]*$`。
fn is_valid_tool_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    rest.iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

fn is_lower_alnum(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use witcode_plugin_api::PluginManifest;

    fn valid_manifest_value() -> serde_json::Value {
        json!({
            "name": "hello",
            "version": "0.1.0",
            "description": "Minimal WitCode plugin",
            "extension": {
                "engines": { "witcode": "^0.1.0" },
                "main": "main.json",
                "activationEvents": ["onStartup"],
                "grants": [],
                "contributes": {
                    "tools": [{
                        "id": "hello.echo",
                        "name": "hello_echo",
                        "description": "Echo the provided text.",
                        "input_schema": { "type": "object" },
                        "output_safety": "exact",
                        "risk_level": "low",
                        "side_effect_scope": "none"
                    }],
                    "ui_slots": [{
                        "id": "hello.sidebar",
                        "slot": "main.sidebar",
                        "cardinality": "many",
                        "scope": "session"
                    }],
                    "hooks": [{ "id": "hello.audit", "event": "session/created" }]
                }
            }
        })
    }

    fn parse_value(value: &serde_json::Value) -> Result<PluginManifest, PluginError> {
        parse_manifest(&value.to_string())
    }

    fn invalid_diagnostics(error: PluginError) -> Vec<String> {
        match error {
            PluginError::Invalid { diagnostics } => diagnostics,
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn parses_valid_manifest() {
        let manifest = parse_value(&valid_manifest_value()).expect("valid manifest must parse");

        assert_eq!(manifest.name, "hello");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(
            manifest.description.as_deref(),
            Some("Minimal WitCode plugin")
        );

        let extension = manifest.extension.as_ref().expect("extension present");
        assert_eq!(extension.engines.witcode, "^0.1.0");
        assert_eq!(extension.main.as_deref(), Some("main.json"));
        assert_eq!(extension.activation_events, vec!["onStartup".to_string()]);
        assert_eq!(extension.contributes.tools.len(), 1);
        assert_eq!(extension.contributes.ui_slots.len(), 1);
        assert_eq!(extension.contributes.hooks.len(), 1);

        let tool = &extension.contributes.tools[0];
        assert_eq!(tool.id, "hello.echo");
        assert_eq!(tool.name, "hello_echo");
        assert_eq!(extension.contributes.hooks[0].event, "session/created");
    }

    #[test]
    fn host_version_matches_package_version() {
        assert_eq!(host_version().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn rejects_bad_json() {
        let error = parse_manifest("{ this is not json").expect_err("bad JSON must fail");
        let diagnostics = invalid_diagnostics(error);
        assert!(!diagnostics.is_empty());
        assert!(diagnostics[0].contains("JSON"));
    }

    #[test]
    fn rejects_missing_name() {
        let mut value = valid_manifest_value();
        value.as_object_mut().unwrap().remove("name");
        let diagnostics = invalid_diagnostics(parse_value(&value).unwrap_err());
        assert!(diagnostics.iter().any(|line| line.contains("name")));
    }

    #[test]
    fn rejects_bad_engines() {
        let mut value = valid_manifest_value();
        value["extension"]["engines"]["witcode"] = json!("~0.1.0");
        assert!(matches!(
            parse_value(&value),
            Err(PluginError::Invalid { .. })
        ));

        let mut missing = valid_manifest_value();
        missing["extension"]
            .as_object_mut()
            .unwrap()
            .remove("engines");
        assert!(matches!(
            parse_value(&missing),
            Err(PluginError::Invalid { .. })
        ));

        let mut wrong_type = valid_manifest_value();
        wrong_type["extension"]["engines"] = json!("^0.1.0");
        assert!(matches!(
            parse_value(&wrong_type),
            Err(PluginError::Invalid { .. })
        ));
    }

    #[test]
    fn rejects_incompatible_engine_before_full_validation() {
        let mut value = valid_manifest_value();
        value["extension"]["engines"]["witcode"] = json!("^99.0.0");
        // 同时放一个坏 id，证明不兼容判定先于全量校验。
        value["extension"]["contributes"]["tools"][0]["id"] = json!("not-hello.echo");

        match parse_value(&value) {
            Err(PluginError::Incompatible { required, host }) => {
                assert_eq!(required, "^99.0.0");
                assert_eq!(host, env!("CARGO_PKG_VERSION"));
            }
            other => panic!("expected Incompatible, got {other:?}"),
        }
    }

    #[test]
    fn rejects_unknown_activation_event() {
        let mut value = valid_manifest_value();
        value["extension"]["activationEvents"] = json!(["onStartup", "onCommand"]);
        let diagnostics = invalid_diagnostics(parse_value(&value).unwrap_err());
        assert!(diagnostics.iter().any(|line| line.contains("onCommand")));
    }

    #[test]
    fn accepts_empty_activation_events() {
        let mut value = valid_manifest_value();
        value["extension"]["activationEvents"] = json!([]);
        assert!(parse_value(&value).is_ok());
    }

    #[test]
    fn rejects_bad_contribution_id_prefix() {
        let mut value = valid_manifest_value();
        value["extension"]["contributes"]["tools"][0]["id"] = json!("other.echo");
        let diagnostics = invalid_diagnostics(parse_value(&value).unwrap_err());
        assert!(diagnostics
            .iter()
            .any(|line| line.contains("other.echo") && line.contains("hello")));

        let mut bad_local = valid_manifest_value();
        bad_local["extension"]["contributes"]["tools"][0]["id"] = json!("hello.Echo");
        assert!(matches!(
            parse_value(&bad_local),
            Err(PluginError::Invalid { .. })
        ));

        let mut bad_slot = valid_manifest_value();
        bad_slot["extension"]["contributes"]["ui_slots"][0]["id"] = json!("hello");
        assert!(matches!(
            parse_value(&bad_slot),
            Err(PluginError::Invalid { .. })
        ));

        let mut bad_hook = valid_manifest_value();
        bad_hook["extension"]["contributes"]["hooks"][0]["id"] = json!("hello..audit");
        assert!(matches!(
            parse_value(&bad_hook),
            Err(PluginError::Invalid { .. })
        ));
    }

    #[test]
    fn rejects_bad_tool_name() {
        let mut value = valid_manifest_value();
        value["extension"]["contributes"]["tools"][0]["name"] = json!("HelloEcho");
        let diagnostics = invalid_diagnostics(parse_value(&value).unwrap_err());
        assert!(diagnostics.iter().any(|line| line.contains("HelloEcho")));
    }

    #[test]
    fn rejects_bad_plugin_name_and_version() {
        let mut bad_name = valid_manifest_value();
        bad_name["name"] = json!("Hello");
        assert!(matches!(
            parse_value(&bad_name),
            Err(PluginError::Invalid { .. })
        ));

        let mut bad_version = valid_manifest_value();
        bad_version["version"] = json!("0.1");
        assert!(matches!(
            parse_value(&bad_version),
            Err(PluginError::Invalid { .. })
        ));
    }

    #[test]
    fn rejects_duplicate_contribution_ids() {
        let mut value = valid_manifest_value();
        let tool = value["extension"]["contributes"]["tools"][0].clone();
        value["extension"]["contributes"]["tools"]
            .as_array_mut()
            .unwrap()
            .push(tool);

        match parse_value(&value) {
            Err(PluginError::DuplicateContribution { kind, id }) => {
                assert_eq!(kind, "tool");
                assert_eq!(id, "hello.echo");
            }
            other => panic!("expected DuplicateContribution, got {other:?}"),
        }
    }

    #[test]
    fn preserves_unknown_keys_through_roundtrip() {
        let mut value = valid_manifest_value();
        value["futureTop"] = json!({ "nested": [1, 2] });
        value["extension"]["futureExt"] = json!([1, 2, 3]);
        value["extension"]["engines"]["futureEngine"] = json!(true);
        value["extension"]["contributes"]["futureContributes"] = json!("keep");
        value["extension"]["contributes"]["tools"][0]["futureTool"] = json!(7);
        value["extension"]["contributes"]["ui_slots"][0]["futureSlot"] = json!({ "x": 1 });
        value["extension"]["contributes"]["hooks"][0]["futureHook"] = json!(["a"]);

        let manifest = parse_value(&value).expect("unknown keys must not fail validation");
        let serialized = serde_json::to_value(&manifest).expect("manifest must serialize");

        assert_eq!(serialized["futureTop"]["nested"][1], json!(2));
        assert_eq!(serialized["extension"]["futureExt"], json!([1, 2, 3]));
        assert_eq!(
            serialized["extension"]["engines"]["futureEngine"],
            json!(true)
        );
        assert_eq!(
            serialized["extension"]["contributes"]["futureContributes"],
            json!("keep")
        );
        assert_eq!(
            serialized["extension"]["contributes"]["tools"][0]["futureTool"],
            json!(7)
        );
        assert_eq!(
            serialized["extension"]["contributes"]["ui_slots"][0]["futureSlot"],
            json!({ "x": 1 })
        );
        assert_eq!(
            serialized["extension"]["contributes"]["hooks"][0]["futureHook"],
            json!(["a"])
        );

        let reparsed: PluginManifest =
            serde_json::from_value(serialized).expect("serialized manifest must reparse");
        assert_eq!(reparsed, manifest);
    }

    #[test]
    fn extension_is_optional() {
        let manifest = parse_manifest(r#"{"name":"hello","version":"0.1.0"}"#)
            .expect("extension-less manifest is allowed");
        assert!(manifest.extension.is_none());
        assert!(validate_plugin_dir(Path::new("plugins/hello"), &manifest).is_ok());
    }

    #[test]
    fn validates_plugin_directory_name() {
        let manifest = parse_value(&valid_manifest_value()).expect("valid manifest");
        assert!(validate_plugin_dir(Path::new("plugins/hello"), &manifest).is_ok());
        assert!(validate_plugin_dir(Path::new("plugins/hello/"), &manifest).is_ok());
        assert!(validate_plugin_dir(Path::new("hello"), &manifest).is_ok());

        let diagnostics = invalid_diagnostics(
            validate_plugin_dir(Path::new("plugins/other"), &manifest)
                .expect_err("mismatched directory must fail"),
        );
        assert!(diagnostics.iter().any(|line| line.contains("other")));
        assert!(diagnostics.iter().any(|line| line.contains("hello")));
    }
}

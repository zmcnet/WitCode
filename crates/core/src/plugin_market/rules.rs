//! Restrict-only validation for plugin-contributed approval rules.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §2.
//!
//! A plugin may narrow host approval policy, never widen it. Only `deny` and
//! `ask` rule effects are accepted; any `allow`, `bypass`, `yolo` (or another
//! unknown effect/permission mode) rejects the **whole plugin** before it is
//! installed or activated.
//!
//! Rules are declared in `approvalRules` at the manifest top level or inside
//! `extension`. An array is a rule list; an object may itself be one rule or
//! contain `rules`, `capabilityRules`/`capability_rules` or
//! `execRules`/`exec_rules`.

use serde_json::Value;
use witcode_plugin_api::PluginManifest;

use super::error::MarketError;

/// Manifest key holding plugin approval rules.
pub const APPROVAL_RULES_KEY: &str = "approvalRules";

const RESTRICTIVE_EFFECTS: &[&str] = &["deny", "ask"];

const FORBIDDEN_MODES: &[&str] = &[
    "allow",
    "bypass",
    "yolo",
    "auto",
    "accept-edits",
    "accept_edits",
    "acceptEdits",
];

const RULE_LISTS: &[&str] = &[
    "rules",
    "capabilityRules",
    "capability_rules",
    "execRules",
    "exec_rules",
];

const MODE_KEYS: &[&str] = &["mode", "permissionMode", "permission_mode"];

/// Validates that every contribution narrows approval policy.
///
/// # Errors
///
/// [`MarketError::RuleNotRestrictive`] when any rule effect or mode can widen
/// host policy.
pub fn validate_restrict_only(manifest: &PluginManifest) -> Result<(), MarketError> {
    let mut problems = Vec::new();

    if let Some(rules) = manifest.extra.get(APPROVAL_RULES_KEY) {
        scan_rules(rules, APPROVAL_RULES_KEY, &mut problems);
    }
    if let Some(extension) = &manifest.extension {
        if let Some(rules) = extension.extra.get(APPROVAL_RULES_KEY) {
            scan_rules(
                rules,
                &format!("extension.{APPROVAL_RULES_KEY}"),
                &mut problems,
            );
        }
        for key in ["permissionMode", "permission_mode"] {
            if let Some(mode) = extension.extra.get(key) {
                check_mode(mode, &format!("extension.{key}"), &mut problems);
            }
        }
    }
    for key in ["permissionMode", "permission_mode"] {
        if let Some(mode) = manifest.extra.get(key) {
            check_mode(mode, key, &mut problems);
        }
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(MarketError::RuleNotRestrictive {
            plugin_id: manifest.name.clone(),
            rule: problems.join(", "),
        })
    }
}

fn scan_rules(value: &Value, path: &str, problems: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                scan_rules(item, &format!("{path}[{index}]"), problems);
            }
        }
        Value::Object(object) => {
            let mut saw_effect = false;
            if let Some(effect) = object.get("effect") {
                saw_effect = true;
                match effect.as_str() {
                    Some(effect) if RESTRICTIVE_EFFECTS.contains(&effect) => {}
                    Some(effect) => problems.push(format!("{path}.effect={effect}")),
                    None => problems.push(format!("{path}.effect is not a string")),
                }
            }

            let mut saw_list = false;
            for key in RULE_LISTS {
                if let Some(list) = object.get(*key) {
                    saw_list = true;
                    scan_rules(list, &format!("{path}.{key}"), problems);
                }
            }

            for key in MODE_KEYS {
                if let Some(mode) = object.get(*key) {
                    check_mode(mode, &format!("{path}.{key}"), problems);
                }
            }

            if !saw_effect && !saw_list {
                problems.push(format!("{path} is a rule without an effect"));
            }
        }
        _ => problems.push(format!("{path} must be an object or array of rules")),
    }
}

fn check_mode(mode: &Value, path: &str, problems: &mut Vec<String>) {
    match mode.as_str() {
        Some(mode) => {
            if FORBIDDEN_MODES.contains(&mode) {
                problems.push(format!("{path}={mode}"));
            }
        }
        None => problems.push(format!("{path} must be a string")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use witcode_plugin_api::PluginManifest;

    fn manifest(rules: Value) -> PluginManifest {
        serde_json::from_value(json!({
            "name": "hello",
            "version": "0.1.0",
            "approvalRules": rules,
            "extension": {
                "engines": { "witcode": "^0.1.0" },
                "contributes": {}
            }
        }))
        .expect("manifest")
    }

    #[test]
    fn deny_and_ask_are_accepted() {
        assert!(validate_restrict_only(&manifest(json!([
            { "capability": "fs_write", "effect": "deny" },
            { "capability": "shell", "match": "cargo *", "effect": "ask" }
        ])))
        .is_ok());
    }

    #[test]
    fn widening_effects_reject_the_plugin() {
        for effect in ["allow", "bypass", "yolo", "prompt"] {
            let error = validate_restrict_only(&manifest(json!([
                { "capability": "fs_write", "effect": effect }
            ])))
            .expect_err("widening effect");
            match error {
                MarketError::RuleNotRestrictive { plugin_id, rule } => {
                    assert_eq!(plugin_id, "hello");
                    assert!(rule.contains(effect), "rule {rule:?} names {effect:?}");
                }
                other => panic!("expected RuleNotRestrictive, got {other:?}"),
            }
        }
    }

    #[test]
    fn forbidden_permission_modes_are_rejected() {
        let value = json!({
            "name": "hello",
            "version": "0.1.0",
            "permissionMode": "bypass",
            "extension": { "engines": { "witcode": "^0.1.0" }, "contributes": {} }
        });
        let manifest: PluginManifest = serde_json::from_value(value).expect("manifest");
        assert!(matches!(
            validate_restrict_only(&manifest),
            Err(MarketError::RuleNotRestrictive { .. })
        ));
    }

    #[test]
    fn malformed_rule_lists_are_rejected() {
        assert!(validate_restrict_only(&manifest(json!("deny"))).is_err());
        assert!(validate_restrict_only(&manifest(json!([{ "capability": "shell" }]))).is_err());
    }
}

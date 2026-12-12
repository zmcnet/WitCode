//! Screen-manifest rules: compile terminal patterns and evaluate a screen
//! buffer into a [`StateSignal`] (decision 0018 §1–§2).
//!
//! Patterns are Rust `regex` expressions evaluated in declaration order; the
//! first match wins. Validation rejects empty manifests, duplicate/non-token
//! rule ids and uncompilable patterns.

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::error::RuntimeValidationError;
use super::state::{is_valid_rule_id, RuntimeStatus, StateSignal, StateSource};

/// Maximum characters kept in a screen-match evidence snippet.
pub const MAX_SCREEN_EVIDENCE_CHARS: usize = 240;

/// One screen rule: a regex plus the status it implies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRule {
    /// Rule id (lowercase-safe token); appears in `runtime/state-changed`.
    pub id: String,
    /// Rust `regex` pattern matched against the screen buffer.
    pub pattern: String,
    /// Status reported when the pattern matches.
    pub status: RuntimeStatus,
}

/// Declarative screen rules shipped with a runtime descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenManifest {
    /// Manifest version chosen by the descriptor author.
    pub version: String,
    /// Rules in evaluation order.
    pub rules: Vec<ScreenRule>,
    /// Optional integrity signature over the manifest contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl ScreenManifest {
    /// Compiles every rule, failing closed on the first invalid manifest.
    pub fn compile(&self) -> Result<CompiledScreenManifest, RuntimeValidationError> {
        CompiledScreenManifest::compile(self)
    }
}

#[derive(Debug, Clone)]
struct CompiledScreenRule {
    id: String,
    pattern: Regex,
    status: RuntimeStatus,
}

/// A manifest whose regular expressions have been compiled once.
#[derive(Debug, Clone)]
pub struct CompiledScreenManifest {
    version: String,
    signature: Option<String>,
    rules: Vec<CompiledScreenRule>,
}

impl CompiledScreenManifest {
    /// Compiles `manifest` into reusable regexes.
    ///
    /// Rejects empty versions, empty rule sets, invalid/duplicate rule ids and
    /// patterns that the `regex` crate cannot compile.
    pub fn compile(manifest: &ScreenManifest) -> Result<Self, RuntimeValidationError> {
        let mut diagnostics = Vec::new();

        if manifest.version.trim().is_empty() {
            diagnostics.push(super::error::RuntimeDiagnostic {
                field: "screen_manifest.version".to_owned(),
                reason: "must not be empty".to_owned(),
            });
        }
        if manifest.rules.is_empty() {
            diagnostics.push(super::error::RuntimeDiagnostic {
                field: "screen_manifest.rules".to_owned(),
                reason: "must not be empty".to_owned(),
            });
        }

        let mut rules = Vec::with_capacity(manifest.rules.len());
        let mut seen_ids = std::collections::BTreeMap::new();
        for (index, rule) in manifest.rules.iter().enumerate() {
            if !is_valid_rule_id(&rule.id) {
                diagnostics.push(super::error::RuntimeDiagnostic {
                    field: format!("screen_manifest.rules[{index}].id"),
                    reason: "must match ^[A-Za-z0-9][A-Za-z0-9._-]*$ and be at most 128 bytes"
                        .to_owned(),
                });
            } else if let Some(first) = seen_ids.insert(rule.id.as_str(), index) {
                diagnostics.push(super::error::RuntimeDiagnostic {
                    field: format!("screen_manifest.rules[{index}].id"),
                    reason: format!(
                        "duplicate rule id {:?} (first declared at index {first})",
                        rule.id
                    ),
                });
            }

            if rule.pattern.is_empty() {
                diagnostics.push(super::error::RuntimeDiagnostic {
                    field: format!("screen_manifest.rules[{index}].pattern"),
                    reason: "must not be empty".to_owned(),
                });
                continue;
            }

            match Regex::new(&rule.pattern) {
                Ok(pattern) => rules.push(CompiledScreenRule {
                    id: rule.id.clone(),
                    pattern,
                    status: rule.status,
                }),
                Err(error) => diagnostics.push(super::error::RuntimeDiagnostic {
                    field: format!("screen_manifest.rules[{index}].pattern"),
                    reason: format!("invalid regex: {error}"),
                }),
            }
        }

        if diagnostics.is_empty() {
            Ok(Self {
                version: manifest.version.clone(),
                signature: manifest.signature.clone(),
                rules,
            })
        } else {
            Err(RuntimeValidationError::new(diagnostics))
        }
    }

    /// Manifest version.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Optional manifest signature.
    pub fn signature(&self) -> Option<&str> {
        self.signature.as_deref()
    }

    /// Number of compiled rules.
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Evaluates `text` and returns the first matching rule as a signal.
    ///
    /// The evidence is the trimmed line containing the match, truncated to
    /// [`MAX_SCREEN_EVIDENCE_CHARS`] characters.
    pub fn evaluate_screen(&self, text: &str, observed_at_ms: u64) -> Option<StateSignal> {
        for rule in &self.rules {
            if let Some(matched) = rule.pattern.find(text) {
                let evidence = truncate_evidence(matched_line(text, matched.start()));
                return Some(StateSignal {
                    source: StateSource::Screen,
                    status: rule.status,
                    rule_id: Some(rule.id.clone()),
                    evidence: Some(evidence),
                    observed_at_ms,
                });
            }
        }
        None
    }
}

fn matched_line(text: &str, match_start: usize) -> &str {
    let start = text[..match_start].rfind('\n').map_or(0, |index| index + 1);
    let end = text[match_start..]
        .find('\n')
        .map_or(text.len(), |index| match_start + index);
    text[start..end].trim_end_matches('\r').trim()
}

fn truncate_evidence(line: &str) -> String {
    let mut characters = line.chars();
    let mut evidence: String = characters
        .by_ref()
        .take(MAX_SCREEN_EVIDENCE_CHARS)
        .collect();
    if characters.next().is_some() {
        evidence.push('…');
    }
    evidence
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn manifest(rules: Vec<ScreenRule>) -> ScreenManifest {
        ScreenManifest {
            version: "1".to_owned(),
            rules,
            signature: None,
        }
    }

    #[test]
    fn first_matching_rule_wins() {
        let manifest = manifest(vec![
            ScreenRule {
                id: "approval".to_owned(),
                pattern: r"Approve\?".to_owned(),
                status: RuntimeStatus::Blocked,
            },
            ScreenRule {
                id: "working".to_owned(),
                pattern: r"Approve\?".to_owned(),
                status: RuntimeStatus::Working,
            },
        ]);
        let compiled = manifest.compile().expect("compile");
        let signal = compiled
            .evaluate_screen("line\nApprove? [y/N]\nline", 7)
            .expect("match");
        assert_eq!(signal.source, StateSource::Screen);
        assert_eq!(signal.status, RuntimeStatus::Blocked);
        assert_eq!(signal.rule_id.as_deref(), Some("approval"));
        assert_eq!(signal.evidence.as_deref(), Some("Approve? [y/N]"));
        assert_eq!(signal.observed_at_ms, 7);
    }

    #[test]
    fn no_match_returns_none() {
        let compiled = manifest(vec![ScreenRule {
            id: "working".to_owned(),
            pattern: "Working".to_owned(),
            status: RuntimeStatus::Working,
        }])
        .compile()
        .expect("compile");
        assert!(compiled.evaluate_screen("all quiet", 1).is_none());
    }

    #[test]
    fn compile_rejects_empty_and_invalid_manifests() {
        let empty = ScreenManifest {
            version: String::new(),
            rules: Vec::new(),
            signature: None,
        };
        let error = empty.compile().expect_err("must reject");
        let fields: Vec<&str> = error
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.field.as_str())
            .collect();
        assert!(fields.contains(&"screen_manifest.version"));
        assert!(fields.contains(&"screen_manifest.rules"));

        let duplicate = manifest(vec![
            ScreenRule {
                id: "same".to_owned(),
                pattern: "a".to_owned(),
                status: RuntimeStatus::Idle,
            },
            ScreenRule {
                id: "same".to_owned(),
                pattern: "b".to_owned(),
                status: RuntimeStatus::Working,
            },
        ]);
        let error = duplicate.compile().expect_err("duplicate id");
        assert!(error.diagnostics[0].field.ends_with("].id"));

        let invalid = manifest(vec![ScreenRule {
            id: "bad".to_owned(),
            pattern: "(".to_owned(),
            status: RuntimeStatus::Working,
        }]);
        let error = invalid.compile().expect_err("invalid regex");
        assert!(error.diagnostics[0].field.ends_with("].pattern"));
    }

    #[test]
    fn evidence_line_is_truncated() {
        let compiled = manifest(vec![ScreenRule {
            id: "long".to_owned(),
            pattern: "needle".to_owned(),
            status: RuntimeStatus::Working,
        }])
        .compile()
        .expect("compile");
        let text = format!("{}needle{}", "a".repeat(300), "b".repeat(300));
        let signal = compiled.evaluate_screen(&text, 0).expect("match");
        let evidence = signal.evidence.expect("evidence");
        assert_eq!(evidence.chars().count(), MAX_SCREEN_EVIDENCE_CHARS + 1);
        assert!(evidence.ends_with('…'));
    }
}

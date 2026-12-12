//! Declarative external-agent runtime descriptors and detection (SPEC §3.3,
//! decision 0018 §1).
//!
//! A descriptor is pure data: it declares how to detect, launch and resume an
//! external agent, which state sources to trust and how to read its
//! transcript. Nothing in this module spawns a process, writes to a terminal
//! or sends text.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::error::{DiagnosticSink, RuntimeValidationError};
use super::screen::{CompiledScreenManifest, ScreenManifest};
use super::state::StateSource;

/// Placeholder replaced with the native session reference during resume.
pub const SESSION_REF_PLACEHOLDER: &str = "{session_ref}";

/// Resume reference kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResumeKind {
    /// Opaque session id (for example a UUID).
    Id,
    /// Session transcript path.
    Path,
}

/// Process/environment detection hints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectSpec {
    /// Process names matched case-insensitively (`.exe` suffix optional).
    pub process_names: Vec<String>,
    /// Environment variable whose mere presence suggests this runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_hint: Option<String>,
}

/// Launch command; the working directory is always the session workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchSpec {
    /// Executable plus arguments; passed to the host, never through a shell.
    pub argv: Vec<String>,
    /// Must be literally `"workspace"`.
    pub cwd: String,
}

/// Resume command template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeSpec {
    /// Kind of the session reference.
    pub kind: ResumeKind,
    /// Argument template; must contain [`SESSION_REF_PLACEHOLDER`].
    pub argv_template: Vec<String>,
}

/// Transcript adapter declaration (read-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSpec {
    /// Host-provided adapter id.
    pub adapter_id: String,
    /// Wire format; P16 only supports JSONL.
    pub format: TranscriptFormat,
    /// How the transcript file is located.
    pub locate: TranscriptLocate,
}

/// Transcript wire format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptFormat {
    /// One JSON object per line.
    Jsonl,
}

/// Transcript location strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptLocate {
    /// The session meta supplies the transcript path.
    SessionPath,
    /// The adapter derives the path from the session reference.
    Derived,
}

/// Capabilities the descriptor claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeCapabilities {
    /// The runtime accepts interactive prompts.
    pub can_prompt: bool,
    /// The runtime can display approval prompts that this host understands.
    pub can_approve: bool,
    /// Resume is supported (must agree with `resume`).
    pub can_resume: bool,
    /// A read-only transcript stream is available (must agree with
    /// `transcript`).
    pub can_stream_transcript: bool,
}

/// Pure-data descriptor for an external agent runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRuntimeDescriptor {
    /// Stable id matching `^[a-z0-9][a-z0-9-]*$`.
    pub id: String,
    /// Human-readable name; falls back to [`Self::id`] when empty.
    #[serde(default)]
    pub display_name: String,
    /// Free-form tags for grouping/sorting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Process/environment detection hints.
    pub detect: DetectSpec,
    /// Launch command.
    pub launch: LaunchSpec,
    /// Optional resume command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeSpec>,
    /// Ordered state-source preference (`hook`/`osc` > `screen` > `process`).
    pub state_sources: Vec<StateSource>,
    /// Optional screen rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_manifest: Option<ScreenManifest>,
    /// Optional read-only transcript adapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<TranscriptSpec>,
    /// Claimed capabilities.
    pub capabilities: RuntimeCapabilities,
}

impl AgentRuntimeDescriptor {
    /// Human-readable label: `display_name` when non-empty, else `id`.
    pub fn label(&self) -> &str {
        if self.display_name.trim().is_empty() {
            &self.id
        } else {
            &self.display_name
        }
    }

    /// Validates every descriptor field; returns all diagnostics at once.
    pub fn validate(&self) -> Result<(), RuntimeValidationError> {
        validate_descriptor(self)
    }
}

/// Validates `descriptor`; returns every problem in deterministic order.
///
/// Checks: id shape, detect hints, launch argv/`cwd`, resume template,
/// non-empty unique state sources, screen-manifest rules (via compilation),
/// transcript adapter and capability consistency.
pub fn validate_descriptor(
    descriptor: &AgentRuntimeDescriptor,
) -> Result<(), RuntimeValidationError> {
    let mut diagnostics = DiagnosticSink::default();

    validate_id(&descriptor.id, &mut diagnostics);
    validate_detect(&descriptor.detect, &mut diagnostics);
    validate_launch(&descriptor.launch, &mut diagnostics);
    validate_resume(descriptor.resume.as_ref(), &mut diagnostics);
    validate_state_sources(&descriptor.state_sources, &mut diagnostics);
    validate_screen(descriptor.screen_manifest.as_ref(), &mut diagnostics);
    validate_transcript(descriptor.transcript.as_ref(), &mut diagnostics);
    validate_capabilities(descriptor, &mut diagnostics);

    diagnostics.finish()
}

fn validate_id(id: &str, diagnostics: &mut DiagnosticSink) {
    if !is_valid_runtime_id(id) {
        diagnostics.push("id", "must match ^[a-z0-9][a-z0-9-]*$");
    }
}

/// Returns `true` for ids matching `^[a-z0-9][a-z0-9-]*$`.
pub(crate) fn is_valid_runtime_id(value: &str) -> bool {
    static RUNTIME_ID: OnceLock<Regex> = OnceLock::new();
    RUNTIME_ID
        .get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]*$").expect("runtime id regex is valid"))
        .is_match(value)
}

fn validate_detect(detect: &DetectSpec, diagnostics: &mut DiagnosticSink) {
    let mut usable_process_names = 0usize;
    for (index, name) in detect.process_names.iter().enumerate() {
        if name.is_empty() {
            diagnostics.push(
                format!("detect.process_names[{index}]"),
                "must not be empty",
            );
        } else if name.trim() != name {
            diagnostics.push(
                format!("detect.process_names[{index}]"),
                "must not have leading/trailing whitespace",
            );
        } else if name.contains(['/', '\\']) {
            diagnostics.push(
                format!("detect.process_names[{index}]"),
                "must be a process name, not a path",
            );
        } else if name.chars().any(char::is_control) {
            diagnostics.push(
                format!("detect.process_names[{index}]"),
                "must not contain control characters",
            );
        } else {
            usable_process_names += 1;
        }
    }

    let hint = detect.env_hint.as_deref();
    if let Some(hint) = hint {
        if hint.trim().is_empty() {
            diagnostics.push("detect.env_hint", "must not be empty");
        } else if hint.contains('=') || hint.chars().any(char::is_control) {
            diagnostics.push(
                "detect.env_hint",
                "must be an environment variable name without '=' or control characters",
            );
        }
    }

    let has_hint = hint.is_some_and(|hint| !hint.trim().is_empty());
    if usable_process_names == 0 && !has_hint {
        diagnostics.push(
            "detect",
            "must declare at least one usable process name or env_hint",
        );
    }
}

fn validate_launch(launch: &LaunchSpec, diagnostics: &mut DiagnosticSink) {
    validate_argv("launch.argv", &launch.argv, diagnostics);
    if launch.cwd != "workspace" {
        diagnostics.push("launch.cwd", "must be \"workspace\"");
    }
}

fn validate_resume(resume: Option<&ResumeSpec>, diagnostics: &mut DiagnosticSink) {
    let Some(resume) = resume else {
        return;
    };

    validate_argv("resume.argv_template", &resume.argv_template, diagnostics);
    if !resume
        .argv_template
        .iter()
        .any(|argument| argument.contains(SESSION_REF_PLACEHOLDER))
    {
        diagnostics.push(
            "resume.argv_template",
            format!("must contain {SESSION_REF_PLACEHOLDER}"),
        );
    }
}

fn validate_argv(field: &str, argv: &[String], diagnostics: &mut DiagnosticSink) {
    if argv.is_empty() {
        diagnostics.push(field, "must not be empty");
        return;
    }
    for (index, argument) in argv.iter().enumerate() {
        if argument.is_empty() {
            diagnostics.push(format!("{field}[{index}]"), "must not be empty");
        } else if argument.contains(['\0', '\n', '\r']) {
            diagnostics.push(
                format!("{field}[{index}]"),
                "must not contain NUL or line breaks",
            );
        }
    }
}

fn validate_state_sources(sources: &[StateSource], diagnostics: &mut DiagnosticSink) {
    if sources.is_empty() {
        diagnostics.push("state_sources", "must not be empty");
        return;
    }

    let mut seen = std::collections::BTreeSet::new();
    for (index, source) in sources.iter().enumerate() {
        if !seen.insert(*source) {
            diagnostics.push(
                format!("state_sources[{index}]"),
                format!("duplicate source {:?}", source.as_str()),
            );
        }
    }
}

fn validate_screen(manifest: Option<&ScreenManifest>, diagnostics: &mut DiagnosticSink) {
    let Some(manifest) = manifest else {
        return;
    };
    if let Err(error) = CompiledScreenManifest::compile(manifest) {
        for diagnostic in error.diagnostics {
            diagnostics.push(diagnostic.field, diagnostic.reason);
        }
    }
}

fn validate_transcript(transcript: Option<&TranscriptSpec>, diagnostics: &mut DiagnosticSink) {
    let Some(transcript) = transcript else {
        return;
    };
    if transcript.adapter_id.trim().is_empty() {
        diagnostics.push("transcript.adapter_id", "must not be empty");
    } else if transcript.adapter_id.chars().any(char::is_control) {
        diagnostics.push(
            "transcript.adapter_id",
            "must not contain control characters",
        );
    }
}

fn validate_capabilities(descriptor: &AgentRuntimeDescriptor, diagnostics: &mut DiagnosticSink) {
    if descriptor.capabilities.can_resume != descriptor.resume.is_some() {
        diagnostics.push(
            "capabilities.can_resume",
            "must be true if and only if `resume` is declared",
        );
    }
    if descriptor.capabilities.can_stream_transcript != descriptor.transcript.is_some() {
        diagnostics.push(
            "capabilities.can_stream_transcript",
            "must be true if and only if `transcript` is declared",
        );
    }
}

/// Checks whether `descriptor` matches the observed process table and
/// environment.
///
/// Process names are compared case-insensitively after taking the file name
/// and stripping a trailing `.exe`, so `claude`, `Claude.EXE` and
/// `C:\tools\claude.exe` all match. `env_hint` matches when the variable name
/// is present (case-insensitive), regardless of its value.
pub fn detect(
    descriptor: &AgentRuntimeDescriptor,
    process_names: &[String],
    env: &BTreeMap<String, String>,
) -> bool {
    if let Some(hint) = descriptor.detect.env_hint.as_deref() {
        if !hint.is_empty() && env.keys().any(|key| key.eq_ignore_ascii_case(hint)) {
            return true;
        }
    }

    let expected: Vec<String> = descriptor
        .detect
        .process_names
        .iter()
        .map(|name| normalize_process_name(name))
        .filter(|name| !name.is_empty())
        .collect();
    if expected.is_empty() {
        return false;
    }

    process_names.iter().any(|observed| {
        let observed = normalize_process_name(observed);
        !observed.is_empty() && expected.iter().any(|name| name == &observed)
    })
}

fn normalize_process_name(name: &str) -> String {
    let file_name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_ascii_lowercase();
    file_name
        .strip_suffix(".exe")
        .unwrap_or(file_name.as_str())
        .to_owned()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::agent_runtime::screen::ScreenRule;
    use crate::agent_runtime::state::RuntimeStatus;

    fn valid_descriptor() -> AgentRuntimeDescriptor {
        AgentRuntimeDescriptor {
            id: "mock-agent".to_owned(),
            display_name: "Mock Agent".to_owned(),
            tags: vec!["test".to_owned()],
            detect: DetectSpec {
                process_names: vec!["mock-agent".to_owned(), "node".to_owned()],
                env_hint: Some("MOCK_AGENT_SESSION".to_owned()),
            },
            launch: LaunchSpec {
                argv: vec!["mock-agent".to_owned(), "--interactive".to_owned()],
                cwd: "workspace".to_owned(),
            },
            resume: Some(ResumeSpec {
                kind: ResumeKind::Id,
                argv_template: vec![
                    "mock-agent".to_owned(),
                    "--resume".to_owned(),
                    SESSION_REF_PLACEHOLDER.to_owned(),
                ],
            }),
            state_sources: vec![
                StateSource::Hook,
                StateSource::Osc,
                StateSource::Screen,
                StateSource::Process,
            ],
            screen_manifest: Some(ScreenManifest {
                version: "1".to_owned(),
                rules: vec![ScreenRule {
                    id: "approval".to_owned(),
                    pattern: r"Approve\?".to_owned(),
                    status: RuntimeStatus::Blocked,
                }],
                signature: None,
            }),
            transcript: Some(TranscriptSpec {
                adapter_id: "mock-jsonl".to_owned(),
                format: TranscriptFormat::Jsonl,
                locate: TranscriptLocate::SessionPath,
            }),
            capabilities: RuntimeCapabilities {
                can_prompt: true,
                can_approve: false,
                can_resume: true,
                can_stream_transcript: true,
            },
        }
    }

    #[test]
    fn valid_descriptor_passes_validation() {
        let descriptor = valid_descriptor();
        assert!(descriptor.validate().is_ok());
        assert_eq!(descriptor.label(), "Mock Agent");
    }

    #[test]
    fn blank_display_name_falls_back_to_id() {
        let mut descriptor = valid_descriptor();
        descriptor.display_name.clear();
        assert_eq!(descriptor.label(), "mock-agent");
    }

    #[test]
    fn invalid_fields_are_reported_together() {
        let mut descriptor = valid_descriptor();
        descriptor.id = "Bad_ID".to_owned();
        descriptor.launch.argv.clear();
        descriptor.launch.cwd = "home".to_owned();
        descriptor.resume = Some(ResumeSpec {
            kind: ResumeKind::Id,
            argv_template: vec!["mock-agent".to_owned()],
        });
        descriptor.state_sources = vec![StateSource::Hook, StateSource::Hook];
        descriptor.capabilities.can_resume = false;

        let fields: Vec<String> = descriptor
            .validate()
            .expect_err("must reject")
            .diagnostics
            .into_iter()
            .map(|diagnostic| diagnostic.field)
            .collect();
        assert!(fields.contains(&"id".to_owned()));
        assert!(fields.contains(&"launch.argv".to_owned()));
        assert!(fields.contains(&"launch.cwd".to_owned()));
        assert!(fields.contains(&"resume.argv_template".to_owned()));
        assert!(fields.contains(&"state_sources[1]".to_owned()));
        assert!(fields.contains(&"capabilities.can_resume".to_owned()));
    }

    #[test]
    fn empty_state_sources_and_bad_screen_rules_are_rejected() {
        let mut descriptor = valid_descriptor();
        descriptor.state_sources.clear();
        descriptor.screen_manifest = Some(ScreenManifest {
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
        });

        let fields: Vec<String> = descriptor
            .validate()
            .expect_err("must reject")
            .diagnostics
            .into_iter()
            .map(|diagnostic| diagnostic.field)
            .collect();
        assert!(fields.contains(&"state_sources".to_owned()));
        assert!(fields.iter().any(|field| field.ends_with("].id")));
        assert!(fields.iter().any(|field| field.ends_with("].pattern")));
    }

    #[test]
    fn capability_and_transcript_mismatch_is_rejected() {
        let mut descriptor = valid_descriptor();
        descriptor.transcript = None;
        assert_eq!(
            descriptor.validate().expect_err("must reject").diagnostics[0].field,
            "capabilities.can_stream_transcript"
        );
    }

    #[test]
    fn detect_is_case_insensitive_and_ignores_exe_and_paths() {
        let descriptor = valid_descriptor();
        let empty = BTreeMap::new();

        assert!(detect(&descriptor, &["MOCK-AGENT.EXE".to_owned()], &empty));
        assert!(detect(
            &descriptor,
            &["C:\\tools\\Mock-Agent.exe".to_owned()],
            &empty
        ));
        assert!(detect(&descriptor, &["NODE".to_owned()], &empty));
        assert!(!detect(&descriptor, &["other".to_owned()], &empty));

        let env = BTreeMap::from([("mock_agent_session".to_owned(), String::new())]);
        assert!(detect(&descriptor, &[], &env));
    }

    #[test]
    fn detect_without_usable_names_or_hint_never_matches() {
        let mut descriptor = valid_descriptor();
        descriptor.detect.process_names.clear();
        descriptor.detect.env_hint = None;
        assert!(!detect(
            &descriptor,
            &["mock-agent".to_owned()],
            &BTreeMap::new()
        ));
    }

    #[test]
    fn descriptor_json_uses_contract_names() {
        let json = r#"{
            "id": "codex",
            "display_name": "Codex",
            "detect": {"process_names": ["codex"]},
            "launch": {"argv": ["codex"], "cwd": "workspace"},
            "resume": {"kind": "id", "argv_template": ["codex", "resume", "{session_ref}"]},
            "state_sources": ["hook", "screen", "process"],
            "screen_manifest": {
                "version": "1",
                "rules": [{"id": "blocked", "pattern": "Approval", "status": "blocked"}]
            },
            "transcript": {"adapter_id": "codex-jsonl", "format": "jsonl", "locate": "derived"},
            "capabilities": {
                "can_prompt": true,
                "can_approve": true,
                "can_resume": true,
                "can_stream_transcript": true
            }
        }"#;
        let descriptor: AgentRuntimeDescriptor =
            serde_json::from_str(json).expect("deserialize descriptor");
        assert!(descriptor.validate().is_ok());
        assert_eq!(descriptor.launch.cwd, "workspace");
        assert_eq!(descriptor.resume.expect("resume").kind, ResumeKind::Id);
        assert_eq!(
            descriptor.transcript.expect("transcript").locate,
            TranscriptLocate::Derived
        );
    }
}

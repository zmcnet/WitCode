//! `memory_write`: explicit long-term memory writes from the model (P14).
//!
//! Contract: `data/decisions/0016-p14-partner-memory-contract.md` §3.
//!
//! The tool never touches the memory store directly: the host injects a
//! [`MemorySink`] backed by `witcode_core::memory::MemoryStore`. This module
//! owns argument validation and a defense-in-depth secret scan; the store keeps
//! its own scan and is still the single write path.
//!
//! Every invocation is `always_ask` + `High` risk + `Workspace` side effects,
//! so an allow rule can never silently approve a memory write.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::fs::{arg_str, invalid_args};
use crate::types::{
    OutputSafety, RiskLevel, SideEffectScope, Tool, ToolContext, ToolResult, ToolSpec,
};

/// Tool name used in model tool calls.
pub const MEMORY_WRITE_TOOL: &str = "memory_write";

/// Maximum content length accepted from the model (mirrors the core limit).
pub const MAX_MEMORY_CONTENT_CHARS: usize = 8_000;

/// Maximum number of tags accepted from the model.
pub const MAX_MEMORY_TAGS: usize = 32;

/// Maximum tag length accepted from the model.
pub const MAX_MEMORY_TAG_CHARS: usize = 64;

/// Closed scope set (SPEC §10.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryWriteScope {
    /// Cross-project user preferences.
    User,
    /// Repository/project scope.
    Project,
    /// Workspace scope.
    Workspace,
    /// Session/local machine scope.
    Local,
}

impl MemoryWriteScope {
    /// Stable lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::Local => "local",
        }
    }

    /// Parses the closed scope set.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "user" => Some(Self::User),
            "project" => Some(Self::Project),
            "workspace" => Some(Self::Workspace),
            "local" => Some(Self::Local),
            _ => None,
        }
    }
}

/// Closed memory-kind set (SPEC §10.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryWriteKind {
    /// User preference.
    Preference,
    /// Durable fact.
    Fact,
    /// Decision made in the session.
    Decision,
    /// Project convention.
    Convention,
    /// Session episode.
    Episode,
}

impl MemoryWriteKind {
    /// Stable lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preference => "preference",
            Self::Fact => "fact",
            Self::Decision => "decision",
            Self::Convention => "convention",
            Self::Episode => "episode",
        }
    }

    /// Parses the closed kind set.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "preference" => Some(Self::Preference),
            "fact" => Some(Self::Fact),
            "decision" => Some(Self::Decision),
            "convention" => Some(Self::Convention),
            "episode" => Some(Self::Episode),
            _ => None,
        }
    }
}

/// Validated memory write handed to the host sink.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryWriteInput {
    /// Memory body.
    pub content: String,
    /// Scope.
    pub scope: MemoryWriteScope,
    /// Kind.
    pub kind: MemoryWriteKind,
    /// Free-form tags.
    pub tags: Vec<String>,
    /// Importance in `0..=1`.
    pub importance: f32,
    /// Session that requested the write.
    pub session_id: String,
    /// Workspace key used for project/workspace scopes.
    pub scope_key: Option<String>,
}

/// Receipt returned by the host after a successful write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryWriteReceipt {
    /// Assigned memory id.
    pub memory_id: String,
    /// Stored scope name.
    pub scope: String,
    /// Stored kind name.
    pub kind: String,
    /// Stored status name (`active`).
    pub status: String,
}

/// Sink failures surfaced to the model as error observations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MemorySinkError {
    /// The content/tags matched a secret pattern; nothing was stored.
    #[error("memory content looks like a secret: {0}")]
    SecretDetected(String),
    /// The record failed store validation.
    #[error("memory write rejected: {0}")]
    Invalid(String),
    /// The store is unavailable in this host configuration.
    #[error("memory store is unavailable: {0}")]
    Unavailable(String),
}

/// Host-provided memory write path (implemented over `MemoryStore`).
pub trait MemorySink: Send + Sync {
    /// Stores one memory record, assigning a fresh id.
    fn remember(&self, input: MemoryWriteInput) -> Result<MemoryWriteReceipt, MemorySinkError>;
}

/// `memory_write` tool.
pub struct MemoryWriteTool {
    spec: ToolSpec,
    sink: Arc<dyn MemorySink>,
}

impl MemoryWriteTool {
    /// Creates the tool with its host sink.
    pub fn new(sink: Arc<dyn MemorySink>) -> Self {
        Self {
            spec: ToolSpec {
                name: MEMORY_WRITE_TOOL.to_owned(),
                description: "Write one durable long-term memory record. Use for stable user preferences, project conventions, decisions and durable facts, never for transient chatter. Secret-looking content is rejected. Every call requires explicit user approval.".to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "content": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": MAX_MEMORY_CONTENT_CHARS,
                            "description": "The memory to store, self-contained and concise."
                        },
                        "scope": {
                            "type": "string",
                            "enum": ["user", "project", "workspace", "local"],
                            "description": "user = across projects, project = repository, workspace = this workspace, local = this session."
                        },
                        "kind": {
                            "type": "string",
                            "enum": ["preference", "fact", "decision", "convention", "episode"]
                        },
                        "tags": {
                            "type": "array",
                            "maxItems": MAX_MEMORY_TAGS,
                            "items": {"type": "string", "minLength": 1, "maxLength": MAX_MEMORY_TAG_CHARS}
                        },
                        "importance": {
                            "type": "number",
                            "minimum": 0,
                            "maximum": 1,
                            "description": "0..1; defaults to 0.5."
                        }
                    },
                    "required": ["content", "scope", "kind"],
                    "additionalProperties": false
                }),
                // Exact: the observation is a short receipt, never compressed.
                output_safety: OutputSafety::Exact,
                risk_level: RiskLevel::High,
                side_effect_scope: SideEffectScope::Workspace,
                read_only: false,
                destructive: false,
                // Memory writes are never auto-approved (SPEC §10.7).
                always_ask: true,
            },
            sink,
        }
    }
}

impl Tool for MemoryWriteTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        let request = match MemoryWriteRequest::parse(&args, ctx) {
            Ok(request) => request,
            Err(error) => return error,
        };
        let input = request.into_input();
        if let Some(hit) = scan_secret(&input.content, &input.tags) {
            return ToolResult::error(
                "secret_detected",
                format!(
                    "Memory write rejected: the content looks like a secret (`{hit}`). Do not store credentials, API keys or passwords in memory."
                ),
            );
        }
        match self.sink.remember(input) {
            Ok(receipt) => memory_receipt(receipt),
            Err(MemorySinkError::SecretDetected(pattern)) => ToolResult::error(
                "secret_detected",
                format!(
                    "Memory write rejected by the store: the content looks like a secret (`{pattern}`)."
                ),
            ),
            Err(MemorySinkError::Invalid(reason)) => {
                ToolResult::error("memory_rejected", format!("Memory write rejected: {reason}"))
            }
            Err(MemorySinkError::Unavailable(reason)) => ToolResult::error(
                "memory_unavailable",
                format!("Memory is unavailable in this host: {reason}. The memory was not written."),
            ),
        }
    }
}

struct MemoryWriteRequest {
    content: String,
    scope: MemoryWriteScope,
    kind: MemoryWriteKind,
    tags: Vec<String>,
    importance: f32,
    session_id: String,
    scope_key: Option<String>,
}

impl MemoryWriteRequest {
    fn parse(args: &Value, ctx: &ToolContext) -> Result<Self, ToolResult> {
        let content = arg_str(args, "content")?;
        let content = content.trim();
        if content.is_empty() {
            return Err(invalid_args("`content` must not be empty"));
        }
        if content.chars().count() > MAX_MEMORY_CONTENT_CHARS {
            return Err(invalid_args(format!(
                "`content` exceeds {MAX_MEMORY_CONTENT_CHARS} characters"
            )));
        }

        let scope_raw = arg_str(args, "scope")?;
        let scope = MemoryWriteScope::parse(scope_raw).ok_or_else(|| {
            invalid_args(format!(
                "`scope` must be one of user, project, workspace, local (got {scope_raw:?})"
            ))
        })?;
        let kind_raw = arg_str(args, "kind")?;
        let kind = MemoryWriteKind::parse(kind_raw).ok_or_else(|| {
            invalid_args(format!(
                "`kind` must be one of preference, fact, decision, convention, episode (got {kind_raw:?})"
            ))
        })?;

        let tags = parse_tags(args)?;
        let importance = parse_importance(args)?;
        let scope_key = match scope {
            MemoryWriteScope::Project | MemoryWriteScope::Workspace => {
                Some(workspace_key(&ctx.workspace_root))
            }
            MemoryWriteScope::User | MemoryWriteScope::Local => None,
        };

        Ok(Self {
            content: content.to_owned(),
            scope,
            kind,
            tags,
            importance,
            session_id: ctx.session_id.clone(),
            scope_key,
        })
    }

    fn into_input(self) -> MemoryWriteInput {
        MemoryWriteInput {
            content: self.content,
            scope: self.scope,
            kind: self.kind,
            tags: self.tags,
            importance: self.importance,
            session_id: self.session_id,
            scope_key: self.scope_key,
        }
    }
}

fn parse_tags(args: &Value) -> Result<Vec<String>, ToolResult> {
    match args.get("tags") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            if items.len() > MAX_MEMORY_TAGS {
                return Err(invalid_args(format!(
                    "`tags` accepts at most {MAX_MEMORY_TAGS} entries"
                )));
            }
            let mut tags = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let Some(text) = item.as_str() else {
                    return Err(invalid_args(format!("`tags[{index}]` must be a string")));
                };
                let text = text.trim();
                if text.is_empty() {
                    return Err(invalid_args(format!("`tags[{index}]` must not be empty")));
                }
                if text.chars().count() > MAX_MEMORY_TAG_CHARS {
                    return Err(invalid_args(format!(
                        "`tags[{index}]` exceeds {MAX_MEMORY_TAG_CHARS} characters"
                    )));
                }
                tags.push(text.to_owned());
            }
            Ok(tags)
        }
        Some(_) => Err(invalid_args("`tags` must be an array of strings")),
    }
}

fn parse_importance(args: &Value) -> Result<f32, ToolResult> {
    match args.get("importance") {
        None | Some(Value::Null) => Ok(0.5),
        Some(Value::Number(number)) => {
            let value = number
                .as_f64()
                .ok_or_else(|| invalid_args("`importance` must be a number in 0..=1"))?;
            if !(0.0..=1.0).contains(&value) {
                return Err(invalid_args("`importance` must be in 0..=1"));
            }
            // f32 conversion cannot fail the range check for finite values.
            Ok(value as f32)
        }
        Some(_) => Err(invalid_args("`importance` must be a number in 0..=1")),
    }
}

/// Defense-in-depth secret scan (the store scans again).
///
/// Patterns mirror decision 0016 §2: provider key prefixes, bearer tokens,
/// credential-looking assignments and PEM private keys.
pub fn scan_secret(content: &str, tags: &[String]) -> Option<String> {
    const PATTERNS: [&str; 4] = ["Bearer ", "api_key", "password=", "-----BEGIN PRIVATE KEY"];
    let haystacks = std::iter::once(content).chain(tags.iter().map(String::as_str));
    for text in haystacks {
        if has_provider_key_prefix(text) {
            return Some("sk-".to_owned());
        }
        let lower = text.to_ascii_lowercase();
        for pattern in PATTERNS {
            let needle = pattern.to_ascii_lowercase();
            if lower.contains(&needle) {
                return Some(pattern.to_owned());
            }
        }
    }
    None
}

/// Matches `sk-` only at a token boundary (`risk-free`/`task-list` must pass).
fn has_provider_key_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (index, _) in text.match_indices("sk-") {
        let boundary = index == 0 || !bytes[index - 1].is_ascii_alphanumeric();
        let rest = &text[index + 3..];
        if boundary
            && rest
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
        {
            return true;
        }
    }
    false
}

fn memory_receipt(receipt: MemoryWriteReceipt) -> ToolResult {
    let body = json!({
        "memory_id": receipt.memory_id,
        "scope": receipt.scope,
        "kind": receipt.kind,
        "status": receipt.status,
    });
    ToolResult::ok_with_body(
        format!(
            "Stored memory `{}` (scope: {}, kind: {})",
            receipt.memory_id, receipt.scope, receipt.kind
        ),
        body.to_string(),
    )
}

/// Stable workspace key (FNV-1a 64-bit, hex encoded).
///
/// Matches the desktop host's workspace identity function so memory written by
/// a tool and read by the host share one scope key.
pub fn workspace_key(path: &std::path::Path) -> String {
    // Canonicalise so a tool (pipeline-canonicalised root) and the host
    // (configured path string) derive the same key for one workspace.
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.display().to_string();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Default)]
    struct RecordingSink {
        calls: Mutex<Vec<MemoryWriteInput>>,
        outcome: Mutex<Option<Result<MemoryWriteReceipt, MemorySinkError>>>,
    }

    impl MemorySink for RecordingSink {
        fn remember(&self, input: MemoryWriteInput) -> Result<MemoryWriteReceipt, MemorySinkError> {
            self.calls.lock().unwrap().push(input);
            self.outcome
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| Ok(receipt()))
        }
    }

    fn receipt() -> MemoryWriteReceipt {
        MemoryWriteReceipt {
            memory_id: "mem-1".to_owned(),
            scope: "project".to_owned(),
            kind: "convention".to_owned(),
            status: "active".to_owned(),
        }
    }

    fn context(root: &std::path::Path) -> ToolContext {
        let pipeline = Arc::new(crate::types::FilePipeline::new(root).unwrap());
        ToolContext::new("sess-1", pipeline, root.join("artifacts"))
    }

    fn tool(sink: Arc<RecordingSink>) -> MemoryWriteTool {
        MemoryWriteTool::new(sink)
    }

    #[test]
    fn spec_is_high_risk_always_ask_and_workspace_scoped() {
        let spec = tool(Arc::new(RecordingSink::default())).spec().clone();
        assert_eq!(spec.name, MEMORY_WRITE_TOOL);
        assert_eq!(spec.risk_level, RiskLevel::High);
        assert_eq!(spec.side_effect_scope, SideEffectScope::Workspace);
        assert!(spec.always_ask);
        assert!(!spec.read_only);
        let required = spec.input_schema["required"].as_array().unwrap();
        for field in ["content", "scope", "kind"] {
            assert!(required.iter().any(|value| value == field), "{field}");
        }
    }

    #[test]
    fn valid_write_reaches_the_sink_with_workspace_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let sink = Arc::new(RecordingSink::default());
        let result = tool(Arc::clone(&sink)).execute(
            &mut ctx,
            json!({
                "content": "  always run cargo fmt before committing  ",
                "scope": "project",
                "kind": "convention",
                "tags": ["rust", " process "],
                "importance": 0.8
            }),
        );
        assert_eq!(result.status, crate::types::ToolStatus::Ok, "{result:?}");
        assert!(result.summary.contains("mem-1"));
        let calls = sink.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].content, "always run cargo fmt before committing");
        assert_eq!(calls[0].scope, MemoryWriteScope::Project);
        assert_eq!(calls[0].kind, MemoryWriteKind::Convention);
        assert_eq!(calls[0].tags, vec!["rust".to_owned(), "process".to_owned()]);
        assert!((calls[0].importance - 0.8).abs() < f32::EPSILON);
        assert_eq!(calls[0].session_id, "sess-1");
        assert_eq!(
            calls[0].scope_key.as_deref(),
            Some(workspace_key(&ctx.workspace_root).as_str())
        );
    }

    #[test]
    fn user_and_local_scopes_do_not_require_a_workspace_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let sink = Arc::new(RecordingSink::default());
        let tool = tool(Arc::clone(&sink));
        for scope in ["user", "local"] {
            let result = tool.execute(
                &mut ctx,
                json!({"content": "x", "scope": scope, "kind": "fact"}),
            );
            assert!(!result.is_error(), "{scope}: {result:?}");
        }
        let calls = sink.calls.lock().unwrap();
        assert!(calls.iter().all(|call| call.scope_key.is_none()));
    }

    #[test]
    fn invalid_arguments_are_rejected_without_calling_the_sink() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let sink = Arc::new(RecordingSink::default());
        let tool = tool(Arc::clone(&sink));
        for args in [
            json!({}),
            json!({"content": "   ", "scope": "project", "kind": "fact"}),
            json!({"content": "x", "scope": "global", "kind": "fact"}),
            json!({"content": "x", "scope": "project", "kind": "rumor"}),
            json!({"content": "x", "scope": "project", "kind": "fact", "importance": 2}),
            json!({"content": "x", "scope": "project", "kind": "fact", "importance": "high"}),
            json!({"content": "x", "scope": "project", "kind": "fact", "tags": "a"}),
            json!({"content": "x", "scope": "project", "kind": "fact", "tags": [1]}),
            json!({"content": "x".repeat(MAX_MEMORY_CONTENT_CHARS + 1), "scope": "project", "kind": "fact"}),
        ] {
            let result = tool.execute(&mut ctx, args.clone());
            assert_eq!(
                result.code.as_deref(),
                Some("invalid_args"),
                "args should be invalid: {args}; got {result:?}"
            );
        }
        assert!(sink.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn secret_content_is_rejected_before_the_sink() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let sink = Arc::new(RecordingSink::default());
        let tool = tool(Arc::clone(&sink));
        for content in [
            "the key is sk-abc123",
            "Authorization: Bearer abc",
            "api_key = 1234",
            "password=hunter2",
            "-----BEGIN PRIVATE KEY-----",
        ] {
            let result = tool.execute(
                &mut ctx,
                json!({"content": content, "scope": "project", "kind": "fact"}),
            );
            assert_eq!(
                result.code.as_deref(),
                Some("secret_detected"),
                "{content}: {result:?}"
            );
        }
        // A secret-looking tag is rejected too.
        let result = tool.execute(
            &mut ctx,
            json!({"content": "safe", "scope": "project", "kind": "fact", "tags": ["sk-live"]}),
        );
        assert_eq!(result.code.as_deref(), Some("secret_detected"));
        assert!(sink.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn ordinary_words_containing_sk_are_not_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let sink = Arc::new(RecordingSink::default());
        let tool = tool(Arc::clone(&sink));
        for content in [
            "risk-free refactor",
            "add this to the task-list",
            "ask-forgiveness later",
        ] {
            let result = tool.execute(
                &mut ctx,
                json!({"content": content, "scope": "project", "kind": "fact"}),
            );
            assert!(!result.is_error(), "{content}: {result:?}");
        }
        assert_eq!(sink.calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn store_secret_and_validation_errors_map_to_stable_codes() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let sink = Arc::new(RecordingSink::default());
        let tool = tool(Arc::clone(&sink));

        *sink.outcome.lock().unwrap() =
            Some(Err(MemorySinkError::SecretDetected("sk-".to_owned())));
        let result = tool.execute(
            &mut ctx,
            json!({"content": "safe", "scope": "project", "kind": "fact"}),
        );
        assert_eq!(result.code.as_deref(), Some("secret_detected"));

        *sink.outcome.lock().unwrap() = Some(Err(MemorySinkError::Invalid("too long".to_owned())));
        let result = tool.execute(
            &mut ctx,
            json!({"content": "safe", "scope": "project", "kind": "fact"}),
        );
        assert_eq!(result.code.as_deref(), Some("memory_rejected"));

        *sink.outcome.lock().unwrap() = Some(Err(MemorySinkError::Unavailable(
            "not configured".to_owned(),
        )));
        let result = tool.execute(
            &mut ctx,
            json!({"content": "safe", "scope": "project", "kind": "fact"}),
        );
        assert_eq!(result.code.as_deref(), Some("memory_unavailable"));
    }

    #[test]
    fn workspace_key_is_stable_and_path_sensitive() {
        let a = std::path::Path::new("C:/work/a");
        let b = std::path::Path::new("C:/work/b");
        assert_eq!(workspace_key(a), workspace_key(a));
        assert_ne!(workspace_key(a), workspace_key(b));
        assert_eq!(workspace_key(a).len(), 16);
    }

    #[test]
    fn registering_memory_write_extends_builtins() {
        let mut registry = crate::ToolRegistry::with_builtins();
        registry
            .register(Arc::new(MemoryWriteTool::new(Arc::new(
                RecordingSink::default(),
            ))))
            .unwrap();
        assert!(registry
            .names()
            .iter()
            .any(|name| name == MEMORY_WRITE_TOOL));
    }
}

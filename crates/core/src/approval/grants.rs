//! Session grants created by `ApprovedForSession` decisions.
//!
//! Contract: `data/decisions/0009-p9-approval-contract.md` §5.
//!
//! A grant binds a **concrete resource** (a command line, a tool call's
//! argument hash prefix, or a capability match), never merely a working
//! directory. Protected paths (`.git/**`, `.vscode/**`, `AGENTS.md`,
//! rule/approval/plugin configuration) can neither be granted nor
//! auto-approved through a grant.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use super::policy::glob_matches;
use super::types::{ApprovalRequest, ApprovalSubject, Capability};

/// Scope of a remembered approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    /// Current session only (the default).
    Session,
    /// Remembered for the current workspace (requires explicit opt-in).
    Workspace,
    /// Remembered for the user (requires explicit opt-in).
    User,
}

impl GrantScope {
    /// Whether the scope outlives the current session.
    pub fn is_cross_session(self) -> bool {
        !matches!(self, Self::Session)
    }
}

/// A concrete resource approved for reuse.
///
/// Exactly one of [`SessionGrant::capability`], [`SessionGrant::tool`] or
/// [`SessionGrant::command_pattern`] is set. Tool grants must also carry an
/// argument-hash prefix; command grants normally carry the complete argument
/// hash so that changed arguments invalidate the approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGrant {
    /// Stable id used by [`GrantStore::revoke`].
    pub id: String,
    /// Remembered scope.
    pub scope: GrantScope,
    /// Capability grant; `match_pattern` further narrows the resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<Capability>,
    /// Resource glob for capability grants (`*`/`?` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_pattern: Option<String>,
    /// Tool name for tool grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Exact normalised command line for command grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_pattern: Option<String>,
    /// Argument-hash prefix the request must start with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_hash_prefix: Option<String>,
}

/// Grant construction / store errors.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GrantError {
    /// A grant must bind exactly one resource.
    #[error("grant must bind exactly one resource")]
    Unbound,
    /// The resource points at a protected path.
    #[error("protected paths are never granted: {0}")]
    ProtectedResource(String),
    /// Tool grants need an argument-hash prefix.
    #[error("tool grants require an args_hash_prefix")]
    MissingArgsHash,
    /// A tool grant did not carry an arguments summary to inspect.
    #[error("tool grants require a non-empty args summary")]
    MissingArgsSummary,
    /// Command grants need a non-empty argv.
    #[error("command grants require a non-empty argv")]
    MissingCommand,
    /// The id was not present in the store.
    #[error("unknown grant: {0}")]
    NotFound(String),
}

impl SessionGrant {
    /// Builds a command grant from an argv vector.
    pub fn for_command(
        scope: GrantScope,
        argv: &[String],
        cwd: &str,
        args_hash: Option<&str>,
    ) -> Result<Self, GrantError> {
        if argv.is_empty() {
            return Err(GrantError::MissingCommand);
        }
        if let Some(path) = protected_path_in_command(argv, cwd) {
            return Err(GrantError::ProtectedResource(path));
        }
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            scope,
            capability: None,
            match_pattern: None,
            tool: None,
            command_pattern: Some(command_pattern(argv)),
            args_hash_prefix: args_hash.filter(|hash| !hash.is_empty()).map(str::to_owned),
        })
    }

    /// Builds a tool grant bound to `tool_name` and an argument-hash prefix.
    pub fn for_tool(
        scope: GrantScope,
        tool_name: &str,
        args_hash: &str,
        args_summary: &str,
    ) -> Result<Self, GrantError> {
        if tool_name.trim().is_empty() {
            return Err(GrantError::Unbound);
        }
        if args_hash.trim().is_empty() {
            return Err(GrantError::MissingArgsHash);
        }
        if args_summary.trim().is_empty() {
            return Err(GrantError::MissingArgsSummary);
        }
        if let Some(path) = protected_path_in_args_summary(args_summary) {
            return Err(GrantError::ProtectedResource(path));
        }
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            scope,
            capability: None,
            match_pattern: None,
            tool: Some(tool_name.to_owned()),
            command_pattern: None,
            args_hash_prefix: Some(args_hash.to_owned()),
        })
    }

    /// Builds a capability grant. The store does not apply capability grants
    /// itself in P9; callers query them with [`Self::matches_capability`].
    pub fn for_capability(
        scope: GrantScope,
        capability: Capability,
        match_pattern: Option<String>,
    ) -> Result<Self, GrantError> {
        if let Some(pattern) = &match_pattern {
            if let Some(path) = protected_path_in_text(pattern) {
                return Err(GrantError::ProtectedResource(path));
            }
        }
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            scope,
            capability: Some(capability),
            match_pattern,
            tool: None,
            command_pattern: None,
            args_hash_prefix: None,
        })
    }

    /// Builds the grant implied by an `ApprovedForSession` decision.
    pub fn from_request(scope: GrantScope, request: &ApprovalRequest) -> Result<Self, GrantError> {
        match &request.subject {
            ApprovalSubject::Command { argv, cwd, .. } => {
                Self::for_command(scope, argv, cwd, Some(request.args_hash.as_str()))
            }
            ApprovalSubject::ToolCall {
                tool_name,
                args_summary,
                ..
            } => Self::for_tool(scope, tool_name, request.args_hash.as_str(), args_summary),
        }
    }

    /// Validates that the grant binds a usable, unprotected resource.
    pub fn validate(&self) -> Result<(), GrantError> {
        let bound = usize::from(self.capability.is_some())
            + usize::from(self.tool.is_some())
            + usize::from(self.command_pattern.is_some());
        if bound != 1 {
            return Err(GrantError::Unbound);
        }
        if let Some(tool) = &self.tool {
            if tool.trim().is_empty() {
                return Err(GrantError::Unbound);
            }
            match &self.args_hash_prefix {
                Some(prefix) if !prefix.trim().is_empty() => {}
                _ => return Err(GrantError::MissingArgsHash),
            }
        }
        if let Some(pattern) = &self.command_pattern {
            if pattern.trim().is_empty() {
                return Err(GrantError::MissingCommand);
            }
            if let Some(path) = protected_path_in_text(pattern) {
                return Err(GrantError::ProtectedResource(path));
            }
        }
        if self.capability.is_some() {
            if let Some(pattern) = &self.match_pattern {
                if let Some(path) = protected_path_in_text(pattern) {
                    return Err(GrantError::ProtectedResource(path));
                }
            }
        } else if self.match_pattern.is_some() {
            return Err(GrantError::Unbound);
        }
        Ok(())
    }

    /// Whether this grant covers the request's concrete resource.
    ///
    /// Protected paths are re-checked at match time so a corrupted or
    /// hand-built grant can never auto-approve them.
    pub fn matches(&self, request: &ApprovalRequest) -> bool {
        if !self.args_hash_matches(&request.args_hash) {
            return false;
        }
        match &request.subject {
            ApprovalSubject::Command { argv, cwd, .. } => {
                let Some(pattern) = &self.command_pattern else {
                    return false;
                };
                if protected_path_in_command(argv, cwd).is_some() {
                    return false;
                }
                *pattern == command_pattern(argv)
            }
            ApprovalSubject::ToolCall {
                tool_name,
                args_summary,
                ..
            } => {
                let Some(tool) = &self.tool else {
                    return false;
                };
                if protected_path_in_args_summary(args_summary).is_some() {
                    return false;
                }
                *tool == *tool_name
            }
        }
    }

    /// Whether this capability grant covers `resource` (minimal `*`/`?` glob).
    pub fn matches_capability(&self, capability: Capability, resource: &str) -> bool {
        self.capability == Some(capability)
            && protected_path_in_text(resource).is_none()
            && self
                .match_pattern
                .as_deref()
                .is_none_or(|pattern| glob_matches(pattern, resource))
    }

    fn args_hash_matches(&self, args_hash: &str) -> bool {
        match &self.args_hash_prefix {
            Some(prefix) => !prefix.is_empty() && args_hash.starts_with(prefix),
            None => true,
        }
    }
}

/// In-memory session grant store.
#[derive(Debug, Clone, Default)]
pub struct GrantStore {
    grants: Vec<SessionGrant>,
}

impl GrantStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates and inserts a grant, returning its id.
    pub fn add(&mut self, grant: SessionGrant) -> Result<String, GrantError> {
        grant.validate()?;
        let mut stored = grant;
        if stored.id.trim().is_empty() {
            stored.id = Uuid::new_v4().to_string();
        }
        let id = stored.id.clone();
        self.grants.push(stored);
        Ok(id)
    }

    /// Finds the first grant covering `request`.
    pub fn find(&self, request: &ApprovalRequest) -> Option<&SessionGrant> {
        self.grants.iter().find(|grant| grant.matches(request))
    }

    /// Whether any grant covers `request`.
    pub fn allows(&self, request: &ApprovalRequest) -> bool {
        self.find(request).is_some()
    }

    /// Removes a grant by id.
    pub fn revoke(&mut self, id: &str) -> bool {
        let before = self.grants.len();
        self.grants.retain(|grant| grant.id != id);
        self.grants.len() != before
    }

    /// Removes every grant in `scope`.
    pub fn clear_scope(&mut self, scope: GrantScope) -> usize {
        let before = self.grants.len();
        self.grants.retain(|grant| grant.scope != scope);
        before - self.grants.len()
    }

    /// Removes all grants.
    pub fn clear(&mut self) {
        self.grants.clear();
    }

    /// All grants in insertion order.
    pub fn grants(&self) -> &[SessionGrant] {
        &self.grants
    }

    /// Number of grants.
    pub fn len(&self) -> usize {
        self.grants.len()
    }

    /// Whether the store is empty.
    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }
}

/// Components that can never be covered by an auto-approval grant.
pub const PROTECTED_PATH_COMPONENTS: &[&str] = &[
    ".git",
    ".vscode",
    ".witcode",
    ".agents",
    "agents.md",
    "approval.toml",
    "approval.json",
    "approval.yaml",
    "approval.yml",
    "permissions.toml",
    "permissions.json",
    "rules.toml",
    "rules.json",
    "policy.toml",
    "policy.json",
    "plugins.toml",
    "plugins.json",
    ".mcp.json",
    "mcp.json",
];

/// Protected components that hold approval/rule/plugin configuration.
///
/// Writes to these paths are denied outright; other protected paths may still
/// be approved explicitly.
pub const PROTECTED_CONFIG_COMPONENTS: &[&str] = &[
    ".witcode",
    "approval.toml",
    "approval.json",
    "approval.yaml",
    "approval.yml",
    "permissions.toml",
    "permissions.json",
    "rules.toml",
    "rules.json",
    "policy.toml",
    "policy.json",
    "plugins.toml",
    "plugins.json",
    ".mcp.json",
    "mcp.json",
];

/// Normalised command pattern used to bind a command grant.
pub fn command_pattern(argv: &[String]) -> String {
    argv.join(" ")
}

/// Whether `raw` mentions a protected path component.
pub fn is_protected_path(raw: &str) -> bool {
    protected_path_in_text(raw).is_some()
}

/// Whether `component` names approval/rule/plugin configuration.
pub fn is_protected_config_component(component: &str) -> bool {
    PROTECTED_CONFIG_COMPONENTS.contains(&component.to_ascii_lowercase().as_str())
}

/// Returns the protected component found in `raw`, if any.
pub fn protected_path_in_text(raw: &str) -> Option<String> {
    find_component(raw, PROTECTED_PATH_COMPONENTS)
}

/// Returns the protected configuration component found in `raw`, if any.
pub fn protected_config_in_text(raw: &str) -> Option<String> {
    find_component(raw, PROTECTED_CONFIG_COMPONENTS)
}

fn find_component(raw: &str, components: &[&str]) -> Option<String> {
    for token in raw.split(|ch: char| {
        ch.is_whitespace() || matches!(ch, '/' | '\\' | '=' | ':' | ',' | ';' | '"' | '\'')
    }) {
        let token = token.trim_matches(|ch: char| {
            matches!(
                ch,
                '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '|' | '&'
            )
        });
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if components.contains(&lower.as_str()) {
            return Some(token.to_owned());
        }
    }
    None
}

/// Returns the protected component referenced by a command, if any.
pub fn protected_path_in_command(argv: &[String], cwd: &str) -> Option<String> {
    for arg in argv {
        if let Some(found) = protected_path_in_text(arg) {
            return Some(found);
        }
    }
    protected_path_in_text(cwd)
}

/// Returns the protected component referenced by a tool's arguments summary.
///
/// Only path-like fields (`path`, `file`, `target`, `cwd`, `pattern`, …) are
/// inspected so file contents that merely mention `.git` cannot widen or
/// tighten a grant accidentally. Non-JSON summaries are scanned as text.
pub fn protected_path_in_args_summary(summary: &str) -> Option<String> {
    match serde_json::from_str::<serde_json::Value>(summary) {
        Ok(serde_json::Value::Object(map)) => protected_path_in_json_object(&map),
        Ok(value) => protected_path_in_json(&value),
        Err(_) => protected_path_in_text(summary),
    }
}

/// Like [`protected_path_in_args_summary`], restricted to approval/rule/plugin
/// configuration components.
pub fn protected_config_in_args_summary(summary: &str) -> Option<String> {
    match serde_json::from_str::<serde_json::Value>(summary) {
        Ok(serde_json::Value::Object(map)) => protected_config_in_json_object(&map),
        Ok(value) => protected_config_in_json(&value),
        Err(_) => protected_config_in_text(summary),
    }
}

fn protected_path_in_json_object(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    for (key, value) in map {
        if is_path_key(key) {
            if let Some(found) = protected_path_in_json(value) {
                return Some(found);
            }
        } else if matches!(
            value,
            serde_json::Value::Object(_) | serde_json::Value::Array(_)
        ) {
            if let Some(found) = protected_path_in_json_nested(value) {
                return Some(found);
            }
        }
    }
    None
}

fn protected_config_in_json_object(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    for (key, value) in map {
        if is_path_key(key) {
            if let Some(found) = protected_config_in_json(value) {
                return Some(found);
            }
        } else if matches!(
            value,
            serde_json::Value::Object(_) | serde_json::Value::Array(_)
        ) {
            if let Some(found) = protected_config_in_json_nested(value) {
                return Some(found);
            }
        }
    }
    None
}

fn protected_path_in_json_nested(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => protected_path_in_json_object(map),
        serde_json::Value::Array(items) => items.iter().find_map(protected_path_in_json_nested),
        _ => None,
    }
}

fn protected_config_in_json_nested(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => protected_config_in_json_object(map),
        serde_json::Value::Array(items) => items.iter().find_map(protected_config_in_json_nested),
        _ => None,
    }
}

fn protected_path_in_json(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => protected_path_in_text(text),
        serde_json::Value::Array(items) => items.iter().find_map(protected_path_in_json),
        serde_json::Value::Object(map) => protected_path_in_json_object(map),
        _ => None,
    }
}

fn protected_config_in_json(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => protected_config_in_text(text),
        serde_json::Value::Array(items) => items.iter().find_map(protected_config_in_json),
        serde_json::Value::Object(map) => protected_config_in_json_object(map),
        _ => None,
    }
}

fn is_path_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "path", "file", "target", "cwd", "dir", "pattern", "glob", "command", "argv",
    ]
    .iter()
    .any(|needle| key.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command_request(argv: &[&str], cwd: &str, hash: &str) -> ApprovalRequest {
        ApprovalRequest::new(
            "main",
            "c1",
            ApprovalSubject::Command {
                argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: cwd.into(),
                call_id: None,
            },
            "test",
        )
        .with_args_hash(hash)
    }

    fn tool_request(tool: &str, args: &str, hash: &str) -> ApprovalRequest {
        ApprovalRequest::new(
            "main",
            "c2",
            ApprovalSubject::ToolCall {
                call_id: "call-1".into(),
                tool_name: tool.into(),
                args_summary: args.into(),
            },
            "test",
        )
        .with_args_hash(hash)
    }

    #[test]
    fn command_grants_bind_the_exact_command_line() {
        let mut store = GrantStore::new();
        let grant = SessionGrant::for_command(
            GrantScope::Session,
            &["cargo".into(), "test".into()],
            "/ws",
            Some("hash-a"),
        )
        .unwrap();
        let id = store.add(grant).unwrap();
        assert_eq!(store.len(), 1);

        assert!(store.allows(&command_request(&["cargo", "test"], "/ws", "hash-a")));
        assert!(!store.allows(&command_request(&["cargo", "build"], "/ws", "hash-a")));
        assert!(!store.allows(&command_request(&["cargo", "test"], "/ws", "hash-b")));
        assert!(store.revoke(&id));
        assert!(store.is_empty());
        assert!(!store.revoke(&id));
    }

    #[test]
    fn tool_grants_bind_tool_and_args_hash_prefix() {
        let mut store = GrantStore::new();
        let grant = SessionGrant::for_tool(
            GrantScope::Session,
            "read_file",
            "abcdef1234",
            r#"{"path":"a"}"#,
        )
        .unwrap();
        store.add(grant).unwrap();

        assert!(store.allows(&tool_request("read_file", r#"{"path":"a"}"#, "abcdef1234")));
        assert!(!store.allows(&tool_request("write_file", r#"{"path":"a"}"#, "abcdef1234")));
        assert!(!store.allows(&tool_request("read_file", r#"{"path":"a"}"#, "abcdef9999")));
    }

    #[test]
    fn protected_paths_are_never_granted() {
        let err = SessionGrant::for_command(
            GrantScope::Session,
            &["git".into(), "-C".into(), ".git".into(), "status".into()],
            "/ws",
            Some("h"),
        )
        .unwrap_err();
        assert!(matches!(err, GrantError::ProtectedResource(_)));

        let err = SessionGrant::for_command(
            GrantScope::Session,
            &["rm".into(), "AGENTS.md".into()],
            "/ws",
            Some("h"),
        )
        .unwrap_err();
        assert!(matches!(err, GrantError::ProtectedResource(_)));

        let err = SessionGrant::for_tool(
            GrantScope::Session,
            "edit_file",
            "hash",
            r#"{"path":".vscode/settings.json"}"#,
        )
        .unwrap_err();
        assert!(matches!(err, GrantError::ProtectedResource(_)));

        let mut store = GrantStore::new();
        let mut hand_built = SessionGrant::for_command(
            GrantScope::Session,
            &["cargo".into(), "test".into()],
            "/ws",
            None,
        )
        .unwrap();
        hand_built.command_pattern = Some("rm -rf .git".into());
        assert!(matches!(
            store.add(hand_built).unwrap_err(),
            GrantError::ProtectedResource(_)
        ));
    }

    #[test]
    fn a_corrupted_grant_cannot_match_protected_resources() {
        let mut grant = SessionGrant::for_command(
            GrantScope::Session,
            &["cargo".into(), "test".into()],
            "/ws",
            None,
        )
        .unwrap();
        grant.command_pattern = Some("rm -rf .git".into());
        assert!(!grant.matches(&command_request(&["rm", "-rf", ".git"], "/ws", "h")));

        let mut tool = SessionGrant::for_tool(
            GrantScope::Session,
            "edit_file",
            "hash",
            r#"{"path":"src/lib.rs"}"#,
        )
        .unwrap();
        tool.tool = Some("edit_file".into());
        assert!(!tool.matches(&tool_request(
            "edit_file",
            r#"{"path":"AGENTS.md"}"#,
            "hash"
        )));
    }

    #[test]
    fn unbound_and_missing_hash_are_rejected() {
        let mut store = GrantStore::new();
        let empty = SessionGrant {
            id: String::new(),
            scope: GrantScope::Session,
            capability: None,
            match_pattern: None,
            tool: None,
            command_pattern: None,
            args_hash_prefix: None,
        };
        assert_eq!(store.add(empty).unwrap_err(), GrantError::Unbound);

        let missing = SessionGrant {
            id: String::new(),
            scope: GrantScope::Session,
            capability: None,
            match_pattern: None,
            tool: Some("read_file".into()),
            command_pattern: None,
            args_hash_prefix: None,
        };
        assert_eq!(store.add(missing).unwrap_err(), GrantError::MissingArgsHash);
    }

    #[test]
    fn scopes_can_be_cleared_independently() {
        let mut store = GrantStore::new();
        store
            .add(SessionGrant::for_command(GrantScope::Session, &["ls".into()], "/", None).unwrap())
            .unwrap();
        store
            .add(
                SessionGrant::for_command(GrantScope::Workspace, &["ls".into()], "/", None)
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(store.len(), 2);
        assert_eq!(store.clear_scope(GrantScope::Session), 1);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn capability_grants_bind_capability_and_match() {
        let grant = SessionGrant::for_capability(
            GrantScope::Workspace,
            Capability::FsRead,
            Some("src/*.rs".into()),
        )
        .unwrap();
        assert!(grant.matches_capability(Capability::FsRead, "src/lib.rs"));
        assert!(!grant.matches_capability(Capability::FsRead, "tests/lib.rs"));
        assert!(!grant.matches_capability(Capability::FsWrite, "src/lib.rs"));
    }

    #[test]
    fn glob_matching_is_minimal_but_predictable() {
        assert!(glob_matches("src/*.rs", "src/lib.rs"));
        assert!(!glob_matches("src/*.rs", "tests/lib.rs"));
        assert!(glob_matches("*", "anything"));
        assert!(glob_matches("a?c", "abc"));
        assert!(!glob_matches("a?c", "ac"));
    }
}

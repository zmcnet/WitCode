//! Sandbox policy, capability and confinement types.
//!
//! The shapes follow `data/decisions/0010-p10-sandbox-contract.md` §1. The
//! [`NetworkPolicy`] field extends the per-call policy with the explicit
//! network mode required by `SPEC-v2.md` §7; it defaults to
//! [`NetworkPolicy::Inherit`], so policy JSON without it keeps working.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How much the filesystem sandbox allows for one command execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    /// The workspace may be read and executed, but not written.
    ReadOnly,
    /// The workspace (and extra writable roots) may be written.
    WorkspaceWrite,
    /// Explicit escape hatch: run the original argv without a sandbox.
    DangerFullAccess,
}

impl fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        })
    }
}

/// Network policy requested for one command execution.
///
/// [`NetworkPolicy::Deny`] requires a provider that actually enforces network
/// isolation; a provider without
/// [`SandboxProviderCapabilities::network_isolation`] is rejected with
/// [`crate::SandboxError::Unavailable`]. `Inherit` and `Allow` place no
/// isolation requirement on the provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkPolicy {
    /// Use whatever network access the parent process has.
    #[default]
    Inherit,
    /// Explicitly allow network access.
    Allow,
    /// Require network isolation.
    Deny,
}

/// Policy carried per call; never cached inside a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    /// Filesystem mode for this call.
    pub mode: SandboxMode,
    /// Canonical workspace root. Required for confining modes.
    pub workspace_root: PathBuf,
    /// Extra roots that may be written in [`SandboxMode::WorkspaceWrite`].
    #[serde(default)]
    pub additional_writable_roots: Vec<PathBuf>,
    /// Optional session attribution used by providers for ACL reuse/cleanup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Explicit network policy for this call.
    #[serde(default)]
    pub network: NetworkPolicy,
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self {
            mode: SandboxMode::ReadOnly,
            workspace_root: PathBuf::new(),
            additional_writable_roots: Vec::new(),
            session_id: None,
            network: NetworkPolicy::Inherit,
        }
    }
}

impl SandboxPolicy {
    /// Creates a policy for `workspace_root` with the given mode.
    pub fn new(mode: SandboxMode, workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            mode,
            workspace_root: workspace_root.into(),
            ..Self::default()
        }
    }

    /// Sets the requested network policy.
    pub fn with_network(mut self, network: NetworkPolicy) -> Self {
        self.network = network;
        self
    }

    /// Returns true when this policy requires provider network isolation.
    pub fn requires_network_isolation(&self) -> bool {
        self.network == NetworkPolicy::Deny
    }
}

/// How completely a provider enforces the requested policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Enforcement {
    /// The provider enforces every requested guarantee it claims.
    Full,
    /// The provider only enforces part of the policy; reasons must be exposed.
    #[default]
    Partial,
}

impl fmt::Display for Enforcement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "full",
            Self::Partial => "partial",
        })
    }
}

/// What a provider can actually enforce, declared honestly by the provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxProviderCapabilities {
    /// Reads are confined to allowed roots.
    pub read_isolation: bool,
    /// Writes outside the allowed roots are denied.
    pub write_isolation: bool,
    /// Network access can be isolated.
    pub network_isolation: bool,
    /// True when the provider still needs an administrator/elevated setup that
    /// is not currently in place. A ready provider must set this to `false`;
    /// capability matching treats `true` as "not satisfied" and fails closed
    /// rather than silently elevating.
    pub requires_admin_setup: bool,
    /// Honest enforcement level for this provider.
    pub enforcement: Enforcement,
    /// Human-readable reasons for any reduced enforcement.
    pub degraded_reasons: Vec<String>,
}

/// The verified, provider-specific argv plus denial/runner metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfinedArgv {
    /// Command and arguments to spawn (possibly wrapped by the provider).
    pub argv: Vec<String>,
    /// Enforcement level actually achieved for this call.
    pub enforcement: Enforcement,
    /// Provider-specific output fragments/codes that indicate a denial.
    #[serde(default)]
    pub denial_signatures: Vec<String>,
    /// Provider-specific classifications for runner/startup failures.
    #[serde(default)]
    pub runner_failure_rules: Vec<String>,
}

impl ConfinedArgv {
    /// Builds the explicit `danger-full-access` result: original argv, full
    /// enforcement, no denial signatures or runner failure rules.
    pub fn unconfined(argv: Vec<String>) -> Self {
        Self {
            argv,
            enforcement: Enforcement::Full,
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_serializes_kebab_case() {
        assert_eq!(
            serde_json::to_string(&SandboxMode::WorkspaceWrite).unwrap(),
            "\"workspace-write\""
        );
        assert_eq!(
            SandboxMode::DangerFullAccess.to_string(),
            "danger-full-access"
        );
    }

    #[test]
    fn policy_defaults_missing_fields() {
        let policy: SandboxPolicy =
            serde_json::from_str(r#"{"mode":"read-only","workspace_root":"C:/workspace"}"#)
                .unwrap();
        assert_eq!(policy.mode, SandboxMode::ReadOnly);
        assert_eq!(policy.network, NetworkPolicy::Inherit);
        assert!(policy.additional_writable_roots.is_empty());
        assert!(policy.session_id.is_none());
    }

    #[test]
    fn enforcement_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&Enforcement::Partial).unwrap(),
            "\"partial\""
        );
    }

    #[test]
    fn unconfined_argv_is_full_enforcement() {
        let confined = ConfinedArgv::unconfined(vec!["cmd".into(), "/C".into()]);
        assert_eq!(confined.enforcement, Enforcement::Full);
        assert!(confined.denial_signatures.is_empty());
        assert!(confined.runner_failure_rules.is_empty());
    }
}

//! Sandbox provider trait, policy/capability matching and a fake provider.

use std::path::Path;
use std::time::Duration;

use crate::error::SandboxError;
use crate::execution::{spawn_host_confined, ExecOutcome, DEFAULT_MAX_OUTPUT_BYTES};
use crate::streaming::SandboxChild;
use crate::types::{
    ConfinedArgv, Enforcement, SandboxMode, SandboxPolicy, SandboxProviderCapabilities,
};

/// Canonical degraded reason added when a provider does not isolate reads.
pub const READ_ISOLATION_DEGRADED_REASON: &str = "read isolation is not enforced";

/// Canonical degraded reason added when confinement reports partial enforcement.
pub const PARTIAL_ENFORCEMENT_DEGRADED_REASON: &str = "sandbox enforcement is partial";

const REASON_WRITE_ISOLATION: &str = "provider does not provide write isolation";
const REASON_NETWORK_ISOLATION: &str =
    "policy requires network isolation but the provider does not provide it";
const REASON_ADMIN_SETUP: &str =
    "provider requires administrator setup that is not available; silent elevation is not allowed";

/// A sandbox backend.
///
/// Providers describe their own capabilities honestly, translate a policy into
/// a confined argv, and own process creation via [`Self::execute_confined`].
/// [`crate::ExecutionWorld`] performs capability matching and then requires the
/// provider to execute; it never falls back to a host `std::process::Command`
/// for a confined mode.
pub trait SandboxProvider: Send + Sync {
    /// Stable provider identifier (for logs and UI).
    fn id(&self) -> &str;

    /// Capabilities and degraded reasons reported by this provider.
    fn capabilities(&self) -> &SandboxProviderCapabilities;

    /// Validates the argv against `policy`/`cwd` and returns the argv that
    /// should be spawned, plus enforcement and denial metadata.
    ///
    /// Implementations must fail closed: if they cannot confine the command
    /// they return [`SandboxError::Unavailable`] instead of the original argv.
    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
        cwd: &Path,
    ) -> Result<ConfinedArgv, SandboxError>;

    /// Executes a previously confined argv with the provider's own process
    /// creation path (for example `CreateProcessAsUser` + AppContainer on
    /// Windows).
    ///
    /// Returning `None` means this provider has no execution backend.
    /// [`crate::ExecutionWorld`] then fails closed with
    /// [`SandboxError::Unavailable`] and the reason "provider has no execution
    /// backend"; it never silently substitutes a host spawn.
    ///
    /// Implementations are responsible for timeouts, process-tree cleanup and
    /// output truncation, and must report the actually achieved enforcement and
    /// degraded reasons for this call.
    fn execute_confined(
        &self,
        _confined: &ConfinedArgv,
        _policy: &SandboxPolicy,
        _cwd: &Path,
        _timeout: Duration,
    ) -> Option<Result<ExecOutcome, SandboxError>> {
        None
    }

    /// Starts a long-lived confined child with piped stdin/stdout/stderr.
    ///
    /// Returning `None` means this provider has no streaming execution
    /// backend. [`crate::ExecutionWorld::spawn_streaming`] then fails closed
    /// with [`SandboxError::Unavailable`] and never falls back to a host
    /// process spawn.
    ///
    /// Implementations own pipe creation/inheritance, the environment block,
    /// timeouts and process-tree cleanup. `env` is the complete child
    /// environment (no implicit host variables).
    fn execute_confined_streaming(
        &self,
        _confined: &ConfinedArgv,
        _policy: &SandboxPolicy,
        _cwd: &Path,
        _env: &[(String, String)],
    ) -> Option<Result<SandboxChild, SandboxError>> {
        None
    }
}

/// Checks provider capabilities against the per-call policy.
///
/// Rules (decision 0010 §2):
///
/// - [`SandboxMode::DangerFullAccess`] is always allowed; it is the explicit
///   escape hatch and bypasses the provider entirely.
/// - `ReadOnly` and `WorkspaceWrite` require `write_isolation`.
/// - A policy asking for [`crate::NetworkPolicy::Deny`] requires
///   `network_isolation`.
/// - `requires_admin_setup == true` is treated as an unmet prerequisite: this
///   function never elevates, so the provider must report readiness by setting
///   the flag to `false`.
///
/// `read_isolation == false` is not an error, but
/// [`effective_degraded_reasons`] (and therefore every execution outcome)
/// reports it.
pub fn capability_check(
    capabilities: &SandboxProviderCapabilities,
    policy: &SandboxPolicy,
) -> Result<(), SandboxError> {
    if policy.mode == SandboxMode::DangerFullAccess {
        return Ok(());
    }
    if policy.workspace_root.as_os_str().is_empty() {
        return Err(SandboxError::PolicyViolation {
            reason: "workspace_root is required for confined sandbox modes".to_string(),
        });
    }

    let mut reasons = Vec::new();
    if !capabilities.write_isolation {
        reasons.push(REASON_WRITE_ISOLATION.to_string());
    }
    if capabilities.requires_admin_setup {
        reasons.push(REASON_ADMIN_SETUP.to_string());
    }
    if policy.requires_network_isolation() && !capabilities.network_isolation {
        reasons.push(REASON_NETWORK_ISOLATION.to_string());
    }

    if reasons.is_empty() {
        Ok(())
    } else {
        Err(SandboxError::Unavailable {
            policy: policy.mode,
            reasons,
        })
    }
}

/// Builds the degraded reasons shown to callers for one result.
///
/// Provider-declared reasons are preserved; read isolation and partial
/// enforcement add canonical reasons when applicable. Reasons are deduplicated
/// and keep the provider's order.
pub fn effective_degraded_reasons(
    capabilities: &SandboxProviderCapabilities,
    policy: &SandboxPolicy,
    enforcement: Enforcement,
) -> Vec<String> {
    let mut reasons = capabilities.degraded_reasons.clone();
    if policy.mode == SandboxMode::DangerFullAccess {
        return reasons;
    }
    if !capabilities.read_isolation {
        push_unique(&mut reasons, READ_ISOLATION_DEGRADED_REASON);
    }
    if enforcement == Enforcement::Partial {
        push_unique(&mut reasons, PARTIAL_ENFORCEMENT_DEGRADED_REASON);
    }
    reasons
}

fn push_unique(reasons: &mut Vec<String>, reason: &str) {
    if !reasons.iter().any(|existing| existing.as_str() == reason) {
        reasons.push(reason.to_string());
    }
}

/// Deterministic test double for [`SandboxProvider`].
///
/// `confine` returns `argv_prefix + argv` and the configured enforcement,
/// denial signatures and runner-failure rules. It can be made unavailable to
/// verify fail-closed behavior. Its `execute_confined` uses the host process
/// API, which is acceptable only because this is a test double; production
/// providers must use an OS sandbox. Production code must not use this
/// provider.
#[derive(Debug, Clone)]
pub struct FakeProvider {
    id: String,
    capabilities: SandboxProviderCapabilities,
    unavailable_reasons: Vec<String>,
    argv_prefix: Vec<String>,
    enforcement: Enforcement,
    denial_signatures: Vec<String>,
    runner_failure_rules: Vec<String>,
    max_output_bytes: usize,
}

impl FakeProvider {
    /// Creates a fake provider with explicit capabilities.
    ///
    /// The enforcement level defaults to `capabilities.enforcement`.
    pub fn new(id: impl Into<String>, capabilities: SandboxProviderCapabilities) -> Self {
        let enforcement = capabilities.enforcement;
        Self {
            id: id.into(),
            capabilities,
            unavailable_reasons: Vec::new(),
            argv_prefix: Vec::new(),
            enforcement,
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }

    /// Creates a fake that claims read-only/workspace-write support with
    /// partial read isolation (matching the Windows MVP shape).
    pub fn workspace_write() -> Self {
        Self::new(
            "fake-workspace-write",
            SandboxProviderCapabilities {
                read_isolation: false,
                write_isolation: true,
                network_isolation: false,
                requires_admin_setup: false,
                enforcement: Enforcement::Full,
                degraded_reasons: vec![READ_ISOLATION_DEGRADED_REASON.to_string()],
            },
        )
    }

    /// Makes this fake fail with [`SandboxError::Unavailable`] before confinement.
    pub fn with_unavailable_reasons<I, S>(mut self, reasons: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.unavailable_reasons = reasons.into_iter().map(Into::into).collect();
        self
    }

    /// Prepends arguments to the returned confined argv.
    pub fn with_argv_prefix<I, S>(mut self, prefix: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.argv_prefix = prefix.into_iter().map(Into::into).collect();
        self
    }

    /// Overrides the enforcement level reported by `confine`.
    pub fn with_enforcement(mut self, enforcement: Enforcement) -> Self {
        self.enforcement = enforcement;
        self
    }

    /// Sets the denial signatures returned by `confine`.
    pub fn with_denial_signatures<I, S>(mut self, signatures: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.denial_signatures = signatures.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the runner-failure rules returned by `confine`.
    pub fn with_runner_failure_rules<I, S>(mut self, rules: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.runner_failure_rules = rules.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the output cap used by this fake's host-spawn execution.
    pub fn with_output_limit(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::workspace_write()
    }
}

impl SandboxProvider for FakeProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> &SandboxProviderCapabilities {
        &self.capabilities
    }

    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
        cwd: &Path,
    ) -> Result<ConfinedArgv, SandboxError> {
        // The explicit escape hatch never consults the provider.
        if policy.mode == SandboxMode::DangerFullAccess {
            return Ok(ConfinedArgv::unconfined(argv.to_vec()));
        }
        if !self.unavailable_reasons.is_empty() {
            return Err(SandboxError::Unavailable {
                policy: policy.mode,
                reasons: self.unavailable_reasons.clone(),
            });
        }
        capability_check(&self.capabilities, policy)?;
        if argv.is_empty() {
            return Err(SandboxError::PolicyViolation {
                reason: "command argv must not be empty".to_string(),
            });
        }
        if cwd.as_os_str().is_empty() {
            return Err(SandboxError::PolicyViolation {
                reason: "cwd must not be empty".to_string(),
            });
        }

        let mut confined = self.argv_prefix.clone();
        confined.extend(argv.iter().cloned());
        Ok(ConfinedArgv {
            argv: confined,
            enforcement: self.enforcement,
            denial_signatures: self.denial_signatures.clone(),
            runner_failure_rules: self.runner_failure_rules.clone(),
        })
    }

    fn execute_confined(
        &self,
        confined: &ConfinedArgv,
        policy: &SandboxPolicy,
        cwd: &Path,
        timeout: Duration,
    ) -> Option<Result<ExecOutcome, SandboxError>> {
        let degraded_reasons =
            effective_degraded_reasons(&self.capabilities, policy, confined.enforcement);
        Some(spawn_host_confined(
            confined,
            cwd,
            timeout,
            self.max_output_bytes,
            degraded_reasons,
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::types::NetworkPolicy;

    fn full_capabilities() -> SandboxProviderCapabilities {
        SandboxProviderCapabilities {
            read_isolation: true,
            write_isolation: true,
            network_isolation: true,
            requires_admin_setup: false,
            enforcement: Enforcement::Full,
            degraded_reasons: Vec::new(),
        }
    }

    fn policy(mode: SandboxMode) -> SandboxPolicy {
        SandboxPolicy::new(mode, PathBuf::from("C:/workspace"))
    }

    fn argv() -> Vec<String> {
        vec!["cmd".into(), "/C".into(), "echo hello".into()]
    }

    #[test]
    fn danger_full_access_ignores_all_capabilities() {
        let capabilities = SandboxProviderCapabilities {
            read_isolation: false,
            write_isolation: false,
            network_isolation: false,
            requires_admin_setup: true,
            enforcement: Enforcement::Partial,
            degraded_reasons: Vec::new(),
        };
        assert!(capability_check(&capabilities, &policy(SandboxMode::DangerFullAccess)).is_ok());
    }

    #[test]
    fn read_only_requires_write_isolation() {
        let capabilities = SandboxProviderCapabilities {
            write_isolation: false,
            ..full_capabilities()
        };
        let error = capability_check(&capabilities, &policy(SandboxMode::ReadOnly)).unwrap_err();
        match error {
            SandboxError::Unavailable { policy, reasons } => {
                assert_eq!(policy, SandboxMode::ReadOnly);
                assert!(reasons
                    .iter()
                    .any(|reason| reason.contains("write isolation")));
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn workspace_write_requires_write_isolation() {
        let capabilities = SandboxProviderCapabilities {
            write_isolation: false,
            ..full_capabilities()
        };
        assert!(capability_check(&capabilities, &policy(SandboxMode::WorkspaceWrite)).is_err());
    }

    #[test]
    fn network_deny_requires_network_isolation() {
        let capabilities = SandboxProviderCapabilities {
            network_isolation: false,
            ..full_capabilities()
        };
        let policy = policy(SandboxMode::WorkspaceWrite).with_network(NetworkPolicy::Deny);
        match capability_check(&capabilities, &policy).unwrap_err() {
            SandboxError::Unavailable { reasons, .. } => {
                assert!(reasons
                    .iter()
                    .any(|reason| reason.contains("network isolation")));
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn network_allow_does_not_require_isolation() {
        let capabilities = SandboxProviderCapabilities {
            network_isolation: false,
            ..full_capabilities()
        };
        let policy = policy(SandboxMode::WorkspaceWrite).with_network(NetworkPolicy::Allow);
        assert!(capability_check(&capabilities, &policy).is_ok());
    }

    #[test]
    fn required_admin_setup_fails_closed() {
        let capabilities = SandboxProviderCapabilities {
            requires_admin_setup: true,
            ..full_capabilities()
        };
        match capability_check(&capabilities, &policy(SandboxMode::WorkspaceWrite)).unwrap_err() {
            SandboxError::Unavailable { reasons, .. } => {
                assert!(reasons
                    .iter()
                    .any(|reason| reason.contains("administrator")));
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn confined_mode_requires_workspace_root() {
        let error = capability_check(
            &full_capabilities(),
            &SandboxPolicy::new(SandboxMode::ReadOnly, PathBuf::new()),
        )
        .unwrap_err();
        assert!(matches!(error, SandboxError::PolicyViolation { .. }));
    }

    #[test]
    fn missing_read_isolation_is_reported_as_degraded() {
        let capabilities = SandboxProviderCapabilities {
            read_isolation: false,
            ..full_capabilities()
        };
        let reasons = effective_degraded_reasons(
            &capabilities,
            &policy(SandboxMode::ReadOnly),
            Enforcement::Partial,
        );
        assert!(reasons
            .iter()
            .any(|reason| reason == READ_ISOLATION_DEGRADED_REASON));
        assert!(reasons
            .iter()
            .any(|reason| reason == PARTIAL_ENFORCEMENT_DEGRADED_REASON));
    }

    #[test]
    fn fake_confine_prefixes_argv_and_reports_metadata() {
        let provider = FakeProvider::workspace_write()
            .with_argv_prefix(["fake-sandbox", "--profile", "workspace-write"])
            .with_denial_signatures(["Access is denied."])
            .with_runner_failure_rules(["runner-exit-125"]);
        let confined = provider
            .confine(
                &argv(),
                &policy(SandboxMode::WorkspaceWrite),
                Path::new("C:/workspace"),
            )
            .unwrap();

        assert_eq!(
            confined.argv,
            vec![
                "fake-sandbox",
                "--profile",
                "workspace-write",
                "cmd",
                "/C",
                "echo hello"
            ]
        );
        assert_eq!(confined.enforcement, Enforcement::Full);
        assert_eq!(confined.denial_signatures, vec!["Access is denied."]);
        assert_eq!(confined.runner_failure_rules, vec!["runner-exit-125"]);
    }

    #[test]
    fn fake_confine_can_be_unavailable() {
        let provider = FakeProvider::workspace_write()
            .with_unavailable_reasons(["calibration failed", "no restricted token"]);
        let error = provider
            .confine(
                &argv(),
                &policy(SandboxMode::WorkspaceWrite),
                Path::new("C:/workspace"),
            )
            .unwrap_err();
        match error {
            SandboxError::Unavailable { reasons, .. } => {
                assert_eq!(reasons, vec!["calibration failed", "no restricted token"]);
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn fake_confine_danger_returns_original_argv() {
        let provider = FakeProvider::workspace_write()
            .with_unavailable_reasons(["unavailable"])
            .with_argv_prefix(["should-not-be-used"]);
        let confined = provider
            .confine(
                &argv(),
                &policy(SandboxMode::DangerFullAccess),
                Path::new(""),
            )
            .unwrap();
        assert_eq!(confined.argv, argv());
        assert_eq!(confined.enforcement, Enforcement::Full);
    }

    #[test]
    fn fake_confine_rejects_empty_argv() {
        let provider = FakeProvider::workspace_write();
        let error = provider
            .confine(
                &[],
                &policy(SandboxMode::ReadOnly),
                Path::new("C:/workspace"),
            )
            .unwrap_err();
        assert!(matches!(error, SandboxError::PolicyViolation { .. }));
    }

    #[test]
    fn capability_failure_prevents_fake_confine() {
        let capabilities = SandboxProviderCapabilities {
            write_isolation: false,
            ..full_capabilities()
        };
        let provider = FakeProvider::new("fake-no-write", capabilities);
        let error = provider
            .confine(
                &argv(),
                &policy(SandboxMode::WorkspaceWrite),
                Path::new("C:/workspace"),
            )
            .unwrap_err();
        assert!(matches!(error, SandboxError::Unavailable { .. }));
    }
}

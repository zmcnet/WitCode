//! Windows sandbox provider.
//!
//! Two mechanisms are implemented, both fail-closed and non-elevated:
//!
//! - **Read-only**: an AppContainer profile (Low integrity) with a read/execute
//!   ACE for the package SID. If AppContainer setup is unavailable, a
//!   `WRITE_RESTRICTED` token with a capability SID and read-only ACEs is used
//!   instead.
//! - **Workspace-write**: a `WRITE_RESTRICTED` token whose only restricting SID
//!   is a per-workspace capability SID, plus inheritable write ACEs on the
//!   workspace and additional writable roots. AppContainer cannot write
//!   ordinary Medium-integrity workspace files in place, so it is not used for
//!   this mode.
//!
//! Neither mechanism claims read isolation or network isolation. Every ACL
//! grant is recorded under `<data>/sandbox/acl-<sid>.json` and can be revoked
//! with [`cleanup_workspace_acl`].

mod acl;
mod appcontainer;
pub mod exec;
pub(crate) mod handle;
mod reparse;
mod sid;
mod token;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::SandboxError;
use crate::execution::ExecOutcome;
use crate::provider::{capability_check, SandboxProvider};
use crate::streaming::SandboxChild;
use crate::types::{
    ConfinedArgv, Enforcement, SandboxMode, SandboxPolicy, SandboxProviderCapabilities,
};

pub use acl::AclCleanupReport;
pub use exec::{execute, execute_with_provider};

/// Spawn mechanism chosen for a workspace during `confine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mechanism {
    AppContainer,
    RestrictedToken,
}

#[derive(Debug, Clone, Copy)]
struct Prepared {
    mechanism: Mechanism,
    mode: SandboxMode,
}

/// Probe results gathered once per provider construction.
#[derive(Debug, Clone, Default)]
struct ProbeResult {
    token_error: Option<String>,
    acl_error: Option<String>,
}

impl ProbeResult {
    fn run(data_dir: &Path) -> Self {
        if let Err(error) = sid::ensure_data_dir(data_dir) {
            return Self {
                token_error: Some(format!("sandbox data directory is not writable: {error}")),
                acl_error: Some(format!("sandbox data directory is not writable: {error}")),
            };
        }

        let user_sid = match sid::current_user_sid() {
            Ok(sid) => sid,
            Err(error) => {
                return Self {
                    token_error: Some(format!("cannot read the current user SID: {error}")),
                    acl_error: Some(format!("cannot read the current user SID: {error}")),
                }
            }
        };

        let token_error = token::probe(&user_sid).err().map(|error| error.to_string());

        let probe_dir = data_dir.join(format!(
            "probe-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let acl_error = match std::fs::create_dir_all(&probe_dir) {
            Ok(()) => {
                // Use a throwaway capability SID so probing never edits the
                // user's own explicit ACEs.
                let cap_sid = sid::load_or_create_cap_sid(data_dir, &probe_dir);
                let result = cap_sid.and_then(|cap_sid| {
                    acl::grant(&probe_dir, &cap_sid, acl::RootAccess::Read)
                        .and_then(|()| acl::has_ace(&probe_dir, &cap_sid))
                        .and_then(|present| {
                            if present {
                                Ok(())
                            } else {
                                Err(std::io::Error::other("granted ACE not visible"))
                            }
                        })
                        .and_then(|()| acl::revoke(&probe_dir, &cap_sid))
                });
                let cap_path = sid::cap_sid_path(data_dir, &sid::normalize_path(&probe_dir));
                let _ = std::fs::remove_file(cap_path);
                let _ = std::fs::remove_dir_all(&probe_dir);
                result.err().map(|error| error.to_string())
            }
            Err(error) => Some(format!("cannot create ACL probe directory: {error}")),
        };

        Self {
            token_error,
            acl_error,
        }
    }

    fn write_isolation_ready(&self) -> bool {
        self.token_error.is_none() && self.acl_error.is_none()
    }
}

/// Windows sandbox provider.
pub struct WindowsSandboxProvider {
    data_dir: PathBuf,
    capabilities: SandboxProviderCapabilities,
    mechanisms: Mutex<HashMap<String, Prepared>>,
}

impl Default for WindowsSandboxProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsSandboxProvider {
    /// Builds the provider with the default sandbox data directory.
    ///
    /// Capability probing never elevates. If the probe fails, the provider
    /// reports `write_isolation: false` and confined policies fail closed with
    /// [`SandboxError::Unavailable`].
    pub fn new() -> Self {
        Self::with_data_dir(sid::default_data_dir())
    }

    /// Builds the provider with an explicit data directory.
    ///
    /// Tests and headless callers should use this to avoid touching the user's
    /// application data directory.
    pub fn with_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        let probe = ProbeResult::run(&data_dir);
        let capabilities = capabilities_from_probe(&probe);
        Self {
            data_dir,
            capabilities,
            mechanisms: Mutex::new(HashMap::new()),
        }
    }

    /// Sandbox data directory (ACL records and captured output).
    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Mechanism and mode prepared for `canonical_workspace` by [`Self::confine`].
    ///
    /// `None` means no successful `confine` prepared this workspace; execution
    /// must fail closed instead of spawning without ACL/token setup.
    pub(crate) fn prepared_for(
        &self,
        canonical_workspace: &Path,
    ) -> Option<(Mechanism, SandboxMode)> {
        let key = sid::normalize_path(canonical_workspace);
        self.mechanisms.lock().ok().and_then(|map| {
            map.get(&key)
                .map(|prepared| (prepared.mechanism, prepared.mode))
        })
    }

    fn remember_mechanism(
        &self,
        canonical_workspace: &Path,
        mechanism: Mechanism,
        mode: SandboxMode,
    ) {
        if let Ok(mut map) = self.mechanisms.lock() {
            map.insert(
                sid::normalize_path(canonical_workspace),
                Prepared { mechanism, mode },
            );
        }
    }

    fn confine_read_only(
        &self,
        workspace: &Path,
        additional: &[PathBuf],
        argv: &[String],
    ) -> Result<ConfinedArgv, SandboxError> {
        // Preferred mechanism: AppContainer (Low integrity, no network
        // capabilities). Setup failures fall back to the restricted token; both
        // enforce "no writes".
        match self.setup_appcontainer(workspace, additional) {
            Ok(()) => {
                self.remember_mechanism(workspace, Mechanism::AppContainer, SandboxMode::ReadOnly);
                Ok(confined_argv(argv))
            }
            Err(app_error) => {
                match self.setup_restricted(workspace, additional, acl::RootAccess::Read) {
                    Ok(()) => {
                        self.remember_mechanism(
                            workspace,
                            Mechanism::RestrictedToken,
                            SandboxMode::ReadOnly,
                        );
                        Ok(confined_argv(argv))
                    }
                    Err(restricted_error) => Err(SandboxError::Unavailable {
                        policy: SandboxMode::ReadOnly,
                        reasons: vec![
                            format!("AppContainer setup failed: {app_error}"),
                            format!("restricted-token fallback failed: {restricted_error}"),
                        ],
                    }),
                }
            }
        }
    }

    fn setup_appcontainer(&self, workspace: &Path, additional: &[PathBuf]) -> Result<(), String> {
        let profile = appcontainer::ensure_profile(workspace)
            .map_err(|error| format!("cannot create AppContainer profile: {error}"))?;
        let mut granted = Vec::new();
        for root in std::iter::once(workspace).chain(additional.iter().map(PathBuf::as_path)) {
            match acl::grant(root, &profile.sid, acl::RootAccess::Read) {
                Ok(()) => granted.push(root.to_path_buf()),
                Err(error) => {
                    rollback_grants(&profile.sid, &granted);
                    let _ = appcontainer::delete_profile(&profile.name);
                    return Err(format!(
                        "cannot grant AppContainer read ACE on {}: {error}",
                        root.display()
                    ));
                }
            }
        }
        let record = match acl_record(
            workspace,
            additional,
            &profile.sid,
            "appcontainer",
            SandboxMode::ReadOnly,
            acl::RootAccess::Read,
            Some(profile.name.clone()),
        ) {
            Ok(record) => record,
            Err(error) => {
                rollback_grants(&profile.sid, &granted);
                let _ = appcontainer::delete_profile(&profile.name);
                return Err(error);
            }
        };
        if let Err(error) = acl::write_record(&self.data_dir, &record) {
            rollback_grants(&profile.sid, &granted);
            let _ = appcontainer::delete_profile(&profile.name);
            return Err(format!("cannot record AppContainer ACL grant: {error}"));
        }
        Ok(())
    }

    fn setup_restricted(
        &self,
        workspace: &Path,
        additional: &[PathBuf],
        access: acl::RootAccess,
    ) -> Result<(), String> {
        let cap_sid = sid::load_or_create_cap_sid(&self.data_dir, workspace)
            .map_err(|error| format!("cannot load/create capability SID: {error}"))?;
        token::probe(&cap_sid)
            .map_err(|error| format!("cannot create restricted token: {error}"))?;

        let mut granted = Vec::new();
        for root in std::iter::once(workspace).chain(additional.iter().map(PathBuf::as_path)) {
            match acl::grant(root, &cap_sid, access) {
                Ok(()) => granted.push(root.to_path_buf()),
                Err(error) => {
                    rollback_grants(&cap_sid, &granted);
                    return Err(format!(
                        "cannot grant capability SID ACE on {}: {error}",
                        root.display()
                    ));
                }
            }
        }
        let record = match acl_record(
            workspace,
            additional,
            &cap_sid,
            "restricted-token",
            SandboxMode::ReadOnly,
            access,
            None,
        ) {
            Ok(record) => record,
            Err(error) => {
                rollback_grants(&cap_sid, &granted);
                return Err(error);
            }
        };
        if let Err(error) = acl::write_record(&self.data_dir, &record) {
            rollback_grants(&cap_sid, &granted);
            return Err(format!("cannot record capability SID ACL grant: {error}"));
        }
        Ok(())
    }

    fn confine_workspace_write(
        &self,
        workspace: &Path,
        additional: &[PathBuf],
        argv: &[String],
    ) -> Result<ConfinedArgv, SandboxError> {
        let cap_sid = sid::load_or_create_cap_sid(&self.data_dir, workspace).map_err(|error| {
            SandboxError::Unavailable {
                policy: SandboxMode::WorkspaceWrite,
                reasons: vec![format!("cannot load/create capability SID: {error}")],
            }
        })?;
        token::probe(&cap_sid).map_err(|error| SandboxError::Unavailable {
            policy: SandboxMode::WorkspaceWrite,
            reasons: vec![format!("cannot create restricted token: {error}")],
        })?;

        let mut granted = Vec::new();
        for root in std::iter::once(workspace).chain(additional.iter().map(PathBuf::as_path)) {
            if let Err(error) = acl::grant(root, &cap_sid, acl::RootAccess::Write) {
                rollback_grants(&cap_sid, &granted);
                return Err(SandboxError::Unavailable {
                    policy: SandboxMode::WorkspaceWrite,
                    reasons: vec![format!(
                        "cannot grant capability SID write ACE on {}: {error}",
                        root.display()
                    )],
                });
            }
            granted.push(root.to_path_buf());
        }
        let record = match acl_record(
            workspace,
            additional,
            &cap_sid,
            "restricted-token",
            SandboxMode::WorkspaceWrite,
            acl::RootAccess::Write,
            None,
        ) {
            Ok(record) => record,
            Err(error) => {
                rollback_grants(&cap_sid, &granted);
                return Err(SandboxError::Unavailable {
                    policy: SandboxMode::WorkspaceWrite,
                    reasons: vec![error],
                });
            }
        };
        if let Err(error) = acl::write_record(&self.data_dir, &record) {
            rollback_grants(&cap_sid, &granted);
            return Err(SandboxError::Unavailable {
                policy: SandboxMode::WorkspaceWrite,
                reasons: vec![format!(
                    "cannot record capability SID ACL grant (refusing unrecorded persistent ACLs): {error}"
                )],
            });
        }
        self.remember_mechanism(
            workspace,
            Mechanism::RestrictedToken,
            SandboxMode::WorkspaceWrite,
        );
        Ok(confined_argv(argv))
    }
}

impl SandboxProvider for WindowsSandboxProvider {
    fn id(&self) -> &str {
        "windows-appcontainer-restricted-token"
    }

    fn capabilities(&self) -> &SandboxProviderCapabilities {
        &self.capabilities
    }

    fn execute_confined(
        &self,
        confined: &ConfinedArgv,
        policy: &SandboxPolicy,
        cwd: &Path,
        timeout: Duration,
    ) -> Option<Result<ExecOutcome, SandboxError>> {
        Some(exec::execute_confined_with_provider(
            self, confined, policy, cwd, timeout,
        ))
    }

    fn execute_confined_streaming(
        &self,
        confined: &ConfinedArgv,
        policy: &SandboxPolicy,
        cwd: &Path,
        env: &[(String, String)],
    ) -> Option<Result<SandboxChild, SandboxError>> {
        Some(exec::execute_confined_streaming_with_provider(
            self, confined, policy, cwd, env,
        ))
    }

    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
        cwd: &Path,
    ) -> Result<ConfinedArgv, SandboxError> {
        if policy.mode == SandboxMode::DangerFullAccess {
            return Ok(ConfinedArgv::unconfined(argv.to_vec()));
        }
        capability_check(&self.capabilities, policy)?;
        if argv.is_empty() {
            return Err(SandboxError::PolicyViolation {
                reason: "command argv must not be empty".to_string(),
            });
        }

        let workspace = reparse::validate_allowed_root(&policy.workspace_root, "workspace_root")?;
        let mut additional = Vec::with_capacity(policy.additional_writable_roots.len());
        for (index, root) in policy.additional_writable_roots.iter().enumerate() {
            additional.push(reparse::validate_allowed_root(
                root,
                &format!("additional_writable_roots[{index}]"),
            )?);
        }
        let mut roots = Vec::with_capacity(additional.len() + 1);
        roots.push(workspace.clone());
        roots.extend(additional.iter().cloned());
        reparse::validate_cwd(cwd, &roots)?;

        match policy.mode {
            SandboxMode::ReadOnly => self.confine_read_only(&workspace, &additional, argv),
            SandboxMode::WorkspaceWrite => {
                self.confine_workspace_write(&workspace, &additional, argv)
            }
            SandboxMode::DangerFullAccess => Ok(ConfinedArgv::unconfined(argv.to_vec())),
        }
    }
}

fn capabilities_from_probe(probe: &ProbeResult) -> SandboxProviderCapabilities {
    let write_isolation = probe.write_isolation_ready();
    let mut degraded_reasons = Vec::new();
    if !write_isolation {
        degraded_reasons.push(
            "restricted-token/ACL probe failed; confined execution is unavailable".to_string(),
        );
        if let Some(error) = &probe.token_error {
            degraded_reasons.push(format!("restricted token probe: {error}"));
        }
        if let Some(error) = &probe.acl_error {
            degraded_reasons.push(format!("ACL probe: {error}"));
        }
    }
    degraded_reasons
        .push("read isolation is not enforced; workspace-write reads are unrestricted".to_string());
    degraded_reasons.push(
        "network isolation is not enforced for workspace-write; only read-only AppContainer launches block network capabilities"
            .to_string(),
    );
    degraded_reasons.push(
        "restricted-token write isolation constrains file writes only; registry, process and network access are not confined"
            .to_string(),
    );

    SandboxProviderCapabilities {
        read_isolation: false,
        write_isolation,
        network_isolation: false,
        requires_admin_setup: false,
        enforcement: if write_isolation {
            Enforcement::Full
        } else {
            Enforcement::Partial
        },
        degraded_reasons,
    }
}

fn confined_argv(argv: &[String]) -> ConfinedArgv {
    ConfinedArgv {
        argv: argv.to_vec(),
        enforcement: Enforcement::Full,
        denial_signatures: vec![
            "Access is denied.".to_string(),
            "拒绝访问。".to_string(),
            "ERROR_ACCESS_DENIED".to_string(),
            "0x80070005".to_string(),
        ],
        runner_failure_rules: vec![
            "CreateProcessAsUserW failed (restricted token launch)".to_string(),
            "CreateProcessW failed (AppContainer launch)".to_string(),
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn acl_record(
    workspace: &Path,
    additional: &[PathBuf],
    sid: &sid::Sid,
    mechanism: &str,
    mode: SandboxMode,
    access: acl::RootAccess,
    app_container_profile: Option<String>,
) -> Result<acl::AclRecord, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let mut aces = vec![acl::AclRecordEntry {
        path: sid::normalize_path(workspace),
        access: access.label().to_string(),
    }];
    aces.extend(additional.iter().map(|root| acl::AclRecordEntry {
        path: sid::normalize_path(root),
        access: access.label().to_string(),
    }));
    let sid_string = sid
        .string()
        .map_err(|error| format!("cannot serialize capability SID for the ACL record: {error}"))?;
    Ok(acl::AclRecord {
        version: 1,
        sid: sid_string,
        mechanism: mechanism.to_string(),
        workspace_root: sid::normalize_path(workspace),
        additional_writable_roots: additional
            .iter()
            .map(|root| sid::normalize_path(root))
            .collect(),
        mode: mode.to_string(),
        aces,
        app_container_profile,
        created_at_unix: now,
        updated_at_unix: now,
    })
}

fn rollback_grants(sid: &sid::Sid, granted: &[PathBuf]) {
    for path in granted {
        let _ = acl::revoke(path, sid);
    }
}

/// Default data directory used by [`cleanup_workspace_acl`].
pub fn default_data_dir() -> PathBuf {
    sid::default_data_dir()
}

/// Revokes all ACL side effects recorded for `workspace_root`.
///
/// Call this when a workspace is removed or the sandbox is uninstalled. The
/// report lists cleanup errors instead of aborting at the first one; retry is
/// safe because revocation is idempotent.
pub fn cleanup_workspace_acl(workspace_root: &Path) -> Result<AclCleanupReport, SandboxError> {
    cleanup_workspace_acl_with_data_dir(workspace_root, &sid::default_data_dir())
}

/// [`cleanup_workspace_acl`] with an explicit data directory.
pub fn cleanup_workspace_acl_with_data_dir(
    workspace_root: &Path,
    data_dir: &Path,
) -> Result<AclCleanupReport, SandboxError> {
    // Records store canonical paths. Resolve the caller's path when it still
    // exists so cleanup also works through a non-canonical spelling.
    let canonical = std::fs::canonicalize(workspace_root);
    let target = canonical.as_deref().unwrap_or(workspace_root);
    acl::cleanup_workspace_acl_with_data_dir(data_dir, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::NetworkPolicy;

    fn canonical(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap()
    }

    fn cmd(script: &str) -> Vec<String> {
        vec!["cmd.exe".to_string(), "/c".to_string(), script.to_string()]
    }

    #[test]
    fn capabilities_are_honest() {
        let data = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        let caps = provider.capabilities();
        assert!(!caps.read_isolation);
        assert!(!caps.network_isolation);
        assert!(!caps.requires_admin_setup);
        assert!(!caps.degraded_reasons.is_empty());
        if caps.write_isolation {
            assert_eq!(caps.enforcement, Enforcement::Full);
        } else {
            assert_eq!(caps.enforcement, Enforcement::Partial);
            assert!(caps
                .degraded_reasons
                .iter()
                .any(|reason| reason.contains("probe failed")));
        }
    }

    #[test]
    fn workspace_write_confines_writes_and_reports_denials() {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        if !provider.capabilities().write_isolation {
            eprintln!("skipped: restricted token/ACL probe is unavailable on this host");
            return;
        }

        let ws = canonical(workspace.path());
        let outside_file = outside.path().join("escaped.txt");
        let script = format!(
            "echo inside>inside.txt & echo outside>{} & echo done",
            outside_file.display()
        );
        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, ws.clone())
            .with_network(NetworkPolicy::Inherit);
        let outcome = execute_with_provider(
            &provider,
            &cmd(&script),
            &policy,
            &ws,
            std::time::Duration::from_secs(15),
        )
        .unwrap();

        assert!(
            ws.join("inside.txt").exists(),
            "exit={:?} stdout={:?} stderr={:?}",
            outcome.exit_code,
            outcome.stdout,
            outcome.stderr
        );
        assert!(!outside_file.exists(), "workspace escape succeeded");
        assert_eq!(outcome.enforcement, Enforcement::Full);
        assert!(outcome
            .degraded_reasons
            .iter()
            .any(|reason| reason.contains("read isolation")));

        let cap_sid = sid::load_or_create_cap_sid(data.path(), &ws).unwrap();
        assert!(acl::has_ace(&ws, &cap_sid).unwrap());
        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "{:?}", report.errors);
        assert!(!acl::has_ace(&ws, &cap_sid).unwrap());
        assert!(!outside_file.exists());
    }

    #[test]
    fn read_only_denies_workspace_writes() {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        if !provider.capabilities().write_isolation {
            eprintln!("skipped: restricted token/ACL probe is unavailable on this host");
            return;
        }

        let ws = canonical(workspace.path());
        let policy = SandboxPolicy::new(SandboxMode::ReadOnly, ws.clone());
        let outcome = execute_with_provider(
            &provider,
            &cmd("echo blocked>inside.txt & echo read-only-done"),
            &policy,
            &ws,
            std::time::Duration::from_secs(15),
        )
        .unwrap();
        assert!(
            !ws.join("inside.txt").exists(),
            "read-only write was not denied"
        );
        assert_eq!(outcome.enforcement, Enforcement::Full);
        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "{:?}", report.errors);
    }

    #[test]
    fn read_only_restricted_token_fallback_denies_writes() {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        if !provider.capabilities().write_isolation {
            eprintln!("skipped: restricted token/ACL probe is unavailable on this host");
            return;
        }

        let ws = canonical(workspace.path());
        provider
            .setup_restricted(&ws, &[], acl::RootAccess::Read)
            .unwrap();
        provider.remember_mechanism(&ws, Mechanism::RestrictedToken, SandboxMode::ReadOnly);

        let policy = SandboxPolicy::new(SandboxMode::ReadOnly, ws.clone());
        let confined = confined_argv(&cmd(
            "echo fallback-blocked>fallback.txt & echo fallback-done",
        ));
        let outcome = exec::execute_confined_with_provider(
            &provider,
            &confined,
            &policy,
            &ws,
            std::time::Duration::from_secs(15),
        )
        .unwrap();

        assert!(
            !ws.join("fallback.txt").exists(),
            "restricted-token read-only write was not denied"
        );
        assert!(
            outcome.stdout.contains("fallback-done"),
            "restricted-token fallback did not run: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert_eq!(outcome.enforcement, Enforcement::Full);

        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "{:?}", report.errors);
    }

    #[test]
    fn additional_writable_root_is_allowed_and_outside_is_denied() {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let extra = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        if !provider.capabilities().write_isolation {
            eprintln!("skipped: restricted token/ACL probe is unavailable on this host");
            return;
        }

        let ws = canonical(workspace.path());
        let extra_root = canonical(extra.path());
        let outside_file = outside.path().join("escaped.txt");
        let extra_file = extra.path().join("allowed.txt");
        let script = format!(
            "echo extra>{} & echo outside>{} & echo done",
            extra_file.display(),
            outside_file.display()
        );
        let mut policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, ws.clone());
        policy.additional_writable_roots = vec![extra_root.clone()];
        let outcome = execute_with_provider(
            &provider,
            &cmd(&script),
            &policy,
            &ws,
            std::time::Duration::from_secs(15),
        )
        .unwrap();

        assert!(
            extra_file.exists(),
            "additional writable root was denied (exit={:?} stdout={:?} stderr={:?})",
            outcome.exit_code,
            outcome.stdout,
            outcome.stderr
        );
        assert!(!outside_file.exists(), "outside write was not denied");
        assert_eq!(outcome.enforcement, Enforcement::Full);

        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "{:?}", report.errors);
    }

    #[test]
    fn cwd_outside_workspace_is_rejected_before_spawn() {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        if !provider.capabilities().write_isolation {
            eprintln!("skipped: restricted token/ACL probe is unavailable on this host");
            return;
        }

        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, canonical(workspace.path()));
        let error = provider
            .confine(&cmd("echo done"), &policy, &canonical(outside.path()))
            .unwrap_err();
        assert!(matches!(error, SandboxError::PolicyViolation { .. }));
    }

    #[test]
    fn unavailable_probe_fails_closed() {
        let data = tempfile::tempdir().unwrap();
        let file_as_dir = data.path().join("not-a-directory");
        std::fs::write(&file_as_dir, b"x").unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(&file_as_dir);
        assert!(!provider.capabilities().write_isolation);

        let workspace = tempfile::tempdir().unwrap();
        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, canonical(workspace.path()));
        let error = provider
            .confine(&cmd("echo nope"), &policy, workspace.path())
            .unwrap_err();
        assert!(matches!(error, SandboxError::Unavailable { .. }));
    }

    #[test]
    fn danger_full_access_returns_original_argv() {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        let argv = cmd("echo danger");
        let policy = SandboxPolicy::new(SandboxMode::DangerFullAccess, canonical(workspace.path()));
        let confined = provider.confine(&argv, &policy, workspace.path()).unwrap();
        assert_eq!(confined.argv, argv);
        assert_eq!(confined.enforcement, Enforcement::Full);
    }

    #[test]
    fn execution_world_runs_through_the_windows_backend() {
        use std::sync::Arc;

        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let provider = Arc::new(WindowsSandboxProvider::with_data_dir(data.path()));
        if !provider.capabilities().write_isolation {
            eprintln!("skipped: restricted token/ACL probe is unavailable on this host");
            return;
        }

        let ws = canonical(workspace.path());
        let outside_file = outside.path().join("world-escape.txt");
        let script = format!(
            "echo world-inside>world.txt & echo world-outside>{} & echo done",
            outside_file.display()
        );
        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, ws.clone());
        let world = crate::ExecutionWorld::new(provider.clone());
        let outcome = world
            .run(
                &cmd(&script),
                &policy,
                &ws,
                std::time::Duration::from_secs(20),
            )
            .unwrap();

        assert!(
            ws.join("world.txt").exists(),
            "ExecutionWorld did not run through the Windows backend: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert!(
            !outside_file.exists(),
            "ExecutionWorld bypassed the sandbox"
        );
        assert_eq!(outcome.enforcement, Enforcement::Full);
        assert!(outcome
            .degraded_reasons
            .iter()
            .any(|reason| reason.contains("read isolation")));

        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "{:?}", report.errors);
    }

    #[test]
    fn denial_signatures_cover_windows_access_denied() {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let provider = WindowsSandboxProvider::with_data_dir(data.path());
        if !provider.capabilities().write_isolation {
            eprintln!("skipped: restricted token/ACL probe is unavailable on this host");
            return;
        }
        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, canonical(workspace.path()));
        let confined = provider
            .confine(&cmd("echo x"), &policy, workspace.path())
            .unwrap();
        assert!(confined
            .denial_signatures
            .iter()
            .any(|signature| signature.contains("Access is denied")));
        cleanup_workspace_acl_with_data_dir(&canonical(workspace.path()), data.path()).unwrap();
    }
}

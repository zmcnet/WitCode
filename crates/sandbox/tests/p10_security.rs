//! P10 sandbox security tests: capability matching, fail-closed execution,
//! timeout/kill, path containment and (conditionally) the Windows provider.
//!
//! Contract: `data/decisions/0010-p10-sandbox-contract.md` §2/§4/§6 and
//! `data/SPEC-v2.md` §7.
//!
//! The suite uses the public `witcode_sandbox` API only. Windows-specific
//! assertions are conditional: when no Windows sandbox mechanism is available
//! the test asserts `Unavailable` and records the reason instead of faking a
//! pass.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use witcode_sandbox::{
    capability_check, ConfinedArgv, Enforcement, ExecutionWorld, FakeProvider, NetworkPolicy,
    SandboxError, SandboxMode, SandboxPolicy, SandboxProvider, SandboxProviderCapabilities,
    PARTIAL_ENFORCEMENT_DEGRADED_REASON, READ_ISOLATION_DEGRADED_REASON,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Self-cleaning temporary directory (the sandbox crate has no tempfile dep).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("witcode-p10-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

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

/// Provider that counts `confine` calls and returns the argv unchanged.
struct CountingProvider {
    id: &'static str,
    capabilities: SandboxProviderCapabilities,
    confines: AtomicUsize,
}

impl CountingProvider {
    fn new(id: &'static str, capabilities: SandboxProviderCapabilities) -> Self {
        Self {
            id,
            capabilities,
            confines: AtomicUsize::new(0),
        }
    }

    fn confines(&self) -> usize {
        self.confines.load(Ordering::SeqCst)
    }
}

impl SandboxProvider for CountingProvider {
    fn id(&self) -> &str {
        self.id
    }

    fn capabilities(&self) -> &SandboxProviderCapabilities {
        &self.capabilities
    }

    fn confine(
        &self,
        argv: &[String],
        _policy: &SandboxPolicy,
        _cwd: &Path,
    ) -> Result<ConfinedArgv, SandboxError> {
        self.confines.fetch_add(1, Ordering::SeqCst);
        Ok(ConfinedArgv {
            argv: argv.to_vec(),
            enforcement: self.capabilities.enforcement,
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
        })
    }
}

#[cfg(windows)]
fn echo_argv(text: &str) -> Vec<String> {
    vec!["cmd".into(), "/C".into(), format!("echo {text}")]
}

#[cfg(not(windows))]
fn echo_argv(text: &str) -> Vec<String> {
    vec!["sh".into(), "-c".into(), format!("echo {text}")]
}

#[cfg(windows)]
fn marker_argv(marker: &Path) -> Vec<String> {
    vec![
        "cmd".into(),
        "/C".into(),
        format!("echo spawned> \"{}\"", marker.display()),
    ]
}

#[cfg(not(windows))]
fn marker_argv(marker: &Path) -> Vec<String> {
    vec![
        "sh".into(),
        "-c".into(),
        format!("printf spawned > '{}'", marker.display()),
    ]
}

/// Command that writes `marker` after roughly two seconds.
#[cfg(windows)]
fn delayed_marker_argv(marker: &Path) -> Vec<String> {
    vec![
        "cmd".into(),
        "/C".into(),
        format!(
            "ping -n 3 127.0.0.1 > nul & echo late> \"{}\"",
            marker.display()
        ),
    ]
}

#[cfg(not(windows))]
fn delayed_marker_argv(marker: &Path) -> Vec<String> {
    vec![
        "sh".into(),
        "-c".into(),
        format!("sleep 2; printf late > '{}'", marker.display()),
    ]
}

#[cfg(windows)]
fn sleep_argv() -> Vec<String> {
    vec![
        "cmd".into(),
        "/C".into(),
        "ping -n 30 127.0.0.1 > nul".into(),
    ]
}

#[cfg(not(windows))]
fn sleep_argv() -> Vec<String> {
    vec!["sh".into(), "-c".into(), "sleep 30".into()]
}

// ---------------------------------------------------------------------------
// Capability matching (fail-closed)
// ---------------------------------------------------------------------------

#[test]
fn read_only_and_workspace_write_require_write_isolation() {
    let capabilities = SandboxProviderCapabilities {
        write_isolation: false,
        ..full_capabilities()
    };
    let workspace = TempDir::new("cap-no-write");

    for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
        let policy = SandboxPolicy::new(mode, workspace.path());
        let error = capability_check(&capabilities, &policy).unwrap_err();
        match error {
            SandboxError::Unavailable {
                policy: failed_mode,
                reasons,
            } => {
                assert_eq!(failed_mode, mode);
                assert!(
                    reasons
                        .iter()
                        .any(|reason| reason.contains("write isolation")),
                    "{mode}: reasons must explain the missing write isolation: {reasons:?}"
                );
            }
            other => panic!("{mode}: expected Unavailable, got {other:?}"),
        }
    }
}

#[test]
fn network_deny_fails_closed_when_provider_has_no_isolation() {
    let capabilities = SandboxProviderCapabilities {
        network_isolation: false,
        ..full_capabilities()
    };
    let workspace = TempDir::new("cap-no-network");
    let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path())
        .with_network(NetworkPolicy::Deny);

    match capability_check(&capabilities, &policy).unwrap_err() {
        SandboxError::Unavailable { reasons, .. } => assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("network isolation")),
            "reasons must mention network isolation: {reasons:?}"
        ),
        other => panic!("expected Unavailable, got {other:?}"),
    }

    // The same policy must not spawn through ExecutionWorld.
    let marker = workspace.path().join("spawned.txt");
    let world = ExecutionWorld::new(Arc::new(CountingProvider::new(
        "counting-no-network",
        capabilities,
    )));
    let error = world
        .run(
            &marker_argv(&marker),
            &policy,
            workspace.path(),
            Duration::from_secs(5),
        )
        .unwrap_err();
    assert!(matches!(error, SandboxError::Unavailable { .. }));
    assert!(!marker.exists(), "network-denied policy must not spawn");
}

#[test]
fn admin_setup_requirement_fails_closed() {
    let capabilities = SandboxProviderCapabilities {
        requires_admin_setup: true,
        ..full_capabilities()
    };
    let workspace = TempDir::new("cap-admin");
    let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path());
    match capability_check(&capabilities, &policy).unwrap_err() {
        SandboxError::Unavailable { reasons, .. } => assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("administrator")),
            "reasons must explain the admin prerequisite: {reasons:?}"
        ),
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

#[test]
fn confined_modes_require_a_workspace_root() {
    let error = capability_check(
        &full_capabilities(),
        &SandboxPolicy::new(SandboxMode::ReadOnly, PathBuf::new()),
    )
    .unwrap_err();
    assert!(
        matches!(error, SandboxError::PolicyViolation { .. }),
        "expected PolicyViolation, got {error:?}"
    );
}

#[test]
fn danger_full_access_bypasses_capabilities_and_provider() {
    let workspace = TempDir::new("danger");
    let provider = Arc::new(CountingProvider::new(
        "counting-all-false",
        SandboxProviderCapabilities::default(),
    ));
    let world = ExecutionWorld::new(provider.clone());

    let outcome = world
        .run(
            &echo_argv("danger-ok"),
            &SandboxPolicy::new(SandboxMode::DangerFullAccess, workspace.path()),
            workspace.path(),
            Duration::from_secs(10),
        )
        .unwrap();

    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome.stdout.contains("danger-ok"));
    assert_eq!(outcome.enforcement, Enforcement::Full);
    assert!(outcome.degraded_reasons.is_empty());
    assert_eq!(
        provider.confines(),
        0,
        "danger-full-access must not consult the provider"
    );
}

// ---------------------------------------------------------------------------
// ExecutionWorld: no spawn when unavailable, timeout kills the tree
// ---------------------------------------------------------------------------

#[test]
fn capability_mismatch_does_not_spawn() {
    let workspace = TempDir::new("no-spawn-cap");
    let marker = workspace.path().join("spawned.txt");
    let provider = Arc::new(CountingProvider::new(
        "counting-no-write",
        SandboxProviderCapabilities {
            write_isolation: false,
            ..full_capabilities()
        },
    ));
    let world = ExecutionWorld::new(provider.clone());

    let error = world
        .run(
            &marker_argv(&marker),
            &SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            workspace.path(),
            Duration::from_secs(5),
        )
        .unwrap_err();

    assert!(matches!(error, SandboxError::Unavailable { .. }));
    assert!(!marker.exists(), "capability mismatch must not spawn");
    assert_eq!(provider.confines(), 0, "confine must not be reached");
}

#[test]
fn unavailable_provider_does_not_spawn() {
    let workspace = TempDir::new("no-spawn-unavailable");
    let marker = workspace.path().join("spawned.txt");
    let provider =
        FakeProvider::workspace_write().with_unavailable_reasons(["sandbox could not be created"]);
    let world = ExecutionWorld::new(Arc::new(provider));

    let error = world
        .run(
            &marker_argv(&marker),
            &SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            workspace.path(),
            Duration::from_secs(5),
        )
        .unwrap_err();

    match error {
        SandboxError::Unavailable { reasons, .. } => {
            assert_eq!(reasons, vec!["sandbox could not be created"]);
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
    assert!(!marker.exists(), "unavailable sandbox must not spawn");
}

#[test]
fn execution_world_times_out_and_kills_the_process_tree() {
    let workspace = TempDir::new("timeout");
    let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));
    let started = Instant::now();

    let error = world
        .run(
            &sleep_argv(),
            &SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            workspace.path(),
            Duration::from_millis(300),
        )
        .unwrap_err();

    assert!(
        matches!(error, SandboxError::Timeout { timeout_ms: 300 }),
        "expected Timeout(300), got {error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "timeout must return promptly"
    );
}

#[test]
fn timeout_prevents_late_child_side_effects() {
    let workspace = TempDir::new("timeout-tree");
    let marker = workspace.path().join("late.txt");
    let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));

    let error = world
        .run(
            &delayed_marker_argv(&marker),
            &SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            workspace.path(),
            Duration::from_millis(300),
        )
        .unwrap_err();
    assert!(matches!(error, SandboxError::Timeout { .. }));

    // Wait past the point where an un-killed child would have written.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        !marker.exists(),
        "timed-out process tree must be killed before it can write"
    );
}

// ---------------------------------------------------------------------------
// Honest reporting
// ---------------------------------------------------------------------------

#[test]
fn missing_read_isolation_is_reported_as_degraded() {
    let workspace = TempDir::new("degraded-read");
    let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));

    let outcome = world
        .run(
            &echo_argv("degraded"),
            &SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            workspace.path(),
            Duration::from_secs(10),
        )
        .unwrap();

    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome
        .degraded_reasons
        .iter()
        .any(|reason| reason == READ_ISOLATION_DEGRADED_REASON));
}

#[test]
fn partial_enforcement_is_reported_honestly() {
    let workspace = TempDir::new("degraded-partial");
    let provider = FakeProvider::workspace_write().with_enforcement(Enforcement::Partial);
    let world = ExecutionWorld::new(Arc::new(provider));

    let outcome = world
        .run(
            &echo_argv("partial"),
            &SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            workspace.path(),
            Duration::from_secs(10),
        )
        .unwrap();

    assert_eq!(outcome.enforcement, Enforcement::Partial);
    assert!(outcome
        .degraded_reasons
        .iter()
        .any(|reason| reason == PARTIAL_ENFORCEMENT_DEGRADED_REASON));
}

#[test]
fn empty_argv_is_a_policy_violation() {
    let workspace = TempDir::new("empty-argv");
    let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));
    let error = world
        .run(
            &[],
            &SandboxPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            workspace.path(),
            Duration::from_secs(5),
        )
        .unwrap_err();
    assert!(matches!(error, SandboxError::PolicyViolation { .. }));
}

// ---------------------------------------------------------------------------
// Windows provider (conditional, real OS enforcement)
// ---------------------------------------------------------------------------
//
// These tests never fake a pass: when the host cannot create the restricted
// token / capability SID ACL they assert `Unavailable` and print the reason.
// Real assertions run only when the provider honestly reports
// `write_isolation: true`.

#[cfg(windows)]
mod windows_provider {
    use std::process::Command;

    use super::*;
    use witcode_sandbox::windows::{
        cleanup_workspace_acl_with_data_dir, execute_with_provider, WindowsSandboxProvider,
    };

    fn cmd(script: &str) -> Vec<String> {
        vec!["cmd.exe".to_owned(), "/c".to_owned(), script.to_owned()]
    }

    fn provider(data: &TempDir) -> WindowsSandboxProvider {
        WindowsSandboxProvider::with_data_dir(data.path())
    }

    fn workspace_write_policy(workspace: &Path) -> SandboxPolicy {
        SandboxPolicy::new(
            SandboxMode::WorkspaceWrite,
            workspace.canonicalize().unwrap(),
        )
    }

    fn skip_unavailable(provider: &WindowsSandboxProvider, test: &str) -> bool {
        if provider.capabilities().write_isolation {
            return false;
        }
        eprintln!(
            "{test}: skipped, Windows sandbox unavailable: {:?}",
            provider.capabilities().degraded_reasons
        );
        true
    }

    #[test]
    fn windows_provider_is_honest_and_fails_closed_when_probe_fails() {
        let data = TempDir::new("win-probe");
        let workspace = TempDir::new("win-probe-ws");
        let provider = provider(&data);
        let capabilities = provider.capabilities();

        assert!(!capabilities.read_isolation);
        assert!(!capabilities.network_isolation);
        assert!(!capabilities.requires_admin_setup);
        assert!(!capabilities.degraded_reasons.is_empty());

        if capabilities.write_isolation {
            assert_eq!(capabilities.enforcement, Enforcement::Full);
            return;
        }

        eprintln!(
            "windows provider unavailable, asserting fail-closed: {:?}",
            capabilities.degraded_reasons
        );
        let policy = workspace_write_policy(workspace.path());
        let error = provider
            .confine(&cmd("echo x"), &policy, workspace.path())
            .unwrap_err();
        match error {
            SandboxError::Unavailable { reasons, .. } => {
                assert!(!reasons.is_empty(), "unavailable must explain why");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
        let error = execute_with_provider(
            &provider,
            &cmd("echo x"),
            &policy,
            workspace.path(),
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(
            matches!(error, SandboxError::Unavailable { .. }),
            "execution must fail closed, got {error:?}"
        );
    }

    #[test]
    fn windows_workspace_write_allows_inside_and_denies_outside() {
        let data = TempDir::new("win-data");
        let workspace = TempDir::new("win-ws");
        let outside = TempDir::new("win-outside");
        let provider = provider(&data);
        if skip_unavailable(
            &provider,
            "windows_workspace_write_allows_inside_and_denies_outside",
        ) {
            return;
        }

        let ws = workspace.path().canonicalize().unwrap();
        let inside_file = ws.join("inside.txt");
        let outside_file = outside.path().join("escaped.txt");
        // Temp paths contain no spaces, so leave them unquoted: cmd.exe's
        // `/C` parser and argv-style quote escaping do not mix.
        let script = format!(
            "echo inside>{} & echo outside>{} & echo done",
            inside_file.display(),
            outside_file.display()
        );
        let policy = workspace_write_policy(&ws);
        let outcome = execute_with_provider(
            &provider,
            &cmd(&script),
            &policy,
            &ws,
            Duration::from_secs(20),
        )
        .unwrap();

        assert!(
            inside_file.exists(),
            "workspace write failed: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert!(
            !outside_file.exists(),
            "workspace escape succeeded: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert!(
            !outcome.stderr.trim().is_empty(),
            "outside write must fail with a denial message, not silently"
        );
        assert_eq!(outcome.enforcement, Enforcement::Full);

        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "ACL cleanup failed: {:?}", report.errors);
    }

    #[test]
    fn windows_additional_writable_root_is_allowed_and_sibling_denied() {
        let data = TempDir::new("win-extra-data");
        let workspace = TempDir::new("win-extra-ws");
        let extra = TempDir::new("win-extra-root");
        let outside = TempDir::new("win-extra-outside");
        let provider = provider(&data);
        if skip_unavailable(
            &provider,
            "windows_additional_writable_root_is_allowed_and_sibling_denied",
        ) {
            return;
        }

        let ws = workspace.path().canonicalize().unwrap();
        let extra_root = extra.path().canonicalize().unwrap();
        let extra_file = extra.path().join("allowed.txt");
        let outside_file = outside.path().join("escaped.txt");
        // Absolute paths without spaces (temp dirs): proves the additional
        // writable root is usable from the workspace cwd, while the sibling
        // outside both roots is denied.
        let script = format!(
            "echo extra>{} & echo outside>{} & echo done",
            extra_file.display(),
            outside_file.display()
        );
        let mut policy = workspace_write_policy(&ws);
        policy.additional_writable_roots = vec![extra_root.clone()];
        let outcome = execute_with_provider(
            &provider,
            &cmd(&script),
            &policy,
            &ws,
            Duration::from_secs(20),
        )
        .unwrap();

        assert!(
            extra_file.exists(),
            "additional writable root was denied: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert!(
            !outside_file.exists(),
            "write outside both roots succeeded: stdout={:?} stderr={:?}",
            outcome.stdout,
            outcome.stderr
        );
        assert!(
            !outcome.stderr.trim().is_empty(),
            "outside-root write must fail with a denial message, not silently"
        );
        assert_eq!(outcome.enforcement, Enforcement::Full);

        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "ACL cleanup failed: {:?}", report.errors);
    }

    #[test]
    fn windows_provider_rejects_cwd_and_root_escapes() {
        let data = TempDir::new("win-path-data");
        let workspace = TempDir::new("win-path-ws");
        let outside = TempDir::new("win-path-outside");
        let provider = provider(&data);
        if skip_unavailable(&provider, "windows_provider_rejects_cwd_and_root_escapes") {
            return;
        }

        let ws = workspace.path().canonicalize().unwrap();
        let policy = workspace_write_policy(&ws);

        // Absolute cwd outside the workspace.
        let error = provider
            .confine(&cmd("echo x"), &policy, outside.path())
            .unwrap_err();
        assert!(
            matches!(error, SandboxError::PolicyViolation { .. }),
            "outside cwd: expected PolicyViolation, got {error:?}"
        );

        // `..` traversal from inside the workspace.
        let traversal = ws.join("..");
        let error = provider
            .confine(&cmd("echo x"), &policy, &traversal)
            .unwrap_err();
        assert!(
            matches!(error, SandboxError::PolicyViolation { .. }),
            ".. traversal: expected PolicyViolation, got {error:?}"
        );

        // A junction used as workspace root must be rejected as a reparse
        // point even though its canonical target exists.
        let root_junction = data.path().join("workspace-junction");
        let junction_status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&root_junction)
            .arg(outside.path())
            .status();
        match junction_status {
            Ok(status) if status.success() => {
                let junction_policy =
                    SandboxPolicy::new(SandboxMode::WorkspaceWrite, &root_junction);
                let error = provider
                    .confine(&cmd("echo x"), &junction_policy, &root_junction)
                    .unwrap_err();
                assert!(
                    matches!(error, SandboxError::PolicyViolation { .. }),
                    "junction workspace root: expected PolicyViolation, got {error:?}"
                );

                let mut additional_policy = workspace_write_policy(&ws);
                additional_policy.additional_writable_roots = vec![root_junction.clone()];
                let error = provider
                    .confine(&cmd("echo x"), &additional_policy, &ws)
                    .unwrap_err();
                assert!(
                    matches!(error, SandboxError::PolicyViolation { .. }),
                    "junction additional root: expected PolicyViolation, got {error:?}"
                );
            }
            Ok(status) => eprintln!("junction test skipped: mklink exited with {status}"),
            Err(error) => eprintln!("junction test skipped: cannot run mklink: {error}"),
        }

        // A nested junction as cwd resolves outside and must be rejected.
        let nested = ws.join("nested-junction");
        let nested_status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&nested)
            .arg(outside.path())
            .status();
        match nested_status {
            Ok(status) if status.success() => {
                let error = provider
                    .confine(&cmd("echo x"), &policy, &nested)
                    .unwrap_err();
                assert!(
                    matches!(error, SandboxError::PolicyViolation { .. }),
                    "nested junction cwd: expected PolicyViolation, got {error:?}"
                );
            }
            Ok(status) => eprintln!("nested junction test skipped: mklink exited with {status}"),
            Err(error) => {
                eprintln!("nested junction test skipped: cannot run mklink: {error}")
            }
        }

        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "ACL cleanup failed: {:?}", report.errors);
    }

    #[test]
    fn windows_read_only_denies_workspace_writes() {
        let data = TempDir::new("win-ro-data");
        let workspace = TempDir::new("win-ro-ws");
        let provider = provider(&data);
        if skip_unavailable(&provider, "windows_read_only_denies_workspace_writes") {
            return;
        }

        let ws = workspace.path().canonicalize().unwrap();
        let inside_file = ws.join("read-only-blocked.txt");
        let policy = SandboxPolicy::new(SandboxMode::ReadOnly, ws.clone());
        let outcome = execute_with_provider(
            &provider,
            &cmd(&format!(
                "echo blocked>{} & echo done",
                inside_file.display()
            )),
            &policy,
            &ws,
            Duration::from_secs(20),
        );

        match outcome {
            Ok(outcome) => {
                assert!(
                    !inside_file.exists(),
                    "read-only write was not denied: stdout={:?} stderr={:?}",
                    outcome.stdout,
                    outcome.stderr
                );
                assert_eq!(outcome.enforcement, Enforcement::Full);
            }
            Err(SandboxError::Unavailable { reasons, .. }) => {
                // Read-only setup is allowed to fail closed; it must say why.
                eprintln!("read-only sandbox unavailable: {reasons:?}");
                assert!(!reasons.is_empty());
            }
            Err(other) => panic!("unexpected read-only failure: {other:?}"),
        }

        let report = cleanup_workspace_acl_with_data_dir(&ws, data.path()).unwrap();
        assert!(report.is_clean(), "ACL cleanup failed: {:?}", report.errors);
    }
}

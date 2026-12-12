//! The only process-spawning path for confined command execution.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::SandboxError;
use crate::provider::{capability_check, SandboxProvider};
use crate::streaming::SandboxChild;
use crate::types::{ConfinedArgv, Enforcement, SandboxMode, SandboxPolicy};

/// Default maximum bytes returned per stream (head + tail).
///
/// Matches the P7 shell default: 8 KiB from the head and 8 KiB from the tail.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 16 * 1024;

/// Reason attached to [`SandboxError::Unavailable`] when a provider cannot
/// execute a confined argv and `ExecutionWorld` refuses to fall back to the
/// host process API.
pub const NO_EXECUTION_BACKEND_REASON: &str = "provider has no execution backend";

const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const OUTPUT_MARKER_PREFIX: &str = "\n[... ";
const OUTPUT_MARKER_SUFFIX: &str = " bytes truncated ...]\n";

/// Result of one confined command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutcome {
    /// Process exit code; `None` when terminated without an exit code.
    pub exit_code: Option<i32>,
    /// UTF-8 lossy stdout with head/tail truncation applied.
    pub stdout: String,
    /// UTF-8 lossy stderr with head/tail truncation applied.
    pub stderr: String,
    /// True when either stream exceeded the output limit.
    pub truncated: bool,
    /// Enforcement level actually achieved for this call.
    pub enforcement: Enforcement,
    /// Reasons for any reduced isolation, suitable for UI display.
    pub degraded_reasons: Vec<String>,
}

/// Executes commands through a [`SandboxProvider`].
///
/// `run` performs capability matching and confinement, then delegates process
/// creation to the provider's
/// [`execute_confined`](SandboxProvider::execute_confined). It never starts a
/// confined command through the host process API when the provider has no
/// execution backend: that case fails closed with
/// [`NO_EXECUTION_BACKEND_REASON`]. The only host spawn is the explicit
/// [`SandboxMode::DangerFullAccess`] escape hatch.
#[derive(Clone)]
pub struct ExecutionWorld {
    provider: Arc<dyn SandboxProvider>,
    max_output_bytes: usize,
}

impl ExecutionWorld {
    /// Creates an execution world for `provider`.
    pub fn new(provider: Arc<dyn SandboxProvider>) -> Self {
        Self {
            provider,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }

    /// Overrides the per-stream output cap for the explicit
    /// `danger-full-access` host path.
    ///
    /// Confining providers own their process I/O and therefore their own
    /// output limits (see [`FakeProvider::with_output_limit`]).
    pub fn with_output_limit(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    /// The provider used by this world.
    pub fn provider(&self) -> &Arc<dyn SandboxProvider> {
        &self.provider
    }

    /// The configured per-stream output cap.
    pub fn max_output_bytes(&self) -> usize {
        self.max_output_bytes
    }

    /// Runs `argv` under `policy` in `cwd`.
    ///
    /// - Capability matching runs before confinement; an unsatisfied policy
    ///   returns [`SandboxError::Unavailable`] without spawning anything.
    /// - [`SandboxMode::DangerFullAccess`] explicitly spawns the original argv
    ///   through the host process API and skips the provider.
    /// - Otherwise the provider must confine and execute the argv itself. A
    ///   provider that lacks an execution backend (returns `None`) yields
    ///   [`SandboxError::Unavailable`] with
    ///   [`NO_EXECUTION_BACKEND_REASON`]; the host process API is never used as
    ///   a silent fallback.
    /// - A non-zero `timeout` kills the process (and its tree on Windows) when
    ///   exceeded. A zero timeout disables the watchdog.
    pub fn run(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
        cwd: &Path,
        timeout: Duration,
    ) -> Result<ExecOutcome, SandboxError> {
        if argv.is_empty() {
            return Err(SandboxError::PolicyViolation {
                reason: "command argv must not be empty".to_string(),
            });
        }

        capability_check(self.provider.capabilities(), policy)?;

        if policy.mode == SandboxMode::DangerFullAccess {
            let confined = ConfinedArgv::unconfined(argv.to_vec());
            return spawn_host_confined(&confined, cwd, timeout, self.max_output_bytes, Vec::new());
        }

        let confined = self.provider.confine(argv, policy, cwd)?;
        if confined.argv.is_empty() {
            return Err(SandboxError::PolicyViolation {
                reason: "provider returned an empty argv".to_string(),
            });
        }

        match self
            .provider
            .execute_confined(&confined, policy, cwd, timeout)
        {
            Some(result) => result,
            None => Err(SandboxError::Unavailable {
                policy: policy.mode,
                reasons: vec![NO_EXECUTION_BACKEND_REASON.to_string()],
            }),
        }
    }

    /// Starts a long-lived confined child with piped stdio (`P17`).
    ///
    /// This is the interactive counterpart of [`Self::run`]:
    ///
    /// - capability matching and [`SandboxProvider::confine`] run first;
    /// - the provider must implement
    ///   [`SandboxProvider::execute_confined_streaming`];
    /// - [`SandboxMode::DangerFullAccess`] is rejected instead of using the
    ///   host process API, because a streaming plugin host must never run
    ///   outside a sandbox;
    /// - a provider without a streaming backend returns
    ///   [`SandboxError::Unavailable`] without spawning.
    ///
    /// `env` is the complete child environment; the sandbox layer never adds
    /// host variables implicitly.
    pub fn spawn_streaming(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
        cwd: &Path,
        env: &[(String, String)],
    ) -> Result<SandboxChild, SandboxError> {
        if argv.is_empty() {
            return Err(SandboxError::PolicyViolation {
                reason: "command argv must not be empty".to_string(),
            });
        }

        capability_check(self.provider.capabilities(), policy)?;

        if policy.mode == SandboxMode::DangerFullAccess {
            return Err(SandboxError::Unavailable {
                policy: policy.mode,
                reasons: vec![
                    "streaming execution requires a confined sandbox mode; host process spawning is not allowed"
                        .to_string(),
                ],
            });
        }

        let confined = self.provider.confine(argv, policy, cwd)?;
        if confined.argv.is_empty() {
            return Err(SandboxError::PolicyViolation {
                reason: "provider returned an empty argv".to_string(),
            });
        }

        match self
            .provider
            .execute_confined_streaming(&confined, policy, cwd, env)
        {
            Some(result) => result,
            None => Err(SandboxError::Unavailable {
                policy: policy.mode,
                reasons: vec![NO_EXECUTION_BACKEND_REASON.to_string()],
            }),
        }
    }
}

/// Test/danger-only execution helper using `std::process::Command`.
///
/// This function cannot apply OS isolation. Confined providers must implement
/// [`SandboxProvider::execute_confined`] with their own process creation. The
/// only production caller is the explicit `danger-full-access` branch in
/// [`ExecutionWorld::run`].
pub(crate) fn spawn_host_confined(
    confined: &ConfinedArgv,
    cwd: &Path,
    timeout: Duration,
    max_output_bytes: usize,
    degraded_reasons: Vec<String>,
) -> Result<ExecOutcome, SandboxError> {
    let program = &confined.argv[0];
    let mut command = command_for(program);
    command
        .args(&confined.argv[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|source| SandboxError::SpawnFailed {
            program: program.clone(),
            source,
        })?;

    let Some(stdout_pipe) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SandboxError::Io(io::Error::other(
            "stdout pipe was not captured",
        )));
    };
    let Some(stderr_pipe) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SandboxError::Io(io::Error::other(
            "stderr pipe was not captured",
        )));
    };

    let stdout_thread = thread::spawn(move || collect_output(stdout_pipe, max_output_bytes));
    let stderr_thread = thread::spawn(move || collect_output(stderr_pipe, max_output_bytes));

    let status = match wait_for_child(&mut child, timeout) {
        Ok(WaitOutcome::Exited(status)) => status,
        Ok(WaitOutcome::TimedOut) => {
            // The child tree was already killed; join the readers so pipe
            // handles are released before returning.
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            return Err(SandboxError::Timeout {
                timeout_ms: timeout_millis(timeout),
            });
        }
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            return Err(error);
        }
    };

    let stdout = join_reader(stdout_thread)?;
    let stderr = join_reader(stderr_thread)?;
    let (stdout, stdout_truncated) = finish_output(stdout);
    let (stderr, stderr_truncated) = finish_output(stderr);

    Ok(ExecOutcome {
        exit_code: status.code(),
        stdout,
        stderr,
        truncated: stdout_truncated || stderr_truncated,
        enforcement: confined.enforcement,
        degraded_reasons,
    })
}

enum WaitOutcome {
    Exited(ExitStatus),
    TimedOut,
}

fn wait_for_child(child: &mut Child, timeout: Duration) -> Result<WaitOutcome, SandboxError> {
    if timeout.is_zero() {
        return Ok(WaitOutcome::Exited(child.wait()?));
    }
    let Some(deadline) = Instant::now().checked_add(timeout) else {
        return Ok(WaitOutcome::Exited(child.wait()?));
    };

    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(WaitOutcome::Exited(status));
        }
        let now = Instant::now();
        if now >= deadline {
            kill_process_tree(child);
            let _ = child.wait();
            return Ok(WaitOutcome::TimedOut);
        }
        thread::sleep((deadline - now).min(WAIT_POLL_INTERVAL));
    }
}

/// Kills the child and, on Windows, its process tree.
///
/// `taskkill /T` runs first because it also terminates grandchildren; the
/// std-only `Child::kill` is the fallback and the only path on other platforms.
fn kill_process_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let _ = command_for("taskkill")
            .args(["/PID", pid.as_str(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

fn command_for(program: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        const CREATE_NO_WINDOW: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let mut command = Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(program)
    }
}

struct CapturedOutput {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
    truncated: bool,
}

/// Reads everything from `reader`, retaining the first and last halves of the
/// output limit while counting the total number of bytes.
fn collect_output<R: Read>(mut reader: R, max_output_bytes: usize) -> io::Result<CapturedOutput> {
    let head_limit = max_output_bytes / 2;
    let tail_limit = max_output_bytes - head_limit;
    let mut head = Vec::with_capacity(head_limit.min(8 * 1024));
    let mut tail = Vec::new();
    let mut total = 0usize;
    let mut buffer = [0u8; 8192];

    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read);

        let mut chunk = &buffer[..read];
        if head.len() < head_limit {
            let take = (head_limit - head.len()).min(chunk.len());
            head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        if !chunk.is_empty() {
            tail.extend_from_slice(chunk);
            if tail.len() > tail_limit {
                let overflow = tail.len() - tail_limit;
                tail.drain(..overflow);
            }
        }
    }

    Ok(CapturedOutput {
        head,
        tail,
        total,
        truncated: total > max_output_bytes,
    })
}

fn finish_output(captured: CapturedOutput) -> (String, bool) {
    let CapturedOutput {
        mut head,
        tail,
        total,
        truncated,
    } = captured;
    if truncated {
        let omitted = total.saturating_sub(head.len() + tail.len());
        head.extend_from_slice(OUTPUT_MARKER_PREFIX.as_bytes());
        head.extend_from_slice(omitted.to_string().as_bytes());
        head.extend_from_slice(OUTPUT_MARKER_SUFFIX.as_bytes());
    }
    head.extend_from_slice(&tail);
    (String::from_utf8_lossy(&head).into_owned(), truncated)
}

fn join_reader(
    handle: JoinHandle<io::Result<CapturedOutput>>,
) -> Result<CapturedOutput, SandboxError> {
    match handle.join() {
        Ok(result) => result.map_err(SandboxError::from),
        Err(_) => Err(SandboxError::Io(io::Error::other(
            "output reader thread panicked",
        ))),
    }
}

fn timeout_millis(timeout: Duration) -> u64 {
    u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::provider::{FakeProvider, SandboxProvider, READ_ISOLATION_DEGRADED_REASON};
    use crate::types::SandboxProviderCapabilities;

    struct NoBackendProvider {
        capabilities: SandboxProviderCapabilities,
    }

    impl SandboxProvider for NoBackendProvider {
        fn id(&self) -> &str {
            "no-backend"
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
            Ok(ConfinedArgv::unconfined(argv.to_vec()))
        }
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir()
    }

    fn policy(mode: SandboxMode) -> SandboxPolicy {
        SandboxPolicy::new(mode, temp_dir())
    }

    #[cfg(windows)]
    fn echo_argv(text: &str) -> Vec<String> {
        vec!["cmd".into(), "/C".into(), "echo".into(), text.into()]
    }

    #[cfg(not(windows))]
    fn echo_argv(text: &str) -> Vec<String> {
        vec!["echo".into(), text.into()]
    }

    #[cfg(windows)]
    fn marker_argv(marker: &Path) -> Vec<String> {
        vec![
            "cmd".into(),
            "/C".into(),
            "mkdir".into(),
            marker.display().to_string(),
        ]
    }

    #[cfg(not(windows))]
    fn marker_argv(marker: &Path) -> Vec<String> {
        vec!["mkdir".into(), marker.display().to_string()]
    }

    #[cfg(windows)]
    fn sleep_argv() -> Vec<String> {
        vec![
            "cmd".into(),
            "/C".into(),
            "ping".into(),
            "-n".into(),
            "30".into(),
            "127.0.0.1".into(),
        ]
    }

    #[cfg(not(windows))]
    fn sleep_argv() -> Vec<String> {
        vec!["sleep".into(), "30".into()]
    }

    #[test]
    fn danger_full_access_bypasses_unavailable_provider() {
        let provider = Arc::new(
            FakeProvider::workspace_write()
                .with_unavailable_reasons(["provider should not be consulted"])
                .with_argv_prefix(["definitely-not-an-executable"]),
        );
        let world = ExecutionWorld::new(provider);

        let outcome = world
            .run(
                &echo_argv("danger-ok"),
                &policy(SandboxMode::DangerFullAccess),
                &temp_dir(),
                Duration::from_secs(5),
            )
            .unwrap();

        assert_eq!(outcome.exit_code, Some(0));
        assert!(outcome.stdout.contains("danger-ok"));
        assert_eq!(outcome.enforcement, Enforcement::Full);
        assert!(outcome.degraded_reasons.is_empty());
        assert!(!outcome.truncated);
    }

    #[test]
    fn workspace_write_runs_confined_and_reports_degraded_reasons() {
        let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));
        let outcome = world
            .run(
                &echo_argv("sandbox-hello"),
                &policy(SandboxMode::WorkspaceWrite),
                &temp_dir(),
                Duration::from_secs(5),
            )
            .unwrap();

        assert_eq!(outcome.exit_code, Some(0));
        assert!(outcome.stdout.contains("sandbox-hello"));
        assert_eq!(outcome.enforcement, Enforcement::Full);
        assert!(outcome
            .degraded_reasons
            .iter()
            .any(|reason| reason == READ_ISOLATION_DEGRADED_REASON));
    }

    #[test]
    fn unavailable_provider_does_not_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned-marker");
        let provider = FakeProvider::workspace_write()
            .with_unavailable_reasons(["sandbox could not be created"]);
        let world = ExecutionWorld::new(Arc::new(provider));

        let error = world
            .run(
                &marker_argv(&marker),
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, dir.path()),
                dir.path(),
                Duration::from_secs(5),
            )
            .unwrap_err();

        assert!(matches!(error, SandboxError::Unavailable { .. }));
        assert!(!marker.exists(), "unavailable sandbox must not spawn");

        // Prove the marker command itself works: the explicit escape hatch
        // spawns it, so the absent marker above is meaningful.
        let outcome = world
            .run(
                &marker_argv(&marker),
                &policy(SandboxMode::DangerFullAccess),
                dir.path(),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(
            marker.exists(),
            "danger-full-access should spawn the command"
        );
    }

    #[test]
    fn capability_mismatch_does_not_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned-marker");
        let capabilities = SandboxProviderCapabilities {
            write_isolation: false,
            enforcement: Enforcement::Full,
            ..SandboxProviderCapabilities::default()
        };
        let provider = FakeProvider::new("fake-no-write", capabilities);
        let world = ExecutionWorld::new(Arc::new(provider));

        let error = world
            .run(
                &marker_argv(&marker),
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, dir.path()),
                dir.path(),
                Duration::from_secs(5),
            )
            .unwrap_err();

        assert!(matches!(error, SandboxError::Unavailable { .. }));
        assert!(!marker.exists(), "failed capability check must not spawn");
    }

    #[test]
    fn provider_without_execution_backend_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned-marker");
        let provider = NoBackendProvider {
            capabilities: SandboxProviderCapabilities {
                write_isolation: true,
                enforcement: Enforcement::Full,
                ..SandboxProviderCapabilities::default()
            },
        };
        let world = ExecutionWorld::new(Arc::new(provider));

        let error = world
            .run(
                &marker_argv(&marker),
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, dir.path()),
                dir.path(),
                Duration::from_secs(5),
            )
            .unwrap_err();

        match error {
            SandboxError::Unavailable { policy, reasons } => {
                assert_eq!(policy, SandboxMode::WorkspaceWrite);
                assert_eq!(reasons, vec![NO_EXECUTION_BACKEND_REASON]);
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
        assert!(
            !marker.exists(),
            "a provider without an execution backend must not fall back to a host spawn"
        );
    }

    #[test]
    fn timeout_kills_the_process() {
        let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));
        let started = Instant::now();
        let error = world
            .run(
                &sleep_argv(),
                &policy(SandboxMode::WorkspaceWrite),
                &temp_dir(),
                Duration::from_millis(300),
            )
            .unwrap_err();

        assert!(
            matches!(error, SandboxError::Timeout { timeout_ms: 300 }),
            "expected Timeout, got {error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn output_is_truncated_with_head_and_tail() {
        let provider = FakeProvider::workspace_write().with_output_limit(24);
        let world = ExecutionWorld::new(Arc::new(provider));
        let outcome = world
            .run(
                &echo_argv("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
                &policy(SandboxMode::WorkspaceWrite),
                &temp_dir(),
                Duration::from_secs(5),
            )
            .unwrap();

        assert!(outcome.truncated);
        assert!(
            outcome.stdout.contains("0123456789"),
            "head missing: {:?}",
            outcome.stdout
        );
        assert!(
            outcome.stdout.contains("UVWXYZ"),
            "tail missing: {:?}",
            outcome.stdout
        );
        assert!(outcome.stdout.contains("bytes truncated"));
    }

    #[test]
    fn spawn_failure_is_classified() {
        let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));
        let argv = vec!["witcode-definitely-not-a-real-program".to_string()];
        let error = world
            .run(
                &argv,
                &policy(SandboxMode::WorkspaceWrite),
                &temp_dir(),
                Duration::from_secs(5),
            )
            .unwrap_err();

        match error {
            SandboxError::SpawnFailed { program, .. } => {
                assert_eq!(program, "witcode-definitely-not-a-real-program");
            }
            other => panic!("expected SpawnFailed, got {other:?}"),
        }
    }

    #[test]
    fn collector_keeps_first_and_last_bytes() {
        let input = b"0123456789abcdefghij";
        let captured = collect_output(&input[..], 10).unwrap();
        assert_eq!(captured.total, 20);
        assert!(captured.truncated);
        assert_eq!(captured.head, b"01234");
        assert_eq!(captured.tail, b"fghij");

        let (text, truncated) = finish_output(captured);
        assert!(truncated);
        assert!(text.starts_with("01234"));
        assert!(text.ends_with("fghij"));
        assert!(text.contains("10 bytes truncated"));
    }

    #[test]
    fn collector_without_truncation_keeps_everything() {
        let input = b"short";
        let captured = collect_output(&input[..], 10).unwrap();
        assert_eq!(captured.total, 5);
        assert!(!captured.truncated);
        let (text, truncated) = finish_output(captured);
        assert!(!truncated);
        assert_eq!(text, "short");
    }
}

//! Session table and public shell operations.

use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::session::{OperationOptions, ShellSession, ShellSpec, MIN_MAX_OUTPUT_BYTES};
use super::{ShellChunk, ShellError, ShellFlavor, DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_TIMEOUT_MS};

/// Upper bound for `timeout_ms` (24 h) to keep `Instant + timeout` finite.
const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;

/// Owns PTY shell sessions for one workspace/artifacts pair.
///
/// The manager is `Send + Sync`; each session serializes its own
/// `exec`/`write_stdin` calls, while different sessions run concurrently.
pub struct ShellManager {
    workspace_root: PathBuf,
    artifacts_dir: PathBuf,
    spec: ShellSpec,
    sessions: Mutex<HashMap<String, Arc<ShellSession>>>,
}

impl ShellManager {
    /// Creates a manager. Shells are spawned lazily on first use with
    /// `cwd = workspace_root`; output logs go below `artifacts_dir`.
    ///
    /// The child inherits the parent process environment (the Unix path only
    /// adds `TERM` when missing); the manager itself injects no credentials.
    pub fn new(workspace_root: impl Into<PathBuf>, artifacts_dir: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            artifacts_dir: artifacts_dir.into(),
            spec: detect_shell(),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Directory used as the working directory for every shell.
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Directory that receives `shell-<session>-<n>.log` artifacts.
    pub fn artifacts_dir(&self) -> &Path {
        &self.artifacts_dir
    }

    /// Which shell family was selected at construction time.
    pub fn default_shell_flavor(&self) -> ShellFlavor {
        self.spec.flavor
    }

    /// Resolved default shell executable.
    pub fn default_shell_program(&self) -> &Path {
        &self.spec.program
    }

    /// Spawns a fresh session and returns its generated id.
    pub fn spawn_session(&self) -> Result<String, ShellError> {
        self.ensure_session(None)
    }

    /// Returns an existing live session or creates one.
    ///
    /// `None` always creates a new session. `Some(id)` creates a session with
    /// that id when it is absent, returns it when it is alive, and reports
    /// [`ShellError::SessionExited`] when the shell has already terminated.
    pub fn ensure_session(&self, session_id: Option<&str>) -> Result<String, ShellError> {
        let mut sessions = lock(&self.sessions);

        if let Some(id) = session_id {
            validate_session_id(id)?;
            if let Some(existing) = sessions.get(id) {
                if existing.has_exited() {
                    return Err(ShellError::SessionExited {
                        session_id: id.to_string(),
                    });
                }
                return Ok(existing.id.clone());
            }
            let session = Arc::new(ShellSession::spawn(
                id.to_string(),
                self.artifacts_dir.clone(),
                &self.workspace_root,
                &self.spec,
            )?);
            sessions.insert(id.to_string(), session);
            return Ok(id.to_string());
        }

        loop {
            let id = generate_session_id();
            if sessions.contains_key(&id) {
                continue;
            }
            let session = Arc::new(ShellSession::spawn(
                id.clone(),
                self.artifacts_dir.clone(),
                &self.workspace_root,
                &self.spec,
            )?);
            sessions.insert(id.clone(), session);
            return Ok(id);
        }
    }

    /// Runs `command` in a new (`session_id == None`) or existing session.
    ///
    /// Output is collected until the session has been quiet for a short grace
    /// period, the shell exits, or `timeout_ms` elapses. A timeout returns a
    /// [`ShellChunk`] with `timed_out = true` and leaves the session alive;
    /// the command may still be running, so use `write_stdin` or `shell_kill`
    /// instead of issuing a second `shell_exec` while it is active.
    pub fn shell_exec(
        &self,
        command: &str,
        session_id: Option<&str>,
        timeout_ms: Option<u64>,
        max_output_bytes: Option<usize>,
    ) -> Result<ShellChunk, ShellError> {
        if command.trim().is_empty() {
            return Err(ShellError::InvalidInput {
                reason: "command must not be empty".to_string(),
            });
        }

        let id = match session_id {
            Some(id) => {
                validate_session_id(id)?;
                id.to_string()
            }
            None => self.ensure_session(None)?,
        };
        let session = self.session(&id)?;
        session.exec(command, operation_options(timeout_ms, max_output_bytes))
    }

    /// Writes raw bytes to a session and returns output observed afterwards.
    ///
    /// The caller controls newlines (`"y\n"`/`"y\r"` depending on the target
    /// program); the manager does not append one. An empty write is rejected.
    pub fn write_stdin(&self, session_id: &str, data: &str) -> Result<ShellChunk, ShellError> {
        self.write_stdin_with_options(session_id, data, None, None)
    }

    /// [`Self::write_stdin`] with an explicit timeout/output cap.
    pub fn write_stdin_with_options(
        &self,
        session_id: &str,
        data: &str,
        timeout_ms: Option<u64>,
        max_output_bytes: Option<usize>,
    ) -> Result<ShellChunk, ShellError> {
        if data.is_empty() {
            return Err(ShellError::InvalidInput {
                reason: "write_stdin data must not be empty".to_string(),
            });
        }
        validate_session_id(session_id)?;
        let session = self.session(session_id)?;
        session.write_stdin(data, operation_options(timeout_ms, max_output_bytes))
    }

    /// Kills a session. Killing an already-exited session is a no-op.
    ///
    /// Returns the exit code when it is known.
    pub fn shell_kill(&self, session_id: &str) -> Result<Option<i32>, ShellError> {
        validate_session_id(session_id)?;
        let session = self.session(session_id)?;
        session.kill()
    }

    /// Reads `len` bytes at `offset` from the session's latest artifact.
    ///
    /// `offset` is a byte offset, not a line number. Reads are capped at
    /// 1 MiB; `truncated` is set when that cap leaves available artifact
    /// bytes unread. Recall is allowed after the shell exits.
    pub fn shell_recall(
        &self,
        session_id: &str,
        offset: u64,
        len: usize,
    ) -> Result<ShellChunk, ShellError> {
        validate_session_id(session_id)?;
        let session = self.session(session_id)?;
        session.recall(offset, len)
    }

    fn session(&self, session_id: &str) -> Result<Arc<ShellSession>, ShellError> {
        lock(&self.sessions)
            .get(session_id)
            .cloned()
            .ok_or_else(|| ShellError::SessionNotFound {
                session_id: session_id.to_string(),
            })
    }
}

impl Drop for ShellManager {
    fn drop(&mut self) {
        let sessions = {
            let mut guard = lock(&self.sessions);
            std::mem::take(&mut *guard)
        };
        for session in sessions.values() {
            session.terminate();
        }
    }
}

fn operation_options(timeout_ms: Option<u64>, max_output_bytes: Option<usize>) -> OperationOptions {
    let timeout = Duration::from_millis(
        timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(1, MAX_TIMEOUT_MS),
    );
    let max_output_bytes = max_output_bytes
        .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES)
        .clamp(MIN_MAX_OUTPUT_BYTES, DEFAULT_MAX_OUTPUT_BYTES);
    OperationOptions {
        timeout,
        max_output_bytes,
    }
}

fn validate_session_id(id: &str) -> Result<(), ShellError> {
    if id.trim().is_empty() {
        return Err(ShellError::InvalidSessionId {
            reason: "session id must not be empty".to_string(),
        });
    }
    if id.len() > 200 {
        return Err(ShellError::InvalidSessionId {
            reason: "session id must be at most 200 bytes".to_string(),
        });
    }
    if id.chars().any(char::is_control) {
        return Err(ShellError::InvalidSessionId {
            reason: "session id must not contain control characters".to_string(),
        });
    }
    Ok(())
}

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

fn generate_session_id() -> String {
    let n = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    format!("sh-{}-{n}", std::process::id())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(windows)]
fn detect_shell() -> ShellSpec {
    if let Some(program) = find_in_path("pwsh.exe") {
        return ShellSpec {
            program,
            args: vec!["-NoLogo".to_string(), "-NoProfile".to_string()],
            flavor: ShellFlavor::Pwsh,
        };
    }

    let program = env::var_os("COMSPEC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    ShellSpec {
        program,
        args: Vec::new(),
        flavor: ShellFlavor::Cmd,
    }
}

#[cfg(windows)]
fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn detect_shell() -> ShellSpec {
    let mut program = None;

    if let Some(shell) = env::var_os("SHELL") {
        let candidate = PathBuf::from(shell);
        if !candidate.as_os_str().is_empty() && candidate.is_file() {
            program = Some(candidate);
        }
    }

    if program.is_none() {
        for candidate in ["/bin/bash", "/bin/sh"] {
            let candidate = PathBuf::from(candidate);
            if candidate.is_file() {
                program = Some(candidate);
                break;
            }
        }
    }

    ShellSpec {
        program: program.unwrap_or_else(|| PathBuf::from("/bin/sh")),
        args: Vec::new(),
        flavor: ShellFlavor::Unix,
    }
}

#[cfg(not(any(windows, unix)))]
fn detect_shell() -> ShellSpec {
    ShellSpec {
        program: PathBuf::from("/bin/sh"),
        args: Vec::new(),
        flavor: ShellFlavor::Unix,
    }
}

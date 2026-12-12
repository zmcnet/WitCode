//! PTY-backed shell sessions.
//!
//! [`ShellManager`] owns a table of long-lived shells backed by
//! `portable-pty` (ConPTY on Windows, a native PTY elsewhere). It exposes:
//!
//! - [`ShellManager::shell_exec`] — spawn or reuse a session, run one command,
//!   and return the output observed until the session goes idle, the command
//!   times out, or the shell exits.
//! - [`ShellManager::write_stdin`] — feed raw bytes to an interactive program.
//! - [`ShellManager::shell_kill`] — terminate the session.
//! - [`ShellManager::shell_recall`] — read any byte range from the most recent
//!   output artifact.
//!
//! Output handling:
//!
//! - Every session keeps a 1 MiB rolling in-memory window of recent output.
//! - Each operation writes its complete output to
//!   `<artifacts_dir>/shell-<session>-<n>.log`; [`ShellChunk::artifact_ref`]
//!   points at that file.
//! - Returned text is capped ([`DEFAULT_MAX_OUTPUT_BYTES`] by default) and
//!   keeps the head and tail around a truncation marker, so the model never
//!   loses the beginning of an error and the end of a log at the same time.
//!   Use [`ShellManager::shell_recall`] to fetch any byte range.
//! - Bytes are decoded as UTF-8 with lossy replacement; invalid sequences
//!   never panic.
//!
//! Timeouts do **not** kill the session: the command keeps running and later
//! `write_stdin`/`shell_recall` calls can still observe it. Approval and
//! sandboxing are intentionally out of scope here (P9/P10 wrap this manager).

mod error;
mod manager;
mod ring;
mod session;
pub mod tools;

#[cfg(test)]
mod tests;

pub use error::ShellError;
pub use manager::ShellManager;
pub use tools::{ShellExecTool, ShellKillTool, ShellRecallTool, WriteStdinTool};

/// Default command timeout (120 s), matching the P7 contract.
pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;

/// Default maximum number of output bytes returned in [`ShellChunk::text`].
///
/// The value is split evenly between the head and the tail, so the default
/// returns 8 KiB from each end.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 16 * 1024;

/// Which family of shell the manager resolved as its default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellFlavor {
    /// PowerShell 7 (`pwsh`) on Windows.
    Pwsh,
    /// `cmd.exe` on Windows (fallback when `pwsh` is unavailable).
    Cmd,
    /// `$SHELL`, `/bin/bash`, or `/bin/sh` on Unix.
    Unix,
}

/// One observation of a shell operation.
///
/// `text` is the returnable window (possibly head/tail with a truncation
/// marker). `total_bytes` is the number of raw PTY bytes observed during the
/// operation, not the length of `text`. For [`ShellManager::shell_recall`],
/// `total_bytes` is the artifact size at read time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellChunk {
    /// Session that produced the output.
    pub session_id: String,
    /// Output text (head/tail truncated when larger than the cap).
    pub text: String,
    /// Whether `text` omits bytes that are present in the artifact.
    pub truncated: bool,
    /// Raw byte count observed for this operation (or artifact size for recall).
    pub total_bytes: u64,
    /// Path of the full log for this operation, when available.
    pub artifact_ref: Option<String>,
    /// Exit code when the shell process has exited, otherwise `None`.
    pub exit_code: Option<i32>,
    /// Whether the command deadline elapsed before the session went idle.
    ///
    /// A timed-out session is left alive; the command may still be running.
    pub timed_out: bool,
}

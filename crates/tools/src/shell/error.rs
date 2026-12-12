//! Errors returned by the PTY shell manager.

use std::path::Path;

/// Structured failure from [`crate::shell::ShellManager`].
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    /// The requested session is not tracked by this manager.
    #[error("shell session `{session_id}` does not exist")]
    SessionNotFound { session_id: String },

    /// The session exists, but its shell process has already exited.
    #[error("shell session `{session_id}` has exited")]
    SessionExited { session_id: String },

    /// Session ids must be non-empty, bounded, and free of control characters.
    #[error("invalid shell session id: {reason}")]
    InvalidSessionId { reason: String },

    /// The operation arguments were invalid.
    #[error("invalid shell request: {reason}")]
    InvalidInput { reason: String },

    /// Spawning the default shell failed.
    #[error("failed to spawn shell `{program}`: {reason}")]
    Spawn { program: String, reason: String },

    /// Opening or configuring the pseudo-terminal failed.
    #[error("PTY failure: {reason}")]
    Pty { reason: String },

    /// Writing to the shell's stdin failed.
    #[error("failed to write to shell session `{session_id}`: {reason}")]
    Write { session_id: String, reason: String },

    /// The session has not produced an output artifact yet.
    #[error("shell session `{session_id}` has no output artifact")]
    NoArtifact { session_id: String },

    /// Creating, writing, or reading an output artifact failed.
    #[error("shell artifact I/O failed for `{path}`: {reason}")]
    ArtifactIo { path: String, reason: String },

    /// A background reader thread could not be started.
    #[error("failed to start shell reader thread: {reason}")]
    Thread { reason: String },
}

impl ShellError {
    pub(crate) fn artifact(path: &Path, err: &std::io::Error) -> Self {
        Self::ArtifactIo {
            path: path.display().to_string(),
            reason: err.to_string(),
        }
    }
}

//! Errors returned by the workspace file pipeline.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

use super::types::FileVersion;

/// Fail-closed errors from [`super::FilePipeline`].
#[derive(Debug, Error)]
pub enum FsError {
    /// An underlying filesystem operation failed.
    #[error("filesystem I/O error on {path}: {source}")]
    Io {
        /// Path the operation was working on.
        path: PathBuf,
        /// Operating-system error.
        #[source]
        source: io::Error,
    },

    /// The requested path resolves outside the workspace root.
    #[error("path escapes the workspace root: {path}")]
    ExternalPath {
        /// Path as requested by the caller.
        path: PathBuf,
    },

    /// A symbolic link or Windows junction/reparse point was encountered.
    #[error("symbolic links and junctions are not allowed: {path}")]
    Symlink {
        /// Link path.
        path: PathBuf,
    },

    /// An external write was attempted without an authorization gate.
    ///
    /// This is the fail-closed default: headless hosts and tests that do not
    /// install an [`super::ExternalWriteGate`] cannot write outside the
    /// workspace.
    #[error("external write denied (no external write gate configured): {path}")]
    ExternalWriteDenied {
        /// Requested target path.
        path: PathBuf,
    },

    /// The external write gate rejected the intent.
    #[error("external write rejected for {path}: {reason}")]
    ExternalWriteRejected {
        /// Requested target path.
        path: PathBuf,
        /// Human/model-facing rejection reason.
        reason: String,
    },

    /// The target is a protected path that approvals cannot override.
    #[error("protected path cannot be written: {path} ({component})")]
    ProtectedPath {
        /// Requested target path.
        path: PathBuf,
        /// Protected component that matched.
        component: String,
    },

    /// Another writer holds the exclusive lock for this file.
    #[error("file is locked by another writer: {path}")]
    Locked {
        /// Locked path.
        path: PathBuf,
    },

    /// The file changed after it was read, or was never read in this session.
    #[error(
        "stale read for {path}: expected {expected:?}, actual {actual:?}; re-read the file before writing"
    )]
    StaleRead {
        /// Path being written.
        path: PathBuf,
        /// Version supplied by the caller, if any.
        expected: Option<FileVersion>,
        /// Version currently on disk, `None` when the file does not exist.
        actual: Option<FileVersion>,
    },

    /// The file is not valid UTF-8 (or uses a non-UTF-8 BOM).
    #[error("file is not valid UTF-8: {path}")]
    InvalidUtf8 {
        /// Path that failed decoding.
        path: PathBuf,
    },

    /// The path does not exist.
    #[error("file not found: {path}")]
    NotFound {
        /// Missing path.
        path: PathBuf,
    },

    /// The path exists but is not a regular file (or is an intermediate file
    /// component where a directory is required).
    #[error("path is not a regular file: {path}")]
    NotAFile {
        /// Offending path.
        path: PathBuf,
    },

    /// The workspace root could not be prepared.
    #[error("invalid workspace root {path}: {source}")]
    InvalidRoot {
        /// Root that was supplied or canonicalised.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
}

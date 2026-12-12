//! Errors returned by the encrypted secrets store (decision 0014 §3).
//!
//! No variant carries a password, API key or plaintext. `UnlockFailed`
//! deliberately covers both a wrong password and ciphertext/header tampering so
//! callers cannot use the error as a decryption oracle.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Fail-closed secrets errors.
#[derive(Debug, Error)]
pub enum SecretsError {
    /// No secrets file exists yet.
    #[error("secrets store is not initialized")]
    NotInitialized,

    /// A secrets file already exists.
    #[error("secrets store is already initialized")]
    AlreadyInitialized,

    /// Wrong password or tampered ciphertext/header.
    #[error("unable to unlock secrets store")]
    UnlockFailed,

    /// The envelope is structurally invalid or uses an unsupported schema.
    #[error("secrets file is corrupt")]
    Corrupt,

    /// Passwords must contain at least eight characters.
    #[error("password must be at least 8 characters")]
    WeakPassword,

    /// An underlying filesystem operation failed.
    #[error("secrets I/O error on {path}: {source}")]
    Io {
        /// Path the operation was working on.
        path: PathBuf,
        /// Operating-system error.
        #[source]
        source: io::Error,
    },
}

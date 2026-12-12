//! Encrypted secrets file store (decision 0014 §3).
//!
//! The store owns `<data>/secrets.enc.json` (or any caller-supplied path). It
//! exposes only initialize/unlock/status; all mutation happens through an
//! unlocked [`SecretsSession`].

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::atomic;
use super::envelope::{self, Envelope};
use super::error::SecretsError;
use super::session::SecretsSession;
use super::MIN_PASSWORD_CHARS;

/// File name below the host data directory.
pub const SECRETS_FILE_NAME: &str = "secrets.enc.json";

/// Persistence status of the encrypted store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretsStatus {
    /// No secrets file exists.
    NotInitialized,
    /// A file exists and must be unlocked.
    Locked,
}

/// Encrypted secrets file (decision 0014 §3).
#[derive(Debug, Clone)]
pub struct SecretsStore {
    path: PathBuf,
}

impl SecretsStore {
    /// Creates a store at an explicit file path.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Creates a store at `<data_root>/secrets.enc.json`.
    #[must_use]
    pub fn for_data_root(data_root: &Path) -> Self {
        Self::new(data_root.join(SECRETS_FILE_NAME))
    }

    /// Configured file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reports whether the store is missing or waiting for a password.
    ///
    /// A structurally corrupt file still reports [`SecretsStatus::Locked`];
    /// [`Self::unlock`] then returns [`SecretsError::Corrupt`] or
    /// [`SecretsError::UnlockFailed`].
    ///
    /// # Errors
    ///
    /// [`SecretsError::Io`] when the path cannot be inspected.
    pub fn status(&self) -> Result<SecretsStatus, SecretsError> {
        match fs::metadata(&self.path) {
            Ok(meta) if meta.is_file() => Ok(SecretsStatus::Locked),
            Ok(_) => Err(SecretsError::Io {
                path: self.path.clone(),
                source: io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "secrets path is not a regular file",
                ),
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(SecretsStatus::NotInitialized),
            Err(source) => Err(SecretsError::Io {
                path: self.path.clone(),
                source,
            }),
        }
    }

    /// Creates an empty store protected by `password` and returns its unlocked
    /// session.
    ///
    /// # Errors
    ///
    /// - [`SecretsError::AlreadyInitialized`] when a file already exists;
    /// - [`SecretsError::WeakPassword`] for fewer than eight characters;
    /// - [`SecretsError`] for I/O or crypto failures.
    pub fn initialize(&self, password: &str) -> Result<SecretsSession, SecretsError> {
        if self.status()? == SecretsStatus::Locked {
            return Err(SecretsError::AlreadyInitialized);
        }
        if password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(SecretsError::WeakPassword);
        }

        let session = SecretsSession::new(password, BTreeMap::new());
        session.save(self)?;
        Ok(session)
    }

    /// Decrypts the store and returns an unlocked session.
    ///
    /// # Errors
    ///
    /// - [`SecretsError::NotInitialized`] when no file exists;
    /// - [`SecretsError::UnlockFailed`] for a wrong password or tampered
    ///   ciphertext/header;
    /// - [`SecretsError::Corrupt`] for a structurally invalid envelope;
    /// - [`SecretsError::Io`] when the file cannot be read.
    pub fn unlock(&self, password: &str) -> Result<SecretsSession, SecretsError> {
        let envelope = self.read_envelope()?;
        let secrets = envelope::open(password, &envelope)?;
        Ok(SecretsSession::new(password, secrets))
    }

    pub(crate) fn read_envelope(&self) -> Result<Envelope, SecretsError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(SecretsError::NotInitialized)
            }
            Err(source) => {
                return Err(SecretsError::Io {
                    path: self.path.clone(),
                    source,
                })
            }
        };
        serde_json::from_slice(&bytes).map_err(|_| SecretsError::Corrupt)
    }

    pub(crate) fn write_envelope(&self, envelope: &Envelope) -> Result<(), SecretsError> {
        let bytes = serde_json::to_vec(envelope).map_err(|_| SecretsError::Corrupt)?;
        atomic::write_private(&self.path, &bytes)
    }
}

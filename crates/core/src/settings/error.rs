//! Errors returned by the settings store (decision 0014 §2).
//!
//! No variant ever carries credential material: [`SettingsError::SecretInSettings`]
//! only names the offending key, never its value.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Fail-closed settings errors.
#[derive(Debug, Error)]
pub enum SettingsError {
    /// An underlying filesystem operation failed.
    #[error("settings I/O error on {path}: {source}")]
    Io {
        /// Path the operation was working on.
        path: PathBuf,
        /// Operating-system error.
        #[source]
        source: io::Error,
    },

    /// The file is not valid UTF-8 or not valid JSON.
    #[error("invalid settings JSON: {message}")]
    Parse {
        /// Parser diagnostic (line/column only; never file contents).
        message: String,
    },

    /// The file declares a schema version this build does not understand.
    #[error("unsupported settings version: {version}")]
    UnsupportedVersion {
        /// Version found in the file.
        version: u32,
    },

    /// A credential-looking key was found in `settings.json`.
    #[error("secret material is not allowed in settings.json (key: {key})")]
    SecretInSettings {
        /// Offending JSON key (not its value).
        key: String,
    },

    /// A semantically invalid setting.
    #[error("invalid setting {field}: {message}")]
    Invalid {
        /// Dot- or name-form field identifier.
        field: &'static str,
        /// Human-readable reason; never includes credential material.
        message: String,
    },
}

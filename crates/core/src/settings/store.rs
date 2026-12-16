//! Atomic settings persistence and the plaintext-secret guard
//! (decision 0014 §2).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use super::error::SettingsError;
use super::schema::{
    Settings, DEFAULT_SYSTEM_PROMPT, LEGACY_DEFAULT_SYSTEM_PROMPT, SETTINGS_FILE_NAME,
};

/// Keys that legitimately contain `token` without being credentials.
const NON_SECRET_TOKEN_KEYS: [&str; 3] = ["max_input_tokens", "max_output_tokens", "max_tokens"];

/// Case-insensitive substrings that mark a JSON key as credential material.
const CREDENTIAL_KEY_MARKERS: [&str; 5] = ["api_key", "apikey", "token", "secret", "password"];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_TEMP_ATTEMPTS: u32 = 16;

/// `<data>/settings.json` store (decision 0014 §2).
#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    /// Creates a store rooted at the host data directory.
    #[must_use]
    pub fn new(data_root: &Path) -> Self {
        Self {
            path: data_root.join(SETTINGS_FILE_NAME),
        }
    }

    /// Absolute settings file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads settings, returning [`Settings::default`] when the file is absent.
    ///
    /// The file is rejected when it contains credential-looking keys, is not
    /// valid UTF-8/JSON, declares another version, or fails validation.
    ///
    /// # Errors
    ///
    /// [`SettingsError`] for any unreadable, malformed, secret-bearing or
    /// semantically invalid file.
    pub fn load(&self) -> Result<Settings, SettingsError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(source) => {
                return Err(SettingsError::Io {
                    path: self.path.clone(),
                    source,
                })
            }
        };

        let text = String::from_utf8(bytes).map_err(|_| SettingsError::Parse {
            message: "file is not valid UTF-8".to_owned(),
        })?;
        let value: Value = serde_json::from_str(&text).map_err(|err| SettingsError::Parse {
            message: err.to_string(),
        })?;

        reject_secret_keys(&value)?;

        let mut settings: Settings =
            serde_json::from_value(value).map_err(|err| SettingsError::Parse {
                message: err.to_string(),
            })?;
        settings.normalize();
        // One-time migration: installations that only ever persisted the old
        // built-in English default move to the new default prompt. Any other
        // value (including another built-in-era prompt or a custom prompt) is
        // preserved verbatim.
        if settings.system_prompt == LEGACY_DEFAULT_SYSTEM_PROMPT {
            settings.system_prompt = DEFAULT_SYSTEM_PROMPT.to_owned();
        }
        settings.validate()?;
        Ok(settings)
    }

    /// Validates, normalises and atomically writes settings.
    ///
    /// The parent directory is created if needed. A failed save leaves the
    /// previous file untouched. `max_steps_per_turn` is clamped before writing;
    /// `max_input_tokens == 0` is written as `context_window`.
    ///
    /// # Errors
    ///
    /// [`SettingsError`] when validation fails, the document would contain a
    /// credential-looking key, serialization fails, or the write fails.
    pub fn save(&self, settings: &Settings) -> Result<(), SettingsError> {
        let mut normalized = settings.clone();
        normalized.normalize();
        normalized.validate()?;

        let value = serde_json::to_value(&normalized).map_err(|err| SettingsError::Parse {
            message: err.to_string(),
        })?;
        reject_secret_keys(&value)?;

        let bytes = serde_json::to_vec_pretty(&value).map_err(|err| SettingsError::Parse {
            message: err.to_string(),
        })?;
        write_atomic(&self.path, &bytes)
    }
}

/// Recursively rejects object keys that look like credentials.
///
/// Values are never inspected or reported; only the offending key name is
/// surfaced so `Debug`/logs cannot leak a secret.
fn reject_secret_keys(value: &Value) -> Result<(), SettingsError> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let lowered = key.to_ascii_lowercase();
                let looks_secret = CREDENTIAL_KEY_MARKERS
                    .iter()
                    .any(|marker| lowered.contains(marker));
                if looks_secret && !NON_SECRET_TOKEN_KEYS.contains(&lowered.as_str()) {
                    return Err(SettingsError::SecretInSettings { key: key.clone() });
                }
                reject_secret_keys(child)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                reject_secret_keys(item)?;
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
    Ok(())
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), SettingsError> {
    let parent = target.parent().ok_or_else(|| SettingsError::Io {
        path: target.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "settings path has no parent"),
    })?;
    fs::create_dir_all(parent).map_err(|source| SettingsError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let file_name = target.file_name().ok_or_else(|| SettingsError::Io {
        path: target.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::InvalidInput,
            "settings path has no file name",
        ),
    })?;
    let (temp_path, mut file) = create_temp_file(parent, file_name, target)?;
    let mut guard = TempFileGuard {
        path: temp_path.clone(),
        armed: true,
    };

    file.write_all(bytes).map_err(|source| SettingsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    file.sync_all().map_err(|source| SettingsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    drop(file);

    fs::rename(&temp_path, target).map_err(|source| SettingsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    guard.armed = false;

    #[cfg(unix)]
    {
        let dir = File::open(parent).map_err(|source| SettingsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        dir.sync_all().map_err(|source| SettingsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    Ok(())
}

fn create_temp_file(
    parent: &Path,
    file_name: &OsStr,
    target: &Path,
) -> Result<(PathBuf, File), SettingsError> {
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let candidate = temp_path(parent, file_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(SettingsError::Io {
                    path: target.to_path_buf(),
                    source,
                })
            }
        }
    }

    Err(SettingsError::Io {
        path: target.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique temporary file",
        ),
    })
}

fn temp_path(parent: &Path, file_name: &OsStr) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(file_name);
    name.push(format!(
        ".witcode-{}-{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    parent.join(name)
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

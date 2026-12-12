//! Session metadata (`meta.json`) and durable small-file helpers.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::SessionPaths;

/// Lifecycle status of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Session is open and may receive events.
    #[default]
    Active,
    /// Session was closed by the user or by the runtime.
    Closed,
}

impl SessionStatus {
    /// Stable string used in SQLite.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Closed => "closed",
        }
    }

    /// Parses the stable string form; unknown values are treated as active so
    /// that newer writers do not make older readers fail hard.
    pub fn from_db(value: &str) -> Self {
        match value {
            "closed" => Self::Closed,
            _ => Self::Active,
        }
    }
}

/// Contents of a session's `meta.json` and the `sessions` table row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// Stable session id (also the directory name).
    pub session_id: String,
    /// Workspace identity key (typically a hash of the workspace path).
    pub workspace_key: String,
    /// Workspace root the session was created for.
    pub workspace_path: std::path::PathBuf,
    /// Engine profile in use at creation time, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// Creation timestamp (RFC3339 UTC in JSON).
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp (RFC3339 UTC in JSON).
    pub updated_at: DateTime<Utc>,
    /// Lifecycle status.
    #[serde(default)]
    pub status: SessionStatus,
    /// Monotonic recovery epoch (P11).
    ///
    /// Every successful recovery or token resume increments this value; an
    /// older epoch invalidates previously issued resume tokens. Older
    /// `meta.json` files without the field deserialize to `0`.
    #[serde(default)]
    pub session_epoch: u64,
    /// SHA-256 (lowercase hex) of the current resume token.
    ///
    /// Only the hash is persisted; the token itself is returned once by
    /// [`crate::recovery::issue_resume_token`]. Older `meta.json` files
    /// deserialize to `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_token_hash: Option<String>,
}

impl SessionMeta {
    /// Creates an active session record with `created_at == updated_at == now`.
    pub fn new(
        session_id: impl Into<String>,
        workspace_key: impl Into<String>,
        workspace_path: impl Into<std::path::PathBuf>,
    ) -> Self {
        let now = Utc::now();
        Self {
            session_id: session_id.into(),
            workspace_key: workspace_key.into(),
            workspace_path: workspace_path.into(),
            profile_id: None,
            created_at: now,
            updated_at: now,
            status: SessionStatus::Active,
            session_epoch: 0,
            resume_token_hash: None,
        }
    }

    /// Updates `updated_at` to now.
    pub fn touch(&mut self) {
        self.updated_at = Utc::now();
    }

    /// Loads metadata from `<session_dir>/meta.json`.
    pub fn load(paths: &SessionPaths) -> std::io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(paths.meta_path())?.read_to_end(&mut bytes)?;
        serde_json::from_slice(&bytes)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }

    /// Atomically writes metadata to `<session_dir>/meta.json`.
    pub fn save(&self, paths: &SessionPaths) -> std::io::Result<()> {
        write_json_atomic(&paths.meta_path(), self)
    }
}

/// Writes `value` as pretty JSON using a temp file + fsync + rename.
///
/// On Unix, `rename` is atomic within a directory. On Windows,
/// `std::fs::rename` maps to `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`: the
/// replacement is atomic from the perspective of API callers, but Windows has
/// no portable directory fsync, so the rename itself is not guaranteed durable
/// across a power loss. The old or the new complete file can survive (content
/// is fsynced before the rename), but callers must treat the write as durable
/// only after the rename returns successfully and must repair/re-read after a
/// crash. See [`sync_dir_best_effort`].
pub(super) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    write_bytes_atomic(path, &[bytes.as_slice(), b"\n"].concat())
}

/// Writes bytes with temp file + fsync + rename.
pub(super) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "atomic write target has no parent directory",
        )
    })?;
    std::fs::create_dir_all(parent)?;

    let temp = temp_path(path);
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        sync_dir_best_effort(parent);
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn temp_path(path: &Path) -> std::path::PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tmp".to_owned());
    path.with_file_name(format!("{file_name}.tmp-{}", Uuid::now_v7()))
}

/// Best-effort directory fsync.
///
/// On Unix this makes the rename itself durable. On Windows a directory cannot
/// be opened as a regular file, so there is no portable directory fsync; the
/// file contents are flushed with `File::sync_all` and NTFS journals metadata,
/// but neither guarantees that the rename survives a sudden power loss.
/// Residual risk: after a crash a just-renamed event file or `.seq` watermark
/// may be missing or the previous value may survive. The session store treats a
/// missing watermark as "scan the event files", so a lost watermark can cause a
/// visible sequence gap but never reuse of an existing sequence number.
pub(super) fn sync_dir_best_effort(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(handle) = File::open(dir) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn meta_roundtrip_via_file() {
        let dir = tempdir().unwrap();
        let paths = SessionPaths::new(dir.path(), "sid");
        paths.ensure_dirs().unwrap();
        let mut meta = SessionMeta::new("sid", "wk", "C:/work");
        meta.profile_id = Some("default".to_owned());
        meta.save(&paths).unwrap();

        let loaded = SessionMeta::load(&paths).unwrap();
        assert_eq!(loaded, meta);
        assert_eq!(loaded.status, SessionStatus::Active);

        let raw = std::fs::read_to_string(paths.meta_path()).unwrap();
        assert!(raw.contains("\"session_id\": \"sid\""));
        assert!(raw.contains("\"status\": \"active\""));
    }

    #[test]
    fn atomic_write_replaces_existing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("value.json");
        write_bytes_atomic(&path, b"one").unwrap();
        write_bytes_atomic(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
    }

    #[test]
    fn status_db_strings_roundtrip() {
        assert_eq!(
            SessionStatus::from_db(SessionStatus::Closed.as_str()),
            SessionStatus::Closed
        );
        assert_eq!(SessionStatus::from_db("active"), SessionStatus::Active);
        assert_eq!(
            SessionStatus::from_db("future-state"),
            SessionStatus::Active
        );
    }
}

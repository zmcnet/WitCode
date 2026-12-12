//! Write-ahead turn claims (`claims/claim-<turn_id>.json`).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use uuid::Uuid;

use crate::session::SessionPaths;

use super::util::validate_session_id;
use super::{RecoveryError, TurnClaim};

/// Directory under the session directory that holds claim files.
pub const CLAIMS_DIR_NAME: &str = "claims";

const CLAIM_FILE_PREFIX: &str = "claim-";
const CLAIM_FILE_SUFFIX: &str = ".json";

/// Stores and enumerates write-ahead claims for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimStore {
    session_id: String,
    claims_dir: PathBuf,
}

impl ClaimStore {
    /// Creates a claim store for `paths` without touching the filesystem.
    pub fn new(paths: &SessionPaths) -> Self {
        Self {
            session_id: paths.session_id().to_owned(),
            claims_dir: paths.session_dir().join(CLAIMS_DIR_NAME),
        }
    }

    /// Session id this store belongs to.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// `<session_dir>/claims`.
    pub fn claims_dir(&self) -> &Path {
        &self.claims_dir
    }

    /// Path of the claim file for `turn_id`.
    ///
    /// Rejects turn ids that could escape `claims/` or alias a Windows path.
    pub fn path_for(&self, turn_id: &str) -> Result<PathBuf, RecoveryError> {
        validate_turn_id(turn_id)?;
        Ok(self
            .claims_dir
            .join(format!("{CLAIM_FILE_PREFIX}{turn_id}{CLAIM_FILE_SUFFIX}")))
    }

    /// Atomically writes `claim` as `claims/claim-<turn_id>.json`.
    ///
    /// This is the write-ahead step: call it before appending `turn/started`.
    /// Returns the claim that was written (a fresh `claim_id` is generated only
    /// when the caller supplied an empty one).
    pub fn open(&self, mut claim: TurnClaim) -> Result<TurnClaim, RecoveryError> {
        validate_session_id(&self.session_id)?;
        if claim.session_id != self.session_id {
            return Err(RecoveryError::InvalidClaim(format!(
                "claim session {:?} does not match store session {:?}",
                claim.session_id, self.session_id
            )));
        }
        if claim.claim_id.trim().is_empty() {
            claim.claim_id = Uuid::now_v7().to_string();
        }
        if claim.started_at.trim().is_empty() {
            claim.started_at =
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        }
        let path = self.path_for(&claim.turn_id)?;
        reject_symlink(&self.claims_dir)?;
        write_json_atomic(&path, &claim)?;
        Ok(claim)
    }

    /// Reads one claim; `None` when the file does not exist.
    pub fn read(&self, turn_id: &str) -> Result<Option<TurnClaim>, RecoveryError> {
        let path = self.path_for(turn_id)?;
        reject_symlink(&path)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let claim: TurnClaim = serde_json::from_slice(&bytes)
            .map_err(|err| RecoveryError::InvalidClaim(format!("{}: {err}", path.display())))?;
        if claim.session_id != self.session_id {
            return Err(RecoveryError::InvalidClaim(format!(
                "{} belongs to session {:?}, expected {:?}",
                path.display(),
                claim.session_id,
                self.session_id
            )));
        }
        if claim.turn_id != turn_id {
            return Err(RecoveryError::InvalidClaim(format!(
                "{} contains turn {:?}, expected {:?}",
                path.display(),
                claim.turn_id,
                turn_id
            )));
        }
        Ok(Some(claim))
    }

    /// Lists open claims, sorted by `started_at` then `turn_id`.
    ///
    /// Temporary files (`.claim-*.tmp-*`) and unrelated entries are ignored.
    pub fn list_open(&self) -> Result<Vec<TurnClaim>, RecoveryError> {
        reject_symlink(&self.claims_dir)?;
        let entries = match std::fs::read_dir(&self.claims_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };

        let mut open = Vec::new();
        for entry in entries {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(turn_id) = claim_turn_id(name) else {
                continue;
            };
            if let Some(claim) = self.read(turn_id)? {
                if claim.is_open() {
                    open.push(claim);
                }
            }
        }
        open.sort_by(|left, right| {
            left.started_at
                .cmp(&right.started_at)
                .then_with(|| left.turn_id.cmp(&right.turn_id))
        });
        Ok(open)
    }

    /// Marks an open claim `Released`; returns `true` when the state changed.
    ///
    /// Released claims are kept on disk (history is never deleted by recovery).
    pub fn release(&self, turn_id: &str) -> Result<bool, RecoveryError> {
        let Some(mut claim) = self.read(turn_id)? else {
            return Ok(false);
        };
        if !claim.is_open() {
            return Ok(false);
        }
        claim.release();
        let path = self.path_for(turn_id)?;
        write_json_atomic(&path, &claim)?;
        Ok(true)
    }
}

/// Extracts `turn_id` from a canonical claim file name.
fn claim_turn_id(name: &str) -> Option<&str> {
    let turn_id = name
        .strip_prefix(CLAIM_FILE_PREFIX)?
        .strip_suffix(CLAIM_FILE_SUFFIX)?;
    if turn_id.is_empty() || !is_safe_turn_id(turn_id) {
        return None;
    }
    Some(turn_id)
}

/// Validates a turn id as one safe path component.
fn validate_turn_id(turn_id: &str) -> Result<(), RecoveryError> {
    if is_safe_turn_id(turn_id) {
        Ok(())
    } else {
        Err(RecoveryError::InvalidClaim(format!(
            "turn id is not a safe path component: {turn_id:?}"
        )))
    }
}

fn is_safe_turn_id(turn_id: &str) -> bool {
    !turn_id.is_empty()
        && turn_id.len() <= 128
        && turn_id != "."
        && turn_id != ".."
        && !turn_id.ends_with(' ')
        && !turn_id.ends_with('.')
        && !turn_id.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
        })
}

fn reject_symlink(path: &Path) -> Result<(), RecoveryError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(RecoveryError::UnsafePath(path.to_path_buf()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Writes JSON through a fsynced temp file + rename.
fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), RecoveryError> {
    reject_symlink(path)?;
    let parent = path.parent().ok_or_else(|| {
        RecoveryError::InvalidClaim(format!("claim path has no parent: {}", path.display()))
    })?;
    std::fs::create_dir_all(parent)?;

    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    let file_name = path.file_name().map_or_else(
        || "claim".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", Uuid::now_v7()));

    let result = (|| -> Result<(), RecoveryError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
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

fn sync_dir_best_effort(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(handle) = std::fs::File::open(dir) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

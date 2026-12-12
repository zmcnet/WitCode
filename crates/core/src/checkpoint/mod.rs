//! Shadow-Git checkpoints, restore and session forks (decision 0011 §3).
//!
//! Each session owns one bare shadow repository at
//! `<data>/checkpoints/<session_id>/`. Tool-written files are stored as raw
//! blobs (no clean/smudge filters) and referenced from a private commit.
//! Restore never deletes history: it verifies the workspace `HEAD` (CAS), checks
//! every file hash, and only then checks the files out before appending a
//! `checkpoint/restored` event through [`SessionStore`].
//!
//! `fork` is independent from files: it creates a new session and copies the
//! event prefix before `seq` (new sequence numbers) while leaving the workspace
//! and the original session untouched.
//!
//! Side effects of `bash`/MCP calls are **not** rollback-able; only paths in the
//! checkpoint manifest are considered.

mod git;
mod scope;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use crate::events::{Event, EventDomain};
use crate::session::paths::is_valid_session_id;
use crate::session::{SessionMeta, SessionPaths, SessionStore, StoreError};

use git::{is_git_hash, ShadowGit};
use scope::{Classified, WorkspaceScope};

/// A durable checkpoint handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Stable id `<session_id>:<commit>`.
    pub id: String,
    /// Session the checkpoint belongs to.
    pub session_id: String,
    /// User-turn counter the checkpoint is aligned with.
    pub run_count: u64,
    /// Shadow repository commit containing the raw file blobs.
    pub commit: String,
    /// Workspace `HEAD` at checkpoint time (`None` when the workspace was not a
    /// Git work tree or had an unborn branch).
    pub base_head: Option<String>,
    /// Files captured by this checkpoint (workspace-relative).
    pub manifest: Vec<PathBuf>,
    /// RFC3339 creation timestamp.
    pub created_at: String,
    /// Manifest entries that were rejected by the safety filters.
    #[serde(default)]
    pub skipped: Vec<SkippedPath>,
}

/// One manifest path that was not captured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedPath {
    /// Path as recorded (workspace-relative when it was inside the workspace).
    pub path: PathBuf,
    /// Why the path was skipped.
    pub reason: SkipReason,
}

/// Safety filters applied to manifest paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// Absolute or relative path escaping the workspace.
    OutsideWorkspace,
    /// Malformed path (for example a Windows prefix inside the relative part).
    InvalidPath,
    /// The file does not exist.
    Missing,
    /// Not a regular file (directory, device, ...).
    NotRegularFile,
    /// Symlink or Windows reparse point.
    Symlink,
    /// Path inside the workspace `.git` directory.
    GitInternalPath,
    /// Path inside a nested Git repository.
    NestedGitRepository,
    /// Path inside the user home directory nested in the workspace.
    HomeDirectory,
}

impl SkipReason {
    /// Stable snake_case name used in checkpoint/restored payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutsideWorkspace => "outside_workspace",
            Self::InvalidPath => "invalid_path",
            Self::Missing => "missing",
            Self::NotRegularFile => "not_regular_file",
            Self::Symlink => "symlink",
            Self::GitInternalPath => "git_internal_path",
            Self::NestedGitRepository => "nested_git_repository",
            Self::HomeDirectory => "home_directory",
        }
    }
}

/// A file whose current content no longer matches the checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathConflict {
    /// Workspace-relative path.
    pub path: PathBuf,
    /// Conflict category.
    pub kind: ConflictKind,
    /// Hash recorded in the checkpoint (when available).
    pub expected_sha256: Option<String>,
    /// Current file hash (`None` when the file is missing or not regular).
    pub actual_sha256: Option<String>,
}

/// Why a manifest path conflicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// The file was edited outside the checkpoint.
    ExternalEdit,
    /// The file no longer exists.
    Missing,
    /// The path is no longer a regular file (directory/symlink/reparse point).
    NotRegularFile,
}

impl ConflictKind {
    /// Stable snake_case name used in checkpoint/restored payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExternalEdit => "external_edit",
            Self::Missing => "missing",
            Self::NotRegularFile => "not_regular_file",
        }
    }
}

/// Result of a restore attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreOutcome {
    /// Files were restored and the audit event was written.
    Restored {
        /// Checkpoint that was restored.
        checkpoint_id: String,
        /// Restored files.
        files: Vec<PathBuf>,
    },
    /// Restore was refused without changing files.
    Conflict {
        /// True when the workspace `HEAD` no longer matches `base_head`
        /// (a user commit or reset would have been overwritten).
        head_moved: bool,
        /// Per-file conflicts; empty for a HEAD move.
        conflicts: Vec<PathConflict>,
    },
    /// The request could not be processed (invalid id, missing commit, I/O).
    Rejected { reason: String },
}

/// Explicit restore policy.
///
/// The default (`force = false`) refuses to overwrite any file that changed
/// since the checkpoint was taken (external edit or deletion). `force = true`
/// overwrites those files, but never bypasses the workspace `HEAD` CAS and
/// never overwrites symlinks, reparse points or directories.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreOptions {
    /// Allow overwriting externally edited or deleted manifest files.
    #[serde(default)]
    pub force: bool,
}

/// Checkpoint/restore/fork failures.
#[derive(Debug, Error)]
pub enum CheckpointError {
    /// Session id is not a canonical UUID.
    #[error("invalid session id: {0}")]
    InvalidSessionId(String),

    /// Checkpoint id is not `<session_id>:<commit>`.
    #[error("invalid checkpoint id: {0}")]
    InvalidCheckpointId(String),

    /// Invalid manifest/record path.
    #[error("invalid checkpoint path: {0}")]
    InvalidPath(String),

    /// Workspace root is missing or not a directory.
    #[error("workspace is missing or not a directory: {0}")]
    WorkspaceUnavailable(PathBuf),

    /// Checkpointing is disabled for this workspace.
    #[error("checkpoint disabled: {0}")]
    Disabled(String),

    /// Filesystem failure.
    #[error("checkpoint I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Metadata JSON failure.
    #[error("checkpoint JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Session log/index failure.
    #[error("session store error: {0}")]
    Store(#[from] StoreError),

    /// Event construction failed.
    #[error("checkpoint event error: {0}")]
    Event(String),

    /// `git` is not installed or not on PATH.
    #[error("git is unavailable: {0}")]
    GitUnavailable(String),

    /// A Git command failed.
    #[error("git command failed ({command}, exit {code:?}): {stderr}")]
    GitCommand {
        /// Command label.
        command: String,
        /// Exit code, when the process ran.
        code: Option<i32>,
        /// stderr (or stdout when stderr is empty).
        stderr: String,
    },

    /// The shadow repository directory exists but is not a Git repository.
    #[error("shadow git repository is invalid: {0}")]
    InvalidShadowRepo(PathBuf),

    /// Checkpoint metadata was not found.
    #[error("checkpoint not found: {0}")]
    CheckpointNotFound(String),

    /// Checkpoint metadata is inconsistent with its id.
    #[error("corrupt checkpoint metadata: {0}")]
    CorruptCheckpoint(String),
}

/// Per-session shadow-Git checkpoint manager.
pub struct CheckpointManager {
    data_root: PathBuf,
    workspace_root: PathBuf,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl CheckpointManager {
    /// Creates a manager for one data root and one workspace.
    ///
    /// The constructor does not touch the filesystem; directories and shadow
    /// repositories are created lazily by [`Self::checkpoint`].
    pub fn new(data_root: impl Into<PathBuf>, workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: absolutize(data_root.into()),
            workspace_root: absolutize(workspace_root.into()),
            locks: Mutex::new(HashMap::new()),
        }
    }

    /// Data root this manager writes checkpoints below.
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// Workspace root this manager snapshots.
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Shadow repository directory for `session_id`.
    pub fn shadow_dir(&self, session_id: &str) -> Result<PathBuf, CheckpointError> {
        validate_session_id(session_id)?;
        Ok(self.data_root.join("checkpoints").join(session_id))
    }

    /// Captures the existing regular files in `manifest`.
    ///
    /// Relative manifest paths are resolved against the workspace root.
    /// Missing files, paths outside the workspace, `.git` paths, nested Git
    /// repositories and home-directory paths are skipped and reported in
    /// [`Checkpoint::skipped`]; they never fail the checkpoint. A failure to
    /// write the shadow commit does not touch the workspace files.
    pub fn checkpoint(
        &self,
        session_id: &str,
        run_count: u64,
        manifest: &[PathBuf],
    ) -> Result<Checkpoint, CheckpointError> {
        validate_session_id(session_id)?;
        let lock = self.session_lock(session_id);
        let _guard = lock_mutex(&lock);

        let scope = WorkspaceScope::new(&self.workspace_root)?;
        if scope.is_home_workspace() {
            return Err(CheckpointError::Disabled(
                "the workspace is the user home directory".to_owned(),
            ));
        }
        let shadow_dir = self.shadow_dir(session_id)?;
        let git = ShadowGit::new(shadow_dir.clone(), scope.operation_root().to_path_buf());
        git.ensure_repo()?;
        let base_head = git.workspace_head()?;

        let mut entries = Vec::new();
        let mut skipped = Vec::new();
        let mut seen = HashSet::new();
        for requested in manifest {
            match scope.classify(requested)? {
                Classified::Accepted(info) => {
                    if !seen.insert(info.relative.clone()) {
                        continue;
                    }
                    let bytes = match std::fs::read(&info.absolute) {
                        Ok(bytes) => bytes,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                            skipped.push(SkippedPath {
                                path: info.relative,
                                reason: SkipReason::Missing,
                            });
                            continue;
                        }
                        Err(err) => return Err(CheckpointError::Io(err)),
                    };
                    let sha256 = sha256_hex(&bytes);
                    let blob = git.hash_blob(&bytes)?;
                    git.add_to_index(info.mode, &blob, &info.relative)?;
                    entries.push(CheckpointEntry {
                        path: info.relative,
                        sha256,
                    });
                }
                Classified::Skipped(skipped_path) => skipped.push(skipped_path),
            }
        }

        if entries.is_empty() {
            git.ensure_index()?;
        }
        let tree = git.write_tree()?;
        let parent = git.main_ref()?;
        let message = format!("witcode checkpoint session={session_id} run={run_count}");
        let commit = git.commit_tree(&tree, parent.as_deref(), &message)?;
        git.update_main_ref(&commit, parent.as_deref())?;

        let created_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let id = format!("{session_id}:{commit}");
        let manifest_paths: Vec<PathBuf> = entries.iter().map(|entry| entry.path.clone()).collect();
        let record = CheckpointRecord {
            id: id.clone(),
            session_id: session_id.to_owned(),
            run_count,
            commit: commit.clone(),
            base_head: base_head.clone(),
            manifest: manifest_paths.clone(),
            entries,
            skipped: skipped.clone(),
            created_at: created_at.clone(),
        };
        write_record(&shadow_dir, &record)?;

        Ok(Checkpoint {
            id,
            session_id: session_id.to_owned(),
            run_count,
            commit,
            base_head,
            manifest: manifest_paths,
            created_at,
            skipped,
        })
    }

    /// Restores a checkpoint with the default (non-forcing) policy.
    ///
    /// The workspace `HEAD` must still equal the checkpoint's `base_head`, and
    /// every manifest file's SHA-256 must still equal the recorded hash.
    /// Conflicts leave all files untouched. A successful restore appends a
    /// `checkpoint/restored` event; no event, commit or file history is deleted.
    pub fn restore(&self, checkpoint_id: &str) -> RestoreOutcome {
        self.restore_with_options(checkpoint_id, RestoreOptions::default())
    }

    /// Restores a checkpoint with an explicit policy.
    pub fn restore_with_options(
        &self,
        checkpoint_id: &str,
        options: RestoreOptions,
    ) -> RestoreOutcome {
        match self.try_restore(checkpoint_id, options) {
            Ok(outcome) => outcome,
            Err(err) => RestoreOutcome::Rejected {
                reason: err.to_string(),
            },
        }
    }

    /// Convenience wrapper for [`Self::restore_with_options`].
    pub fn restore_with_force(&self, checkpoint_id: &str, force: bool) -> RestoreOutcome {
        self.restore_with_options(checkpoint_id, RestoreOptions { force })
    }

    /// Creates a new session containing the events before `seq`.
    ///
    /// Events keep their payload/timestamp but receive the new session id, a
    /// fresh event id and new sequence numbers. `seq` itself is excluded. The
    /// workspace and the original session are not modified.
    pub fn fork(&self, session_id: &str, seq: u64) -> Result<String, CheckpointError> {
        validate_session_id(session_id)?;
        let store = SessionStore::open(&self.data_root)?;
        let events = store.read_all(session_id)?;
        let source_meta = self.load_source_meta(&store, session_id)?;

        let new_session_id = Uuid::now_v7().to_string();
        let mut meta = SessionMeta::new(
            new_session_id.clone(),
            source_meta.workspace_key,
            source_meta.workspace_path,
        );
        meta.profile_id = source_meta.profile_id;
        store.create_session(meta)?;

        for event in events
            .into_iter()
            .filter(|event| event.seq < seq && event.domain == EventDomain::Session)
        {
            let mut copy = event;
            copy.session_id = new_session_id.clone();
            copy.id = Uuid::now_v7();
            copy.seq = 0;
            store.append(copy)?;
        }
        Ok(new_session_id)
    }

    fn try_restore(
        &self,
        checkpoint_id: &str,
        options: RestoreOptions,
    ) -> Result<RestoreOutcome, CheckpointError> {
        let (session_id, commit) = parse_checkpoint_id(checkpoint_id)?;
        let lock = self.session_lock(&session_id);
        let _guard = lock_mutex(&lock);

        let shadow_dir = self.shadow_dir(&session_id)?;
        let record = load_record(&shadow_dir, checkpoint_id, &session_id, &commit)?;
        let scope = WorkspaceScope::new(&self.workspace_root)?;
        let git = ShadowGit::new(shadow_dir, scope.operation_root().to_path_buf());
        if !git.commit_exists(&record.commit)? {
            return Ok(RestoreOutcome::Rejected {
                reason: format!("checkpoint commit {} is missing", record.commit),
            });
        }

        // HEAD CAS is never bypassed: overwriting user commits is out of scope
        // even for a forced restore.
        let current_head = git.workspace_head()?;
        if current_head != record.base_head {
            self.log_restore_event(
                &session_id,
                checkpoint_id,
                RestoreAudit {
                    status: "conflict",
                    files: &[],
                    conflicts: &[],
                    overridden: &[],
                    head_moved: true,
                    forced: options.force,
                },
            );
            return Ok(RestoreOutcome::Conflict {
                head_moved: true,
                conflicts: Vec::new(),
            });
        }

        let mut backups: Vec<RestoreBackup> = Vec::new();
        let mut paths = Vec::new();
        let mut conflicts = Vec::new();
        let mut overridden = Vec::new();
        for entry in &record.entries {
            match scope.classify(&entry.path)? {
                Classified::Accepted(info) => {
                    let bytes = match std::fs::read(&info.absolute) {
                        Ok(bytes) => bytes,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                            let conflict = PathConflict {
                                path: entry.path.clone(),
                                kind: ConflictKind::Missing,
                                expected_sha256: Some(entry.sha256.clone()),
                                actual_sha256: None,
                            };
                            if options.force {
                                overridden.push(conflict);
                                paths.push(entry.path.clone());
                                backups.push(RestoreBackup {
                                    path: info.absolute,
                                    bytes: None,
                                });
                            } else {
                                conflicts.push(conflict);
                            }
                            continue;
                        }
                        Err(err) => return Err(CheckpointError::Io(err)),
                    };
                    let actual = sha256_hex(&bytes);
                    if actual != entry.sha256 {
                        let conflict = PathConflict {
                            path: entry.path.clone(),
                            kind: ConflictKind::ExternalEdit,
                            expected_sha256: Some(entry.sha256.clone()),
                            actual_sha256: Some(actual),
                        };
                        if options.force {
                            overridden.push(conflict);
                        } else {
                            conflicts.push(conflict);
                        }
                    }
                    paths.push(entry.path.clone());
                    backups.push(RestoreBackup {
                        path: info.absolute,
                        bytes: Some(bytes),
                    });
                }
                Classified::Skipped(skipped) => match skipped.reason {
                    SkipReason::Missing => {
                        let conflict = PathConflict {
                            path: entry.path.clone(),
                            kind: ConflictKind::Missing,
                            expected_sha256: Some(entry.sha256.clone()),
                            actual_sha256: None,
                        };
                        if options.force {
                            overridden.push(conflict);
                            paths.push(entry.path.clone());
                            backups.push(RestoreBackup {
                                path: scope.operation_root().join(&entry.path),
                                bytes: None,
                            });
                        } else {
                            conflicts.push(conflict);
                        }
                    }
                    SkipReason::Symlink | SkipReason::NotRegularFile => {
                        // A forced restore still refuses to write through
                        // symlinks, junctions or directories.
                        conflicts.push(PathConflict {
                            path: entry.path.clone(),
                            kind: ConflictKind::NotRegularFile,
                            expected_sha256: Some(entry.sha256.clone()),
                            actual_sha256: None,
                        });
                    }
                    other => {
                        return Err(CheckpointError::InvalidPath(format!(
                            "recorded path {} is no longer capture-safe ({}); refusing restore",
                            entry.path.display(),
                            other.as_str()
                        )));
                    }
                },
            }
        }

        if !conflicts.is_empty() {
            self.log_restore_event(
                &session_id,
                checkpoint_id,
                RestoreAudit {
                    status: "conflict",
                    files: &[],
                    conflicts: &conflicts,
                    overridden: &[],
                    head_moved: false,
                    forced: options.force,
                },
            );
            return Ok(RestoreOutcome::Conflict {
                head_moved: false,
                conflicts,
            });
        }

        if let Err(err) = git.checkout(&record.commit, &paths) {
            rollback(&backups);
            return Ok(RestoreOutcome::Rejected {
                reason: format!("git checkout failed: {err}"),
            });
        }
        for (entry, backup) in record.entries.iter().zip(&backups) {
            match std::fs::read(&backup.path) {
                Ok(bytes) if sha256_hex(&bytes) == entry.sha256 => {}
                _ => {
                    rollback(&backups);
                    return Ok(RestoreOutcome::Rejected {
                        reason: format!(
                            "restored file {} does not match the checkpoint hash; rolled back",
                            entry.path.display()
                        ),
                    });
                }
            }
        }

        self.log_restore_event(
            &session_id,
            checkpoint_id,
            RestoreAudit {
                status: "restored",
                files: &record.manifest,
                conflicts: &[],
                overridden: &overridden,
                head_moved: false,
                forced: options.force,
            },
        );
        Ok(RestoreOutcome::Restored {
            checkpoint_id: checkpoint_id.to_owned(),
            files: record.manifest,
        })
    }

    fn load_source_meta(
        &self,
        store: &SessionStore,
        session_id: &str,
    ) -> Result<SessionMeta, CheckpointError> {
        let paths = SessionPaths::new(&self.data_root, session_id);
        match SessionMeta::load(&paths) {
            Ok(meta) => Ok(meta),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => store
                .list_sessions()?
                .into_iter()
                .find(|meta| meta.session_id == session_id)
                .ok_or_else(|| StoreError::SessionNotFound(session_id.to_owned()).into()),
            Err(err) => Err(StoreError::Io(err).into()),
        }
    }

    /// Appends the restore audit event. Failures are reported to stderr: a
    /// successful file restore must not be reported as failed after the fact.
    fn log_restore_event(&self, session_id: &str, checkpoint_id: &str, audit: RestoreAudit<'_>) {
        match self.append_restore_event(session_id, checkpoint_id, &audit) {
            Ok(()) => {}
            Err(err) => eprintln!(
                "witcode checkpoint warning: failed to append checkpoint/restored \
                 (session={session_id} checkpoint={checkpoint_id}): {err}"
            ),
        }
    }

    fn append_restore_event(
        &self,
        session_id: &str,
        checkpoint_id: &str,
        audit: &RestoreAudit<'_>,
    ) -> Result<(), CheckpointError> {
        let store = SessionStore::open(&self.data_root)?;
        let files: Vec<String> = audit.files.iter().map(|path| path_string(path)).collect();
        let conflicts = serialize_conflicts(audit.conflicts);
        let overridden = serialize_conflicts(audit.overridden);
        let event = Event::new_session(
            session_id,
            "checkpoint/restored",
            json!({
                "checkpoint_id": checkpoint_id,
                "files": files,
                "conflicts": conflicts,
                "overridden": overridden,
                "status": audit.status,
                "head_moved": audit.head_moved,
                "forced": audit.forced,
            }),
        )
        .map_err(|err| CheckpointError::Event(err.to_string()))?;
        store.append(event)?;
        Ok(())
    }

    fn session_lock(&self, session_id: &str) -> Arc<Mutex<()>> {
        let mut locks = lock_mutex(&self.locks);
        locks
            .entry(session_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckpointRecord {
    id: String,
    session_id: String,
    run_count: u64,
    commit: String,
    base_head: Option<String>,
    manifest: Vec<PathBuf>,
    entries: Vec<CheckpointEntry>,
    skipped: Vec<SkippedPath>,
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckpointEntry {
    path: PathBuf,
    sha256: String,
}

/// Pre-restore file state used to roll back a failed checkout.
struct RestoreBackup {
    path: PathBuf,
    /// `None` means the file did not exist before the restore.
    bytes: Option<Vec<u8>>,
}

/// Fields appended to a `checkpoint/restored` audit event.
struct RestoreAudit<'a> {
    status: &'a str,
    files: &'a [PathBuf],
    /// Blocking conflicts (non-empty for a conflict outcome).
    conflicts: &'a [PathConflict],
    /// Conflicts explicitly overwritten by `force = true`.
    overridden: &'a [PathConflict],
    head_moved: bool,
    forced: bool,
}

fn parse_checkpoint_id(checkpoint_id: &str) -> Result<(String, String), CheckpointError> {
    let (session_id, commit) = checkpoint_id.split_once(':').ok_or_else(|| {
        CheckpointError::InvalidCheckpointId(format!(
            "expected <session_id>:<commit>, got {checkpoint_id:?}"
        ))
    })?;
    validate_session_id(session_id)?;
    if !is_git_hash(commit) {
        return Err(CheckpointError::InvalidCheckpointId(format!(
            "invalid commit id {commit:?}"
        )));
    }
    Ok((session_id.to_owned(), commit.to_owned()))
}

fn validate_session_id(session_id: &str) -> Result<(), CheckpointError> {
    if is_valid_session_id(session_id) {
        Ok(())
    } else {
        Err(CheckpointError::InvalidSessionId(session_id.to_owned()))
    }
}

fn record_path(shadow_dir: &Path, commit: &str) -> PathBuf {
    shadow_dir
        .join("witcode")
        .join("checkpoints")
        .join(format!("{commit}.json"))
}

fn load_record(
    shadow_dir: &Path,
    checkpoint_id: &str,
    session_id: &str,
    commit: &str,
) -> Result<CheckpointRecord, CheckpointError> {
    let path = record_path(shadow_dir, commit);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CheckpointError::CheckpointNotFound(
                checkpoint_id.to_owned(),
            ));
        }
        Err(err) => return Err(CheckpointError::Io(err)),
    };
    let record: CheckpointRecord = serde_json::from_slice(&bytes)?;
    if record.id != checkpoint_id || record.session_id != session_id || record.commit != commit {
        return Err(CheckpointError::CorruptCheckpoint(format!(
            "metadata at {} does not match {checkpoint_id}",
            path.display()
        )));
    }
    for path in &record.manifest {
        validate_recorded_path(path)?;
    }
    for entry in &record.entries {
        validate_recorded_path(&entry.path)?;
        if !is_sha256_hex(&entry.sha256) {
            return Err(CheckpointError::CorruptCheckpoint(format!(
                "recorded hash for {} is not SHA-256",
                entry.path.display()
            )));
        }
    }
    if record.manifest.len() != record.entries.len()
        || record
            .manifest
            .iter()
            .zip(&record.entries)
            .any(|(manifest, entry)| manifest != &entry.path)
    {
        return Err(CheckpointError::CorruptCheckpoint(format!(
            "manifest and entries disagree for {checkpoint_id}"
        )));
    }
    if let Some(base_head) = &record.base_head {
        if !is_git_hash(base_head) {
            return Err(CheckpointError::CorruptCheckpoint(format!(
                "invalid base_head {base_head:?}"
            )));
        }
    }
    Ok(record)
}

fn validate_recorded_path(path: &Path) -> Result<(), CheckpointError> {
    if path.is_absolute() || path.as_os_str().is_empty() {
        return Err(CheckpointError::CorruptCheckpoint(format!(
            "recorded path is not workspace-relative: {}",
            path.display()
        )));
    }
    for component in path.components() {
        match component {
            std::path::Component::Normal(name) if !name.eq_ignore_ascii_case(".git") => {}
            _ => {
                return Err(CheckpointError::CorruptCheckpoint(format!(
                    "recorded path is unsafe: {}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

fn write_record(shadow_dir: &Path, record: &CheckpointRecord) -> Result<(), CheckpointError> {
    let path = record_path(shadow_dir, &record.commit);
    let bytes = serde_json::to_vec_pretty(record)?;
    write_bytes_atomic(&path, &[bytes.as_slice(), b"\n"].concat())?;
    Ok(())
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "atomic write target has no parent directory",
        )
    })?;
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "checkpoint".to_owned());
    let temp = path.with_file_name(format!("{file_name}.tmp-{}", Uuid::now_v7()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn rollback(backups: &[RestoreBackup]) {
    for backup in backups.iter().rev() {
        match &backup.bytes {
            Some(bytes) => {
                if let Err(err) = write_bytes_atomic(&backup.path, bytes) {
                    eprintln!(
                        "witcode checkpoint rollback failed for {}: {err}",
                        backup.path.display()
                    );
                }
            }
            None => match std::fs::remove_file(&backup.path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => eprintln!(
                    "witcode checkpoint rollback failed to remove {}: {err}",
                    backup.path.display()
                ),
            },
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn serialize_conflicts(conflicts: &[PathConflict]) -> Vec<Value> {
    conflicts
        .iter()
        .map(|conflict| {
            json!({
                "path": path_string(&conflict.path),
                "kind": conflict.kind.as_str(),
            })
        })
        .collect()
}

fn absolutize(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().map_or(path.clone(), |cwd| cwd.join(path))
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

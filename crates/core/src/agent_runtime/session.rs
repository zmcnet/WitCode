//! Runtime session metadata, atomic persistence and resume planning
//! (decision 0018 §3).
//!
//! Metadata lives in `<data>/runtimes/sessions.json` and is keyed by
//! `pane_id`. Writes are temp-file + fsync + rename; a pinned occupant is
//! never replaced by a different runtime through automatic upserts, and a
//! failed resume keeps the pane entry (only the resume is marked
//! unavailable).

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::descriptor::{
    is_valid_runtime_id, AgentRuntimeDescriptor, ResumeKind, SESSION_REF_PLACEHOLDER,
};

/// Directory below the data root holding runtime state.
pub const RUNTIMES_DIR_NAME: &str = "runtimes";

/// File name of the runtime session registry.
pub const SESSIONS_FILE_NAME: &str = "sessions.json";

/// Schema version written into `sessions.json`.
pub const SESSIONS_FILE_VERSION: u32 = 1;

const MAX_PANE_ID_BYTES: usize = 128;
const MAX_SESSION_ID_REF_BYTES: usize = 256;
const MAX_SESSION_PATH_REF_BYTES: usize = 4096;

/// Persisted metadata for one occupied pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSessionMeta {
    /// Descriptor id of the runtime occupying the pane.
    pub runtime_id: String,
    /// Native session reference used for `resume`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_ref: Option<String>,
    /// Last argv computed for a successful resume (informational).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resume_argv: Vec<String>,
    /// Workspace directory the runtime was launched in.
    pub cwd: PathBuf,
    /// Workspace identity key (the same key sessions use).
    pub workspace_key: String,
    /// Layout pane id; the primary key in `sessions.json`.
    pub pane_id: String,
    /// When `true`, automatic restoration must not replace this occupant.
    #[serde(default)]
    pub pinned: bool,
    /// Launch timestamp (RFC3339 UTC in JSON).
    pub started_at: DateTime<Utc>,
}

impl RuntimeSessionMeta {
    /// Creates an unpinned entry with `started_at = now`.
    pub fn new(
        runtime_id: impl Into<String>,
        workspace_key: impl Into<String>,
        cwd: impl Into<PathBuf>,
        pane_id: impl Into<String>,
    ) -> Self {
        Self {
            runtime_id: runtime_id.into(),
            native_session_ref: None,
            resume_argv: Vec::new(),
            cwd: cwd.into(),
            workspace_key: workspace_key.into(),
            pane_id: pane_id.into(),
            pinned: false,
            started_at: Utc::now(),
        }
    }

    /// Attaches a native session reference.
    #[must_use]
    pub fn with_native_session_ref(mut self, session_ref: impl Into<String>) -> Self {
        self.native_session_ref = Some(session_ref.into());
        self
    }

    /// Sets the pinned flag.
    #[must_use]
    pub fn with_pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    /// Validates identity fields before persisting.
    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_runtime_id(&self.runtime_id) {
            return Err(format!("invalid runtime id: {:?}", self.runtime_id));
        }
        if !is_valid_pane_id(&self.pane_id) {
            return Err(format!("invalid pane id: {:?}", self.pane_id));
        }
        if self.workspace_key.trim().is_empty() {
            return Err("workspace_key must not be empty".to_owned());
        }
        if self.cwd.as_os_str().is_empty() {
            return Err("cwd must not be empty".to_owned());
        }
        if self.cwd.to_string_lossy().contains('\0') {
            return Err("cwd must not contain NUL".to_owned());
        }
        Ok(())
    }
}

fn is_valid_pane_id(value: &str) -> bool {
    let mut characters = value.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    value.len() <= MAX_PANE_ID_BYTES
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
        })
}

/// Outcome of [`RuntimeSessionStore::upsert`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpsertOutcome {
    /// A new pane entry was written.
    Inserted,
    /// An existing pane entry was replaced.
    Updated,
    /// The incoming metadata equals the stored entry; nothing was written.
    Unchanged,
    /// The pane is pinned by a different runtime; nothing was written.
    RejectedPinned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SessionsFile {
    version: u32,
    #[serde(default)]
    sessions: Vec<RuntimeSessionMeta>,
}

/// Atomic JSON-backed registry of runtime session metadata.
#[derive(Debug, Clone)]
pub struct RuntimeSessionStore {
    path: PathBuf,
    sessions: BTreeMap<String, RuntimeSessionMeta>,
}

impl RuntimeSessionStore {
    /// Opens (or creates lazily) `<data_root>/runtimes/sessions.json`.
    ///
    /// A missing file means an empty registry. An unreadable or malformed
    /// file is an error: this store never silently discards state.
    pub fn open(data_root: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = data_root
            .as_ref()
            .join(RUNTIMES_DIR_NAME)
            .join(SESSIONS_FILE_NAME);
        let sessions = if path.exists() {
            Self::read(&path)?
        } else {
            BTreeMap::new()
        };
        Ok(Self { path, sessions })
    }

    /// Path of the backing JSON file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Number of stored pane entries.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether no pane entries are stored.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Entries ordered by `pane_id`.
    pub fn list(&self) -> impl Iterator<Item = &RuntimeSessionMeta> {
        self.sessions.values()
    }

    /// Returns the entry for `pane_id`.
    pub fn get(&self, pane_id: &str) -> Option<&RuntimeSessionMeta> {
        self.sessions.get(pane_id)
    }

    /// Inserts or replaces one entry and persists immediately.
    ///
    /// A pinned occupant blocks replacement by a different runtime id. Same-
    /// runtime updates (for example a newly discovered session reference) are
    /// allowed and preserve the pin until [`Self::set_pinned`] or
    /// [`Self::remove`] is called explicitly.
    pub fn upsert(&mut self, mut meta: RuntimeSessionMeta) -> std::io::Result<UpsertOutcome> {
        meta.validate().map_err(invalid_input)?;

        if let Some(existing) = self.sessions.get(&meta.pane_id) {
            if existing.pinned && existing.runtime_id != meta.runtime_id {
                return Ok(UpsertOutcome::RejectedPinned);
            }
            if existing.pinned {
                // Automatic metadata refreshes must not silently unpin.
                meta.pinned = true;
            }
            if existing == &meta {
                return Ok(UpsertOutcome::Unchanged);
            }
        }

        let pane_id = meta.pane_id.clone();
        let inserted = !self.sessions.contains_key(&pane_id);
        let previous = self.sessions.insert(pane_id.clone(), meta);
        if let Err(error) = self.save() {
            self.restore(&pane_id, previous);
            return Err(error);
        }
        Ok(if inserted {
            UpsertOutcome::Inserted
        } else {
            UpsertOutcome::Updated
        })
    }

    /// Removes one entry and persists immediately; returns the removed entry.
    pub fn remove(&mut self, pane_id: &str) -> std::io::Result<Option<RuntimeSessionMeta>> {
        match self.sessions.remove(pane_id) {
            Some(meta) => {
                if let Err(error) = self.save() {
                    self.sessions.insert(pane_id.to_owned(), meta);
                    return Err(error);
                }
                Ok(Some(meta))
            }
            None => Ok(None),
        }
    }

    /// Sets the pinned flag; returns `false` when the pane is unknown.
    pub fn set_pinned(&mut self, pane_id: &str, pinned: bool) -> std::io::Result<bool> {
        self.update_meta(pane_id, |meta| {
            if meta.pinned == pinned {
                false
            } else {
                meta.pinned = pinned;
                true
            }
        })
    }

    /// Sets or clears the native session reference; returns `false` when the
    /// pane is unknown. The reference is stored even when malformed so that
    /// restore can report `resume_unavailable` instead of losing the pane.
    pub fn set_native_session_ref(
        &mut self,
        pane_id: &str,
        session_ref: Option<String>,
    ) -> std::io::Result<bool> {
        self.update_meta(pane_id, |meta| {
            if meta.native_session_ref == session_ref {
                false
            } else {
                meta.native_session_ref = session_ref;
                true
            }
        })
    }

    /// Plans a resume for one stored pane.
    pub fn resume_for_pane(
        &self,
        descriptor: &AgentRuntimeDescriptor,
        pane_id: &str,
    ) -> Option<ResumeOutcome> {
        self.sessions
            .get(pane_id)
            .map(|meta| plan_resume(descriptor, meta))
    }

    fn update_meta<F>(&mut self, pane_id: &str, update: F) -> std::io::Result<bool>
    where
        F: FnOnce(&mut RuntimeSessionMeta) -> bool,
    {
        let Some(previous) = self.sessions.get(pane_id).cloned() else {
            return Ok(false);
        };
        let changed = {
            let meta = self
                .sessions
                .get_mut(pane_id)
                .expect("entry was checked above");
            update(meta)
        };
        if !changed {
            return Ok(true);
        }
        if let Err(error) = self.save() {
            self.sessions.insert(pane_id.to_owned(), previous);
            return Err(error);
        }
        Ok(true)
    }

    fn restore(&mut self, pane_id: &str, previous: Option<RuntimeSessionMeta>) {
        match previous {
            Some(meta) => {
                self.sessions.insert(pane_id.to_owned(), meta);
            }
            None => {
                self.sessions.remove(pane_id);
            }
        }
    }

    fn read(path: &Path) -> std::io::Result<BTreeMap<String, RuntimeSessionMeta>> {
        let mut bytes = Vec::new();
        File::open(path)?.read_to_end(&mut bytes)?;
        let file: SessionsFile = serde_json::from_slice(&bytes).map_err(invalid_data)?;
        if file.version != SESSIONS_FILE_VERSION {
            return Err(invalid_data(format!(
                "unsupported runtime sessions version: {}",
                file.version
            )));
        }

        let mut sessions = BTreeMap::new();
        for meta in file.sessions {
            meta.validate().map_err(invalid_data)?;
            if sessions.insert(meta.pane_id.clone(), meta).is_some() {
                return Err(invalid_data("duplicate pane id in runtime sessions"));
            }
        }
        Ok(sessions)
    }

    fn save(&self) -> std::io::Result<()> {
        let file = SessionsFile {
            version: SESSIONS_FILE_VERSION,
            sessions: self.sessions.values().cloned().collect(),
        };
        write_json_atomic(&self.path, &file)
    }
}

/// Why a stored runtime could not be resumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeUnavailableReason {
    /// The descriptor cannot resume (no spec or `can_resume = false`).
    NoResumeSupport,
    /// No native session reference was stored.
    MissingSessionRef,
    /// The stored reference is empty/unsafe for its kind.
    InvalidSessionRef,
    /// The stored runtime id does not match the descriptor.
    RuntimeMismatch,
    /// The descriptor template is empty or lacks `{session_ref}`.
    InvalidTemplate,
}

/// Resume command ready to be launched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumePlan {
    /// Descriptor id.
    pub runtime_id: String,
    /// Pane to restore.
    pub pane_id: String,
    /// Reference kind.
    pub kind: ResumeKind,
    /// Stored native session reference.
    pub session_ref: String,
    /// Argv with every `{session_ref}` replaced.
    pub argv: Vec<String>,
    /// Working directory to launch in.
    pub cwd: PathBuf,
    /// Workspace identity key.
    pub workspace_key: String,
    /// Whether the pane is pinned.
    pub pinned: bool,
}

/// A pane that cannot be resumed; the pane entry is retained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeUnavailable {
    /// Pane that stays empty but is not deleted.
    pub pane_id: String,
    /// Runtime that occupied the pane.
    pub runtime_id: String,
    /// Why resume is unavailable.
    pub reason: ResumeUnavailableReason,
    /// Whether the pane is pinned.
    pub pinned: bool,
}

/// Result of planning one resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeOutcome {
    /// The resume command can be launched after the normal approval flow.
    Ready(ResumePlan),
    /// The pane is kept, but the runtime cannot be resumed.
    Unavailable(ResumeUnavailable),
}

impl ResumeOutcome {
    /// Whether a resume command was produced.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    /// Reason for an unavailable outcome.
    pub fn unavailable_reason(&self) -> Option<ResumeUnavailableReason> {
        match self {
            Self::Ready(_) => None,
            Self::Unavailable(unavailable) => Some(unavailable.reason),
        }
    }
}

/// Builds a resume plan for `meta` using `descriptor`, without side effects.
///
/// A missing or malformed reference yields [`ResumeOutcome::Unavailable`];
/// the caller must keep the pane entry and surface
/// `runtime/resume_unavailable`.
pub fn plan_resume(
    descriptor: &AgentRuntimeDescriptor,
    meta: &RuntimeSessionMeta,
) -> ResumeOutcome {
    let unavailable = |reason| {
        ResumeOutcome::Unavailable(ResumeUnavailable {
            pane_id: meta.pane_id.clone(),
            runtime_id: meta.runtime_id.clone(),
            reason,
            pinned: meta.pinned,
        })
    };

    if meta.runtime_id != descriptor.id {
        return unavailable(ResumeUnavailableReason::RuntimeMismatch);
    }
    let Some(resume) = descriptor.resume.as_ref() else {
        return unavailable(ResumeUnavailableReason::NoResumeSupport);
    };
    if !descriptor.capabilities.can_resume {
        return unavailable(ResumeUnavailableReason::NoResumeSupport);
    }
    if resume.argv_template.is_empty()
        || !resume
            .argv_template
            .iter()
            .any(|argument| argument.contains(SESSION_REF_PLACEHOLDER))
    {
        return unavailable(ResumeUnavailableReason::InvalidTemplate);
    }

    let Some(session_ref) = meta.native_session_ref.as_deref() else {
        return unavailable(ResumeUnavailableReason::MissingSessionRef);
    };
    if session_ref.trim().is_empty() {
        return unavailable(ResumeUnavailableReason::MissingSessionRef);
    }
    if validate_session_ref(resume.kind, session_ref).is_err() {
        return unavailable(ResumeUnavailableReason::InvalidSessionRef);
    }

    let argv = resume
        .argv_template
        .iter()
        .map(|argument| argument.replace(SESSION_REF_PLACEHOLDER, session_ref))
        .collect();

    ResumeOutcome::Ready(ResumePlan {
        runtime_id: descriptor.id.clone(),
        pane_id: meta.pane_id.clone(),
        kind: resume.kind,
        session_ref: session_ref.to_owned(),
        argv,
        cwd: meta.cwd.clone(),
        workspace_key: meta.workspace_key.clone(),
        pinned: meta.pinned,
    })
}

/// Validates a native session reference for its [`ResumeKind`].
///
/// `Id` accepts `[A-Za-z0-9][A-Za-z0-9._:-]*` up to 256 bytes. `Path`
/// rejects control characters and `..` components up to 4096 bytes.
pub fn validate_session_ref(kind: ResumeKind, value: &str) -> Result<(), &'static str> {
    if value.is_empty() {
        return Err("session ref must not be empty");
    }
    if value.chars().any(char::is_control) {
        return Err("session ref must not contain control characters");
    }

    match kind {
        ResumeKind::Id => {
            if value.len() > MAX_SESSION_ID_REF_BYTES {
                return Err("session id ref is too long");
            }
            let mut characters = value.chars();
            match characters.next() {
                Some(first) if first.is_ascii_alphanumeric() => {}
                _ => return Err("session id ref must start with an alphanumeric character"),
            }
            if !characters.all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
            }) {
                return Err("session id ref contains an unsupported character");
            }
        }
        ResumeKind::Path => {
            if value.len() > MAX_SESSION_PATH_REF_BYTES {
                return Err("session path ref is too long");
            }
            if Path::new(value)
                .components()
                .any(|component| component == Component::ParentDir)
            {
                return Err("session path ref must not contain '..'");
            }
        }
    }
    Ok(())
}

fn invalid_data(reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, reason)
}

fn invalid_input(reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, reason)
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(invalid_data)?;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "atomic write target has no parent directory",
        )
    })?;
    std::fs::create_dir_all(parent)?;

    let temp = parent.join(format!(".{SESSIONS_FILE_NAME}.tmp-{}", Uuid::now_v7()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.write_all(b"\n")?;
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

#[cfg(unix)]
fn sync_dir_best_effort(dir: &Path) {
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir_best_effort(_dir: &Path) {}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;

    fn open_store(temp: &TempDir) -> RuntimeSessionStore {
        RuntimeSessionStore::open(temp.path().join("data")).expect("open store")
    }

    fn meta(pane: &str, runtime: &str) -> RuntimeSessionMeta {
        RuntimeSessionMeta::new(runtime, "workspace-key", "C:/workspace", pane)
    }

    #[test]
    fn upsert_list_get_and_persist() {
        let temp = TempDir::new().expect("tempdir");
        let mut store = open_store(&temp);
        assert!(store.is_empty());

        assert_eq!(
            store.upsert(meta("pane-2", "mock-agent")).expect("upsert"),
            UpsertOutcome::Inserted
        );
        let pane1 = meta("pane-1", "mock-agent");
        assert_eq!(
            store.upsert(pane1.clone()).expect("upsert"),
            UpsertOutcome::Inserted
        );
        assert_eq!(
            store.upsert(pane1).expect("upsert"),
            UpsertOutcome::Unchanged
        );
        assert_eq!(store.len(), 2);

        let panes: Vec<&str> = store.list().map(|meta| meta.pane_id.as_str()).collect();
        assert_eq!(panes, vec!["pane-1", "pane-2"]);
        assert!(store.get("pane-2").is_some());
        assert!(store.path().ends_with(SESSIONS_FILE_NAME));

        let reopened = open_store(&temp);
        assert_eq!(reopened.len(), 2);
        assert_eq!(
            reopened.get("pane-1").expect("pane-1").runtime_id,
            "mock-agent"
        );

        let removed = store.remove("pane-1").expect("remove");
        assert!(removed.is_some());
        assert!(store.remove("pane-1").expect("remove missing").is_none());
        assert_eq!(store.len(), 1);
        assert!(open_store(&temp).get("pane-1").is_none());
    }

    #[test]
    fn pinned_occupant_rejects_other_runtime() {
        let temp = TempDir::new().expect("tempdir");
        let mut store = open_store(&temp);
        store
            .upsert(meta("pane-1", "mock-agent").with_pinned(true))
            .expect("upsert pinned");

        assert_eq!(
            store
                .upsert(meta("pane-1", "other-agent"))
                .expect("rejected upsert"),
            UpsertOutcome::RejectedPinned
        );
        assert_eq!(
            store.get("pane-1").expect("pane-1").runtime_id,
            "mock-agent"
        );

        let mut updated = meta("pane-1", "mock-agent");
        updated.resume_argv = vec!["mock-agent".to_owned()];
        assert_eq!(
            store.upsert(updated).expect("same runtime update"),
            UpsertOutcome::Updated
        );
        assert!(store.get("pane-1").expect("pane-1").pinned);

        assert!(store.set_pinned("pane-1", false).expect("unpin"));
        assert_eq!(
            store
                .upsert(meta("pane-1", "other-agent"))
                .expect("replace after unpin"),
            UpsertOutcome::Updated
        );
    }

    #[test]
    fn invalid_meta_and_corrupt_file_fail_closed() {
        let temp = TempDir::new().expect("tempdir");
        let mut store = open_store(&temp);
        let error = store
            .upsert(meta("", "mock-agent"))
            .expect_err("empty pane");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        let path = store.path().to_path_buf();
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, b"{not json").expect("write corrupt");
        let error = RuntimeSessionStore::open(temp.path().join("data")).expect_err("corrupt");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn session_ref_can_be_updated_and_cleared() {
        let temp = TempDir::new().expect("tempdir");
        let mut store = open_store(&temp);
        store.upsert(meta("pane-1", "mock-agent")).expect("upsert");
        assert!(store
            .set_native_session_ref("pane-1", Some("ref-1".to_owned()))
            .expect("set ref"));
        assert_eq!(
            store
                .get("pane-1")
                .expect("pane-1")
                .native_session_ref
                .as_deref(),
            Some("ref-1")
        );
        assert!(store
            .set_native_session_ref("pane-1", None)
            .expect("clear ref"));
        assert!(store
            .get("pane-1")
            .expect("pane-1")
            .native_session_ref
            .is_none());
        assert!(!store
            .set_native_session_ref("missing", Some("ref".to_owned()))
            .expect("missing pane"));
    }

    fn resume_descriptor(kind: ResumeKind) -> AgentRuntimeDescriptor {
        serde_json::from_value(serde_json::json!({
            "id": "mock-agent",
            "detect": {"process_names": ["mock-agent"]},
            "launch": {"argv": ["mock-agent"], "cwd": "workspace"},
            "resume": {
                "kind": match kind { ResumeKind::Id => "id", ResumeKind::Path => "path" },
                "argv_template": ["mock-agent", "--resume", "{session_ref}", "--tag={session_ref}"]
            },
            "state_sources": ["screen", "process"],
            "capabilities": {
                "can_prompt": true,
                "can_approve": false,
                "can_resume": true,
                "can_stream_transcript": false
            }
        }))
        .expect("descriptor")
    }

    #[test]
    fn resume_template_is_expanded() {
        let descriptor = resume_descriptor(ResumeKind::Id);
        let meta = meta("pane-1", "mock-agent")
            .with_native_session_ref("abc-123")
            .with_pinned(true);
        let ResumeOutcome::Ready(plan) = plan_resume(&descriptor, &meta) else {
            panic!("expected ready resume");
        };
        assert_eq!(
            plan.argv,
            vec!["mock-agent", "--resume", "abc-123", "--tag=abc-123"]
        );
        assert_eq!(plan.cwd, PathBuf::from("C:/workspace"));
        assert!(plan.pinned);
        assert_eq!(plan.kind, ResumeKind::Id);
    }

    #[test]
    fn missing_invalid_and_mismatched_refs_keep_the_pane() {
        let temp = TempDir::new().expect("tempdir");
        let mut store = open_store(&temp);
        store.upsert(meta("pane-1", "mock-agent")).expect("upsert");
        let descriptor = resume_descriptor(ResumeKind::Id);

        let outcome = store
            .resume_for_pane(&descriptor, "pane-1")
            .expect("stored pane");
        assert_eq!(
            outcome.unavailable_reason(),
            Some(ResumeUnavailableReason::MissingSessionRef)
        );
        assert!(store.get("pane-1").is_some());

        store
            .set_native_session_ref("pane-1", Some("bad ref".to_owned()))
            .expect("set ref");
        let outcome = store
            .resume_for_pane(&descriptor, "pane-1")
            .expect("stored pane");
        assert_eq!(
            outcome.unavailable_reason(),
            Some(ResumeUnavailableReason::InvalidSessionRef)
        );
        assert!(store.get("pane-1").is_some());

        let mut mismatch = meta("pane-1", "other-agent");
        mismatch.native_session_ref = Some("abc".to_owned());
        assert_eq!(
            plan_resume(&descriptor, &mismatch).unavailable_reason(),
            Some(ResumeUnavailableReason::RuntimeMismatch)
        );

        assert!(store.resume_for_pane(&descriptor, "missing").is_none());
    }

    #[test]
    fn path_refs_reject_traversal_but_accept_normal_paths() {
        assert!(validate_session_ref(ResumeKind::Path, "sessions/abc.jsonl").is_ok());
        assert!(validate_session_ref(ResumeKind::Path, "C:/sessions/abc.jsonl").is_ok());
        assert_eq!(
            validate_session_ref(ResumeKind::Path, "../escape.jsonl"),
            Err("session path ref must not contain '..'")
        );
        assert_eq!(
            validate_session_ref(ResumeKind::Id, "bad ref"),
            Err("session id ref contains an unsupported character")
        );
        assert_eq!(
            validate_session_ref(ResumeKind::Id, ""),
            Err("session ref must not be empty")
        );
    }

    #[test]
    fn no_resume_support_is_unavailable() {
        let mut descriptor = resume_descriptor(ResumeKind::Id);
        descriptor.resume = None;
        descriptor.capabilities.can_resume = false;
        let meta = meta("pane-1", "mock-agent").with_native_session_ref("abc");
        assert_eq!(
            plan_resume(&descriptor, &meta).unavailable_reason(),
            Some(ResumeUnavailableReason::NoResumeSupport)
        );
    }
}

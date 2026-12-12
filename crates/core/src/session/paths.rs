//! On-disk layout for a WitCode data root and its sessions.
//!
//! The layout is defined by decision 0002 §4:
//!
//! ```text
//! <root>/
//!   witcode.db
//!   sessions/<session_id>/
//!     meta.json
//!     session.lock
//!     events/event-{seq:05d}-{id}.json
//!     events.jsonl
//!     artifacts/
//!     snapshots/
//! ```

use std::path::{Path, PathBuf};

use uuid::Uuid;

/// File name of the SQLite database inside the data root.
pub const DB_FILE_NAME: &str = "witcode.db";

/// Directory holding all session directories.
pub const SESSIONS_DIR_NAME: &str = "sessions";

/// Per-session metadata file.
pub const META_FILE_NAME: &str = "meta.json";

/// Per-session cross-process lock file.
pub const LOCK_FILE_NAME: &str = "session.lock";

/// Append-only JSONL mirror used for fast sequential replay.
pub const EVENTS_JSONL_FILE_NAME: &str = "events.jsonl";

/// Directory holding the event files (the source of truth).
pub const EVENTS_DIR_NAME: &str = "events";

/// Directory for large artifacts (used by later phases).
pub const ARTIFACTS_DIR_NAME: &str = "artifacts";

/// Directory for session snapshots (used by later phases).
pub const SNAPSHOTS_DIR_NAME: &str = "snapshots";

/// Persistent sequence watermark inside `events/` (e.g. `events/.seq`).
pub const SEQ_WATERMARK_FILE_NAME: &str = ".seq";

/// Returns `true` when `session_id` is a canonical lowercase hyphenated UUID.
///
/// P2/P4 use UUID-only session ids: the host generates `Uuid::now_v7()` and
/// stores `to_string()`. Enforcing the canonical form rejects Windows path
/// aliases such as `".. "`, `"..."`, `"a."`, trailing spaces/dots, device names
/// (`con`, `NUL.txt`), drive/stream separators and alternative UUID spellings
/// containing `:`/braces. Consequently `sessions/<id>` is always exactly one
/// normal path component below the sessions root.
pub fn is_valid_session_id(session_id: &str) -> bool {
    match Uuid::parse_str(session_id) {
        Ok(uuid) => uuid.hyphenated().to_string() == session_id,
        Err(_) => false,
    }
}

/// Paths belonging to one session below a data root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPaths {
    root: PathBuf,
    session_id: String,
}

impl SessionPaths {
    /// Creates the path set for `session_id` below `root`.
    ///
    /// This does not touch the filesystem and does not validate `session_id`;
    /// callers that accept untrusted input should use
    /// [`is_valid_session_id`] first (the store does this).
    pub fn new(root: impl Into<PathBuf>, session_id: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            session_id: session_id.into(),
        }
    }

    /// Data root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Session id this path set belongs to.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// `<root>/sessions`.
    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join(SESSIONS_DIR_NAME)
    }

    /// `<root>/witcode.db`.
    pub fn db_path(&self) -> PathBuf {
        self.root.join(DB_FILE_NAME)
    }

    /// `<root>/sessions/<session_id>`.
    pub fn session_dir(&self) -> PathBuf {
        self.sessions_dir().join(&self.session_id)
    }

    /// `<session_dir>/meta.json`.
    pub fn meta_path(&self) -> PathBuf {
        self.session_dir().join(META_FILE_NAME)
    }

    /// `<session_dir>/session.lock`.
    pub fn lock_path(&self) -> PathBuf {
        self.session_dir().join(LOCK_FILE_NAME)
    }

    /// `<session_dir>/events.jsonl`.
    pub fn events_jsonl(&self) -> PathBuf {
        self.session_dir().join(EVENTS_JSONL_FILE_NAME)
    }

    /// `<session_dir>/events`.
    pub fn events_dir(&self) -> PathBuf {
        self.session_dir().join(EVENTS_DIR_NAME)
    }

    /// `<session_dir>/events/.seq` (last durably allocated sequence number).
    pub fn seq_watermark_path(&self) -> PathBuf {
        self.events_dir().join(SEQ_WATERMARK_FILE_NAME)
    }

    /// `<session_dir>/artifacts`.
    pub fn artifacts_dir(&self) -> PathBuf {
        self.session_dir().join(ARTIFACTS_DIR_NAME)
    }

    /// `<session_dir>/snapshots`.
    pub fn snapshots_dir(&self) -> PathBuf {
        self.session_dir().join(SNAPSHOTS_DIR_NAME)
    }

    /// Path of the event file for `seq` and `event_id`.
    pub fn event_file(&self, seq: u64, event_id: &str) -> PathBuf {
        self.events_dir().join(event_file_name(seq, event_id))
    }

    /// Creates the full session directory tree (idempotent).
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(self.events_dir())?;
        std::fs::create_dir_all(self.artifacts_dir())?;
        std::fs::create_dir_all(self.snapshots_dir())?;
        Ok(())
    }
}

/// Builds the canonical event file name `event-{seq:05d}-{id}.json`.
pub fn event_file_name(seq: u64, event_id: &str) -> String {
    format!("event-{seq:05}-{event_id}.json")
}

/// Parses an event file name back into `(seq, event_id)`.
///
/// Returns `None` for names that do not follow the canonical format, including
/// temporary files and the JSONL mirror.
pub fn parse_event_file_name(name: &str) -> Option<(u64, &str)> {
    let rest = name.strip_prefix("event-")?;
    let (seq, id_and_ext) = rest.split_once('-')?;
    let seq: u64 = seq.parse().ok()?;
    let event_id = id_and_ext.strip_suffix(".json")?;
    if event_id.is_empty() {
        return None;
    }
    Some((seq, event_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_file_name_roundtrip() {
        let name = event_file_name(7, "0199c0f2-0000-7000-8000-000000000007");
        assert_eq!(
            name,
            "event-00007-0199c0f2-0000-7000-8000-000000000007.json"
        );
        assert_eq!(
            parse_event_file_name(&name),
            Some((7, "0199c0f2-0000-7000-8000-000000000007"))
        );
    }

    #[test]
    fn event_file_name_width_grows_beyond_five_digits() {
        let name = event_file_name(123_456, "abc");
        assert_eq!(name, "event-123456-abc.json");
        assert_eq!(parse_event_file_name(&name), Some((123_456, "abc")));
    }

    #[test]
    fn event_file_name_rejects_noncanonical_names() {
        assert_eq!(parse_event_file_name("events.jsonl"), None);
        assert_eq!(parse_event_file_name("event-abc-id.json"), None);
        assert_eq!(parse_event_file_name("event-00001.json"), None);
        assert_eq!(parse_event_file_name("event-00001-.json"), None);
        assert_eq!(parse_event_file_name(".event-00001-id.json.tmp"), None);
    }

    #[test]
    fn session_id_validation_rejects_traversal() {
        assert!(is_valid_session_id("0199c0f0-0000-7000-8000-0000000000aa"));
        assert!(!is_valid_session_id(""));
        assert!(!is_valid_session_id(".."));
        assert!(!is_valid_session_id("a/b"));
        assert!(!is_valid_session_id("a\\b"));
        assert!(!is_valid_session_id("C:evil"));
        assert!(!is_valid_session_id("con"));
        assert!(!is_valid_session_id("NUL.txt"));
    }

    #[test]
    fn session_id_validation_rejects_windows_aliases_and_noncanonical_uuids() {
        for alias in [
            ".. ", "...", "a.", "a ", "a. ", " .", "con", "CON", "aux ", "NUL.txt", "com1.", "a/b",
            "a//b", ".hidden", "a:b", "a*b",
        ] {
            assert!(
                !is_valid_session_id(alias),
                "alias {alias:?} must be rejected"
            );
        }

        // canonical UUID accepted; other spellings are rejected because they
        // contain characters that are unsafe as a path component.
        assert!(is_valid_session_id("0199c0f0-0000-7000-8000-0000000000aa"));
        assert!(!is_valid_session_id("0199C0F0-0000-7000-8000-0000000000AA"));
        assert!(!is_valid_session_id("0199c0f00000700080000000000000aa"));
        assert!(!is_valid_session_id(
            "urn:uuid:0199c0f0-0000-7000-8000-0000000000aa"
        ));
        assert!(!is_valid_session_id(
            "{0199c0f0-0000-7000-8000-0000000000aa}"
        ));
        assert!(!is_valid_session_id(
            "0199c0f0-0000-7000-8000-0000000000aa "
        ));
    }

    #[test]
    fn session_dir_stays_one_component_below_sessions_root() {
        let paths = SessionPaths::new("root", "0199c0f0-0000-7000-8000-0000000000aa");
        assert!(paths.session_dir().starts_with(paths.sessions_dir()));
        assert_eq!(
            paths.session_dir().components().count(),
            paths.sessions_dir().components().count() + 1
        );
    }

    #[test]
    fn layout_paths_match_contract() {
        let paths = SessionPaths::new("root", "sid");
        assert_eq!(paths.db_path(), PathBuf::from("root/witcode.db"));
        assert_eq!(paths.session_dir(), PathBuf::from("root/sessions/sid"));
        assert_eq!(
            paths.event_file(3, "id"),
            PathBuf::from("root/sessions/sid/events/event-00003-id.json")
        );
        assert_eq!(
            paths.events_jsonl(),
            PathBuf::from("root/sessions/sid/events.jsonl")
        );
        assert_eq!(
            paths.lock_path(),
            PathBuf::from("root/sessions/sid/session.lock")
        );
    }
}

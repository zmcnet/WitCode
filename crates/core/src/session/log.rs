//! Durable session event log: event files are the source of truth, `events.jsonl`
//! is a fast sequential mirror, and SQLite is a rebuildable index.
//!
//! Write order (decision 0002 §4, hardened by the P2 review):
//!
//! 1. per-session in-process mutex and cross-process `session.lock` (`fs2`)
//! 2. allocate `seq = max(persistent .seq watermark, cached file scan, sqlite max) + 1`
//! 3. write `events/event-{seq:05d}-{id}.json` (temp file + fsync + rename)
//! 4. atomically advance `events/.seq` (temp file + fsync + rename)
//! 5. append to `events.jsonl` and fsync
//! 6. insert into the SQLite index
//!
//! The watermark is updated inside the session lock and before the mirror or
//! index, so two processes sharing a data root cannot hand out the same `seq`
//! even when one process's in-memory cache and SQLite index are stale. A
//! failure at step 6 does not fail the append: the event is already durable in
//! the log, the index simply lags until [`SessionStore::rebuild_index`].
//!
//! Sequence numbers are never reused and duplicate event-file sequences are a
//! hard error (not a silent skip). A missing watermark falls back to scanning
//! the event files, so a crashed rename cannot make an existing event invisible
//! to the next writer.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, SecondsFormat, Utc};
use fs2::FileExt;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::events::Event;

use super::meta::{write_bytes_atomic, SessionMeta};
use super::paths::{is_valid_session_id, parse_event_file_name, SessionPaths};
use super::sqlite::{self, EventRow};
use super::StoreError;

#[cfg(test)]
thread_local! {
    /// Test-only failpoint: makes the SQLite insert fail without failing the append.
    static SQLITE_INSERT_FAILPOINT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn sqlite_insert_failpoint_active() -> bool {
    #[cfg(test)]
    {
        SQLITE_INSERT_FAILPOINT.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// A non-fatal problem detected while reading or rebuilding a session log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreWarning {
    /// Session the warning belongs to.
    pub session_id: String,
    /// Sequence number of the affected event, when known.
    pub seq: Option<u64>,
    /// File involved in the warning, when applicable.
    pub path: Option<PathBuf>,
    /// Human-readable reason.
    pub reason: String,
}

/// Opens the session store rooted at a WitCode data directory.
///
/// The root layout is `<root>/witcode.db` plus `<root>/sessions/<session_id>/`.
pub struct SessionStore {
    root: PathBuf,
    db: Mutex<rusqlite::Connection>,
    process_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    last_seqs: Mutex<HashMap<String, u64>>,
    warnings: Mutex<Vec<StoreWarning>>,
    activity_clock: Mutex<DateTime<Utc>>,
}

impl SessionStore {
    /// Opens (creating if needed) the store and its SQLite index.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let root = root.into();
        std::fs::create_dir_all(root.join(super::paths::SESSIONS_DIR_NAME))?;
        let conn = sqlite::open(&root.join(super::paths::DB_FILE_NAME))?;
        Ok(Self {
            root,
            db: Mutex::new(conn),
            process_locks: Mutex::new(HashMap::new()),
            last_seqs: Mutex::new(HashMap::new()),
            warnings: Mutex::new(Vec::new()),
            activity_clock: Mutex::new(Utc::now()),
        })
    }

    /// Data root this store was opened with.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Creates (or restores) a session directory, `meta.json` and its index row.
    ///
    /// This is idempotent: re-creating an existing session rewrites the metadata
    /// and upserts the index row without touching the event log.
    pub fn create_session(&self, meta: SessionMeta) -> Result<SessionMeta, StoreError> {
        validate_session_id(&meta.session_id)?;
        let paths = SessionPaths::new(&self.root, &meta.session_id);
        reject_symlink(&paths.session_dir())?;
        paths.ensure_dirs()?;
        reject_symlink(&paths.events_dir())?;
        reject_symlink(&paths.lock_path())?;
        reject_symlink(&paths.events_jsonl())?;
        open_lock_file(&paths)?;
        meta.save(&paths)?;
        let conn = lock_mutex(&self.db);
        sqlite::upsert_session(&conn, &meta)?;
        drop(conn);
        Ok(meta)
    }

    /// Appends one event to the session log.
    ///
    /// The incoming `seq` is ignored; the returned event carries the assigned
    /// sequence number. Only `domain = "session"` events may be appended.
    pub fn append(&self, event: Event) -> Result<Event, StoreError> {
        let mut value = serde_json::to_value(&event)?;
        validate_event_envelope(&value)?;

        let session_id = value
            .get("session_id")
            .and_then(Value::as_str)
            .ok_or_else(|| StoreError::InvalidEvent("event is missing session_id".to_owned()))?
            .to_owned();
        validate_session_id(&session_id)?;
        let domain = value
            .get("domain")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if domain != "session" {
            return Err(StoreError::NonSessionDomain(domain.to_owned()));
        }
        let event_id = value
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| is_safe_file_component(id))
            .ok_or_else(|| StoreError::InvalidEvent("event has an unusable id".to_owned()))?
            .to_owned();
        let kind = value
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty())
            .ok_or_else(|| StoreError::InvalidEvent("event is missing kind".to_owned()))?
            .to_owned();
        if value
            .get("payload")
            .is_some_and(|payload| !payload.is_object())
        {
            return Err(StoreError::InvalidEvent(
                "event payload must be a JSON object".to_owned(),
            ));
        }

        let paths = SessionPaths::new(&self.root, &session_id);
        reject_symlink(&paths.session_dir())?;
        if !paths.meta_path().is_file() {
            // Recover a missing meta file from the index, or reject the append
            // for a session that was never created.
            let recovered = {
                let conn = lock_mutex(&self.db);
                sqlite::load_session(&conn, &session_id)?
            };
            if let Some(meta) = recovered {
                paths.ensure_dirs()?;
                meta.save(&paths)?;
            } else {
                return Err(StoreError::SessionNotFound(session_id));
            }
        }

        let process_lock = self.process_lock(&session_id);
        let _process_guard = lock_mutex(&process_lock);
        let _file_lock = lock_session_file(&paths)?;
        reject_symlink(&paths.events_dir())?;
        reject_symlink(&paths.events_jsonl())?;
        reject_symlink(&paths.seq_watermark_path())?;

        let seq = self.next_seq(&session_id, &paths)?;
        value["seq"] = Value::from(seq);
        let assigned: Event = serde_json::from_value(value)?;
        let stored = serde_json::to_value(&assigned)?;
        let line = serde_json::to_vec(&stored)?;

        let event_path = paths.event_file(seq, &event_id);
        if let Err(err) = write_bytes_atomic(&event_path, &[line.as_slice(), b"\n"].concat()) {
            self.forget_seq(&session_id);
            return Err(StoreError::Io(err));
        }

        // The watermark is the cross-process allocator. Persist it before the
        // mirror/index so a stale cache or a failed SQLite insert can never
        // hand out this sequence number again. If the watermark cannot be
        // persisted, remove the unacknowledged event file and fail closed.
        if let Err(err) = persist_seq_watermark(&paths, seq) {
            let _ = std::fs::remove_file(&event_path);
            self.forget_seq(&session_id);
            return Err(err);
        }
        self.remember_seq(&session_id, seq);

        if let Err(err) = append_jsonl(&paths.events_jsonl(), &line) {
            // The event file and watermark are already durable; force the next
            // append to re-read them instead of trusting a partially advanced
            // in-memory cache.
            self.forget_seq(&session_id);
            return Err(err);
        }

        let payload_json = stored
            .get("payload")
            .map_or_else(|| "{}".to_owned(), Value::to_string);
        let row = EventRow {
            session_id: &session_id,
            seq,
            event_id: &event_id,
            ts: stored.get("ts").and_then(Value::as_str).unwrap_or_default(),
            domain: "session",
            kind: &kind,
            agent_id: stored.get("agent_id").and_then(Value::as_str),
            turn_id: stored.get("turn_id").and_then(Value::as_str),
            step_id: stored.get("step_id").and_then(Value::as_str),
            payload_json: &payload_json,
        };
        let insert_result = {
            let conn = lock_mutex(&self.db);
            if sqlite_insert_failpoint_active() {
                Err(StoreError::Io(std::io::Error::other(
                    "test failpoint: sqlite insert skipped",
                )))
            } else {
                sqlite::insert_event(&conn, &row)
            }
        };
        if let Err(err) = insert_result {
            // SQLite is an index; the log is already durable. Rebuild repairs it.
            self.push_warning(StoreWarning {
                session_id: session_id.clone(),
                seq: Some(seq),
                path: Some(event_path),
                reason: format!("sqlite index insert failed (rebuild required): {err}"),
            });
        }

        // The event is durable: refresh `meta.updated_at` (and the index copy)
        // so session listing reflects the most recent activity. A metadata
        // failure must not fail an append that already succeeded.
        self.touch_session_meta(&session_id, &paths);

        Ok(assigned)
    }

    /// Advances `meta.updated_at` by at least one microsecond.
    ///
    /// The store-wide clock guarantees strictly increasing timestamps even when
    /// the OS clock has coarse granularity, so `list_sessions` has a stable
    /// most-recent-first order for appends within this process.
    fn touch_session_meta(&self, session_id: &str, paths: &SessionPaths) {
        let result = (|| -> Result<(), StoreError> {
            let mut meta = SessionMeta::load(paths)?;
            let now = Utc::now();
            let next = {
                let mut clock = lock_mutex(&self.activity_clock);
                let candidate = now
                    .max(meta.updated_at + chrono::Duration::microseconds(1))
                    .max(*clock + chrono::Duration::microseconds(1));
                *clock = candidate;
                candidate
            };
            meta.updated_at = next;
            meta.save(paths)?;
            let conn = lock_mutex(&self.db);
            sqlite::upsert_session(&conn, &meta)?;
            Ok(())
        })();

        if let Err(err) = result {
            self.push_warning(StoreWarning {
                session_id: session_id.to_owned(),
                seq: None,
                path: Some(paths.meta_path()),
                reason: format!("session meta touch failed: {err}"),
            });
        }
    }

    /// Reads all events of a session in ascending `seq` order.
    ///
    /// `events.jsonl` is used when it is complete and consistent; otherwise the
    /// event files are scanned. Corrupt or missing event files produce in-memory
    /// `store/corrupted` placeholder events and warnings; they are never written
    /// back to the log.
    pub fn read_all(&self, session_id: &str) -> Result<Vec<Event>, StoreError> {
        self.read_filtered(session_id, None)
    }

    /// Reads events with `from <= seq <= to` (inclusive).
    ///
    /// `from = 0` is treated as 1. Returns an empty vector when `from > to`.
    pub fn read_range(
        &self,
        session_id: &str,
        from: u64,
        to: u64,
    ) -> Result<Vec<Event>, StoreError> {
        let from = from.max(1);
        if from > to {
            return Ok(Vec::new());
        }
        self.read_filtered(session_id, Some((from, to)))
    }

    /// Highest sequence number known for a session (0 when it has no events).
    ///
    /// The event files are authoritative; the SQLite index is used only when it
    /// is ahead of them.
    pub fn last_seq(&self, session_id: &str) -> Result<u64, StoreError> {
        validate_session_id(session_id)?;
        let paths = SessionPaths::new(&self.root, session_id);
        reject_symlink(&paths.session_dir())?;
        if !paths.session_dir().is_dir() {
            return Err(StoreError::SessionNotFound(session_id.to_owned()));
        }
        let files = scan_event_files(&paths)?;
        let file_max = files.last().map_or(0, |(seq, _)| *seq);
        if file_max == 0 {
            ensure_not_mirror_only(&paths)?;
        }
        let watermark = read_seq_watermark(&paths)?;
        let db_max = {
            let conn = lock_mutex(&self.db);
            sqlite::max_seq(&conn, session_id)?
        };
        Ok(file_max.max(db_max).max(watermark))
    }

    /// Lists sessions from the SQLite index, most recently active first.
    pub fn list_sessions(&self) -> Result<Vec<SessionMeta>, StoreError> {
        let conn = lock_mutex(&self.db);
        let mut sessions = sqlite::list_sessions(&conn)?;
        // `updated_at` is refreshed by every successful append, so this is the
        // real "last activity" order; the id breaks exact timestamp ties.
        sessions.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.session_id.cmp(&right.session_id))
        });
        Ok(sessions)
    }

    /// Rebuilds `events.jsonl` and the SQLite index from the event files.
    ///
    /// Valid events are indexed and mirrored; corrupt files are skipped with a
    /// warning (their sequence numbers stay reserved so no subsequent append
    /// reuses them). Returns the number of indexed events.
    pub fn rebuild_index(&self, session_id: &str) -> Result<u64, StoreError> {
        validate_session_id(session_id)?;
        let paths = SessionPaths::new(&self.root, session_id);
        reject_symlink(&paths.session_dir())?;
        if !paths.session_dir().is_dir() {
            return Err(StoreError::SessionNotFound(session_id.to_owned()));
        }

        let process_lock = self.process_lock(session_id);
        let _process_guard = lock_mutex(&process_lock);
        let _file_lock = lock_session_file(&paths)?;

        let meta = match SessionMeta::load(&paths) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let conn = lock_mutex(&self.db);
                match sqlite::load_session(&conn, session_id)? {
                    Some(meta) => {
                        meta.save(&paths)?;
                        meta
                    }
                    None => return Err(StoreError::SessionNotFound(session_id.to_owned())),
                }
            }
            Err(err) => return Err(StoreError::Io(err)),
        };

        let files = scan_event_files(&paths)?;
        if files.is_empty() {
            // Never let rebuild silently erase a mirror that still holds the
            // only copy of the history (P1-5).
            ensure_not_mirror_only(&paths)?;
        }
        // Read/validate the watermark before mutating the mirror or index so a
        // corrupt watermark fails closed without a partial rebuild.
        let previous_watermark = read_seq_watermark(&paths)?;
        let mut valid: Vec<(u64, String, Event)> = Vec::new();
        for (seq, path) in &files {
            match load_event_file(path, *seq, session_id) {
                Ok(event) => {
                    let line = serde_json::to_string(&event)?;
                    valid.push((*seq, line, event));
                }
                Err(reason) => {
                    self.push_warning(StoreWarning {
                        session_id: session_id.to_owned(),
                        seq: Some(*seq),
                        path: Some(path.clone()),
                        reason,
                    });
                }
            }
        }

        let mut jsonl = Vec::new();
        for (_, line, _) in &valid {
            jsonl.extend_from_slice(line.as_bytes());
            jsonl.push(b'\n');
        }
        write_bytes_atomic(&paths.events_jsonl(), &jsonl)?;

        {
            let mut conn = lock_mutex(&self.db);
            let tx = conn.transaction()?;
            sqlite::upsert_session(&tx, &meta)?;
            sqlite::clear_events(&tx, session_id)?;
            for (seq, _, event) in &valid {
                let stored = serde_json::to_value(event)?;
                let event_id = stored.get("id").and_then(Value::as_str).unwrap_or_default();
                let payload_json = stored
                    .get("payload")
                    .map_or_else(|| "{}".to_owned(), Value::to_string);
                let row = EventRow {
                    session_id,
                    seq: *seq,
                    event_id,
                    ts: stored.get("ts").and_then(Value::as_str).unwrap_or_default(),
                    domain: "session",
                    kind: stored
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    agent_id: stored.get("agent_id").and_then(Value::as_str),
                    turn_id: stored.get("turn_id").and_then(Value::as_str),
                    step_id: stored.get("step_id").and_then(Value::as_str),
                    payload_json: &payload_json,
                };
                sqlite::insert_event(&tx, &row)?;
            }
            tx.commit()?;
        }

        let file_max = files.last().map_or(0, |(seq, _)| *seq);
        // The watermark must never move backwards: a rebuild may legitimately
        // see fewer files than were previously allocated (corrupt/missing),
        // and reusing those numbers would create duplicate seq values.
        persist_seq_watermark(&paths, previous_watermark.max(file_max))?;
        self.set_seq(session_id, file_max);
        Ok(valid.len() as u64)
    }

    /// Drains accumulated non-fatal warnings.
    pub fn take_warnings(&self) -> Vec<StoreWarning> {
        let mut warnings = lock_mutex(&self.warnings);
        std::mem::take(&mut *warnings)
    }

    fn read_filtered(
        &self,
        session_id: &str,
        range: Option<(u64, u64)>,
    ) -> Result<Vec<Event>, StoreError> {
        validate_session_id(session_id)?;
        let paths = SessionPaths::new(&self.root, session_id);
        reject_symlink(&paths.session_dir())?;
        if !paths.session_dir().is_dir() {
            return Err(StoreError::SessionNotFound(session_id.to_owned()));
        }
        let files = scan_event_files(&paths)?;
        if files.is_empty() {
            return read_empty_event_dir(&paths, range);
        }
        if let Some(events) = self.try_read_jsonl(session_id, &paths, &files, range)? {
            return Ok(events);
        }
        self.read_event_files(session_id, &files, range)
    }

    /// Fast path: parse the JSONL mirror and accept it only when it covers
    /// exactly the same `(seq, event id)` pairs as the event files.
    ///
    /// Reading is byte-wise so a mirror truncated in the middle of a multi-byte
    /// UTF-8 sequence falls back to the event files instead of turning into an
    /// I/O error (P1-3). Any unparseable line also falls back.
    fn try_read_jsonl(
        &self,
        session_id: &str,
        paths: &SessionPaths,
        files: &[(u64, PathBuf)],
        range: Option<(u64, u64)>,
    ) -> Result<Option<Vec<Event>>, StoreError> {
        let bytes = match read_file_bytes(&paths.events_jsonl())? {
            Some(bytes) => bytes,
            None => return Ok(None),
        };
        if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(None);
        }
        let events = match parse_mirror(&bytes, session_id) {
            Ok(events) => events,
            Err(_) => return Ok(None),
        };

        if events.len() != files.len() {
            return Ok(None);
        }
        for ((seq, event_id, _), (file_seq, path)) in events.iter().zip(files) {
            if seq != file_seq {
                return Ok(None);
            }
            let file_id = path
                .file_name()
                .map(|name| name.to_string_lossy())
                .and_then(|name| parse_event_file_name(&name).map(|(_, id)| id.to_owned()));
            if file_id.as_deref() != Some(event_id.as_str()) {
                return Ok(None);
            }
        }

        let selected = match range {
            Some((from, to)) => events
                .into_iter()
                .filter(|(seq, _, _)| *seq >= from && *seq <= to)
                .map(|(_, _, event)| event)
                .collect(),
            None => events.into_iter().map(|(_, _, event)| event).collect(),
        };
        Ok(Some(selected))
    }

    /// Slow path: scan event files, bridging missing files and replacing corrupt
    /// files with in-memory `store/corrupted` placeholders.
    fn read_event_files(
        &self,
        session_id: &str,
        files: &[(u64, PathBuf)],
        range: Option<(u64, u64)>,
    ) -> Result<Vec<Event>, StoreError> {
        let mut events = Vec::new();
        let mut expected = 1u64;

        for (seq, path) in files {
            if *seq == 0 || *seq < expected {
                // `scan_event_files` already rejects duplicate sequences; this
                // is the remaining corruption/ordering case. Never skip it
                // silently: a duplicate would corrupt replay and the index.
                return Err(StoreError::CorruptLog(format!(
                    "event file {} is out of order (seq {seq}, expected at least {expected})",
                    path.display()
                )));
            }
            while expected < *seq {
                self.push_placeholder(
                    &mut events,
                    session_id,
                    expected,
                    None,
                    range,
                    "missing event file",
                );
                expected += 1;
            }
            match load_event_file(path, *seq, session_id) {
                Ok(event) => {
                    if in_range(*seq, range) {
                        events.push(event);
                    }
                }
                Err(reason) => {
                    self.push_placeholder(
                        &mut events,
                        session_id,
                        *seq,
                        Some(path.clone()),
                        range,
                        &reason,
                    );
                }
            }
            expected = *seq + 1;
        }
        Ok(events)
    }

    fn push_placeholder(
        &self,
        events: &mut Vec<Event>,
        session_id: &str,
        seq: u64,
        path: Option<PathBuf>,
        range: Option<(u64, u64)>,
        reason: &str,
    ) {
        self.push_warning(StoreWarning {
            session_id: session_id.to_owned(),
            seq: Some(seq),
            path: path.clone(),
            reason: reason.to_owned(),
        });
        if !in_range(seq, range) {
            return;
        }
        if let Some(event) = placeholder_event(
            session_id,
            seq,
            path.as_deref().map(|path| path.display().to_string()),
            reason,
        ) {
            events.push(event);
        }
    }

    fn next_seq(&self, session_id: &str, paths: &SessionPaths) -> Result<u64, StoreError> {
        let cached = self.cached_seq(session_id, paths)?;
        if cached == 0 {
            // An empty event directory with a non-empty mirror is a lost
            // source-of-truth log, not a fresh session. Allocating seq 1 here
            // would overwrite/branch the surviving history.
            ensure_not_mirror_only(paths)?;
        }
        let watermark = read_seq_watermark(paths)?;
        let db_max = {
            let conn = lock_mutex(&self.db);
            sqlite::max_seq(&conn, session_id)?
        };
        Ok(cached.max(db_max).max(watermark) + 1)
    }

    fn cached_seq(&self, session_id: &str, paths: &SessionPaths) -> Result<u64, StoreError> {
        if let Some(seq) = lock_mutex(&self.last_seqs).get(session_id).copied() {
            return Ok(seq);
        }
        let scanned = scan_event_files(paths)?.last().map_or(0, |(seq, _)| *seq);
        let mut cache = lock_mutex(&self.last_seqs);
        let entry = cache.entry(session_id.to_owned()).or_insert(scanned);
        Ok(*entry)
    }

    fn remember_seq(&self, session_id: &str, seq: u64) {
        let mut cache = lock_mutex(&self.last_seqs);
        let entry = cache.entry(session_id.to_owned()).or_insert(0);
        *entry = (*entry).max(seq);
    }

    /// Drops the cached value after a failed append so the next call re-reads
    /// the durable event files/watermark instead of trusting a partial update.
    fn forget_seq(&self, session_id: &str) {
        lock_mutex(&self.last_seqs).remove(session_id);
    }

    fn set_seq(&self, session_id: &str, seq: u64) {
        lock_mutex(&self.last_seqs).insert(session_id.to_owned(), seq);
    }

    fn process_lock(&self, session_id: &str) -> Arc<Mutex<()>> {
        let mut locks = lock_mutex(&self.process_locks);
        locks
            .entry(session_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn push_warning(&self, warning: StoreWarning) {
        eprintln!(
            "witcode-core session warning: session={} seq={:?} path={:?}: {}",
            warning.session_id, warning.seq, warning.path, warning.reason
        );
        lock_mutex(&self.warnings).push(warning);
    }
}

/// Locks a mutex, recovering the guard if a previous holder panicked.
fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Rejects symlinked session paths before they are followed.
///
/// This is a best-effort check (a race can still swap a path), but it blocks
/// the realistic attack of pre-creating `session.lock`, `events.jsonl`, or the
/// session directory as a link. On Windows, Rust reports symlinks via
/// `FileType::is_symlink`; directory junctions are reparse points that may not
/// be reported as symlinks on every Rust/Windows version, so a junction is a
/// documented residual risk rather than a guaranteed rejection.
fn reject_symlink(path: &Path) -> Result<(), StoreError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(StoreError::UnsafePath(path.to_path_buf()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StoreError::Io(err)),
    }
}

fn read_file_bytes(path: &Path) -> Result<Option<Vec<u8>>, StoreError> {
    reject_symlink(path)?;
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(StoreError::Io(err)),
    }
}

fn read_seq_watermark(paths: &SessionPaths) -> Result<u64, StoreError> {
    let Some(bytes) = read_file_bytes(&paths.seq_watermark_path())? else {
        return Ok(0);
    };
    let raw = std::str::from_utf8(&bytes).map_err(|err| {
        StoreError::CorruptLog(format!(
            "sequence watermark {} is not UTF-8: {err}",
            paths.seq_watermark_path().display()
        ))
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    trimmed.parse::<u64>().map_err(|err| {
        StoreError::CorruptLog(format!(
            "invalid sequence watermark {:?} in {}: {err}",
            trimmed,
            paths.seq_watermark_path().display()
        ))
    })
}

fn persist_seq_watermark(paths: &SessionPaths, seq: u64) -> Result<(), StoreError> {
    let path = paths.seq_watermark_path();
    reject_symlink(&path)?;
    write_bytes_atomic(&path, format!("{seq}\n").as_bytes())?;
    Ok(())
}

/// Parses the JSONL mirror byte-wise. Every line must be valid UTF-8 JSON with
/// a contiguous `seq` starting at 1 and the expected envelope fields.
fn parse_mirror(bytes: &[u8], session_id: &str) -> Result<Vec<(u64, String, Event)>, String> {
    let mut end = bytes.len();
    if end > 0 && bytes[end - 1] == b'\n' {
        end -= 1;
    }
    let body = &bytes[..end];
    if body.is_empty() {
        return Ok(Vec::new());
    }

    let mut events = Vec::new();
    for (index, line) in body.split(|byte| *byte == b'\n').enumerate() {
        let line_number = index + 1;
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Err(format!("blank line {line_number}"));
        }
        let text = std::str::from_utf8(line)
            .map_err(|err| format!("line {line_number} is not valid UTF-8: {err}"))?;
        let value: Value = serde_json::from_str(text)
            .map_err(|err| format!("line {line_number} is not valid JSON: {err}"))?;
        let seq = value
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("line {line_number} has no seq"))?;
        if seq != line_number as u64 {
            return Err(format!(
                "line {line_number} has seq {seq}, expected {line_number}"
            ));
        }
        if value.get("version").and_then(Value::as_u64) != Some(1)
            || value.get("domain").and_then(Value::as_str) != Some("session")
            || value.get("session_id").and_then(Value::as_str) != Some(session_id)
        {
            return Err(format!("line {line_number} has an invalid envelope"));
        }
        let event_id = value
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("line {line_number} has no event id"))?
            .to_owned();
        let event: Event = serde_json::from_value(value)
            .map_err(|err| format!("line {line_number} is not a valid event: {err}"))?;
        events.push((seq, event_id, event));
    }
    Ok(events)
}

/// Reads a session whose `events/` directory contains no event files.
///
/// A fresh/empty session is still `Ok(empty)`. A non-empty mirror without event
/// files is *not* rescued: event files are the source of truth, and silently
/// returning either the mirror or an empty vector would hide (or later erase)
/// the surviving history (P1-4/P1-5).
fn read_empty_event_dir(
    paths: &SessionPaths,
    _range: Option<(u64, u64)>,
) -> Result<Vec<Event>, StoreError> {
    let Some(bytes) = read_file_bytes(&paths.events_jsonl())? else {
        return Ok(Vec::new());
    };
    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(Vec::new());
    }
    match parse_mirror(&bytes, paths.session_id()) {
        Ok(events) if events.is_empty() => Ok(Vec::new()),
        Ok(events) => Err(StoreError::CorruptLog(format!(
            "session {} has no event files but events.jsonl contains {} event(s); \
             event files are the source of truth, refusing mirror-only history",
            paths.session_id(),
            events.len()
        ))),
        Err(reason) => Err(StoreError::CorruptLog(format!(
            "session {} has no event files and events.jsonl is unreadable ({reason}); \
             refusing to report an empty history",
            paths.session_id()
        ))),
    }
}

/// Rejects a mirror-only session: event files missing/empty while
/// `events.jsonl` still contains bytes. Used by append/last_seq/rebuild so the
/// history cannot be silently overwritten or reported as empty.
fn ensure_not_mirror_only(paths: &SessionPaths) -> Result<(), StoreError> {
    let Some(bytes) = read_file_bytes(&paths.events_jsonl())? else {
        return Ok(());
    };
    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(());
    }
    Err(StoreError::CorruptLog(format!(
        "session {} has events.jsonl history but no event files; \
         event files are the source of truth (restore them or remove the mirror explicitly)",
        paths.session_id()
    )))
}

fn validate_session_id(session_id: &str) -> Result<(), StoreError> {
    if is_valid_session_id(session_id) {
        Ok(())
    } else {
        Err(StoreError::InvalidSessionId(session_id.to_owned()))
    }
}

fn validate_event_envelope(value: &Value) -> Result<(), StoreError> {
    let version = value.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version != 1 {
        return Err(StoreError::UnsupportedEventVersion(
            u32::try_from(version).unwrap_or(u32::MAX),
        ));
    }
    Ok(())
}

fn is_safe_file_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        && value != "."
        && value != ".."
}

fn in_range(seq: u64, range: Option<(u64, u64)>) -> bool {
    match range {
        Some((from, to)) => (from..=to).contains(&seq),
        None => true,
    }
}

fn open_lock_file(paths: &SessionPaths) -> Result<File, StoreError> {
    reject_symlink(&paths.lock_path())?;
    Ok(OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(paths.lock_path())?)
}

fn lock_session_file(paths: &SessionPaths) -> Result<File, StoreError> {
    let file = open_lock_file(paths)?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(file),
        Err(err) if is_lock_contention(&err) => Err(StoreError::Locked),
        Err(err) => Err(StoreError::Io(err)),
    }
}

fn is_lock_contention(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::WouldBlock {
        return true;
    }
    // Windows: ERROR_LOCK_VIOLATION (33); Unix: EWOULDBLOCK/EAGAIN (11).
    matches!(err.raw_os_error(), Some(11) | Some(33))
}

fn append_jsonl(path: &Path, line: &[u8]) -> Result<(), StoreError> {
    reject_symlink(path)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

/// Lists canonical event files sorted by sequence number.
///
/// Duplicate sequences and symlinked entries are hard errors: silently
/// skipping either would let replay hide or fork history.
fn scan_event_files(paths: &SessionPaths) -> Result<Vec<(u64, PathBuf)>, StoreError> {
    reject_symlink(&paths.events_dir())?;
    let dir = match std::fs::read_dir(paths.events_dir()) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(StoreError::Io(err)),
    };
    let mut files = Vec::new();
    for entry in dir {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(StoreError::UnsafePath(entry.path()));
        }
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some((seq, _)) = parse_event_file_name(&name) {
            files.push((seq, entry.path()));
        }
    }
    files.sort_by_key(|(seq, _)| *seq);
    for pair in files.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(StoreError::DuplicateEventSeq {
                seq: pair[0].0,
                first: pair[0].1.clone(),
                second: pair[1].1.clone(),
            });
        }
    }
    Ok(files)
}

/// Parses and validates one event file. The error string is used as warning text.
fn load_event_file(path: &Path, expected_seq: u64, session_id: &str) -> Result<Event, String> {
    let raw = std::fs::read(path)
        .map_err(|err| format!("cannot read event file {}: {err}", path.display()))?;
    let value: Value = serde_json::from_slice(&raw)
        .map_err(|err| format!("invalid JSON in {}: {err}", path.display()))?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("unsupported event version".to_owned());
    }
    if value.get("seq").and_then(Value::as_u64) != Some(expected_seq) {
        return Err(format!(
            "event seq does not match file name (expected {expected_seq})"
        ));
    }
    if value.get("session_id").and_then(Value::as_str) != Some(session_id) {
        return Err("event session_id does not match session directory".to_owned());
    }
    if value.get("domain").and_then(Value::as_str) != Some("session") {
        return Err("non-session domain stored in session log".to_owned());
    }
    serde_json::from_value(value).map_err(|err| format!("invalid event envelope: {err}"))
}

/// Builds an in-memory-only `store/corrupted` event. Never persisted.
fn placeholder_event(
    session_id: &str,
    seq: u64,
    path: Option<String>,
    reason: &str,
) -> Option<Event> {
    let value = json!({
        "version": 1,
        "id": Uuid::now_v7().to_string(),
        "session_id": session_id,
        "seq": seq,
        "ts": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "domain": "agent",
        "kind": "store/corrupted",
        "agent_id": null,
        "turn_id": null,
        "step_id": null,
        "payload": {
            "path": path,
            "reason": reason
        }
    });
    serde_json::from_value(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::meta::SessionStatus;
    use crate::session::paths::event_file_name;
    use fs2::FileExt;
    use serde_json::json;
    use std::io::Read;
    use std::sync::Arc;
    use tempfile::TempDir;

    fn make_event(session_id: &str, kind: &str, payload: Value) -> Event {
        event_with_domain(session_id, kind, payload, "session")
    }

    fn event_with_domain(session_id: &str, kind: &str, payload: Value, domain: &str) -> Event {
        serde_json::from_value(json!({
            "version": 1,
            "id": Uuid::now_v7().to_string(),
            "session_id": session_id,
            "seq": 0,
            "ts": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            "domain": domain,
            "kind": kind,
            "agent_id": null,
            "turn_id": null,
            "step_id": null,
            "payload": payload
        }))
        .expect("test event envelope must match the events contract")
    }

    fn seq_of(event: &Event) -> u64 {
        serde_json::to_value(event).unwrap()["seq"]
            .as_u64()
            .unwrap()
    }

    fn kind_of(event: &Event) -> String {
        serde_json::to_value(event).unwrap()["kind"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    struct Fixture {
        dir: TempDir,
        store: SessionStore,
        session_id: String,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let session_id = "0199c0f0-0000-7000-8000-0000000000aa".to_owned();
        let mut meta = SessionMeta::new(&session_id, "wk", "/workspace");
        meta.profile_id = Some("default".to_owned());
        store.create_session(meta).unwrap();
        Fixture {
            dir,
            store,
            session_id,
        }
    }

    #[test]
    fn append_assigns_seq_and_writes_all_three_layers() {
        let fx = fixture();
        let first = fx
            .store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "hi"}),
            ))
            .unwrap();
        let second = fx
            .store
            .append(make_event(
                &fx.session_id,
                "turn/started",
                json!({"run_count": 1}),
            ))
            .unwrap();
        assert_eq!(seq_of(&first), 1);
        assert_eq!(seq_of(&second), 2);
        assert_eq!(kind_of(&first), "message/user");

        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        assert!(paths.events_jsonl().is_file());
        let jsonl = std::fs::read_to_string(paths.events_jsonl()).unwrap();
        assert_eq!(jsonl.lines().count(), 2);
        let files: Vec<_> = std::fs::read_dir(paths.events_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("event-"))
            .collect();
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|name| name.starts_with("event-00001-")));
        assert!(files.iter().any(|name| name.starts_with("event-00002-")));
        assert_eq!(
            std::fs::read_to_string(paths.seq_watermark_path()).unwrap(),
            "2\n"
        );

        let events = fx.store.read_all(&fx.session_id).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(seq_of(&events[0]), 1);
        assert_eq!(seq_of(&events[1]), 2);
        assert_eq!(fx.store.last_seq(&fx.session_id).unwrap(), 2);
    }

    #[test]
    fn seq_is_monotonic_and_input_seq_is_ignored() {
        let fx = fixture();
        let mut last = 0;
        for index in 0..25 {
            let mut value = serde_json::to_value(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": index.to_string()}),
            ))
            .unwrap();
            value["seq"] = json!(999);
            let event: Event = serde_json::from_value(value).unwrap();
            let stored = fx.store.append(event).unwrap();
            assert_eq!(seq_of(&stored), index + 1);
            last = seq_of(&stored);
        }
        assert_eq!(last, 25);
        let events = fx.store.read_all(&fx.session_id).unwrap();
        assert_eq!(events.len(), 25);
        let seqs: Vec<u64> = events.iter().map(seq_of).collect();
        assert_eq!(seqs, (1..=25).collect::<Vec<_>>());
    }

    #[test]
    fn reopen_reads_the_same_log() {
        let fx = fixture();
        for index in 0..5 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": index.to_string()}),
                ))
                .unwrap();
        }
        let before: Vec<Value> = fx
            .store
            .read_all(&fx.session_id)
            .unwrap()
            .iter()
            .map(|event| serde_json::to_value(event).unwrap())
            .collect();
        drop(fx.store);

        let reopened = SessionStore::open(fx.dir.path()).unwrap();
        let after: Vec<Value> = reopened
            .read_all(&fx.session_id)
            .unwrap()
            .iter()
            .map(|event| serde_json::to_value(event).unwrap())
            .collect();
        assert_eq!(before, after);
        assert_eq!(reopened.last_seq(&fx.session_id).unwrap(), 5);
        assert_eq!(reopened.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn range_read_is_inclusive_and_bounded() {
        let fx = fixture();
        for index in 0..10 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": index.to_string()}),
                ))
                .unwrap();
        }
        let selected = fx.store.read_range(&fx.session_id, 3, 5).unwrap();
        assert_eq!(
            selected.iter().map(seq_of).collect::<Vec<_>>(),
            vec![3, 4, 5]
        );
        assert!(fx
            .store
            .read_range(&fx.session_id, 6, 5)
            .unwrap()
            .is_empty());
        assert_eq!(fx.store.read_range(&fx.session_id, 0, 2).unwrap().len(), 2);
    }

    #[test]
    fn deleting_sqlite_index_can_be_rebuilt_from_event_files() {
        let fx = fixture();
        for index in 0..4 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": index.to_string()}),
                ))
                .unwrap();
        }
        drop(fx.store);
        for suffix in ["", "-wal", "-shm"] {
            let path = fx
                .dir
                .path()
                .join(format!("{}{suffix}", super::super::paths::DB_FILE_NAME));
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => panic!("remove {}: {err}", path.display()),
            }
        }

        let reopened = SessionStore::open(fx.dir.path()).unwrap();
        assert!(reopened.list_sessions().unwrap().is_empty());
        let indexed = reopened.rebuild_index(&fx.session_id).unwrap();
        assert_eq!(indexed, 4);
        assert_eq!(reopened.list_sessions().unwrap().len(), 1);
        assert_eq!(reopened.read_all(&fx.session_id).unwrap().len(), 4);
        assert_eq!(reopened.last_seq(&fx.session_id).unwrap(), 4);
    }

    #[test]
    fn truncated_jsonl_falls_back_to_event_files() {
        let fx = fixture();
        for index in 0..5 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": index.to_string()}),
                ))
                .unwrap();
        }
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let content = std::fs::read_to_string(paths.events_jsonl()).unwrap();
        let cut = content
            .match_indices('\n')
            .nth(1)
            .map(|(offset, _)| offset + 10)
            .unwrap();
        let file = OpenOptions::new()
            .write(true)
            .open(paths.events_jsonl())
            .unwrap();
        file.set_len(cut as u64).unwrap();
        drop(file);

        let events = fx.store.read_all(&fx.session_id).unwrap();
        assert_eq!(events.len(), 5);
        assert_eq!(
            events.iter().map(seq_of).collect::<Vec<_>>(),
            (1..=5).collect::<Vec<_>>()
        );
        assert!(fx.store.take_warnings().is_empty());
    }

    #[test]
    fn corrupt_event_file_is_skipped_with_in_memory_placeholder() {
        let fx = fixture();
        for index in 0..4 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": index.to_string()}),
                ))
                .unwrap();
        }
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let corrupt_seq = 2;
        let files = scan_event_files(&paths).unwrap();
        let corrupt_path = files
            .iter()
            .find(|(seq, _)| *seq == corrupt_seq)
            .map(|(_, path)| path.clone())
            .unwrap();
        std::fs::write(&corrupt_path, b"{ this is not json").unwrap();
        // Force the slow path so the corrupt source file is inspected.
        OpenOptions::new()
            .write(true)
            .open(paths.events_jsonl())
            .unwrap()
            .set_len(0)
            .unwrap();

        let events = fx.store.read_all(&fx.session_id).unwrap();
        assert_eq!(events.len(), 4, "placeholder keeps the sequence complete");
        assert_eq!(kind_of(&events[1]), "store/corrupted");
        assert_eq!(seq_of(&events[1]), corrupt_seq);
        assert_eq!(seq_of(&events[2]), 3);
        assert_eq!(seq_of(&events[3]), 4);
        let warnings = fx.store.take_warnings();
        assert!(warnings
            .iter()
            .any(|warning| warning.seq == Some(corrupt_seq)));

        // The placeholder must not have been written back to the source of truth.
        let raw = std::fs::read(&corrupt_path).unwrap();
        assert_eq!(raw, b"{ this is not json");
    }

    #[test]
    fn missing_event_file_is_bridged() {
        let fx = fixture();
        for index in 0..3 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": index.to_string()}),
                ))
                .unwrap();
        }
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let files = scan_event_files(&paths).unwrap();
        std::fs::remove_file(&files[1].1).unwrap();
        OpenOptions::new()
            .write(true)
            .open(paths.events_jsonl())
            .unwrap()
            .set_len(0)
            .unwrap();

        let events = fx.store.read_all(&fx.session_id).unwrap();
        assert_eq!(events.iter().map(seq_of).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(kind_of(&events[1]), "store/corrupted");
    }

    #[test]
    fn concurrent_appends_are_serialized() {
        let fx = fixture();
        let store = Arc::new(fx.store);
        let session_id = fx.session_id.clone();
        let mut handles = Vec::new();
        for worker in 0..8 {
            let store = Arc::clone(&store);
            let session_id = session_id.clone();
            handles.push(std::thread::spawn(move || {
                let mut seqs = Vec::new();
                for index in 0..20 {
                    let payload = json!({"text": format!("{worker}-{index}")});
                    let event = make_event(&session_id, "message/user", payload);
                    seqs.push(seq_of(&store.append(event).unwrap()));
                }
                seqs
            }));
        }
        let mut seqs: Vec<u64> = handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap())
            .collect();
        seqs.sort_unstable();
        assert_eq!(seqs, (1..=160).collect::<Vec<_>>());
        let events = store.read_all(&session_id).unwrap();
        assert_eq!(events.len(), 160);
        assert_eq!(
            events.iter().map(seq_of).collect::<Vec<_>>(),
            (1..=160).collect::<Vec<_>>()
        );
    }

    #[test]
    fn cross_process_lock_contention_returns_locked() {
        let fx = fixture();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        fx.store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "a"}),
            ))
            .unwrap();

        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(paths.lock_path())
            .unwrap();
        lock_file.lock_exclusive().unwrap();

        let result = fx.store.append(make_event(
            &fx.session_id,
            "message/user",
            json!({"text": "b"}),
        ));
        assert!(matches!(result, Err(StoreError::Locked)));
        assert_eq!(fx.store.last_seq(&fx.session_id).unwrap(), 1);

        fs2::FileExt::unlock(&lock_file).unwrap();
        drop(lock_file);
        fx.store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "c"}),
            ))
            .unwrap();
        assert_eq!(fx.store.last_seq(&fx.session_id).unwrap(), 2);
    }

    #[test]
    fn non_session_domain_is_rejected_without_writing() {
        let fx = fixture();
        let err = fx
            .store
            .append(event_with_domain(
                &fx.session_id,
                "agent/text_delta",
                json!({"text": "x"}),
                "agent",
            ))
            .unwrap_err();
        assert!(matches!(err, StoreError::NonSessionDomain(_)));
        assert_eq!(fx.store.last_seq(&fx.session_id).unwrap(), 0);

        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        assert!(!paths.events_jsonl().exists());
        assert_eq!(std::fs::read_dir(paths.events_dir()).unwrap().count(), 0);
    }

    #[test]
    fn unsupported_event_version_is_rejected() {
        let fx = fixture();
        let mut value = serde_json::to_value(make_event(
            &fx.session_id,
            "message/user",
            json!({"text": "x"}),
        ))
        .unwrap();
        value["version"] = json!(2);
        let event: Event = serde_json::from_value(value).unwrap();
        let err = fx.store.append(event).unwrap_err();
        assert!(matches!(err, StoreError::UnsupportedEventVersion(2)));
        assert_eq!(fx.store.last_seq(&fx.session_id).unwrap(), 0);
    }

    #[test]
    fn invalid_session_id_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let meta = SessionMeta::new("../escape", "wk", "/workspace");
        assert!(matches!(
            store.create_session(meta),
            Err(StoreError::InvalidSessionId(_))
        ));
        assert!(matches!(
            store.append(make_event("a/b", "message/user", json!({}))),
            Err(StoreError::InvalidSessionId(_))
        ));
    }

    #[test]
    fn session_status_and_meta_survive_rebuild() {
        let fx = fixture();
        let mut meta =
            SessionMeta::load(&SessionPaths::new(fx.dir.path(), &fx.session_id)).unwrap();
        meta.status = SessionStatus::Closed;
        meta.save(&SessionPaths::new(fx.dir.path(), &fx.session_id))
            .unwrap();
        fx.store
            .append(make_event(
                &fx.session_id,
                "session/closed",
                json!({"reason": "test"}),
            ))
            .unwrap();
        let indexed = fx.store.rebuild_index(&fx.session_id).unwrap();
        assert_eq!(indexed, 1);
        let listed = fx.store.list_sessions().unwrap();
        assert_eq!(listed[0].status, SessionStatus::Closed);
    }

    #[test]
    fn append_recreates_missing_meta_from_index() {
        let fx = fixture();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        std::fs::remove_file(paths.meta_path()).unwrap();
        fx.store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "x"}),
            ))
            .unwrap();
        assert!(paths.meta_path().is_file());
    }

    #[test]
    fn jsonl_holds_one_compact_event_per_line() {
        let fx = fixture();
        fx.store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "line"}),
            ))
            .unwrap();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let mut content = String::new();
        File::open(paths.events_jsonl())
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert!(content.ends_with('\n'));
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 1);
        let value: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(value["seq"], 1);
        assert_eq!(value["kind"], "message/user");
    }

    #[test]
    fn appended_event_file_uses_canonical_name() {
        let fx = fixture();
        let event = fx
            .store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "x"}),
            ))
            .unwrap();
        let id = serde_json::to_value(&event).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let expected = paths.event_file(1, &id);
        assert!(expected.is_file(), "expected {}", expected.display());
        assert_eq!(
            expected.file_name().unwrap().to_string_lossy(),
            event_file_name(1, &id)
        );
    }

    #[test]
    fn corrupt_file_does_not_block_later_appends() {
        let fx = fixture();
        fx.store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "1"}),
            ))
            .unwrap();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let files = scan_event_files(&paths).unwrap();
        std::fs::write(&files[0].1, b"not json").unwrap();
        let stored = fx
            .store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "2"}),
            ))
            .unwrap();
        assert_eq!(seq_of(&stored), 2);
    }

    #[test]
    fn empty_session_reads_empty() {
        let fx = fixture();
        assert!(fx.store.read_all(&fx.session_id).unwrap().is_empty());
        assert!(fx
            .store
            .read_range(&fx.session_id, 1, 10)
            .unwrap()
            .is_empty());
        assert_eq!(fx.store.last_seq(&fx.session_id).unwrap(), 0);
    }

    #[test]
    fn writing_jsonl_helper_appends_and_syncs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        append_jsonl(&path, b"{\"a\":1}").unwrap();
        append_jsonl(&path, b"{\"a\":2}").unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "{\"a\":1}\n{\"a\":2}\n");
    }

    struct SqliteFailpoint;

    impl SqliteFailpoint {
        fn enable() -> Self {
            SQLITE_INSERT_FAILPOINT.with(|flag| flag.set(true));
            Self
        }
    }

    impl Drop for SqliteFailpoint {
        fn drop(&mut self) {
            SQLITE_INSERT_FAILPOINT.with(|flag| flag.set(false));
        }
    }

    #[test]
    fn independent_stores_alternate_without_reusing_seq() {
        let fx = fixture();
        let other = SessionStore::open(fx.dir.path()).unwrap();

        let mut assigned = Vec::new();
        for index in 0..40 {
            let store = if index % 2 == 0 { &fx.store } else { &other };
            let event = make_event(
                &fx.session_id,
                "message/user",
                json!({"text": index.to_string()}),
            );
            assigned.push(seq_of(&store.append(event).unwrap()));
        }
        assert_eq!(assigned, (1..=40).collect::<Vec<_>>());

        let events = fx.store.read_all(&fx.session_id).unwrap();
        assert_eq!(
            events.iter().map(seq_of).collect::<Vec<_>>(),
            (1..=40).collect::<Vec<_>>()
        );
        // No duplicate seq exists, so rebuilding the shared index succeeds.
        assert_eq!(other.rebuild_index(&fx.session_id).unwrap(), 40);
    }

    #[test]
    fn sqlite_insert_failure_keeps_watermark_and_never_reuses_seq() {
        let fx = fixture();
        {
            let _failpoint = SqliteFailpoint::enable();
            assert_eq!(
                seq_of(
                    &fx.store
                        .append(make_event(
                            &fx.session_id,
                            "message/user",
                            json!({"text": "one"})
                        ))
                        .unwrap()
                ),
                1
            );
            assert_eq!(
                seq_of(
                    &fx.store
                        .append(make_event(
                            &fx.session_id,
                            "message/user",
                            json!({"text": "two"})
                        ))
                        .unwrap()
                ),
                2
            );
        }
        let warnings = fx.store.take_warnings();
        assert_eq!(
            warnings
                .iter()
                .filter(|warning| warning.reason.contains("sqlite index insert failed"))
                .count(),
            2,
            "both SQLite failures must surface as warnings: {warnings:?}"
        );

        // A fresh store/connection has a stale (empty) SQLite index. The
        // persistent watermark must still yield 3, not 1 or 2.
        let reopened = SessionStore::open(fx.dir.path()).unwrap();
        let third = reopened
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "three"}),
            ))
            .unwrap();
        assert_eq!(seq_of(&third), 3);

        let events = reopened.read_all(&fx.session_id).unwrap();
        assert_eq!(events.iter().map(seq_of).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(reopened.rebuild_index(&fx.session_id).unwrap(), 3);
    }

    #[test]
    fn duplicate_event_file_sequence_is_a_hard_error() {
        let fx = fixture();
        for index in 0..3 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": index.to_string()}),
                ))
                .unwrap();
        }
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let files = scan_event_files(&paths).unwrap();
        let duplicate = paths.event_file(2, "0199c0f2-0000-7000-8000-0000000000ff");
        std::fs::copy(&files[1].1, &duplicate).unwrap();

        assert!(matches!(
            fx.store.read_all(&fx.session_id),
            Err(StoreError::DuplicateEventSeq { seq: 2, .. })
        ));
        assert!(matches!(
            fx.store.last_seq(&fx.session_id),
            Err(StoreError::DuplicateEventSeq { seq: 2, .. })
        ));
        assert!(matches!(
            fx.store.rebuild_index(&fx.session_id),
            Err(StoreError::DuplicateEventSeq { seq: 2, .. })
        ));
    }

    #[test]
    fn jsonl_truncated_inside_multibyte_text_falls_back_to_event_files() {
        let fx = fixture();
        for index in 0..4 {
            fx.store
                .append(make_event(
                    &fx.session_id,
                    "message/user",
                    json!({"text": format!("中文正文-{index}")}),
                ))
                .unwrap();
        }
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let bytes = std::fs::read(paths.events_jsonl()).unwrap();
        // U+4E2D ("中") = E4 B8 AD; cut after the first byte so the line is
        // invalid UTF-8, not merely invalid JSON.
        let marker = [0xE4u8, 0xB8, 0xAD];
        let cut = bytes
            .windows(marker.len())
            .rposition(|window| window == marker)
            .expect("the Chinese payload must appear in the mirror")
            + 1;
        assert!(std::str::from_utf8(&bytes[..cut]).is_err());
        let file = OpenOptions::new()
            .write(true)
            .open(paths.events_jsonl())
            .unwrap();
        file.set_len(cut as u64).unwrap();
        drop(file);

        let events = fx.store.read_all(&fx.session_id).unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[3].payload["text"], json!("中文正文-3"));
        assert!(fx.store.take_warnings().is_empty());
    }

    #[test]
    fn empty_event_dir_with_unreadable_jsonl_is_an_error() {
        let fx = fixture();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        std::fs::write(paths.events_jsonl(), b"{ not json\n").unwrap();

        assert!(matches!(
            fx.store.read_all(&fx.session_id),
            Err(StoreError::CorruptLog(_))
        ));
        assert!(matches!(
            fx.store.read_range(&fx.session_id, 1, 10),
            Err(StoreError::CorruptLog(_))
        ));
        assert!(matches!(
            fx.store.last_seq(&fx.session_id),
            Err(StoreError::CorruptLog(_))
        ));
        assert!(matches!(
            fx.store.append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "must not overwrite history"})
            )),
            Err(StoreError::CorruptLog(_))
        ));
        assert!(matches!(
            fx.store.rebuild_index(&fx.session_id),
            Err(StoreError::CorruptLog(_))
        ));
    }

    #[test]
    fn mirror_only_history_is_not_silently_rescued() {
        let fx = fixture();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let mut value = serde_json::to_value(make_event(
            &fx.session_id,
            "message/user",
            json!({"text": "only in the mirror"}),
        ))
        .unwrap();
        value["seq"] = json!(1);
        let line = serde_json::to_string(&value).unwrap();
        std::fs::write(paths.events_jsonl(), format!("{line}\n")).unwrap();
        let before = std::fs::read(paths.events_jsonl()).unwrap();

        assert!(matches!(
            fx.store.read_all(&fx.session_id),
            Err(StoreError::CorruptLog(_))
        ));
        assert!(matches!(
            fx.store.last_seq(&fx.session_id),
            Err(StoreError::CorruptLog(_))
        ));
        assert!(matches!(
            fx.store.append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "no seq 1 reuse"})
            )),
            Err(StoreError::CorruptLog(_))
        ));
        assert!(matches!(
            fx.store.rebuild_index(&fx.session_id),
            Err(StoreError::CorruptLog(_))
        ));
        assert_eq!(
            std::fs::read(paths.events_jsonl()).unwrap(),
            before,
            "a failed rebuild must not erase mirror history"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_session_paths_are_rejected() {
        use std::os::unix::fs::symlink;

        let fx = fixture();
        fx.store
            .append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "x"}),
            ))
            .unwrap();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let outside = fx.dir.path().join("outside.jsonl");
        std::fs::rename(paths.events_jsonl(), &outside).unwrap();
        symlink(&outside, paths.events_jsonl()).unwrap();
        assert!(matches!(
            fx.store.read_all(&fx.session_id),
            Err(StoreError::UnsafePath(_))
        ));
        assert!(matches!(
            fx.store.append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "y"})
            )),
            Err(StoreError::UnsafePath(_))
        ));

        let fx = fixture();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let real = fx.dir.path().join("real-session");
        std::fs::rename(paths.session_dir(), &real).unwrap();
        symlink(&real, paths.session_dir()).unwrap();
        assert!(matches!(
            fx.store.read_all(&fx.session_id),
            Err(StoreError::UnsafePath(_))
        ));
        assert!(matches!(
            fx.store.append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "z"})
            )),
            Err(StoreError::UnsafePath(_))
        ));

        let fx = fixture();
        let paths = SessionPaths::new(fx.dir.path(), &fx.session_id);
        let target = fx.dir.path().join("outside.lock");
        std::fs::write(&target, b"").unwrap();
        std::fs::remove_file(paths.lock_path()).unwrap();
        symlink(&target, paths.lock_path()).unwrap();
        assert!(matches!(
            fx.store.append(make_event(
                &fx.session_id,
                "message/user",
                json!({"text": "w"})
            )),
            Err(StoreError::UnsafePath(_))
        ));
    }
}

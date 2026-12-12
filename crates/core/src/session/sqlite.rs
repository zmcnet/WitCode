//! SQLite index for session logs.
//!
//! SQLite is an index, not the source of truth: it can be deleted and rebuilt
//! from `<session>/events/*.json` at any time (decision 0002 §4).

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension};

use super::meta::{SessionMeta, SessionStatus};
use super::StoreError;

/// Current schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 1;

/// Opens (creating if needed) the index database and applies PRAGMAs/migrations.
pub(super) fn open(path: &Path) -> Result<Connection, StoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Applies connection-scoped durability and concurrency settings.
fn configure(conn: &Connection) -> Result<(), StoreError> {
    // WAL is persistent in the database file; synchronous=FULL makes each
    // committed append durable. busy_timeout avoids spurious SQLITE_BUSY when
    // another connection briefly holds the write lock.
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") && !mode.eq_ignore_ascii_case("memory") {
        return Err(StoreError::SqliteConfiguration(format!(
            "journal_mode is {mode:?}, expected wal"
        )));
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(())
}

/// Applies pending schema migrations.
fn migrate(conn: &Connection) -> Result<(), StoreError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    match version {
        0 => schema_v1(conn),
        SCHEMA_VERSION => Ok(()),
        other => Err(StoreError::SchemaVersionUnsupported(other)),
    }
}

/// Creates the v1 schema (`sessions`, `events`, `snapshots`, `usage`) and sets
/// `PRAGMA user_version = 1`.
pub(super) fn schema_v1(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        r#"
        BEGIN IMMEDIATE;

        CREATE TABLE IF NOT EXISTS sessions (
            session_id     TEXT PRIMARY KEY NOT NULL,
            workspace_key  TEXT NOT NULL,
            workspace_path TEXT NOT NULL,
            profile_id     TEXT,
            created_at     TEXT NOT NULL,
            updated_at     TEXT NOT NULL,
            status         TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS events (
            session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
            seq        INTEGER NOT NULL,
            event_id   TEXT NOT NULL,
            ts         TEXT NOT NULL,
            domain     TEXT NOT NULL,
            kind       TEXT NOT NULL,
            agent_id   TEXT,
            turn_id    TEXT,
            step_id    TEXT,
            payload    TEXT NOT NULL,
            PRIMARY KEY (session_id, seq)
        );

        CREATE INDEX IF NOT EXISTS idx_events_kind ON events(kind);
        CREATE INDEX IF NOT EXISTS idx_events_session_kind ON events(session_id, kind);

        CREATE TABLE IF NOT EXISTS snapshots (
            snapshot_id TEXT PRIMARY KEY NOT NULL,
            session_id  TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
            seq         INTEGER NOT NULL,
            created_at  TEXT NOT NULL,
            history_ref TEXT NOT NULL,
            summary     TEXT,
            payload     TEXT NOT NULL DEFAULT '{}'
        );

        CREATE INDEX IF NOT EXISTS idx_snapshots_session_seq
            ON snapshots(session_id, seq);

        CREATE TABLE IF NOT EXISTS usage (
            id                 INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id         TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
            turn_id            TEXT,
            model              TEXT,
            input_tokens       INTEGER NOT NULL DEFAULT 0,
            output_tokens      INTEGER NOT NULL DEFAULT 0,
            cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
            cache_write_tokens INTEGER NOT NULL DEFAULT 0,
            cost_micros        INTEGER NOT NULL DEFAULT 0,
            recorded_at        TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_usage_session ON usage(session_id);

        PRAGMA user_version = 1;
        COMMIT;
        "#,
    )?;
    Ok(())
}

/// Column values for one `events` row, borrowed from a serialized event.
pub(super) struct EventRow<'a> {
    pub session_id: &'a str,
    pub seq: u64,
    pub event_id: &'a str,
    pub ts: &'a str,
    pub domain: &'a str,
    pub kind: &'a str,
    pub agent_id: Option<&'a str>,
    pub turn_id: Option<&'a str>,
    pub step_id: Option<&'a str>,
    pub payload_json: &'a str,
}

/// Inserts or updates a session row.
pub(super) fn upsert_session(conn: &Connection, meta: &SessionMeta) -> Result<(), StoreError> {
    conn.execute(
        r#"
        INSERT INTO sessions
            (session_id, workspace_key, workspace_path, profile_id, created_at, updated_at, status)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ON CONFLICT(session_id) DO UPDATE SET
            workspace_key  = excluded.workspace_key,
            workspace_path = excluded.workspace_path,
            profile_id     = excluded.profile_id,
            created_at     = excluded.created_at,
            updated_at     = excluded.updated_at,
            status         = excluded.status
        "#,
        params![
            meta.session_id,
            meta.workspace_key,
            meta.workspace_path.to_string_lossy(),
            meta.profile_id,
            format_ts(meta.created_at),
            format_ts(meta.updated_at),
            meta.status.as_str(),
        ],
    )?;
    Ok(())
}

/// Inserts one event row. Fails on duplicate `(session_id, seq)`.
pub(super) fn insert_event(conn: &Connection, row: &EventRow<'_>) -> Result<(), StoreError> {
    let seq = i64::try_from(row.seq)
        .map_err(|_| StoreError::InvalidEvent("event seq exceeds SQLite range".to_owned()))?;
    conn.execute(
        r#"
        INSERT INTO events
            (session_id, seq, event_id, ts, domain, kind, agent_id, turn_id, step_id, payload)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
        "#,
        params![
            row.session_id,
            seq,
            row.event_id,
            row.ts,
            row.domain,
            row.kind,
            row.agent_id,
            row.turn_id,
            row.step_id,
            row.payload_json,
        ],
    )?;
    Ok(())
}

/// Returns the highest indexed seq for a session (0 when empty).
pub(super) fn max_seq(conn: &Connection, session_id: &str) -> Result<u64, StoreError> {
    let value: Option<i64> = conn
        .query_row(
            "SELECT MAX(seq) FROM events WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(value.unwrap_or(0).max(0) as u64)
}

/// Deletes all indexed events for a session (used before rebuild).
pub(super) fn clear_events(conn: &Connection, session_id: &str) -> Result<(), StoreError> {
    conn.execute(
        "DELETE FROM events WHERE session_id = ?1",
        params![session_id],
    )?;
    Ok(())
}

/// Returns `true` when the session row exists.
#[cfg(test)]
pub(super) fn session_exists(conn: &Connection, session_id: &str) -> Result<bool, StoreError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sessions WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Loads one session row.
pub(super) fn load_session(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<SessionMeta>, StoreError> {
    let meta = conn
        .query_row(
            r#"
            SELECT session_id, workspace_key, workspace_path, profile_id,
                   created_at, updated_at, status
            FROM sessions WHERE session_id = ?1
            "#,
            params![session_id],
            row_to_meta,
        )
        .optional()?;
    Ok(meta)
}

/// Lists all sessions, newest first.
pub(super) fn list_sessions(conn: &Connection) -> Result<Vec<SessionMeta>, StoreError> {
    let mut stmt = conn.prepare(
        r#"
        SELECT session_id, workspace_key, workspace_path, profile_id,
               created_at, updated_at, status
        FROM sessions
        ORDER BY created_at DESC, session_id ASC
        "#,
    )?;
    let rows = stmt.query_map([], row_to_meta)?;
    let mut sessions = Vec::new();
    for row in rows {
        sessions.push(row?);
    }
    Ok(sessions)
}

fn row_to_meta(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionMeta> {
    let workspace_path: String = row.get(2)?;
    let created_at: String = row.get(4)?;
    let updated_at: String = row.get(5)?;
    let status: String = row.get(6)?;
    Ok(SessionMeta {
        session_id: row.get(0)?,
        workspace_key: row.get(1)?,
        workspace_path: workspace_path.into(),
        profile_id: row.get(3)?,
        created_at: parse_ts(&created_at)?,
        updated_at: parse_ts(&updated_at)?,
        status: SessionStatus::from_db(&status),
        // P11 boundary exception approved by the coordinator: the SQLite
        // sessions table does not store recovery fields; meta.json remains
        // authoritative for the epoch/token hash.
        session_epoch: 0,
        resume_token_hash: None,
    })
}

fn parse_ts(value: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
        })
}

pub(crate) fn format_ts(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn schema_v1_creates_tables_and_sets_user_version() {
        let dir = tempdir().unwrap();
        let conn = open(&dir.path().join("witcode.db")).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        let mut names = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
            for row in rows {
                names.push(row.unwrap());
            }
        }
        assert!(names.contains(&"sessions".to_owned()));
        assert!(names.contains(&"events".to_owned()));
        assert!(names.contains(&"snapshots".to_owned()));
        assert!(names.contains(&"usage".to_owned()));
        let kind_index: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_events_kind'",
                [],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(kind_index, Some(1));
    }

    #[test]
    fn sessions_roundtrip_through_sqlite() {
        let dir = tempdir().unwrap();
        let conn = open(&dir.path().join("witcode.db")).unwrap();
        let mut meta = SessionMeta::new("sid", "wk", "/workspace");
        meta.profile_id = Some("p1".to_owned());
        upsert_session(&conn, &meta).unwrap();
        assert!(session_exists(&conn, "sid").unwrap());
        assert_eq!(load_session(&conn, "sid").unwrap(), Some(meta.clone()));
        let list = list_sessions(&conn).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0], meta);
    }

    #[test]
    fn future_schema_version_is_rejected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("witcode.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let err = open(&path).unwrap_err();
        assert!(matches!(err, StoreError::SchemaVersionUnsupported(99)));
    }
}

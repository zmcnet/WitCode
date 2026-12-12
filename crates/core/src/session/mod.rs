//! Session log storage: durable event files, JSONL mirror, SQLite index.
//!
//! See `data/decisions/0002-p2-event-log-contract.md` §4 for the contract.
//! Replay and message derivation live in sibling modules added by P2-C.

pub mod log;
pub mod meta;
pub mod paths;
pub mod sqlite;

pub use log::{SessionStore, StoreWarning};
pub use meta::{SessionMeta, SessionStatus};
pub use paths::SessionPaths;

use thiserror::Error;

/// Errors returned by the session store.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Filesystem failure while reading or writing the log.
    #[error("session storage I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// SQLite index failure.
    #[error("session index error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// Malformed JSON in an envelope or metadata file.
    #[error("session storage JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Another writer holds this session's cross-process lock.
    #[error("session is locked by another writer")]
    Locked,

    /// The requested session directory does not exist.
    #[error("session not found: {0}")]
    SessionNotFound(String),

    /// The session id is not a safe single path component.
    #[error("invalid session id: {0}")]
    InvalidSessionId(String),

    /// The event envelope is missing required information.
    #[error("invalid event: {0}")]
    InvalidEvent(String),

    /// Only event schema version 1 may be appended.
    #[error("unsupported event version: {0}")]
    UnsupportedEventVersion(u32),

    /// Only `domain = "session"` events are persisted.
    #[error("event domain is not persistable: {0}")]
    NonSessionDomain(String),

    /// The index was written by a newer schema version.
    #[error("unsupported SQLite schema version: {0}")]
    SchemaVersionUnsupported(i64),

    /// SQLite refused the required durability/locking configuration.
    #[error("invalid SQLite configuration: {0}")]
    SqliteConfiguration(String),

    /// Two event files claim the same sequence number.
    #[error("duplicate event sequence {seq}: {first} and {second}")]
    DuplicateEventSeq {
        /// Duplicated sequence number.
        seq: u64,
        /// First event file observed for this sequence.
        first: std::path::PathBuf,
        /// Second event file observed for this sequence.
        second: std::path::PathBuf,
    },

    /// The log is internally inconsistent and must not be silently repaired.
    #[error("corrupt session log: {0}")]
    CorruptLog(String),

    /// A session path is a symlink (or another unsafe reparse point).
    #[error("refusing unsafe symlinked session path: {0}")]
    UnsafePath(std::path::PathBuf),
}

pub mod derive;
pub mod replay;

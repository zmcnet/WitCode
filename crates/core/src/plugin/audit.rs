//! Plugin audit log (JSONL, 30-day retention).
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §2.
//!
//! One JSON object per line lives in `<data>/plugins/audit/<YYYY-MM-DD>.jsonl`.
//! The record shape is deliberately content-free:
//! `{ts, pluginId, capability, kind, grant, outcome, durationMs, errorCode?}`.
//! There is no field for payloads, file paths, prompts, model output or keys,
//! so callers cannot leak content through the audit API by accident.
//!
//! Retention is 30 calendar days (today inclusive); [`PluginAuditLog::cleanup_expired`]
//! removes older day files and should run on startup.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::grants::GrantLevel;

/// Number of calendar days kept, including today.
pub const AUDIT_RETENTION_DAYS: i64 = 30;

/// Audit directory name under the host data root.
pub const AUDIT_DIR_NAME: &str = "plugins/audit";

/// Call outcome recorded in the audit entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    /// The capability executed successfully.
    Ok,
    /// The call was rejected before dispatch (unknown capability, schema,
    /// grant, trust or consent).
    Denied,
    /// Dispatch ran but failed, or the output was invalid.
    Error,
}

impl AuditOutcome {
    /// Stable wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Denied => "denied",
            Self::Error => "error",
        }
    }
}

/// One append-only audit line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginAuditEntry {
    /// UTC timestamp.
    pub ts: DateTime<Utc>,
    /// Plugin that made the call.
    pub plugin_id: String,
    /// Capability id, for example `sessions.list`.
    pub capability: String,
    /// Operation kind: `call`, `subscribe` or `unsubscribe`.
    pub kind: String,
    /// Required grant level, or `-` when the capability is unknown.
    pub grant: String,
    /// Outcome of the operation.
    pub outcome: AuditOutcome,
    /// Monotonic-handle duration; 0 when rejected before dispatch.
    pub duration_ms: u64,
    /// Short stable error code; never free-form error text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl PluginAuditEntry {
    /// Builds an audit entry for a gateway call.
    #[must_use]
    pub fn call(
        plugin_id: &str,
        capability: &str,
        grant: Option<GrantLevel>,
        outcome: AuditOutcome,
        duration_ms: u64,
        error_code: Option<&str>,
    ) -> Self {
        Self {
            ts: Utc::now(),
            plugin_id: plugin_id.to_owned(),
            capability: capability.to_owned(),
            kind: "call".to_owned(),
            grant: grant.map_or_else(|| "-".to_owned(), |level| level.as_str().to_owned()),
            outcome,
            duration_ms,
            error_code: error_code.map(str::to_owned),
        }
    }

    /// Builds an audit entry for subscribe/unsubscribe operations.
    #[must_use]
    pub fn subscription(
        kind: &str,
        plugin_id: &str,
        capability: &str,
        grant: Option<GrantLevel>,
        outcome: AuditOutcome,
        duration_ms: u64,
        error_code: Option<&str>,
    ) -> Self {
        Self {
            ts: Utc::now(),
            plugin_id: plugin_id.to_owned(),
            capability: capability.to_owned(),
            kind: kind.to_owned(),
            grant: grant.map_or_else(|| "-".to_owned(), |level| level.as_str().to_owned()),
            outcome,
            duration_ms,
            error_code: error_code.map(str::to_owned),
        }
    }
}

/// Audit log I/O / serialization failure.
#[derive(Debug, Error)]
pub enum AuditLogError {
    /// Filesystem failure.
    #[error("plugin audit I/O error: {0}")]
    Io(#[from] io::Error),
    /// Entry serialization failure.
    #[error("plugin audit JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Append-only plugin audit log rooted at one directory.
#[derive(Debug, Clone)]
pub struct PluginAuditLog {
    dir: PathBuf,
}

impl PluginAuditLog {
    /// Creates a log writing to `dir`.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Creates the canonical `<data_root>/plugins/audit` log.
    #[must_use]
    pub fn for_data_root(data_root: &Path) -> Self {
        Self::new(data_root.join(AUDIT_DIR_NAME))
    }

    /// Audit directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path of the file for one UTC day.
    #[must_use]
    pub fn path_for_date(&self, date: NaiveDate) -> PathBuf {
        self.dir.join(format!("{}.jsonl", date.format("%Y-%m-%d")))
    }

    /// Appends one entry, creating the directory and file as needed.
    ///
    /// # Errors
    ///
    /// Returns [`AuditLogError`] when the entry cannot be serialized or the
    /// append fails. Callers must treat this as fail-closed.
    pub fn record(&self, entry: &PluginAuditEntry) -> Result<(), AuditLogError> {
        fs::create_dir_all(&self.dir)?;
        let path = self.path_for_date(entry.ts.date_naive());
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');

        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(&line)?;
        file.flush()?;
        Ok(())
    }

    /// Reads and parses every entry of one day (diagnostics/tests).
    ///
    /// A missing day file yields an empty list.
    ///
    /// # Errors
    ///
    /// I/O or JSON errors are returned; a malformed line is never skipped.
    pub fn read_day(&self, date: NaiveDate) -> Result<Vec<PluginAuditEntry>, AuditLogError> {
        let path = self.path_for_date(date);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };

        let mut entries = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            entries.push(serde_json::from_str(line)?);
        }
        Ok(entries)
    }

    /// Removes day files older than 30 calendar days relative to `now`.
    ///
    /// # Errors
    ///
    /// Returns I/O errors other than a missing audit directory; a missing
    /// directory removes nothing.
    pub fn cleanup_at(&self, now: DateTime<Utc>) -> io::Result<usize> {
        let cutoff = now.date_naive() - Duration::days(AUDIT_RETENTION_DAYS - 1);
        self.remove_before(cutoff)
    }

    /// [`cleanup_at`](Self::cleanup_at) with `Utc::now()`.
    ///
    /// # Errors
    ///
    /// Propagates filesystem errors.
    pub fn cleanup_expired(&self) -> io::Result<usize> {
        self.cleanup_at(Utc::now())
    }

    /// Alias for [`cleanup_expired`](Self::cleanup_expired).
    ///
    /// # Errors
    ///
    /// Propagates filesystem errors.
    pub fn cleanup(&self) -> io::Result<usize> {
        self.cleanup_expired()
    }

    fn remove_before(&self, cutoff: NaiveDate) -> io::Result<usize> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };

        let mut removed = 0;
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let Ok(date) = NaiveDate::parse_from_str(stem, "%Y-%m-%d") else {
                continue;
            };
            if date < cutoff {
                fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use tempfile::TempDir;

    fn at(year: i32, month: u32, day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, 12, 0, 0)
            .single()
            .expect("valid timestamp")
    }

    #[test]
    fn appends_content_free_entries_to_daily_file() {
        let temp = TempDir::new().expect("tempdir");
        let log = PluginAuditLog::for_data_root(temp.path());
        let entry = PluginAuditEntry::call(
            "hello",
            "sessions.list",
            Some(GrantLevel::SessionsRead),
            AuditOutcome::Ok,
            7,
            None,
        );
        log.record(&entry).expect("record");

        let path = log.path_for_date(entry.ts.date_naive());
        let text = std::fs::read_to_string(&path).expect("read audit");
        assert!(text.ends_with('\n'));
        let parsed: PluginAuditEntry = serde_json::from_str(text.trim()).expect("parse");
        assert_eq!(parsed, entry);

        let value: serde_json::Value = serde_json::from_str(text.trim()).expect("json");
        assert!(value.get("pluginId").is_some());
        assert!(value.get("durationMs").is_some());
        assert!(value.get("errorCode").is_none());
        assert!(value.get("payload").is_none());
        assert!(value.get("path").is_none());
    }

    #[test]
    fn keep_window_is_thirty_days_inclusive() {
        let temp = TempDir::new().expect("tempdir");
        let log = PluginAuditLog::for_data_root(temp.path());

        for date in [
            at(2026, 1, 1),
            at(2026, 1, 9),
            at(2026, 1, 10),
            at(2026, 2, 8),
        ] {
            let mut entry =
                PluginAuditEntry::call("hello", "sessions.list", None, AuditOutcome::Ok, 0, None);
            entry.ts = date;
            log.record(&entry).expect("record");
        }

        let removed = log.cleanup_at(at(2026, 2, 8)).expect("cleanup");
        assert_eq!(removed, 2, "2026-01-01 and 2026-01-09 fall outside 30 days");
        assert!(!log.dir().join("2026-01-01.jsonl").exists());
        assert!(!log.dir().join("2026-01-09.jsonl").exists());
        assert!(log.dir().join("2026-01-10.jsonl").exists());
        assert!(log.dir().join("2026-02-08.jsonl").exists());
    }

    #[test]
    fn missing_directory_is_a_noop() {
        let temp = TempDir::new().expect("tempdir");
        let log = PluginAuditLog::new(temp.path().join("missing"));
        assert_eq!(log.cleanup_expired().expect("cleanup"), 0);
        assert!(log
            .read_day(Utc::now().date_naive())
            .expect("read")
            .is_empty());
    }
}

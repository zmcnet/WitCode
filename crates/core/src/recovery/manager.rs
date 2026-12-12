//! Crash recovery manager: settle open claims by appending reconciliation events.

use std::collections::BTreeSet;
use std::fs;

use serde_json::json;

use crate::events::Event;
use crate::session::paths::{is_valid_session_id, SESSIONS_DIR_NAME};
use crate::session::{SessionPaths, SessionStore};

use super::claim::ClaimStore;
use super::scan::{scan_events, OpenTool};
use super::types::RecoveryReport;
use super::util::load_meta;
use super::RecoveryError;

/// Startup recovery entry point.
///
/// The manager is stateless; all state lives in `meta.json`, claim files and
/// the event log.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecoveryManager;

impl RecoveryManager {
    /// Recovers every session directory that has at least one open claim.
    ///
    /// Sessions without open claims are ignored, so a second run after a
    /// successful recovery returns an empty vector and appends nothing.
    pub fn recover_all(store: &SessionStore) -> Result<Vec<RecoveryReport>, RecoveryError> {
        let mut reports = Vec::new();
        for session_id in session_ids(store)? {
            if let Some(report) = Self::recover_session(store, &session_id)? {
                reports.push(report);
            }
        }
        Ok(reports)
    }

    /// Alias matching the wording in decision 0011 (`RecoveryManager::recover`).
    pub fn recover(store: &SessionStore) -> Result<Vec<RecoveryReport>, RecoveryError> {
        Self::recover_all(store)
    }

    /// Recovers one session; `None` when it has no open claims.
    ///
    /// Settlement order is `session/resumed` → `step/interrupted` →
    /// synthesised `tool/result` → `turn/aborted`. All settlement is scoped to
    /// the turns named by the open claims; orphaned work without a turn id is
    /// always settled.
    pub fn recover_session(
        store: &SessionStore,
        session_id: &str,
    ) -> Result<Option<RecoveryReport>, RecoveryError> {
        if !is_valid_session_id(session_id) {
            return Err(RecoveryError::InvalidSessionId(session_id.to_owned()));
        }

        let paths = SessionPaths::new(store.root(), session_id);
        let claims = ClaimStore::new(&paths);
        let mut open_claims = claims.list_open()?;
        if open_claims.is_empty() {
            return Ok(None);
        }
        open_claims.sort_by(|left, right| left.turn_id.cmp(&right.turn_id));

        let mut meta = load_meta(&paths, session_id)?;
        let events = store.read_all(session_id)?;
        let scan = scan_events(&events);
        let resumed_from_seq = store.last_seq(session_id)?;
        let target_epoch = meta.session_epoch.saturating_add(1);

        let claim_turns: BTreeSet<String> = open_claims
            .iter()
            .map(|claim| claim.turn_id.clone())
            .collect();

        let interrupted_steps: Vec<&str> = scan
            .open_steps
            .values()
            .filter(|step| in_scope(step.turn_id.as_deref(), &claim_turns))
            .map(|step| step.step_id.as_str())
            .collect();
        let orphaned_tools: Vec<&OpenTool> = scan
            .open_tools
            .values()
            .filter(|tool| in_scope(tool.turn_id.as_deref(), &claim_turns))
            .collect();
        let aborted_turns: Vec<&str> = scan
            .open_turns
            .iter()
            .filter(|turn_id| claim_turns.contains(*turn_id))
            .map(String::as_str)
            .collect();
        let approval_waiting_lost: Vec<String> = scan.pending_approvals.iter().cloned().collect();

        // A previous attempt may have appended the resume marker and crashed
        // before finishing. The marker is keyed by the epoch we are about to
        // install, so a retry never appends a duplicate `session/resumed`.
        if !scan.resumed_epochs.contains(&target_epoch) {
            let event = Event::new_session(
                session_id,
                "session/resumed",
                json!({"from_seq": resumed_from_seq, "epoch": target_epoch}),
            )?;
            store.append(event)?;
        }

        for step in &interrupted_steps {
            let open = scan
                .open_steps
                .get(*step)
                .expect("interrupted step came from this scan");
            let mut event = Event::new_session(
                session_id,
                "step/interrupted",
                json!({"reason": "recovered"}),
            )?;
            if let Some(turn_id) = &open.turn_id {
                event = event.with_turn_id(turn_id.clone());
            }
            event = event.with_step_id(open.step_id.clone());
            store.append(event)?;
        }

        let mut synthesized_results = 0usize;
        for tool in &orphaned_tools {
            let mut event = Event::new_session(
                session_id,
                "tool/result",
                json!({
                    "call_id": tool.call_id,
                    "status": "error",
                    "code": "interrupted",
                    "body": "tool result missing (interrupted)",
                }),
            )?;
            if let Some(turn_id) = &tool.turn_id {
                event = event.with_turn_id(turn_id.clone());
            }
            if let Some(step_id) = &tool.step_id {
                event = event.with_step_id(step_id.clone());
            }
            store.append(event)?;
            synthesized_results += 1;
        }

        for turn_id in &aborted_turns {
            let event =
                Event::new_session(session_id, "turn/aborted", json!({"reason": "recovered"}))?
                    .with_turn_id((*turn_id).to_owned());
            store.append(event)?;
        }

        // Persist the new epoch before releasing claims: a crash in between
        // re-runs settlement idempotently (all work is closed by the events
        // above) instead of leaving an old token valid.
        meta.session_epoch = target_epoch;
        meta.resume_token_hash = None;
        meta.touch();
        meta.save(&paths)?;

        for claim in &open_claims {
            claims.release(&claim.turn_id)?;
        }

        let orphaned_calls: Vec<String> = orphaned_tools
            .iter()
            .map(|tool| tool.call_id.clone())
            .collect();
        Ok(Some(RecoveryReport {
            session_id: session_id.to_owned(),
            epoch: target_epoch,
            resumed_from_seq,
            interrupted_steps: interrupted_steps
                .iter()
                .map(|step| (*step).to_owned())
                .collect(),
            orphaned_calls: orphaned_calls.clone(),
            synthesized_results,
            unmatched_actions: orphaned_calls,
            aborted_turns: aborted_turns
                .iter()
                .map(|turn| (*turn).to_owned())
                .collect(),
            approval_waiting_lost,
        }))
    }
}

fn in_scope(turn_id: Option<&str>, claim_turns: &BTreeSet<String>) -> bool {
    turn_id.is_none_or(|turn_id| claim_turns.contains(turn_id))
}

/// Lists canonical UUID session directories in deterministic order.
fn session_ids(store: &SessionStore) -> Result<Vec<String>, RecoveryError> {
    let sessions_dir = store.root().join(SESSIONS_DIR_NAME);
    let entries = match fs::read_dir(&sessions_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };

    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_valid_session_id(name) {
            ids.push(name.to_owned());
        }
    }
    ids.sort();
    Ok(ids)
}

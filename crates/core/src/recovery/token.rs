//! One-time resume tokens bound to a session epoch (0011 §2).

use crate::session::{SessionPaths, SessionStore};

use super::scan::scan_events;
use super::types::{ResumeOutcome, ResumeTicket};
use super::util::{constant_time_eq, load_meta, random_token_hex, sha256_hex, validate_session_id};
use super::RecoveryError;

/// Maximum accepted token length before hashing (the issued form is 64 hex).
const MAX_TOKEN_LENGTH: usize = 256;

/// Issues a fresh resume token for `session_id`.
///
/// The token is 32 random bytes encoded as lowercase hex and is returned only
/// here. `meta.json` stores just its SHA-256 hash; issuing a new token replaces
/// (and therefore invalidates) the previous one. Issuing does not change the
/// epoch.
pub fn issue_resume_token(
    store: &SessionStore,
    session_id: &str,
) -> Result<ResumeTicket, RecoveryError> {
    validate_session_id(session_id)?;
    let paths = SessionPaths::new(store.root(), session_id);
    let mut meta = load_meta(&paths, session_id)?;

    let token = random_token_hex();
    meta.resume_token_hash = Some(sha256_hex(token.as_bytes()));
    meta.touch();
    meta.save(&paths)?;

    Ok(ResumeTicket {
        session_id: session_id.to_owned(),
        epoch: meta.session_epoch,
        token,
    })
}

/// Verifies `token` for `epoch` and advances the session epoch.
///
/// Any of "wrong session", "wrong epoch", "forged token" and "already consumed
/// token" returns [`RecoveryError::InvalidToken`]; the session is never
/// recreated to hide the failure. On success the token is consumed (hash
/// cleared), the epoch is incremented and continuation information is returned.
/// This function appends no events; settlement is
/// [`super::RecoveryManager::recover_all`]'s job.
pub fn resume_with_token(
    store: &SessionStore,
    session_id: &str,
    epoch: u64,
    token: &str,
) -> Result<ResumeOutcome, RecoveryError> {
    validate_session_id(session_id)?;
    if token.is_empty() || token.len() > MAX_TOKEN_LENGTH {
        return Err(RecoveryError::InvalidToken);
    }

    let paths = SessionPaths::new(store.root(), session_id);
    let mut meta = load_meta(&paths, session_id)?;

    let presented_hash = sha256_hex(token.as_bytes());
    let token_matches = meta
        .resume_token_hash
        .as_deref()
        .is_some_and(|stored| constant_time_eq(stored.as_bytes(), presented_hash.as_bytes()));
    if epoch != meta.session_epoch || !token_matches {
        return Err(RecoveryError::InvalidToken);
    }

    let previous_epoch = meta.session_epoch;
    meta.session_epoch = previous_epoch.saturating_add(1);
    meta.resume_token_hash = None;
    meta.touch();
    meta.save(&paths)?;

    let events = store.read_all(session_id)?;
    let scan = scan_events(&events);
    Ok(ResumeOutcome {
        session_id: session_id.to_owned(),
        previous_epoch,
        epoch: meta.session_epoch,
        resumed_from_seq: store.last_seq(session_id)?,
        interrupted_steps: scan.open_steps.keys().cloned().collect(),
        unmatched_actions: scan.open_tools.keys().cloned().collect(),
        approval_waiting_lost: scan.pending_approvals.into_iter().collect(),
    })
}

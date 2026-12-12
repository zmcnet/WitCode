//! P11-A recovery tests (claims, settlement, epochs, resume tokens).

use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;

use crate::events::Event;
use crate::session::{SessionMeta, SessionPaths, SessionStore};

use super::{
    issue_resume_token, resume_with_token, ClaimState, ClaimStore, RecoveryError, RecoveryManager,
    TurnClaim,
};

struct Fixture {
    dir: TempDir,
    store: SessionStore,
    session_id: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = SessionStore::open(dir.path()).expect("open store");
        let session_id = Uuid::now_v7().to_string();
        let meta = SessionMeta::new(&session_id, "wk", "C:/workspace");
        store.create_session(meta).expect("create session");
        Self {
            dir,
            store,
            session_id,
        }
    }

    fn paths(&self) -> SessionPaths {
        SessionPaths::new(self.dir.path(), &self.session_id)
    }

    fn claims(&self) -> ClaimStore {
        ClaimStore::new(&self.paths())
    }

    fn append(
        &self,
        kind: &str,
        turn_id: Option<&str>,
        step_id: Option<&str>,
        payload: Value,
    ) -> Event {
        let mut event = Event::new_session(&self.session_id, kind, payload).expect("event");
        if let Some(turn_id) = turn_id {
            event = event.with_turn_id(turn_id);
        }
        if let Some(step_id) = step_id {
            event = event.with_step_id(step_id);
        }
        self.store.append(event).expect("append")
    }

    fn events(&self) -> Vec<Event> {
        self.store.read_all(&self.session_id).expect("read log")
    }

    fn meta(&self) -> SessionMeta {
        SessionMeta::load(&self.paths()).expect("load meta")
    }

    fn open_claim(&self, turn_id: &str, run_count: u64) -> TurnClaim {
        self.claims()
            .open(TurnClaim::new(&self.session_id, turn_id, run_count))
            .expect("open claim")
    }

    fn seed_crashed_turn(&self) {
        self.append(
            "turn/started",
            Some("turn-1"),
            None,
            json!({"run_count": 1}),
        );
        self.append(
            "step/started",
            Some("turn-1"),
            Some("step-1"),
            json!({"round": 1}),
        );
        self.append(
            "tool/intent",
            Some("turn-1"),
            Some("step-1"),
            json!({
                "call_id": "call-1",
                "name": "fs.write",
                "args": {"path": "a.txt"},
                "target_paths": ["a.txt"],
            }),
        );
        self.append(
            "tool/call",
            Some("turn-1"),
            Some("step-1"),
            json!({"call_id": "call-1", "name": "fs.write", "args": {"path": "a.txt"}}),
        );
    }
}

#[test]
fn open_claim_with_unclosed_step_and_tool_is_recovered() {
    let fx = Fixture::new();
    fx.seed_crashed_turn();
    let opened = fx.open_claim("turn-1", 1);

    let reports = RecoveryManager::recover_all(&fx.store).expect("recover");
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(report.session_id, fx.session_id);
    assert_eq!(report.epoch, 1);
    assert_eq!(report.resumed_from_seq, 4);
    assert_eq!(report.interrupted_steps, vec!["step-1"]);
    assert_eq!(report.orphaned_calls, vec!["call-1"]);
    assert_eq!(report.unmatched_actions, vec!["call-1"]);
    assert_eq!(report.synthesized_results, 1);
    assert_eq!(report.aborted_turns, vec!["turn-1"]);
    assert!(report.approval_waiting_lost.is_empty());

    let events = fx.events();
    assert_eq!(events.len(), 8);
    assert_eq!(events[0].kind, "turn/started");
    assert_eq!(events[4].kind, "session/resumed");
    assert_eq!(events[4].payload["from_seq"], json!(4));
    assert_eq!(events[4].payload["epoch"], json!(1));
    assert_eq!(events[5].kind, "step/interrupted");
    assert_eq!(events[5].step_id.as_deref(), Some("step-1"));
    assert_eq!(events[5].turn_id.as_deref(), Some("turn-1"));
    assert_eq!(events[5].payload["reason"], json!("recovered"));
    assert_eq!(events[6].kind, "tool/result");
    assert_eq!(events[6].payload["call_id"], json!("call-1"));
    assert_eq!(events[6].payload["status"], json!("error"));
    assert_eq!(events[6].payload["code"], json!("interrupted"));
    assert_eq!(
        events[6].payload["body"],
        json!("tool result missing (interrupted)")
    );
    assert_eq!(events[6].turn_id.as_deref(), Some("turn-1"));
    assert_eq!(events[6].step_id.as_deref(), Some("step-1"));
    assert_eq!(events[7].kind, "turn/aborted");
    assert_eq!(events[7].turn_id.as_deref(), Some("turn-1"));
    assert_eq!(events[7].payload["reason"], json!("recovered"));

    let meta = fx.meta();
    assert_eq!(meta.session_epoch, 1);
    assert!(meta.resume_token_hash.is_none());

    let claim = fx.claims().read("turn-1").expect("read claim").unwrap();
    assert_eq!(claim.state, ClaimState::Released);
    assert_eq!(claim.claim_id, opened.claim_id);
    assert!(fx.claims().list_open().unwrap().is_empty());
}

#[test]
fn recovery_is_idempotent() {
    let fx = Fixture::new();
    fx.seed_crashed_turn();
    fx.open_claim("turn-1", 1);

    let first = RecoveryManager::recover_all(&fx.store).expect("first recover");
    assert_eq!(first.len(), 1);
    let count_after_first = fx.events().len();
    assert_eq!(count_after_first, 8);

    let second = RecoveryManager::recover_all(&fx.store).expect("second recover");
    assert!(
        second.is_empty(),
        "released claims must not be recovered again"
    );
    assert_eq!(fx.events().len(), count_after_first);
    assert_eq!(fx.meta().session_epoch, 1);
}

#[test]
fn no_open_claim_returns_an_empty_report() {
    let fx = Fixture::new();
    fx.append("message/user", None, None, json!({"text": "hello"}));
    let before = fx.events().len();

    let reports = RecoveryManager::recover_all(&fx.store).expect("recover");
    assert!(reports.is_empty());
    assert_eq!(fx.events().len(), before);
    assert_eq!(fx.meta().session_epoch, 0);
}

#[test]
fn each_recovery_increments_the_epoch() {
    let fx = Fixture::new();
    fx.seed_crashed_turn();
    fx.open_claim("turn-1", 1);

    let first = RecoveryManager::recover_all(&fx.store).expect("first recover");
    assert_eq!(first[0].epoch, 1);

    fx.append(
        "turn/started",
        Some("turn-2"),
        None,
        json!({"run_count": 2}),
    );
    fx.open_claim("turn-2", 2);
    let second = RecoveryManager::recover_all(&fx.store).expect("second recover");
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].epoch, 2);
    assert_eq!(second[0].resumed_from_seq, 9);

    let resumed_events = fx
        .events()
        .into_iter()
        .filter(|event| event.kind == "session/resumed")
        .collect::<Vec<_>>();
    assert_eq!(resumed_events.len(), 2);
    assert_eq!(resumed_events[1].payload["epoch"], json!(2));
    assert_eq!(fx.meta().session_epoch, 2);
}

#[test]
fn partial_resume_marker_is_not_duplicated() {
    let fx = Fixture::new();
    fx.seed_crashed_turn();
    fx.open_claim("turn-1", 1);
    // Simulate a recovery that appended the marker but crashed before settling.
    fx.append(
        "session/resumed",
        None,
        None,
        json!({"from_seq": 4, "epoch": 1}),
    );

    let reports = RecoveryManager::recover_all(&fx.store).expect("recover");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].epoch, 1);
    assert_eq!(
        fx.events()
            .iter()
            .filter(|event| event.kind == "session/resumed")
            .count(),
        1
    );
    assert_eq!(
        fx.events()
            .iter()
            .filter(|event| event.kind == "step/interrupted")
            .count(),
        1
    );
    assert_eq!(
        fx.events()
            .iter()
            .filter(|event| event.kind == "tool/result")
            .count(),
        1
    );
    assert_eq!(
        fx.events()
            .iter()
            .filter(|event| event.kind == "turn/aborted")
            .count(),
        1
    );
}

#[test]
fn completed_tools_are_not_synthesised_again() {
    let fx = Fixture::new();
    fx.append(
        "turn/started",
        Some("turn-1"),
        None,
        json!({"run_count": 1}),
    );
    fx.append(
        "tool/intent",
        Some("turn-1"),
        None,
        json!({"call_id": "call-1", "name": "fs.write", "args": {}, "target_paths": []}),
    );
    fx.append(
        "tool/result",
        Some("turn-1"),
        None,
        json!({"call_id": "call-1", "status": "ok"}),
    );
    fx.append(
        "tool/call",
        Some("turn-1"),
        None,
        json!({"call_id": "call-2", "name": "fs.write", "args": {}}),
    );
    fx.append(
        "message/tool",
        Some("turn-1"),
        None,
        json!({"call_id": "call-2", "status": "ok", "body": "done"}),
    );
    fx.open_claim("turn-1", 1);

    let reports = RecoveryManager::recover_all(&fx.store).expect("recover");
    assert_eq!(reports.len(), 1);
    assert!(reports[0].orphaned_calls.is_empty());
    assert_eq!(reports[0].synthesized_results, 0);
    let synthesized = fx
        .events()
        .into_iter()
        .filter(|event| event.kind == "tool/result")
        .count();
    assert_eq!(synthesized, 1, "only the original tool/result remains");
}

#[test]
fn pending_approval_is_reported_as_lost() {
    let fx = Fixture::new();
    fx.append(
        "turn/started",
        Some("turn-1"),
        None,
        json!({"run_count": 1}),
    );
    fx.append(
        "approval/asked",
        Some("turn-1"),
        None,
        json!({"correlation_id": "corr-1", "subject": {}, "reason": "needs approval"}),
    );
    fx.open_claim("turn-1", 1);

    let reports = RecoveryManager::recover_all(&fx.store).expect("recover");
    assert_eq!(reports[0].approval_waiting_lost, vec!["corr-1"]);
}

#[test]
fn claim_store_opens_lists_reads_and_releases() {
    let fx = Fixture::new();
    let claims = fx.claims();

    let one = claims
        .open(TurnClaim::new(&fx.session_id, "turn-a", 1))
        .expect("open a");
    let _two = claims
        .open(TurnClaim::new(&fx.session_id, "turn-b", 2))
        .expect("open b");
    let open = claims.list_open().expect("list");
    assert_eq!(open.len(), 2);
    assert!(open.iter().any(|claim| claim.turn_id == "turn-a"));
    assert!(open.iter().any(|claim| claim.turn_id == "turn-b"));

    let read = claims.read("turn-a").expect("read").expect("exists");
    assert_eq!(read.claim_id, one.claim_id);
    assert!(claims.read("turn-missing").expect("read missing").is_none());
    assert!(claims.release("turn-a").expect("release"));
    assert!(!claims.release("turn-a").expect("second release"));
    assert_eq!(claims.list_open().expect("list").len(), 1);

    assert!(matches!(
        claims.path_for("../escape"),
        Err(RecoveryError::InvalidClaim(_))
    ));
    assert!(matches!(
        claims.open(TurnClaim::new("another-session", "turn-c", 0)),
        Err(RecoveryError::InvalidClaim(_))
    ));
}

#[test]
fn resume_token_issue_and_resume_advances_epoch_and_consumes_token() {
    let fx = Fixture::new();
    let ticket = issue_resume_token(&fx.store, &fx.session_id).expect("issue");
    assert_eq!(ticket.session_id, fx.session_id);
    assert_eq!(ticket.epoch, 0);
    assert_eq!(ticket.token.len(), 64);
    assert!(ticket
        .token
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    assert!(
        fx.events().is_empty(),
        "tokens must never be written to the event log"
    );

    let meta = fx.meta();
    let stored = meta.resume_token_hash.expect("hash stored");
    assert_ne!(stored, ticket.token);
    assert_eq!(stored.len(), 64);

    let outcome = resume_with_token(&fx.store, &fx.session_id, 0, &ticket.token).expect("resume");
    assert_eq!(outcome.previous_epoch, 0);
    assert_eq!(outcome.epoch, 1);
    assert_eq!(outcome.resumed_from_seq, 0);
    assert!(outcome.interrupted_steps.is_empty());
    assert!(outcome.unmatched_actions.is_empty());

    let meta = fx.meta();
    assert_eq!(meta.session_epoch, 1);
    assert!(meta.resume_token_hash.is_none(), "token must be consumed");

    assert!(matches!(
        resume_with_token(&fx.store, &fx.session_id, 1, &ticket.token),
        Err(RecoveryError::InvalidToken)
    ));
    assert_eq!(fx.meta().session_epoch, 1);
}

#[test]
fn forged_and_wrong_epoch_tokens_are_rejected_without_side_effects() {
    let fx = Fixture::new();
    let ticket = issue_resume_token(&fx.store, &fx.session_id).expect("issue");
    let forged = "0".repeat(64);
    let too_long = ticket.token.repeat(5);

    for candidate in [forged.as_str(), "", "not-a-token", too_long.as_str()] {
        assert!(matches!(
            resume_with_token(&fx.store, &fx.session_id, 0, candidate),
            Err(RecoveryError::InvalidToken)
        ));
        assert_eq!(fx.meta().session_epoch, 0);
        assert!(fx.meta().resume_token_hash.is_some());
    }

    assert!(matches!(
        resume_with_token(&fx.store, &fx.session_id, 99, &ticket.token),
        Err(RecoveryError::InvalidToken)
    ));
    let expected_hash = super::util::sha256_hex(ticket.token.as_bytes());
    let meta = fx.meta();
    assert_eq!(meta.session_epoch, 0);
    assert_eq!(
        meta.resume_token_hash.as_deref(),
        Some(expected_hash.as_str())
    );
}

#[test]
fn issuing_a_new_token_invalidates_the_previous_one() {
    let fx = Fixture::new();
    let first = issue_resume_token(&fx.store, &fx.session_id).expect("first");
    let second = issue_resume_token(&fx.store, &fx.session_id).expect("second");
    assert_ne!(first.token, second.token);
    assert!(matches!(
        resume_with_token(&fx.store, &fx.session_id, 0, &first.token),
        Err(RecoveryError::InvalidToken)
    ));
    resume_with_token(&fx.store, &fx.session_id, 0, &second.token).expect("second resume");
    assert_eq!(fx.meta().session_epoch, 1);
}

#[test]
fn resume_token_is_bound_to_the_session() {
    let fx = Fixture::new();
    let ticket = issue_resume_token(&fx.store, &fx.session_id).expect("issue");

    let other_id = Uuid::now_v7().to_string();
    fx.store
        .create_session(SessionMeta::new(&other_id, "wk", "C:/workspace"))
        .expect("create other session");
    assert!(matches!(
        resume_with_token(&fx.store, &other_id, 0, &ticket.token),
        Err(RecoveryError::InvalidToken)
    ));
    assert_eq!(fx.meta().session_epoch, 0, "original session unchanged");
}

#[test]
fn old_meta_without_recovery_fields_deserialises_to_defaults() {
    let fx = Fixture::new();
    let paths = fx.paths();
    let value: Value = serde_json::from_slice(&std::fs::read(paths.meta_path()).unwrap()).unwrap();
    let mut object = value.as_object().unwrap().clone();
    object.remove("session_epoch");
    object.remove("resume_token_hash");
    std::fs::write(
        paths.meta_path(),
        serde_json::to_vec_pretty(&Value::Object(object)).unwrap(),
    )
    .unwrap();

    let meta = SessionMeta::load(&paths).expect("old meta loads");
    assert_eq!(meta.session_epoch, 0);
    assert!(meta.resume_token_hash.is_none());

    let ticket = issue_resume_token(&fx.store, &fx.session_id).expect("issue on old meta");
    assert_eq!(ticket.epoch, 0);
    resume_with_token(&fx.store, &fx.session_id, 0, &ticket.token).expect("resume old meta");
    assert_eq!(fx.meta().session_epoch, 1);
}

#[test]
fn meta_roundtrip_preserves_recovery_fields() {
    let fx = Fixture::new();
    let paths = fx.paths();
    let mut meta = SessionMeta::load(&paths).expect("load");
    meta.session_epoch = 7;
    meta.resume_token_hash = Some("ab".repeat(32));
    meta.save(&paths).expect("save");

    let loaded = SessionMeta::load(&paths).expect("reload");
    assert_eq!(loaded, meta);
    assert_eq!(loaded.session_epoch, 7);
    assert_eq!(loaded.resume_token_hash, Some("ab".repeat(32)));
}

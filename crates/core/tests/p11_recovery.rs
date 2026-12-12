//! P11-C: crash recovery integration tests.
//!
//! Contract: `data/decisions/0011-p11-recovery-contract.md` §1–§2, §4 and
//! `data/SPEC-v2.md` §9.
//!
//! These tests drive only the public `witcode_core::recovery` API. The kill
//! scenario uses the same "test binary re-invokes itself" pattern as
//! `p2_crash.rs`: the child opens a write-ahead claim, starts a turn/step/tool,
//! then keeps appending events until the parent kills it.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use witcode_core::events::Event;
use witcode_core::recovery::{
    issue_resume_token, resume_with_token, ClaimState, ClaimStore, RecoveryError, RecoveryManager,
    TurnClaim,
};
use witcode_core::session::{SessionMeta, SessionPaths, SessionStore};

const SESSION_ID: &str = "0199c0f0-0000-7000-8000-00000000d11a";
const UNKNOWN_SESSION_ID: &str = "0199c0f0-0000-7000-8000-00000000d11b";
const TURN_ID: &str = "turn-p11-recovery";
const STEP_ID: &str = "step-p11-recovery";
const CALL_ID: &str = "call-p11-recovery";
const APPROVAL_ID: &str = "approval-p11-recovery";
const RUN_COUNT: u64 = 7;

const CHILD_ENV: &str = "WITCODE_P11_RECOVERY_CHILD";
const CHILD_TEST_NAME: &str = "recovery_writer_child_entry";
const MARKER: &str = "p11-recovery";
const MIN_CHILD_ACKS: usize = 5;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn open_store(root: &Path) -> SessionStore {
    SessionStore::open(root).expect("open session store")
}

fn create_session(store: &SessionStore, session_id: &str) -> SessionPaths {
    let meta = SessionMeta::new(
        session_id,
        "p11-recovery-workspace",
        "C:/p11-recovery-workspace",
    );
    store.create_session(meta).expect("create session");
    SessionPaths::new(store.root(), session_id)
}

fn event(session_id: &str, kind: &str, payload: Value) -> Event {
    Event::new_session(session_id, kind, payload).expect("construct session event")
}

fn session_created() -> Event {
    event(
        SESSION_ID,
        "session/created",
        json!({
            "workspace_key": "p11-recovery-workspace",
            "workspace_path": "C:/p11-recovery-workspace",
        }),
    )
}

fn append(store: &SessionStore, event: Event) -> Event {
    store.append(event).expect("append event")
}

fn count_kind(events: &[Event], kind: &str) -> usize {
    events.iter().filter(|event| event.kind == kind).count()
}

fn recovered(store: &SessionStore) -> Vec<witcode_core::recovery::RecoveryReport> {
    RecoveryManager::recover(store).expect("recover sessions")
}

// ---------------------------------------------------------------------------
// scenario 1: open claim + unclosed step/tool/turn
// ---------------------------------------------------------------------------

#[test]
fn recover_open_claim_settles_unfinished_turn_and_is_idempotent() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    let paths = create_session(&store, SESSION_ID);
    append(&store, session_created());

    let claims = ClaimStore::new(&paths);
    let opened = claims
        .open(TurnClaim::new(SESSION_ID, TURN_ID, RUN_COUNT))
        .expect("open write-ahead claim");
    assert_eq!(opened.state, ClaimState::Open);
    assert!(claims.path_for(TURN_ID).expect("claim path").exists());
    assert_eq!(claims.list_open().expect("list open claims").len(), 1);

    append(
        &store,
        event(SESSION_ID, "turn/started", json!({"run_count": RUN_COUNT})).with_turn_id(TURN_ID),
    );
    append(
        &store,
        event(SESSION_ID, "step/started", json!({"round": 1}))
            .with_turn_id(TURN_ID)
            .with_step_id(STEP_ID),
    );
    append(
        &store,
        event(
            SESSION_ID,
            "tool/intent",
            json!({
                "call_id": CALL_ID,
                "tool": "write_file",
                "args": {"path": "src/lib.rs"},
                "target_paths": ["src/lib.rs"],
            }),
        )
        .with_turn_id(TURN_ID)
        .with_step_id(STEP_ID),
    );
    // `tool/call` for the same call id must merge with `tool/intent`, not
    // produce a second orphan.
    append(
        &store,
        event(
            SESSION_ID,
            "tool/call",
            json!({"call_id": CALL_ID, "tool": "write_file"}),
        )
        .with_turn_id(TURN_ID)
        .with_step_id(STEP_ID),
    );
    // A pending approval cannot be revived by recovery; it must be reported.
    append(
        &store,
        event(
            SESSION_ID,
            "approval/asked",
            json!({"correlation_id": APPROVAL_ID, "subject": "command"}),
        )
        .with_turn_id(TURN_ID)
        .with_step_id(STEP_ID),
    );

    let resumed_from_seq = store
        .last_seq(SESSION_ID)
        .expect("last seq before recovery");
    let before = store.read_all(SESSION_ID).expect("log before recovery");

    let reports = recovered(&store);
    assert_eq!(reports.len(), 1, "exactly one session has an open claim");
    let report = &reports[0];
    assert_eq!(report.session_id, SESSION_ID);
    assert_eq!(report.epoch, 1);
    assert_eq!(report.resumed_from_seq, resumed_from_seq);
    assert_eq!(report.interrupted_steps, vec![STEP_ID.to_owned()]);
    assert_eq!(report.orphaned_calls, vec![CALL_ID.to_owned()]);
    assert_eq!(report.unmatched_actions, vec![CALL_ID.to_owned()]);
    assert_eq!(report.synthesized_results, 1);
    assert_eq!(report.aborted_turns, vec![TURN_ID.to_owned()]);
    assert_eq!(
        report.approval_waiting_lost,
        vec![APPROVAL_ID.to_owned()],
        "pending approvals must be reported as lost, not revived"
    );

    let after = store.read_all(SESSION_ID).expect("log after recovery");
    assert_eq!(after.len(), before.len() + 4);
    let appended = &after[before.len()..];
    let kinds: Vec<&str> = appended.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "session/resumed",
            "step/interrupted",
            "tool/result",
            "turn/aborted"
        ],
        "settlement order must be resumed -> step -> tool -> turn"
    );

    let resumed = &appended[0];
    assert_eq!(resumed.payload["from_seq"], json!(resumed_from_seq));
    assert_eq!(resumed.payload["epoch"], json!(1));

    let interrupted = &appended[1];
    assert_eq!(interrupted.step_id.as_deref(), Some(STEP_ID));
    assert_eq!(interrupted.turn_id.as_deref(), Some(TURN_ID));
    assert_eq!(interrupted.payload["reason"], json!("recovered"));

    let synthesized = &appended[2];
    assert_eq!(synthesized.payload["call_id"], json!(CALL_ID));
    assert_eq!(synthesized.payload["status"], json!("error"));
    assert_eq!(synthesized.payload["code"], json!("interrupted"));
    assert_eq!(
        synthesized.payload["body"],
        json!("tool result missing (interrupted)")
    );
    assert_eq!(synthesized.turn_id.as_deref(), Some(TURN_ID));
    assert_eq!(synthesized.step_id.as_deref(), Some(STEP_ID));

    let aborted = &appended[3];
    assert_eq!(aborted.turn_id.as_deref(), Some(TURN_ID));
    assert_eq!(aborted.payload["reason"], json!("recovered"));

    assert!(
        after.iter().all(|event| event.kind != "approval/decided"),
        "recovery must not fabricate an approval decision"
    );

    let released = claims
        .read(TURN_ID)
        .expect("read claim after recovery")
        .expect("released claim must remain on disk");
    assert_eq!(released.state, ClaimState::Released);
    assert!(claims.list_open().expect("list open claims").is_empty());

    let meta = SessionMeta::load(&paths).expect("load meta");
    assert_eq!(meta.session_epoch, 1);
    assert_eq!(meta.resume_token_hash, None);

    // Idempotence: a second recovery neither appends nor reports anything.
    let snapshot = store
        .read_all(SESSION_ID)
        .expect("snapshot before second run");
    let second = recovered(&store);
    assert!(second.is_empty(), "second recovery must not report work");
    assert_eq!(
        store.read_all(SESSION_ID).expect("log after second run"),
        snapshot,
        "second recovery must not append events"
    );
    assert_eq!(count_kind(&snapshot, "tool/result"), 1);
    assert_eq!(count_kind(&snapshot, "step/interrupted"), 1);
    assert_eq!(count_kind(&snapshot, "turn/aborted"), 1);
    assert_eq!(count_kind(&snapshot, "session/resumed"), 1);
}

#[test]
fn unclaimed_open_work_is_not_settled() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    create_session(&store, SESSION_ID);
    append(&store, session_created());
    append(
        &store,
        event(SESSION_ID, "turn/started", json!({"run_count": RUN_COUNT})).with_turn_id(TURN_ID),
    );
    append(
        &store,
        event(SESSION_ID, "step/started", json!({}))
            .with_turn_id(TURN_ID)
            .with_step_id(STEP_ID),
    );
    append(
        &store,
        event(
            SESSION_ID,
            "tool/intent",
            json!({"call_id": CALL_ID, "tool": "write_file"}),
        )
        .with_turn_id(TURN_ID)
        .with_step_id(STEP_ID),
    );

    let before = store.read_all(SESSION_ID).expect("log before recovery");
    assert!(recovered(&store).is_empty());
    assert_eq!(
        store.read_all(SESSION_ID).expect("log after recovery"),
        before,
        "sessions without a write-ahead claim must be left untouched"
    );
}

// ---------------------------------------------------------------------------
// scenario 2: resume token / session epoch
// ---------------------------------------------------------------------------

#[test]
fn resume_tokens_require_match_token_epoch_and_are_one_time() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    let paths = create_session(&store, SESSION_ID);
    append(&store, session_created());
    // Continuation info is reported but not settled by a token resume.
    append(
        &store,
        event(SESSION_ID, "step/started", json!({}))
            .with_turn_id(TURN_ID)
            .with_step_id(STEP_ID),
    );
    append(
        &store,
        event(
            SESSION_ID,
            "tool/intent",
            json!({"call_id": CALL_ID, "tool": "write_file"}),
        )
        .with_turn_id(TURN_ID)
        .with_step_id(STEP_ID),
    );
    append(
        &store,
        event(
            SESSION_ID,
            "approval/asked",
            json!({"correlation_id": APPROVAL_ID}),
        )
        .with_turn_id(TURN_ID)
        .with_step_id(STEP_ID),
    );

    let log_before = store.read_all(SESSION_ID).expect("log before resume");
    let first = issue_resume_token(&store, SESSION_ID).expect("issue first token");
    assert_eq!(first.session_id, SESSION_ID);
    assert_eq!(first.epoch, 0);
    assert_eq!(first.token.len(), 64, "32 random bytes as lowercase hex");
    assert!(first.token.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(
        !format!("{first:?}").contains(&first.token),
        "Debug must redact the token"
    );

    let meta = SessionMeta::load(&paths).expect("meta after issue");
    let stored_hash = meta
        .resume_token_hash
        .as_deref()
        .expect("token hash stored in meta");
    assert_eq!(stored_hash.len(), 64);
    assert_ne!(stored_hash, first.token, "only the hash may be persisted");
    assert_eq!(meta.session_epoch, 0);

    // The token itself is never written to the event log.
    let log_json = serde_json::to_string(&log_before).expect("serialize log");
    assert!(!log_json.contains(&first.token));
    assert!(!log_json.contains(stored_hash));

    let outcome = resume_with_token(&store, SESSION_ID, first.epoch, &first.token)
        .expect("valid token resumes");
    assert_eq!(outcome.session_id, SESSION_ID);
    assert_eq!(outcome.previous_epoch, 0);
    assert_eq!(outcome.epoch, 1);
    assert_eq!(outcome.resumed_from_seq, 4);
    assert_eq!(outcome.interrupted_steps, vec![STEP_ID.to_owned()]);
    assert_eq!(outcome.unmatched_actions, vec![CALL_ID.to_owned()]);
    assert_eq!(outcome.approval_waiting_lost, vec![APPROVAL_ID.to_owned()]);
    assert_eq!(
        store.read_all(SESSION_ID).expect("log after resume"),
        log_before,
        "token resume appends no settlement events"
    );

    let meta = SessionMeta::load(&paths).expect("meta after resume");
    assert_eq!(meta.session_epoch, 1);
    assert_eq!(meta.resume_token_hash, None, "token is consumed once");

    // Replaying the consumed token fails.
    assert!(matches!(
        resume_with_token(&store, SESSION_ID, first.epoch, &first.token),
        Err(RecoveryError::InvalidToken)
    ));

    let second = issue_resume_token(&store, SESSION_ID).expect("issue second token");
    assert_eq!(second.epoch, 1);

    // Forged token at the right epoch fails.
    let forged = "ab".repeat(32);
    assert!(matches!(
        resume_with_token(&store, SESSION_ID, second.epoch, &forged),
        Err(RecoveryError::InvalidToken)
    ));

    // Valid token presented with an old epoch fails and is not consumed.
    assert!(matches!(
        resume_with_token(&store, SESSION_ID, 0, &second.token),
        Err(RecoveryError::InvalidToken)
    ));
    let meta = SessionMeta::load(&paths).expect("meta after failed attempts");
    assert_eq!(meta.session_epoch, 1);
    assert!(meta.resume_token_hash.is_some());

    let second_outcome = resume_with_token(&store, SESSION_ID, second.epoch, &second.token)
        .expect("correct epoch and token resumes");
    assert_eq!(second_outcome.previous_epoch, 1);
    assert_eq!(second_outcome.epoch, 2);
    assert_eq!(
        SessionMeta::load(&paths)
            .expect("meta after second resume")
            .session_epoch,
        2
    );
    assert!(matches!(
        resume_with_token(&store, SESSION_ID, first.epoch, &first.token),
        Err(RecoveryError::InvalidToken)
    ));

    // Unknown sessions are not recreated to hide the failure.
    let unknown_paths = SessionPaths::new(store.root(), UNKNOWN_SESSION_ID);
    assert!(matches!(
        issue_resume_token(&store, UNKNOWN_SESSION_ID),
        Err(RecoveryError::SessionNotFound(_))
    ));
    assert!(matches!(
        resume_with_token(&store, UNKNOWN_SESSION_ID, 0, &forged),
        Err(RecoveryError::SessionNotFound(_))
    ));
    assert!(
        !unknown_paths.session_dir().exists(),
        "failed recovery must not create a session directory"
    );
}

// ---------------------------------------------------------------------------
// scenario 3: kill while the child is appending with an open claim
// ---------------------------------------------------------------------------

struct WriterOptions {
    root: PathBuf,
    session_id: String,
}

fn parse_writer_options(args: impl Iterator<Item = String>) -> Result<WriterOptions, String> {
    let mut root = None;
    let mut session_id = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => {
                root = Some(PathBuf::from(args.next().ok_or("--root requires a value")?));
            }
            "--session" => {
                session_id = Some(args.next().ok_or("--session requires a value")?);
            }
            _ => {}
        }
    }
    Ok(WriterOptions {
        root: root.ok_or("missing --root")?,
        session_id: session_id.ok_or("missing --session")?,
    })
}

fn run_writer(options: &WriterOptions) -> ! {
    let store = match SessionStore::open(&options.root) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("writer: cannot open store: {err}");
            std::process::exit(2);
        }
    };
    let paths = SessionPaths::new(&options.root, &options.session_id);
    let claims = ClaimStore::new(&paths);
    let result = (|| -> Result<u64, String> {
        claims
            .open(TurnClaim::new(&options.session_id, TURN_ID, RUN_COUNT))
            .map_err(|err| format!("open claim: {err}"))?;
        store
            .append(
                event(
                    &options.session_id,
                    "turn/started",
                    json!({"run_count": RUN_COUNT}),
                )
                .with_turn_id(TURN_ID),
            )
            .map_err(|err| format!("append turn/started: {err}"))?;
        store
            .append(
                event(&options.session_id, "step/started", json!({"round": 1}))
                    .with_turn_id(TURN_ID)
                    .with_step_id(STEP_ID),
            )
            .map_err(|err| format!("append step/started: {err}"))?;
        let last = store
            .append(
                event(
                    &options.session_id,
                    "tool/intent",
                    json!({
                        "call_id": CALL_ID,
                        "tool": "write_file",
                        "args": {"path": "src/lib.rs"},
                    }),
                )
                .with_turn_id(TURN_ID)
                .with_step_id(STEP_ID),
            )
            .map_err(|err| format!("append tool/intent: {err}"))?;
        Ok(last.seq)
    })();

    let ready_seq = match result {
        Ok(seq) => seq,
        Err(err) => {
            eprintln!("writer: {err}");
            std::process::exit(2);
        }
    };

    let mut stdout = std::io::stdout().lock();
    if writeln!(stdout, "READY {ready_seq}").is_err() || stdout.flush().is_err() {
        std::process::exit(2);
    }
    drop(stdout);

    let mut n = 0u64;
    loop {
        let stored = match store.append(event(
            &options.session_id,
            "message/user",
            json!({"marker": MARKER, "n": n}),
        )) {
            Ok(stored) => stored,
            Err(err) => {
                eprintln!("writer: append n={n} failed: {err}");
                std::process::exit(2);
            }
        };
        let mut stdout = std::io::stdout().lock();
        if writeln!(stdout, "ACK {} {}", stored.seq, n).is_err() || stdout.flush().is_err() {
            std::process::exit(2);
        }
        drop(stdout);
        n += 1;
        thread::sleep(Duration::from_millis(2));
    }
}

/// Child entry: returns immediately unless spawned by the kill scenario.
#[test]
fn recovery_writer_child_entry() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let options = match parse_writer_options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("writer: bad arguments: {err}");
            std::process::exit(2);
        }
    };
    run_writer(&options);
}

fn spawn_writer(root: &Path) -> Child {
    let exe = std::env::current_exe().expect("current test executable");
    Command::new(exe)
        .arg("--exact")
        .arg(CHILD_TEST_NAME)
        .arg("--nocapture")
        .arg("--")
        .arg("--root")
        .arg(root)
        .arg("--session")
        .arg(SESSION_ID)
        .env(CHILD_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn recovery writer child")
}

#[test]
fn kill_during_append_then_recover_settles_exactly_once() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    create_session(&store, SESSION_ID);
    append(&store, session_created());
    drop(store);

    let mut child = spawn_writer(dir.path());
    let stdout = child.stdout.take().expect("child stdout");
    let mut lines = BufReader::new(stdout).lines();

    let mut ready_seq = None;
    let mut acked = Vec::new();
    while acked.len() < MIN_CHILD_ACKS {
        let line = match lines.next() {
            Some(Ok(line)) => line,
            Some(Err(err)) => panic!("read child stdout: {err}"),
            None => panic!(
                "child exited before READY plus {MIN_CHILD_ACKS} ACKs (ready={ready_seq:?}, acks={})",
                acked.len()
            ),
        };
        if let Some(rest) = line.strip_prefix("READY ") {
            ready_seq = Some(rest.trim().parse::<u64>().expect("READY seq"));
            continue;
        }
        let Some(rest) = line.strip_prefix("ACK ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        if let (Some(seq), Some(n)) = (parts.next(), parts.next()) {
            if let (Ok(seq), Ok(n)) = (seq.parse::<u64>(), n.parse::<u64>()) {
                acked.push((seq, n));
            }
        }
    }
    let ready_seq = ready_seq.expect("child announced READY before ACKs");
    let last_acked = acked.last().expect("at least one ACK").0;

    let _ = child.kill();
    child.wait().expect("wait for killed child");
    drop(lines);

    let reopened = open_store(dir.path());
    assert!(
        reopened.last_seq(SESSION_ID).expect("last seq after kill") >= last_acked,
        "events acknowledged by the child must survive the kill"
    );

    let reports = recovered(&reopened);
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(report.session_id, SESSION_ID);
    assert_eq!(report.epoch, 1);
    assert!(
        report.resumed_from_seq >= last_acked,
        "recovery must resume after every acknowledged append"
    );
    assert!(report.resumed_from_seq >= ready_seq);
    assert_eq!(report.interrupted_steps, vec![STEP_ID.to_owned()]);
    assert_eq!(report.orphaned_calls, vec![CALL_ID.to_owned()]);
    assert_eq!(report.synthesized_results, 1);
    assert_eq!(report.aborted_turns, vec![TURN_ID.to_owned()]);

    let events = reopened.read_all(SESSION_ID).expect("recovered log");
    assert_eq!(events[0].kind, "session/created");
    for (index, event) in events.iter().enumerate() {
        assert_eq!(
            event.seq,
            index as u64 + 1,
            "recovered seq must stay contiguous"
        );
    }
    assert_eq!(count_kind(&events, "session/resumed"), 1);
    assert_eq!(count_kind(&events, "step/interrupted"), 1);
    assert_eq!(count_kind(&events, "tool/result"), 1);
    assert_eq!(count_kind(&events, "turn/aborted"), 1);

    for (seq, n) in &acked {
        let event = events
            .get(usize::try_from(*seq - 1).expect("seq fits usize"))
            .unwrap_or_else(|| panic!("acknowledged seq {seq} missing after recovery"));
        assert_eq!(event.payload["marker"], json!(MARKER));
        assert_eq!(event.payload["n"].as_u64(), Some(*n));
    }

    let synthesized = events
        .iter()
        .find(|event| event.kind == "tool/result")
        .expect("synthetic tool result");
    assert_eq!(synthesized.payload["call_id"], json!(CALL_ID));
    assert_eq!(synthesized.payload["code"], json!("interrupted"));

    let claims = ClaimStore::new(&SessionPaths::new(reopened.root(), SESSION_ID));
    assert_eq!(
        claims
            .read(TURN_ID)
            .expect("read claim")
            .expect("claim")
            .state,
        ClaimState::Released
    );

    // Reopening and recovering again must not duplicate the settlement.
    let snapshot = reopened.read_all(SESSION_ID).expect("snapshot");
    assert!(recovered(&reopened).is_empty());
    assert_eq!(reopened.read_all(SESSION_ID).expect("log"), snapshot);
    assert_eq!(count_kind(&snapshot, "tool/result"), 1);
    assert_eq!(count_kind(&snapshot, "turn/aborted"), 1);
    assert_eq!(count_kind(&snapshot, "step/interrupted"), 1);
    assert_eq!(count_kind(&snapshot, "session/resumed"), 1);
}

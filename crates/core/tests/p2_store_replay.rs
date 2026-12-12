//! P2 replay at two levels:
//!
//! 1. 10k deterministic events are generated in memory and projected twice
//!    (byte-identical) to prove `deriveMessages` determinism at the contract
//!    size.
//! 2. A complete-turn prefix of the same generator goes through the real
//!    on-disk `SessionStore` (event files + JSONL mirror + SQLite index), the
//!    store is closed and reopened, and the reread log is projected twice.
//!
//! Performance trade-off: driving all 10k events through `SessionStore` costs
//! ~34 ms/event on Windows (event-file fsync + `.seq` watermark atomic rename +
//! JSONL fsync + SQLite `synchronous=FULL`), i.e. ~5.5 minutes per test run.
//! The acceptance suite therefore keeps the full 10k determinism check in
//! memory and runs 200 complete-turn events through the durable store (about
//! 7 seconds on the same machine); sequence allocation, reopen, replay and
//! projection are identical on both paths.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;
use witcode_core::events::Event;
use witcode_core::session::derive::{derive_messages, DerivedHistory};
use witcode_core::session::{SessionMeta, SessionStore};

const SESSION_ID: &str = "0199c0f0-0000-7000-8000-0000000d0001";
const EVENT_COUNT: usize = 10_000;
const STORE_EVENT_COUNT: usize = 200;
const UUID_BASE: u128 = 0x0199_c0f0_0000_7000_8000_0000_000d_0000;

fn event_for(seq: u64, turn: u64, kind: &str, payload: Value) -> Event {
    let ts = DateTime::<Utc>::from_timestamp(1_790_000_000 + seq as i64, 0)
        .expect("deterministic timestamp in range");
    Event::new_session(SESSION_ID, kind, payload)
        .expect("valid session event")
        .with_id(Uuid::from_u128(UUID_BASE + u128::from(seq)))
        .with_ts(ts)
        .with_seq(seq)
        .with_turn_id(format!("turn-{turn}"))
}

/// Deterministic generator covering turn/step/message/tool/approval/profile.
///
/// Every assistant tool call is followed by exactly one `message/tool`, so a
/// complete-turn prefix must project without warnings: any warning means
/// storage/replay reordered or dropped events.
fn generate_events() -> Vec<Event> {
    let mut specs: Vec<(u64, String, Value)> = Vec::with_capacity(EVENT_COUNT);
    specs.push((
        0,
        "session/created".to_owned(),
        json!({
            "workspace_key": "p2-store-replay",
            "workspace_path": "C:/p2-store-replay",
            "profile_id": "profile-default"
        }),
    ));

    let mut turn = 0u64;
    // 10 base events per turn + up to 4 optional events.
    while specs.len() < EVENT_COUNT - 14 {
        turn += 1;
        let call_id = format!("call_{turn}");
        let name = if turn.is_multiple_of(3) {
            "fs_write"
        } else {
            "fs_read"
        };
        let path = format!("/p2-store-replay/{turn}.txt");

        specs.push((turn, "turn/started".to_owned(), json!({"run_count": turn})));
        specs.push((turn, "step/started".to_owned(), json!({"round": 1})));
        specs.push((
            turn,
            "message/user".to_owned(),
            json!({"text": format!("用户请求 {turn}：读取或写入 {path}")}),
        ));
        specs.push((
            turn,
            "message/assistant".to_owned(),
            json!({
                "text": format!("正在处理第 {turn} 轮"),
                "tool_calls": [{
                    "call_id": call_id,
                    "name": name,
                    "args": {"path": path}
                }]
            }),
        ));
        specs.push((
            turn,
            "tool/intent".to_owned(),
            json!({
                "call_id": call_id,
                "name": name,
                "args": {"path": path},
                "target_paths": [path]
            }),
        ));
        specs.push((
            turn,
            "tool/call".to_owned(),
            json!({"call_id": call_id, "name": name, "args": {"path": path}}),
        ));
        specs.push((
            turn,
            "tool/result".to_owned(),
            json!({
                "call_id": call_id,
                "status": "ok",
                "code": 0,
                "summary": "ok",
                "body": format!("result {turn}"),
                "artifact_refs": []
            }),
        ));
        specs.push((
            turn,
            "message/tool".to_owned(),
            json!({
                "call_id": call_id,
                "status": "ok",
                "body": format!("tool output {turn}"),
                "truncated": false
            }),
        ));

        if turn.is_multiple_of(7) {
            specs.push((
                turn,
                "approval/asked".to_owned(),
                json!({
                    "correlation_id": format!("approval-{turn}"),
                    "subject": "fs_write",
                    "reason": "write requires approval"
                }),
            ));
            specs.push((
                turn,
                "approval/decided".to_owned(),
                json!({
                    "correlation_id": format!("approval-{turn}"),
                    "outcome": "approved",
                    "decision": {"by": "test"}
                }),
            ));
        }
        if turn.is_multiple_of(11) {
            specs.push((
                turn,
                "profile/switching".to_owned(),
                json!({"from": "profile-default", "to": "profile-alt"}),
            ));
            specs.push((
                turn,
                "profile/switched".to_owned(),
                json!({"from": "profile-default", "to": "profile-alt"}),
            ));
        }

        specs.push((turn, "step/completed".to_owned(), json!({"round": 1})));
        specs.push((
            turn,
            "turn/completed".to_owned(),
            json!({"status": "completed", "stop_reason": "done"}),
        ));
    }

    let mut filler = 0u64;
    while specs.len() < EVENT_COUNT - 1 {
        filler += 1;
        specs.push((
            turn,
            "message/user".to_owned(),
            json!({"text": format!("补充消息 {filler}")}),
        ));
    }
    specs.push((
        turn,
        "session/closed".to_owned(),
        json!({"reason": "fixture_complete"}),
    ));

    specs
        .into_iter()
        .enumerate()
        .map(|(index, (turn, kind, payload))| event_for(index as u64 + 1, turn, &kind, payload))
        .collect()
}

/// Largest prefix of at most `limit` events that ends on a finished turn, so
/// the durable-store replay exercises complete tool batches.
fn complete_turn_prefix(events: &[Event], limit: usize) -> Vec<Event> {
    let end = events
        .iter()
        .take(limit)
        .rposition(|event| event.kind == "turn/completed")
        .map_or(limit, |index| index + 1);
    events[..end].to_vec()
}

fn assert_deterministic_projection(events: &[Event]) -> DerivedHistory {
    let first = derive_messages(events);
    let second = derive_messages(events);
    assert_eq!(first, second, "deriveMessages must be deterministic");
    assert_eq!(
        serde_json::to_vec(&first).expect("serialize first"),
        serde_json::to_vec(&second).expect("serialize second"),
        "deriveMessages must be byte-identical for the same input"
    );
    assert!(!first.messages.is_empty());
    assert!(
        first.unmatched_calls.is_empty(),
        "generator pairs every call: {:?}",
        first.unmatched_calls
    );
    assert!(
        first.warnings.is_empty(),
        "a well-formed generated stream must project without warnings: {:?}",
        first.warnings
    );
    first
}

fn assert_kind_coverage(events: &[Event]) {
    for kind in [
        "session/created",
        "turn/started",
        "step/started",
        "message/user",
        "message/assistant",
        "message/tool",
        "tool/intent",
        "tool/call",
        "tool/result",
        "approval/asked",
        "approval/decided",
        "profile/switching",
        "profile/switched",
        "step/completed",
        "turn/completed",
        "session/closed",
    ] {
        assert!(
            events.iter().any(|event| event.kind == kind),
            "generated log must contain {kind}"
        );
    }
}

#[test]
fn ten_thousand_generated_events_project_deterministically() {
    let events = generate_events();
    assert_eq!(events.len(), EVENT_COUNT);
    assert_eq!(events.first().map(|event| event.seq), Some(1));
    assert_eq!(
        events.last().map(|event| event.seq),
        Some(EVENT_COUNT as u64)
    );
    for pair in events.windows(2) {
        assert_eq!(pair[0].seq + 1, pair[1].seq, "seq must be contiguous");
    }
    assert_kind_coverage(&events);
    assert_deterministic_projection(&events);
}

#[test]
fn store_append_reopen_replays_complete_turns_deterministically() {
    let all = generate_events();
    let events = complete_turn_prefix(&all, STORE_EVENT_COUNT);
    assert!(
        events.len() >= STORE_EVENT_COUNT / 2,
        "prefix unexpectedly short: {}",
        events.len()
    );
    assert_eq!(
        events.last().map(|event| event.kind.as_str()),
        Some("turn/completed")
    );

    let dir = TempDir::new().expect("create tempdir");
    let store = SessionStore::open(dir.path()).expect("open store");
    let meta = SessionMeta::new(SESSION_ID, "p2-store-replay", "C:/p2-store-replay");
    store.create_session(meta).expect("create session");

    for (index, event) in events.iter().cloned().enumerate() {
        let stored = store
            .append(event)
            .unwrap_or_else(|err| panic!("append seq {}: {err}", index + 1));
        assert_eq!(stored.seq, index as u64 + 1);
    }
    assert_eq!(
        store.last_seq(SESSION_ID).expect("last seq"),
        events.len() as u64
    );
    drop(store);

    let reopened = SessionStore::open(dir.path()).expect("reopen store");
    let read = reopened.read_all(SESSION_ID).expect("read all events");
    assert_eq!(read.len(), events.len());

    let seqs: Vec<u64> = read.iter().map(|event| event.seq).collect();
    assert_eq!(seqs, (1..=events.len() as u64).collect::<Vec<_>>());
    let unique: HashSet<u64> = seqs.iter().copied().collect();
    assert_eq!(unique.len(), events.len(), "seq values must be unique");

    let last = read.len() - 1;
    let range = reopened
        .read_range(SESSION_ID, 1, 3)
        .expect("bounded range read");
    assert_eq!(range.len(), 3);
    assert_eq!(range.last().map(|event| event.seq), Some(3));
    assert_eq!(read[last].seq, events.len() as u64);

    assert_deterministic_projection(&read);

    // Rebuilding the index from the event files must keep the same history.
    assert_eq!(
        reopened.rebuild_index(SESSION_ID).expect("rebuild index"),
        events.len() as u64
    );
    assert_eq!(
        reopened.read_all(SESSION_ID).expect("read after rebuild"),
        read
    );
}

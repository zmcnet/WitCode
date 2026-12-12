//! P4-D end-to-end projection protocol tests.
//!
//! These tests exercise the real P2 [`SessionStore`] together with the P4
//! [`ProjectionHub`] and [`ProjectionClient`]. They cover decision 0004 §8:
//!
//! - a persisted session log projects to a snapshot;
//! - hub deltas are applied by the client with strictly consecutive revisions;
//! - a deliberately dropped delta is detected via `base_rev` and recovered by a
//!   fresh snapshot without losing messages;
//! - a malformed RFC 6902 patch forces a resync instead of corrupting the cache;
//! - 100 persisted events produce a state whose `last_seq` equals its message
//!   count, both from a snapshot and through the incremental delta chain.

use serde_json::{json, Value};
use tempfile::TempDir;
use witcode_core::events::Event;
use witcode_core::projection::{
    ApplyOutcome, Delta, ProjectionClient, ProjectionHub, ProjectionMessage, ProjectionState,
    Snapshot,
};
use witcode_core::session::{SessionMeta, SessionStore};

/// Session ids are canonical lowercase UUIDs (decision 0002 §4).
const SESSION_ID: &str = "0199c0f0-0000-7000-8000-0000000004e2";

fn new_store(temp: &TempDir) -> SessionStore {
    let root = temp.path().join("data");
    SessionStore::open(root).expect("open session store")
}

fn create_session(store: &SessionStore) {
    let workspace = store.root().join("workspace");
    let meta = SessionMeta::new(SESSION_ID, "p4-workspace-key", workspace);
    store.create_session(meta).expect("create session");
}

fn append(store: &SessionStore, kind: &str, payload: Value) -> Event {
    let event = Event::new_session(SESSION_ID, kind, payload).expect("valid session event");
    store.append(event).expect("append event")
}

fn user(text: &str) -> Value {
    json!({ "text": text })
}

fn assistant(text: &str, calls: Value) -> Value {
    json!({ "text": text, "tool_calls": calls })
}

fn tool(call_id: &str, body: &str) -> Value {
    json!({ "call_id": call_id, "status": "ok", "body": body })
}

fn message_texts(state: &Value) -> Vec<String> {
    state["messages"]
        .as_array()
        .expect("projection state has a messages array")
        .iter()
        .map(|message| {
            message["content"]
                .as_str()
                .expect("projection message has text content")
                .to_owned()
        })
        .collect()
}

#[test]
fn persisted_session_projects_to_snapshot() {
    let temp = TempDir::new().expect("temp dir");
    let store = new_store(&temp);
    create_session(&store);

    append(&store, "message/user", user("hello"));
    append(
        &store,
        "message/assistant",
        assistant(
            "reading a file",
            json!([{ "call_id": "c1", "name": "read", "args": { "path": "a.txt" } }]),
        ),
    );
    append(&store, "message/tool", tool("c1", "file contents"));
    append(&store, "turn/started", json!({ "run_count": 1 }));
    append(&store, "turn/completed", json!({ "status": "ok" }));

    let events = store.read_all(SESSION_ID).expect("read session log");
    assert_eq!(events.len(), 5);
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5]
    );

    let hub = ProjectionHub::open(SESSION_ID.to_owned(), events);
    let snapshot = hub.snapshot();
    assert_eq!(snapshot.gen, 1);
    assert_eq!(snapshot.rev, 0);
    assert_eq!(snapshot.state["session_id"], json!(SESSION_ID));
    assert_eq!(snapshot.state["status"], json!("idle"));
    assert_eq!(snapshot.state["last_seq"], json!(5));
    assert_eq!(snapshot.state["inbox"], json!([]));
    assert_eq!(message_texts(&snapshot.state).len(), 3);

    let messages = snapshot.state["messages"]
        .as_array()
        .expect("messages array");
    assert_eq!(messages[0]["id"], json!("m:0"));
    assert_eq!(messages[0]["role"], json!("user"));
    assert_eq!(messages[0]["content"], json!("hello"));
    assert_eq!(messages[1]["role"], json!("assistant"));
    assert_eq!(messages[1]["tool_calls"][0]["call_id"], json!("c1"));
    assert_eq!(messages[2]["role"], json!("tool"));
    assert_eq!(messages[2]["tool_call_id"], json!("c1"));
    assert_eq!(messages[2]["content"], json!("file contents"));

    let client = ProjectionClient::from_snapshot(snapshot);
    assert!(client.is_synchronized());
    assert_eq!(client.state(), hub.state());
    assert_eq!(client.rev(), 0);
}

#[test]
fn client_applies_consecutive_hub_deltas() {
    let mut hub = ProjectionHub::open(SESSION_ID.to_owned(), Vec::new());
    let mut client = ProjectionClient::from_snapshot(hub.snapshot());

    let events = vec![
        Event::new_session(SESSION_ID, "message/user", user("one"))
            .expect("event")
            .with_seq(1),
        Event::new_session(SESSION_ID, "turn/started", json!({ "run_count": 1 }))
            .expect("event")
            .with_seq(2),
        Event::new_session(
            SESSION_ID,
            "message/assistant",
            assistant("working", json!([])),
        )
        .expect("event")
        .with_seq(3),
        Event::new_session(SESSION_ID, "turn/completed", json!({ "status": "ok" }))
            .expect("event")
            .with_seq(4),
        Event::new_session(SESSION_ID, "message/user", user("two"))
            .expect("event")
            .with_seq(5),
    ];

    for (index, event) in events.into_iter().enumerate() {
        let expected_rev = index as u64;
        let delta = hub
            .apply(event)
            .expect("apply event")
            .expect("every event changes projection state");

        assert_eq!(delta.gen, 1);
        assert_eq!(delta.base_rev, expected_rev);
        assert!(!delta.patch.is_empty());

        assert_eq!(client.apply_delta(delta), ApplyOutcome::Applied);
        assert_eq!(client.rev(), expected_rev + 1);
        assert_eq!(client.state(), hub.state());
    }

    assert_eq!(hub.rev(), 5);
    assert_eq!(client.rev(), 5);
    assert_eq!(message_texts(client.state()), vec!["one", "working", "two"]);
    assert_eq!(client.state()["last_seq"], json!(5));
}

#[test]
fn dropped_delta_triggers_resync_and_snapshot_restores_all_messages() {
    let mut hub = ProjectionHub::open(SESSION_ID.to_owned(), Vec::new());
    let mut client = ProjectionClient::from_snapshot(hub.snapshot());

    let first = hub
        .apply(
            Event::new_session(SESSION_ID, "message/user", user("first"))
                .expect("event")
                .with_seq(1),
        )
        .expect("apply first")
        .expect("state changed");
    let lost = hub
        .apply(
            Event::new_session(SESSION_ID, "message/user", user("lost"))
                .expect("event")
                .with_seq(2),
        )
        .expect("apply lost")
        .expect("state changed");
    let third = hub
        .apply(
            Event::new_session(SESSION_ID, "message/user", user("third"))
                .expect("event")
                .with_seq(3),
        )
        .expect("apply third")
        .expect("state changed");

    // Client sees delta #1, then delta #3: delta #2 was dropped in transit.
    assert_eq!(client.apply_delta(first), ApplyOutcome::Applied);
    let state_before_gap = client.state().clone();
    let rev_before_gap = client.rev();
    assert_eq!(rev_before_gap, 1);

    let outcome = client.apply_delta(third);
    let ApplyOutcome::ResyncRequired { reason } = &outcome else {
        panic!("expected resync after a dropped delta, got {outcome:?}");
    };
    assert!(
        reason.contains("revision gap"),
        "resync reason should explain the gap: {reason}"
    );
    // A detected gap must not mutate the cache.
    assert_eq!(client.state(), &state_before_gap);
    assert_eq!(client.rev(), rev_before_gap);

    // The lost delta really was lost: the stale cache has only "first".
    assert_eq!(message_texts(client.state()), vec!["first"]);
    // Server-side state still contains every message.
    assert_eq!(message_texts(hub.state()), vec!["first", "lost", "third"]);
    // `lost` is consumed by the hub and is not needed for recovery.
    assert_eq!(lost.base_rev, 1);

    // Recovery: replace the cache with a fresh snapshot; no replay of deltas.
    let snapshot = hub.snapshot();
    assert_eq!(snapshot.rev, 3);
    client.apply_snapshot(snapshot);

    assert!(client.is_synchronized());
    assert_eq!(client.rev(), 3);
    assert_eq!(client.state(), hub.state());
    assert_eq!(
        message_texts(client.state()),
        vec!["first", "lost", "third"],
        "snapshot recovery must not lose any message"
    );
    assert_eq!(client.state()["last_seq"], json!(3));
}

#[test]
fn malformed_patch_forces_resync_without_mutating_cache() {
    let state = ProjectionState::from_events(
        SESSION_ID,
        &[
            Event::new_session(SESSION_ID, "message/user", user("hello"))
                .expect("event")
                .with_seq(1),
        ],
    );
    let snapshot = Snapshot {
        gen: 1,
        rev: 0,
        state: state.to_value().expect("state serialises"),
    };
    let mut client = ProjectionClient::from_snapshot(snapshot.clone());

    // `/messages/999/content` does not exist: `replace` must fail atomically.
    let bad_delta: Delta = serde_json::from_value(json!({
        "gen": client.gen(),
        "base_rev": client.rev(),
        "patch": [{
            "op": "replace",
            "path": "/messages/999/content",
            "value": "corrupted"
        }]
    }))
    .expect("valid delta JSON");

    let state_before = client.state().clone();
    let rev_before = client.rev();
    let outcome = client.apply_delta(bad_delta);

    let ApplyOutcome::ResyncRequired { reason } = &outcome else {
        panic!("expected resync for a malformed patch, got {outcome:?}");
    };
    assert!(
        reason.contains("patch application failed"),
        "resync reason should mention the patch failure: {reason}"
    );
    assert_eq!(client.state(), &state_before);
    assert_eq!(client.rev(), rev_before);
    assert_eq!(message_texts(client.state()), vec!["hello"]);

    // A fresh snapshot restores a synchronized cache.
    client.apply_snapshot(snapshot);
    assert!(client.is_synchronized());
    assert_eq!(message_texts(client.state()), vec!["hello"]);
}

#[test]
fn hundred_persisted_events_keep_last_seq_equal_to_message_count() {
    let temp = TempDir::new().expect("temp dir");
    let store = new_store(&temp);
    create_session(&store);

    for index in 0..100 {
        append(&store, "message/user", user(&format!("message {index}")));
    }

    let events = store.read_all(SESSION_ID).expect("read session log");
    assert_eq!(events.len(), 100);
    assert_eq!(store.last_seq(SESSION_ID).expect("last seq"), 100);

    // Snapshot path: opening a hub over the full persisted log.
    let hub = ProjectionHub::open(SESSION_ID.to_owned(), events.clone());
    let snapshot = hub.snapshot();
    let state = &snapshot.state;
    assert_eq!(state["last_seq"], json!(100));
    assert_eq!(
        state["messages"].as_array().expect("messages").len(),
        100,
        "last_seq and message count must agree"
    );

    let client = ProjectionClient::from_snapshot(snapshot);
    assert_eq!(client.state(), hub.state());

    // Incremental path: a fresh empty hub/client applies the same 100 events.
    let mut incremental = ProjectionHub::open(SESSION_ID.to_owned(), Vec::new());
    let mut incremental_client = ProjectionClient::from_snapshot(incremental.snapshot());
    for (index, event) in events.into_iter().enumerate() {
        let delta = incremental
            .apply(event)
            .expect("apply event")
            .expect("every message event changes state");
        assert_eq!(delta.base_rev, index as u64);
        assert_eq!(incremental_client.apply_delta(delta), ApplyOutcome::Applied);
        assert_eq!(incremental_client.rev(), index as u64 + 1);
        assert_eq!(incremental_client.state(), incremental.state());
    }

    assert_eq!(incremental_client.rev(), 100);
    assert_eq!(incremental_client.state()["last_seq"], json!(100));
    assert_eq!(
        incremental_client.state()["messages"]
            .as_array()
            .expect("messages")
            .len(),
        100
    );
    assert_eq!(incremental_client.state(), hub.state());
}

#[test]
fn server_resync_starts_a_new_generation_and_requires_snapshot() {
    let mut hub = ProjectionHub::open(SESSION_ID.to_owned(), Vec::new());
    let mut client = ProjectionClient::from_snapshot(hub.snapshot());

    let delta = hub
        .apply(
            Event::new_session(SESSION_ID, "turn/started", json!({ "run_count": 1 }))
                .expect("event")
                .with_seq(1),
        )
        .expect("apply event")
        .expect("state changed");
    assert_eq!(client.apply_delta(delta), ApplyOutcome::Applied);
    assert_eq!(client.rev(), 1);

    let snapshot = hub.resync();
    assert_eq!(snapshot.gen, 2);
    assert_eq!(snapshot.rev, 0);

    // The server announces the new generation before any new delta.
    let outcome = client.apply_message(ProjectionMessage::ResyncRequired {
        gen: 2,
        reason: "server requested resync".to_owned(),
    });
    assert!(matches!(outcome, ApplyOutcome::ResyncRequired { .. }));
    assert!(!client.is_synchronized());
    assert_eq!(client.gen(), 2);
    assert_eq!(client.rev(), 0);

    // A delta from the old generation is rejected even if `base_rev` matches.
    let stale = Delta {
        gen: 1,
        base_rev: 1,
        patch: Vec::new(),
    };
    let outcome = client.apply_delta(stale);
    assert!(matches!(outcome, ApplyOutcome::ResyncRequired { .. }));
    assert!(outcome
        .resync_reason()
        .expect("resync reason")
        .contains("generation mismatch"));

    client.apply_snapshot(snapshot);
    assert_eq!(client.gen(), 2);
    assert_eq!(client.rev(), 0);
    assert_eq!(client.state(), hub.state());
}

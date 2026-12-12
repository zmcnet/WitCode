//! P2-C replay / deriveMessages integration tests.
//!
//! Covers the checked-in golden fixture, the corrupt-line fixture, a
//! deterministic in-process 10k-event replay, and focused ordering cases.
//! Node is never invoked: the 10k fixture is rebuilt in Rust inside a
//! `tempfile::TempDir`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use pretty_assertions::assert_eq;
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;
use witcode_core::events::Event;
use witcode_core::session::derive::{
    derive_messages, DeriveWarningKind, DerivedHistory, MISSING_TOOL_RESULT_BODY,
};
use witcode_core::session::replay::replay;

const TEN_K_SESSION: &str = "0199c0f0-0000-7000-8000-00000000aaaa";
const MANUAL_SESSION: &str = "0199c0f0-0000-7000-8000-00000000bbbb";
const TEN_K_EVENT_COUNT: usize = 10_000;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test")
        .join("fixtures")
}

fn read_jsonl(path: &Path) -> Vec<Event> {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .enumerate()
        .map(|(index, line)| {
            serde_json::from_str::<Event>(line).unwrap_or_else(|err| {
                panic!(
                    "failed to parse {} line {}: {err}",
                    path.display(),
                    index + 1
                )
            })
        })
        .collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("expected a JSON array")
        .iter()
        .map(|item| item.as_str().expect("expected string item").to_owned())
        .collect()
}

fn warning_pairs(history: &DerivedHistory) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for warning in &history.warnings {
        match &warning.kind {
            DeriveWarningKind::DuplicateObservation { call_id } => {
                pairs.push(("duplicate_observation".to_owned(), call_id.clone()));
            }
            DeriveWarningKind::MissingToolResult { call_id } => {
                pairs.push(("missing_tool_result".to_owned(), call_id.clone()));
            }
            DeriveWarningKind::BatchInterrupted { pending_calls } => {
                for call_id in pending_calls {
                    pairs.push(("batch_interrupted".to_owned(), call_id.clone()));
                }
            }
            DeriveWarningKind::BatchUnterminated { pending_calls } => {
                for call_id in pending_calls {
                    pairs.push(("batch_unterminated".to_owned(), call_id.clone()));
                }
            }
            DeriveWarningKind::CorruptEvent { seq, .. } => {
                pairs.push(("corrupt_event".to_owned(), seq.to_string()));
            }
        }
    }
    pairs
}

#[test]
fn golden_fixture_matches_expected_projection() {
    let dir = fixture_dir();
    let events = read_jsonl(&dir.join("events-golden.jsonl"));
    assert_eq!(events.len(), 31);
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(dir.join("golden-expected.json")).expect("read golden-expected.json"),
    )
    .expect("parse golden-expected.json");

    let report = replay(&events);
    assert_eq!(report.replayed_events, 31);
    assert!(report.corrupt_events.is_empty());
    assert_eq!(report.messages(), report.history.messages.as_slice());
    assert_eq!(report.warnings(), report.history.warnings.as_slice());

    let history = &report.history;
    assert_eq!(history.messages.len(), 20);
    assert_eq!(
        serde_json::to_value(&history.messages).expect("serialize messages"),
        expected["messages"],
        "golden projection differs from fixture"
    );

    assert_eq!(
        history.unmatched_calls,
        vec![
            "call_0007".to_owned(),
            "call_0008".to_owned(),
            "call_0009".to_owned()
        ]
    );

    let paired_calls: Vec<String> = history
        .messages
        .iter()
        .filter(|message| message.role == "tool" && message.content != MISSING_TOOL_RESULT_BODY)
        .filter_map(|message| message.tool_call_id.clone())
        .collect();
    assert_eq!(paired_calls, strings(&expected["paired_calls"]));

    let discarded_duplicates: Vec<String> = history
        .warnings
        .iter()
        .filter_map(|warning| match &warning.kind {
            DeriveWarningKind::DuplicateObservation { call_id } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        discarded_duplicates,
        strings(&expected["discarded_duplicates"])
    );

    let expected_warnings: Vec<(String, String)> = expected["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .map(|warning| {
            (
                warning["kind"].as_str().expect("warning kind").to_owned(),
                warning["call_id"]
                    .as_str()
                    .expect("warning call_id")
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(warning_pairs(history), expected_warnings);
    assert!(history
        .warnings
        .iter()
        .all(|warning| !warning.message.is_empty()));
}

#[test]
fn corrupt_line_is_an_in_memory_warning_and_later_events_still_project() {
    let path = fixture_dir().join("events-corrupt.jsonl");
    let text = fs::read_to_string(&path).expect("read corrupt fixture");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 100);

    let mut valid = Vec::new();
    let mut with_placeholder = Vec::new();
    let mut corrupt_seq = None;

    for (index, line) in lines.iter().enumerate() {
        let seq = index as u64 + 1;
        match serde_json::from_str::<Event>(line) {
            Ok(event) => {
                assert_eq!(event.seq, seq);
                valid.push(event.clone());
                with_placeholder.push(event);
            }
            Err(err) => {
                assert_eq!(seq, 42, "only line 42 must be invalid: {err}");
                corrupt_seq = Some(seq);
                let placeholder = Event::new_agent(
                    "fixture-corrupt-session",
                    "fixture-loader",
                    "store/corrupted",
                    json!({"reason": format!("invalid event JSON: {err}")}),
                )
                .expect("build in-memory placeholder")
                .with_seq(seq);
                with_placeholder.push(placeholder);
            }
        }
    }

    assert_eq!(corrupt_seq, Some(42));
    assert_eq!(valid.len(), 99);
    assert_eq!(with_placeholder.len(), 100);
    for pair in with_placeholder.windows(2) {
        assert_eq!(
            pair[0].seq + 1,
            pair[1].seq,
            "fixture seq must stay contiguous"
        );
    }

    let valid_history = derive_messages(&valid);
    let input_before = with_placeholder.clone();
    let report = replay(&with_placeholder);

    assert_eq!(
        with_placeholder, input_before,
        "replay must not mutate input"
    );
    assert_eq!(report.replayed_events, 100);
    assert_eq!(report.corrupt_events.len(), 1);
    assert_eq!(report.corrupt_events[0].seq, 42);
    assert!(report.corrupt_events[0]
        .reason
        .contains("invalid event JSON"));

    // The placeholder is skipped, so the projection equals replaying only the
    // valid lines: lines 43..100 still contribute normally.
    assert_eq!(report.history.messages, valid_history.messages);

    let corrupt_warnings: Vec<_> = report
        .history
        .warnings
        .iter()
        .filter(|warning| {
            matches!(
                &warning.kind,
                DeriveWarningKind::CorruptEvent { seq: 42, .. }
            )
        })
        .collect();
    assert_eq!(corrupt_warnings.len(), 1);

    let other_warnings: Vec<_> = report
        .history
        .warnings
        .iter()
        .filter(|warning| !matches!(&warning.kind, DeriveWarningKind::CorruptEvent { .. }))
        .cloned()
        .collect();
    assert_eq!(other_warnings, valid_history.warnings);
    assert!(!report.history.messages.is_empty());
}

/* ------------------------------------------------------------------ */
/* Deterministic 10k generator (Rust only, no Node, no external rand)  */
/* ------------------------------------------------------------------ */

struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn below(&mut self, upper: usize) -> usize {
        (self.next() >> 33) as usize % upper
    }
}

fn event_for(session_id: &str, seq: u64, kind: &str, payload: Value) -> Event {
    let ts = DateTime::<Utc>::from_timestamp(1_780_000_000 + seq as i64, 0)
        .expect("valid deterministic timestamp");
    Event::new_session(session_id, kind, payload)
        .expect("valid session event")
        .with_seq(seq)
        .with_id(Uuid::from_u128(
            0x0199_c0f0_0000_7000_8000_0000_0000_0000u128 + u128::from(seq),
        ))
        .with_ts(ts)
}

fn tool_result(cycle: usize, call_index: usize, body: &str) -> (String, Value) {
    (
        "message/tool".to_owned(),
        json!({
            "call_id": format!("call_{cycle}_{call_index}"),
            "status": "ok",
            "body": body,
            "truncated": false
        }),
    )
}

fn generate_10k_events() -> Vec<Event> {
    let mut rng = Lcg::new(0x5eed_1234_9e37_79b9);
    let mut specs: Vec<(String, Value)> = Vec::with_capacity(TEN_K_EVENT_COUNT);

    specs.push((
        "session/created".to_owned(),
        json!({
            "workspace_key": "rust-10k",
            "workspace_path": "/fixtures/rust-10k",
            "profile_id": "profile-default"
        }),
    ));

    let mut cycle = 0usize;
    while specs.len() < TEN_K_EVENT_COUNT - 1 {
        let call_count = 1 + rng.below(3);
        let calls: Vec<Value> = (0..call_count)
            .map(|call_index| {
                json!({
                    "call_id": format!("call_{cycle}_{call_index}"),
                    "name": "fs_read",
                    "args": {"path": format!("/fixtures/rust-10k/{cycle}/{call_index}.txt")}
                })
            })
            .collect();

        specs.push((
            "message/user".to_owned(),
            json!({"text": format!("turn {cycle}")}),
        ));
        specs.push((
            "message/assistant".to_owned(),
            json!({
                "text": format!("working on turn {cycle}"),
                "tool_calls": calls
            }),
        ));
        specs.push((
            "tool/intent".to_owned(),
            json!({
                "call_id": format!("call_{cycle}_0"),
                "name": "fs_read",
                "args": {},
                "target_paths": []
            }),
        ));

        match cycle % 5 {
            0 => {
                for call_index in 0..call_count {
                    specs.push(tool_result(cycle, call_index, "ok"));
                }
            }
            1 => {
                // Missing the last observation; the next user message interrupts.
                for call_index in 0..call_count.saturating_sub(1) {
                    specs.push(tool_result(cycle, call_index, "ok"));
                }
            }
            2 => {
                // First observation duplicated.
                specs.push(tool_result(cycle, 0, "first"));
                specs.push(tool_result(cycle, 0, "duplicate"));
                for call_index in 1..call_count {
                    specs.push(tool_result(cycle, call_index, "ok"));
                }
            }
            3 => {
                // Reverse arrival order; projection restores tool_calls order.
                for call_index in (0..call_count).rev() {
                    specs.push(tool_result(cycle, call_index, "reversed"));
                }
            }
            _ => {
                for call_index in 0..call_count {
                    specs.push(tool_result(cycle, call_index, "ok"));
                }
                specs.push((
                    "message/assistant".to_owned(),
                    json!({"text": "no tool calls", "tool_calls": []}),
                ));
            }
        }

        if cycle.is_multiple_of(13) {
            specs.push((
                "message/tool".to_owned(),
                json!({
                    "call_id": format!("stray_{cycle}"),
                    "status": "ok",
                    "body": "stray"
                }),
            ));
        }
        cycle += 1;
    }

    specs.truncate(TEN_K_EVENT_COUNT - 1);
    specs.push((
        "session/closed".to_owned(),
        json!({"reason": "fixture_complete"}),
    ));

    specs
        .into_iter()
        .enumerate()
        .map(|(index, (kind, payload))| event_for(TEN_K_SESSION, index as u64 + 1, &kind, payload))
        .collect()
}

fn assert_projection_invariants(history: &DerivedHistory) {
    let mut expected_calls = HashSet::new();
    let mut observed_calls = HashSet::new();
    let mut synthesised = 0usize;
    let mut index = 0usize;

    while index < history.messages.len() {
        let message = &history.messages[index];
        match message.role.as_str() {
            "assistant" => {
                for call in &message.tool_calls {
                    assert!(
                        expected_calls.insert(call.call_id.clone()),
                        "assistant call ids must be unique"
                    );
                }
                if message.tool_calls.is_empty() {
                    index += 1;
                    continue;
                }

                let start = index + 1;
                let end = start + message.tool_calls.len();
                assert!(
                    end <= history.messages.len(),
                    "every tool call must have a tool message"
                );
                for (offset, call) in message.tool_calls.iter().enumerate() {
                    let tool = &history.messages[start + offset];
                    assert_eq!(tool.role, "tool");
                    assert_eq!(
                        tool.tool_call_id.as_deref(),
                        Some(call.call_id.as_str()),
                        "tool observations must follow tool_calls order"
                    );
                    assert!(
                        observed_calls.insert(call.call_id.clone()),
                        "each call id may be observed at most once"
                    );
                    if tool.content == MISSING_TOOL_RESULT_BODY {
                        synthesised += 1;
                    }
                }
                if end < history.messages.len() {
                    assert_ne!(
                        history.messages[end].role, "tool",
                        "tool results from one batch must be contiguous"
                    );
                }
                index = end;
            }
            "tool" => panic!("orphan tool message at index {index}"),
            "user" => index += 1,
            other => panic!("unexpected role `{other}` at index {index}"),
        }
    }

    assert_eq!(
        observed_calls, expected_calls,
        "every assistant tool call must be paired"
    );
    assert_eq!(
        synthesised,
        history.unmatched_calls.len(),
        "unmatched_calls must match synthesised observations"
    );
    assert!(history
        .unmatched_calls
        .iter()
        .all(|call_id| expected_calls.contains(call_id)));
}

#[test]
fn ten_thousand_events_replay_is_deterministic() {
    let events = generate_10k_events();
    assert_eq!(events.len(), TEN_K_EVENT_COUNT);
    assert_eq!(events.first().map(|event| event.seq), Some(1));
    assert_eq!(
        events.last().map(|event| event.seq),
        Some(TEN_K_EVENT_COUNT as u64)
    );
    for pair in events.windows(2) {
        assert_eq!(
            pair[0].seq + 1,
            pair[1].seq,
            "generated seq must be contiguous"
        );
    }

    let dir = TempDir::new().expect("create tempdir");
    let path = dir.path().join("events-10k.jsonl");
    let mut jsonl = String::new();
    for event in &events {
        jsonl.push_str(&serde_json::to_string(event).expect("serialize event"));
        jsonl.push('\n');
    }
    fs::write(&path, jsonl).expect("write generated 10k fixture");

    let text = fs::read_to_string(&path).expect("read generated 10k fixture");
    let replayed: Vec<Event> = text
        .lines()
        .map(|line| serde_json::from_str::<Event>(line).expect("parse generated event"))
        .collect();
    assert_eq!(replayed.len(), TEN_K_EVENT_COUNT);
    assert_eq!(replayed, events, "event JSON must round-trip exactly");

    let input_before = replayed.clone();
    let first = replay(&replayed);
    let second = replay(&replayed);

    assert_eq!(replayed, input_before, "replay must not mutate input");
    assert_eq!(first.replayed_events, TEN_K_EVENT_COUNT);
    assert!(first.corrupt_events.is_empty());
    assert_eq!(first.history, second.history);
    assert_eq!(
        serde_json::to_vec(&first.history).expect("serialize first history"),
        serde_json::to_vec(&second.history).expect("serialize second history"),
        "deriveMessages must be byte-identical for the same input"
    );

    let history = &first.history;
    assert_projection_invariants(history);
    assert!(history
        .messages
        .iter()
        .any(|message| message.role == "user"));
    assert!(history
        .messages
        .iter()
        .any(|message| message.role == "assistant"));
    assert!(history
        .messages
        .iter()
        .any(|message| message.role == "tool"));
    assert!(history
        .warnings
        .iter()
        .any(|warning| matches!(&warning.kind, DeriveWarningKind::BatchInterrupted { .. })));
    assert!(history.warnings.iter().any(|warning| matches!(
        &warning.kind,
        DeriveWarningKind::DuplicateObservation { .. }
    )));
    assert!(!history.unmatched_calls.is_empty());
}

/* ------------------------------------------------------------------ */
/* Focused ordering / uniqueness cases                                 */
/* ------------------------------------------------------------------ */

fn manual_event(seq: u64, kind: &str, payload: Value) -> Event {
    event_for(MANUAL_SESSION, seq, kind, payload)
}

fn assistant_calls(seq: u64, calls: &[(&str, &str)]) -> Event {
    let tool_calls: Vec<Value> = calls
        .iter()
        .map(|(call_id, name)| json!({"call_id": call_id, "name": name, "args": {}}))
        .collect();
    manual_event(
        seq,
        "message/assistant",
        json!({"text": "calling tools", "tool_calls": tool_calls}),
    )
}

fn tool_message(seq: u64, call_id: &str, body: &str) -> Event {
    manual_event(
        seq,
        "message/tool",
        json!({"call_id": call_id, "status": "ok", "body": body}),
    )
}

#[test]
fn missing_result_is_synthesised_between_earlier_results() {
    let events = vec![
        assistant_calls(1, &[("c1", "read"), ("c2", "read"), ("c3", "read")]),
        tool_message(2, "c2", "two"),
        tool_message(3, "c3", "three"),
        manual_event(4, "message/user", json!({"text": "next"})),
    ];

    let history = derive_messages(&events);
    assert_eq!(history.messages.len(), 5);
    let tool_ids: Vec<&str> = history.messages[1..4]
        .iter()
        .map(|message| message.tool_call_id.as_deref().expect("tool id"))
        .collect();
    assert_eq!(tool_ids, vec!["c1", "c2", "c3"]);
    assert_eq!(history.messages[1].content, MISSING_TOOL_RESULT_BODY);
    assert_eq!(history.messages[2].content, "two");
    assert_eq!(history.messages[3].content, "three");
    assert_eq!(history.messages[4].role, "user");
    assert_eq!(history.unmatched_calls, vec!["c1".to_owned()]);
    assert_eq!(history.warnings.len(), 1);
    match &history.warnings[0].kind {
        DeriveWarningKind::BatchInterrupted { pending_calls } => {
            assert_eq!(pending_calls, &vec!["c1".to_owned()]);
        }
        other => panic!("unexpected warning: {other:?}"),
    }
}

#[test]
fn user_boundary_interrupts_batch_and_late_result_is_duplicate() {
    let events = vec![
        manual_event(1, "message/user", json!({"text": "start"})),
        assistant_calls(2, &[("c1", "read"), ("c2", "read")]),
        tool_message(3, "c1", "one"),
        manual_event(4, "message/user", json!({"text": "stop"})),
        tool_message(5, "c2", "late"),
    ];

    let history = derive_messages(&events);
    assert_eq!(history.messages.len(), 5);
    let roles: Vec<&str> = history
        .messages
        .iter()
        .map(|message| message.role.as_str())
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "tool", "tool", "user"]);
    assert_eq!(history.messages[2].content, "one");
    assert_eq!(history.messages[3].content, MISSING_TOOL_RESULT_BODY);
    assert_eq!(history.messages[3].tool_call_id.as_deref(), Some("c2"));
    assert!(!history
        .messages
        .iter()
        .any(|message| message.content == "late"));
    assert_eq!(history.unmatched_calls, vec!["c2".to_owned()]);

    assert_eq!(history.warnings.len(), 2);
    match &history.warnings[0].kind {
        DeriveWarningKind::BatchInterrupted { pending_calls } => {
            assert_eq!(pending_calls, &vec!["c2".to_owned()]);
        }
        other => panic!("unexpected first warning: {other:?}"),
    }
    match &history.warnings[1].kind {
        DeriveWarningKind::DuplicateObservation { call_id } => assert_eq!(call_id, "c2"),
        other => panic!("unexpected second warning: {other:?}"),
    }
}

#[test]
fn duplicate_observation_keeps_the_first_result() {
    let events = vec![
        assistant_calls(1, &[("c1", "read")]),
        tool_message(2, "c1", "first"),
        tool_message(3, "c1", "second"),
        manual_event(4, "message/assistant", json!({"text": "done"})),
    ];

    let history = derive_messages(&events);
    assert_eq!(history.messages.len(), 3);
    assert_eq!(history.messages[1].content, "first");
    assert_eq!(history.messages[1].tool_call_id.as_deref(), Some("c1"));
    assert!(history.unmatched_calls.is_empty());
    assert_eq!(history.warnings.len(), 1);
    match &history.warnings[0].kind {
        DeriveWarningKind::DuplicateObservation { call_id } => assert_eq!(call_id, "c1"),
        other => panic!("unexpected warning: {other:?}"),
    }
}

#[test]
fn end_of_stream_settles_unterminated_batch() {
    let events = vec![
        assistant_calls(1, &[("c1", "read"), ("c2", "read")]),
        tool_message(2, "c1", "one"),
    ];

    let history = derive_messages(&events);
    assert_eq!(history.messages.len(), 3);
    let tool_ids: Vec<&str> = history.messages[1..]
        .iter()
        .map(|message| message.tool_call_id.as_deref().expect("tool id"))
        .collect();
    assert_eq!(tool_ids, vec!["c1", "c2"]);
    assert_eq!(history.messages[2].content, MISSING_TOOL_RESULT_BODY);
    assert_eq!(history.unmatched_calls, vec!["c2".to_owned()]);
    assert_eq!(history.warnings.len(), 1);
    match &history.warnings[0].kind {
        DeriveWarningKind::BatchUnterminated { pending_calls } => {
            assert_eq!(pending_calls, &vec!["c2".to_owned()]);
        }
        other => panic!("unexpected warning: {other:?}"),
    }
}

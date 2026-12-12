//! Deterministic projection of the session event log (decision 0004 §1).
//!
//! Messages come from P2's [`derive_messages`], so tool-call pairing, missing
//! observations and corrupt-event handling match the provider history exactly.
//! Projection adds stable `m:<index>` ids and folds turn status; nothing here
//! mutates the input events.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::events::Event;
use crate::session::derive::{derive_messages, ModelMessage, ToolCall};

/// Coarse session status exposed in the projection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionStatus {
    /// No turn is running.
    #[default]
    Idle,
    /// A turn is running.
    Running,
    /// The session is closed; later turn events do not reopen it.
    Closed,
}

/// UI-facing message shape derived by `deriveMessages`.
///
/// All fields are always serialised so the frontend sees a stable shape:
/// `tool_calls` is `[]` and `tool_call_id` is `null` when not applicable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectedMessage {
    /// Stable projection id: `m:<index>` in derived-message order.
    pub id: String,
    /// `user`, `assistant` or `tool`.
    pub role: String,
    /// Text body.
    pub content: String,
    /// Tool calls requested by an assistant message.
    pub tool_calls: Vec<ToolCall>,
    /// Call id answered by a tool message.
    pub tool_call_id: Option<String>,
}

impl ProjectedMessage {
    fn from_model(index: usize, message: ModelMessage) -> Self {
        Self {
            id: format!("m:{index}"),
            role: message.role,
            content: message.content,
            tool_calls: message.tool_calls,
            tool_call_id: message.tool_call_id,
        }
    }
}

/// P11 recovery notice exposed to the UI (decision 0011 §5).
///
/// Derived from the latest `session/resumed` event. It is informational only:
/// recovery never restores files automatically, and the note must not be read
/// as a guarantee that side effects were rolled back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryNotice {
    /// Whether a previous run was interrupted and settled by recovery.
    pub interrupted: bool,
    /// Recovery epoch reported by the `session/resumed` event.
    pub epoch: u64,
    /// Human-readable detail (event `note`, or derived from `from_seq`).
    pub note: String,
}

/// P4 projection state (decision 0004 §1), with the optional P11 recovery
/// notice. `recovery` is omitted from the JSON when absent so the P4 snapshot
/// shape is unchanged for sessions that never resumed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionState {
    /// Session the state belongs to.
    pub session_id: String,
    /// Folded turn status.
    pub status: ProjectionStatus,
    /// Derived provider messages with stable projection ids.
    pub messages: Vec<ProjectedMessage>,
    /// Reserved for P9 approvals/questions; always empty in P4.
    pub inbox: Vec<Value>,
    /// Highest event sequence included in the projection, or `0` when empty.
    pub last_seq: u64,
    /// P11 recovery hint; `None` when the session never resumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoveryNotice>,
}

impl ProjectionState {
    /// Projects `events` for `session_id`.
    ///
    /// Pure and deterministic: the same ordered event slice always produces the
    /// same state.
    pub fn from_events(session_id: &str, events: &[Event]) -> Self {
        let derived = derive_messages(events);
        Self {
            session_id: session_id.to_owned(),
            status: fold_status(events),
            messages: derived
                .messages
                .into_iter()
                .enumerate()
                .map(|(index, message)| ProjectedMessage::from_model(index, message))
                .collect(),
            inbox: Vec::new(),
            last_seq: events.iter().map(|event| event.seq).max().unwrap_or(0),
            recovery: fold_recovery(events),
        }
    }

    /// Serialises the state into the JSON shape carried by snapshots/deltas.
    pub fn to_value(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(self)
    }
}

fn fold_status(events: &[Event]) -> ProjectionStatus {
    let mut status = ProjectionStatus::Idle;
    for event in events {
        match event.kind.as_str() {
            "turn/started" if status != ProjectionStatus::Closed => {
                status = ProjectionStatus::Running;
            }
            "turn/completed" | "turn/aborted" if status != ProjectionStatus::Closed => {
                status = ProjectionStatus::Idle;
            }
            "session/closed" => status = ProjectionStatus::Closed,
            _ => {}
        }
    }
    status
}

/// Folds the latest `session/resumed { epoch }` event into a recovery notice.
///
/// Events produced before P11 (or any `session/resumed` payload without a
/// numeric `epoch`) are ignored, so an untouched P4 log keeps `recovery: None`
/// and its exact snapshot shape. A later resume event wins.
fn fold_recovery(events: &[Event]) -> Option<RecoveryNotice> {
    let mut recovery = None;
    for event in events {
        if event.kind != "session/resumed" {
            continue;
        }
        let Some(epoch) = event.payload.get("epoch").and_then(Value::as_u64) else {
            continue;
        };
        recovery = Some(RecoveryNotice {
            interrupted: true,
            epoch,
            note: resumed_note(&event.payload),
        });
    }
    recovery
}

fn resumed_note(payload: &Value) -> String {
    if let Some(note) = payload.get("note").and_then(Value::as_str) {
        if !note.is_empty() {
            return note.to_owned();
        }
    }
    match payload.get("from_seq").and_then(Value::as_u64) {
        Some(from_seq) => format!("resumed from seq {from_seq}"),
        None => "session resumed after interruption".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn event(seq: u64, kind: &str, payload: Value) -> Event {
        Event::new_session("session-1", kind, payload)
            .expect("valid session event")
            .with_seq(seq)
    }

    fn state_json(session_id: &str, events: &[Event]) -> Value {
        ProjectionState::from_events(session_id, events)
            .to_value()
            .expect("projection state serialises")
    }

    #[test]
    fn empty_log_projects_idle_empty_state() {
        let value = state_json("session-1", &[]);
        assert_eq!(
            value,
            json!({
                "session_id": "session-1",
                "status": "idle",
                "messages": [],
                "inbox": [],
                "last_seq": 0
            })
        );
    }

    #[test]
    fn status_folds_turn_lifecycle() {
        let events = vec![
            event(1, "session/created", json!({"workspace_key": "w"})),
            event(2, "turn/started", json!({"run_count": 1})),
        ];
        assert_eq!(
            ProjectionState::from_events("s", &events).status,
            ProjectionStatus::Running
        );

        let events = vec![
            event(1, "turn/started", json!({"run_count": 1})),
            event(2, "turn/completed", json!({"status": "ok"})),
        ];
        assert_eq!(
            ProjectionState::from_events("s", &events).status,
            ProjectionStatus::Idle
        );

        let events = vec![
            event(1, "turn/started", json!({"run_count": 1})),
            event(2, "turn/aborted", json!({"reason": "user"})),
        ];
        assert_eq!(
            ProjectionState::from_events("s", &events).status,
            ProjectionStatus::Idle
        );

        let events = vec![
            event(1, "session/closed", json!({"reason": "done"})),
            event(2, "turn/started", json!({"run_count": 2})),
        ];
        assert_eq!(
            ProjectionState::from_events("s", &events).status,
            ProjectionStatus::Closed
        );
    }

    #[test]
    fn messages_are_derived_with_stable_ids() {
        let events = vec![
            event(1, "message/user", json!({"text": "hello"})),
            event(
                2,
                "message/assistant",
                json!({
                    "text": "reading",
                    "tool_calls": [{"call_id": "c1", "name": "read", "args": {"path": "a.txt"}}]
                }),
            ),
            event(
                3,
                "message/tool",
                json!({"call_id": "c1", "status": "ok", "body": "file"}),
            ),
        ];
        let value = state_json("session-1", &events);
        assert_eq!(
            value["messages"],
            json!([
                {
                    "id": "m:0",
                    "role": "user",
                    "content": "hello",
                    "tool_calls": [],
                    "tool_call_id": null
                },
                {
                    "id": "m:1",
                    "role": "assistant",
                    "content": "reading",
                    "tool_calls": [{"call_id": "c1", "name": "read", "args": {"path": "a.txt"}}],
                    "tool_call_id": null
                },
                {
                    "id": "m:2",
                    "role": "tool",
                    "content": "file",
                    "tool_calls": [],
                    "tool_call_id": "c1"
                }
            ])
        );
    }

    #[test]
    fn last_seq_is_the_maximum_not_the_last_seen() {
        let events = vec![
            event(7, "message/user", json!({"text": "a"})),
            event(3, "message/user", json!({"text": "b"})),
        ];
        let state = ProjectionState::from_events("s", &events);
        assert_eq!(state.last_seq, 7);
    }

    #[test]
    fn resumed_event_derives_recovery_notice() {
        let events = vec![
            event(1, "message/user", json!({"text": "before crash"})),
            event(
                2,
                "session/resumed",
                json!({"from_seq": 1, "epoch": 3, "note": "tool result missing"}),
            ),
        ];
        let state = ProjectionState::from_events("session-1", &events);
        assert_eq!(
            state.recovery,
            Some(RecoveryNotice {
                interrupted: true,
                epoch: 3,
                note: "tool result missing".to_owned(),
            })
        );

        let value = state.to_value().expect("state serialises");
        assert_eq!(
            value["recovery"],
            json!({
                "interrupted": true,
                "epoch": 3,
                "note": "tool result missing"
            })
        );
    }

    #[test]
    fn recovery_note_falls_back_to_from_seq() {
        let events = vec![event(
            1,
            "session/resumed",
            json!({"from_seq": 7, "epoch": 2}),
        )];
        let state = ProjectionState::from_events("session-1", &events);
        let recovery = state.recovery.expect("recovery notice");
        assert_eq!(recovery.epoch, 2);
        assert_eq!(recovery.note, "resumed from seq 7");

        let events = vec![event(1, "session/resumed", json!({"epoch": 4}))];
        let state = ProjectionState::from_events("session-1", &events);
        assert_eq!(
            state.recovery.expect("recovery notice").note,
            "session resumed after interruption"
        );
    }

    #[test]
    fn recovery_is_absent_without_resume_event() {
        let events = vec![
            event(1, "message/user", json!({"text": "hello"})),
            event(2, "turn/completed", json!({"status": "ok"})),
        ];
        let state = ProjectionState::from_events("session-1", &events);
        assert_eq!(state.recovery, None);
        assert_eq!(
            state.to_value().expect("state serialises").get("recovery"),
            None
        );
    }

    #[test]
    fn legacy_resumed_event_without_epoch_is_ignored() {
        let events = vec![
            event(1, "session/resumed", json!({})),
            event(2, "session/resumed", json!({"from_seq": 1})),
        ];
        assert_eq!(ProjectionState::from_events("s", &events).recovery, None);
    }

    #[test]
    fn latest_resumed_event_wins() {
        let events = vec![
            event(1, "session/resumed", json!({"epoch": 1})),
            event(2, "turn/started", json!({"run_count": 1})),
            event(3, "session/resumed", json!({"epoch": 2, "from_seq": 2})),
        ];
        let recovery = ProjectionState::from_events("s", &events)
            .recovery
            .expect("recovery notice");
        assert_eq!(recovery.epoch, 2);
        assert_eq!(recovery.note, "resumed from seq 2");
        assert!(recovery.interrupted);
    }
}

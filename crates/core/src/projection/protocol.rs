//! Wire types shared by the hub, the Tauri layer and the UI.
//!
//! See decision 0004 §2–§5. `ProjectionMessage` uses an internal `type` tag so
//! the frontend can branch on `message.type` without nested wrappers; `patch`
//! is a plain RFC 6902 operation array.

use json_patch::PatchOperation;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum accepted length (in Unicode scalar values) of a `SendMessage` intent.
///
/// The desktop `submit_intent` command enforces this before appending to the
/// session log.
pub const MAX_USER_MESSAGE_CHARS: usize = 32_768;

/// Complete projection state at a given generation and revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Projection generation; a new generation requires a full snapshot.
    pub gen: u64,
    /// Monotonic revision within `gen` that this state reflects.
    pub rev: u64,
    /// Projection state, shaped like [`ProjectionState`](super::ProjectionState).
    pub state: Value,
}

/// Incremental change from `base_rev` to `base_rev + 1` within one generation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Delta {
    /// Projection generation this delta belongs to.
    pub gen: u64,
    /// Client revision this patch applies to; the result is `base_rev + 1`.
    pub base_rev: u64,
    /// RFC 6902 operations (add/remove/replace/move/copy/test).
    pub patch: Vec<PatchOperation>,
}

/// Message sent from the core to projection subscribers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProjectionMessage {
    /// Full state; replaces the client cache.
    Snapshot(Snapshot),
    /// Incremental patch; only valid when `gen` and `base_rev` match.
    Delta(Delta),
    /// The client must discard its cache and request a fresh snapshot.
    ResyncRequired {
        /// Generation the server expects the next snapshot to carry.
        gen: u64,
        /// Human-readable reason (gap, decode error, ...).
        reason: String,
    },
}

/// Minimal user intent accepted by the desktop intent channel (decision 0004 §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserIntent {
    /// Append a user message to the session log.
    SendMessage {
        /// Message text; must be non-empty and at most
        /// [`MAX_USER_MESSAGE_CHARS`] scalars.
        text: String,
    },
    /// Abort the current turn (a no-op result when idle in P4).
    CancelRun,
    /// Force a projection resync.
    Resync,
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn snapshot_is_internally_tagged() {
        let message = ProjectionMessage::Snapshot(Snapshot {
            gen: 1,
            rev: 2,
            state: json!({"status": "idle"}),
        });
        let value = serde_json::to_value(&message).expect("serialize projection message");
        assert_eq!(
            value,
            json!({"type": "snapshot", "gen": 1, "rev": 2, "state": {"status": "idle"}})
        );
        let restored: ProjectionMessage =
            serde_json::from_value(value).expect("deserialize projection message");
        assert_eq!(restored, message);
    }

    #[test]
    fn delta_patch_is_an_rfc6902_array() {
        let message: ProjectionMessage = serde_json::from_value(json!({
            "type": "delta",
            "gen": 3,
            "base_rev": 7,
            "patch": [{"op": "replace", "path": "/status", "value": "running"}]
        }))
        .expect("deserialize delta");
        let ProjectionMessage::Delta(delta) = &message else {
            panic!("expected a delta message");
        };
        assert_eq!(delta.gen, 3);
        assert_eq!(delta.base_rev, 7);
        assert_eq!(delta.patch.len(), 1);

        let value = serde_json::to_value(&message).expect("serialize delta");
        assert_eq!(value["type"], json!("delta"));
        assert_eq!(value["patch"][0]["op"], json!("replace"));
        assert_eq!(value["patch"][0]["path"], json!("/status"));
        assert_eq!(value["patch"][0]["value"], json!("running"));
    }

    #[test]
    fn resync_required_shape_round_trips() {
        let message = ProjectionMessage::ResyncRequired {
            gen: 9,
            reason: "revision gap".to_owned(),
        };
        let value = serde_json::to_value(&message).expect("serialize resync");
        assert_eq!(
            value,
            json!({"type": "resync_required", "gen": 9, "reason": "revision gap"})
        );
        let restored: ProjectionMessage = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored, message);
    }

    #[test]
    fn user_intents_use_snake_case_types() {
        let send = serde_json::to_value(UserIntent::SendMessage {
            text: "hello".to_owned(),
        })
        .expect("serialize send intent");
        assert_eq!(send, json!({"type": "send_message", "text": "hello"}));

        let cancel = serde_json::to_value(UserIntent::CancelRun).expect("serialize cancel");
        assert_eq!(cancel, json!({"type": "cancel_run"}));

        let resync = serde_json::to_value(UserIntent::Resync).expect("serialize resync");
        assert_eq!(resync, json!({"type": "resync"}));

        let restored: UserIntent =
            serde_json::from_value(json!({"type": "send_message", "text": "hi"}))
                .expect("deserialize send intent");
        assert_eq!(
            restored,
            UserIntent::SendMessage {
                text: "hi".to_owned()
            }
        );
    }
}

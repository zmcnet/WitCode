//! `deriveMessages` v0: project a session event stream onto provider messages.
//!
//! The contract lives in `data/decisions/0002-p2-event-log-contract.md` §5/§5.1:
//!
//! - only `message/user`, `message/assistant` and `message/tool` are projected;
//! - every `tool_calls[].call_id` is paired with at most one observation;
//! - tool results are emitted contiguously after their assistant message and in
//!   the original `tool_calls` order;
//! - missing results are synthesised lazily at the batch boundary with
//!   [`MISSING_TOOL_RESULT_BODY`];
//! - duplicate observations keep the first result and raise
//!   [`DeriveWarningKind::DuplicateObservation`];
//! - an in-memory `store/corrupted` placeholder raises
//!   [`DeriveWarningKind::CorruptEvent`] and does not block later events.
//!
//! Derivation is pure: the input slice is never modified and no storage is
//! touched.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::events::Event;

/// Body used for a tool message synthesised for a missing observation.
pub const MISSING_TOOL_RESULT_BODY: &str = "tool result missing (interrupted)";

/// One tool call as carried by an assistant message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Provider-visible call id.
    pub call_id: String,
    /// Tool name.
    pub name: String,
    /// Raw JSON arguments (P2 keeps payloads untyped).
    pub args: Value,
}

/// One provider-ready message produced by [`derive_messages`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelMessage {
    /// `user`, `assistant` or `tool`.
    pub role: String,
    /// Text body; an absent assistant text is projected as an empty string.
    pub content: String,
    /// Tool calls requested by an assistant message (empty for other roles).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Call id answered by a tool message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ModelMessage {
    fn user(content: String) -> Self {
        Self {
            role: "user".to_owned(),
            content,
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    fn assistant(content: String, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_owned(),
            content,
            tool_calls,
            tool_call_id: None,
        }
    }

    fn tool(call_id: String, content: String) -> Self {
        Self {
            role: "tool".to_owned(),
            content,
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id),
        }
    }
}

/// Structured reason for a projection warning.
///
/// Serialised with an internal `kind` tag and `snake_case` names so fixture
/// comparisons do not depend on Rust type names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeriveWarningKind {
    /// A second observation for a call id was dropped.
    DuplicateObservation {
        /// Call whose observation was duplicated.
        call_id: String,
    },
    /// Reserved for call-level diagnostics; batch-level warnings are emitted by
    /// the v0 derivation.
    MissingToolResult {
        /// Call without an observation.
        call_id: String,
    },
    /// A new user/assistant message arrived while a tool batch was pending.
    BatchInterrupted {
        /// Calls still missing when the batch was closed.
        pending_calls: Vec<String>,
    },
    /// The stream ended while a tool batch was still pending.
    BatchUnterminated {
        /// Calls still missing at end of stream.
        pending_calls: Vec<String>,
    },
    /// A `store/corrupted` placeholder or a malformed message event was skipped.
    CorruptEvent {
        /// Sequence number of the affected event.
        seq: u64,
        /// Why the event could not be projected.
        reason: String,
    },
}

/// One projection warning with a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeriveWarning {
    /// Structured warning payload (flattened into the same JSON object).
    #[serde(flatten)]
    pub kind: DeriveWarningKind,
    /// Human-readable explanation.
    pub message: String,
}

/// Result of projecting a session event slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DerivedHistory {
    /// Provider-ready messages in event order.
    pub messages: Vec<ModelMessage>,
    /// Non-fatal projection problems in event order.
    pub warnings: Vec<DeriveWarning>,
    /// Call ids whose observations were synthesised, in first-missing order.
    pub unmatched_calls: Vec<String>,
}

/// Projects `events` onto provider messages following decision 0002 §5.
///
/// The function is deterministic and side-effect free: it only reads the input
/// slice and returns a new [`DerivedHistory`].
pub fn derive_messages(events: &[Event]) -> DerivedHistory {
    let mut deriver = Deriver::default();
    for event in events {
        deriver.visit(event);
    }
    deriver.finish();
    DerivedHistory {
        messages: deriver.messages,
        warnings: deriver.warnings,
        unmatched_calls: deriver.unmatched_calls,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchEnd {
    Interrupted,
    Unterminated,
}

struct PendingBatch {
    calls: Vec<ToolCall>,
    results: HashMap<String, String>,
}

impl PendingBatch {
    fn contains(&self, call_id: &str) -> bool {
        self.calls.iter().any(|call| call.call_id == call_id)
    }
}

#[derive(Default)]
struct Deriver {
    messages: Vec<ModelMessage>,
    warnings: Vec<DeriveWarning>,
    unmatched_calls: Vec<String>,
    /// Every call id that appeared in an assistant message.
    known_calls: HashSet<String>,
    /// Call ids that already have a real or synthesised observation.
    observed_calls: HashSet<String>,
    pending: Option<PendingBatch>,
}

impl Deriver {
    fn visit(&mut self, event: &Event) {
        match event.kind.as_str() {
            "store/corrupted" => {
                let reason = event
                    .payload
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("corrupted event placeholder");
                self.warn_corrupt(event.seq, reason.to_owned());
            }
            "message/user" => self.on_user(event),
            "message/assistant" => self.on_assistant(event),
            "message/tool" => self.on_tool(event),
            // Decision 0002 §5: every other kind is ignored by the projection.
            _ => {}
        }
    }

    fn on_user(&mut self, event: &Event) {
        self.flush_batch(BatchEnd::Interrupted);
        let content = match event.payload.get("text").and_then(Value::as_str) {
            Some(text) => text.to_owned(),
            None => {
                self.warn_corrupt(event.seq, "message/user payload is missing string `text`");
                String::new()
            }
        };
        self.messages.push(ModelMessage::user(content));
    }

    fn on_assistant(&mut self, event: &Event) {
        self.flush_batch(BatchEnd::Interrupted);

        let content = event
            .payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let parsed = self.parse_tool_calls(event);

        let mut calls = Vec::with_capacity(parsed.len());
        for call in parsed {
            if !self.known_calls.insert(call.call_id.clone()) {
                self.warn_corrupt(
                    event.seq,
                    format!(
                        "duplicate assistant tool call id `{}` was ignored",
                        call.call_id
                    ),
                );
                continue;
            }
            calls.push(call);
        }

        self.messages
            .push(ModelMessage::assistant(content, calls.clone()));
        if !calls.is_empty() {
            self.pending = Some(PendingBatch {
                calls,
                results: HashMap::new(),
            });
        }
    }

    fn on_tool(&mut self, event: &Event) {
        let Some(call_id) = event.payload.get("call_id").and_then(Value::as_str) else {
            self.warn_corrupt(
                event.seq,
                "message/tool payload is missing string `call_id`",
            );
            return;
        };
        let call_id = call_id.to_owned();

        if self.observed_calls.contains(&call_id) {
            self.warn_duplicate(&call_id);
            return;
        }

        let matches_open_batch = self
            .pending
            .as_ref()
            .is_some_and(|batch| batch.contains(&call_id));
        if !matches_open_batch {
            self.warn_corrupt(
                event.seq,
                format!("tool observation for `{call_id}` has no matching open tool batch"),
            );
            return;
        }

        let body = event
            .payload
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.observed_calls.insert(call_id.clone());
        if let Some(batch) = self.pending.as_mut() {
            batch.results.insert(call_id, body);
        }
    }

    fn parse_tool_calls(&mut self, event: &Event) -> Vec<ToolCall> {
        let Some(value) = event.payload.get("tool_calls") else {
            return Vec::new();
        };
        if value.is_null() {
            return Vec::new();
        }
        let Some(items) = value.as_array() else {
            self.warn_corrupt(
                event.seq,
                "message/assistant payload `tool_calls` is not an array",
            );
            return Vec::new();
        };

        let mut calls = Vec::with_capacity(items.len());
        let mut batch_ids = HashSet::new();
        for item in items {
            let Some(object) = item.as_object() else {
                self.warn_corrupt(
                    event.seq,
                    "message/assistant tool call entry is not an object",
                );
                continue;
            };
            let Some(call_id) = object.get("call_id").and_then(Value::as_str) else {
                self.warn_corrupt(
                    event.seq,
                    "message/assistant tool call is missing string `call_id`",
                );
                continue;
            };
            let Some(name) = object.get("name").and_then(Value::as_str) else {
                self.warn_corrupt(
                    event.seq,
                    format!("tool call `{call_id}` is missing string `name`"),
                );
                continue;
            };
            if !batch_ids.insert(call_id.to_owned()) {
                self.warn_corrupt(
                    event.seq,
                    format!("tool call id `{call_id}` is repeated in one assistant message"),
                );
                continue;
            }
            calls.push(ToolCall {
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                args: object.get("args").cloned().unwrap_or(Value::Null),
            });
        }
        calls
    }

    fn flush_batch(&mut self, end: BatchEnd) {
        let Some(batch) = self.pending.take() else {
            return;
        };

        let missing: Vec<String> = batch
            .calls
            .iter()
            .filter(|call| !batch.results.contains_key(&call.call_id))
            .map(|call| call.call_id.clone())
            .collect();

        if !missing.is_empty() {
            let joined = missing.join(", ");
            let kind = match end {
                BatchEnd::Interrupted => DeriveWarningKind::BatchInterrupted {
                    pending_calls: missing.clone(),
                },
                BatchEnd::Unterminated => DeriveWarningKind::BatchUnterminated {
                    pending_calls: missing.clone(),
                },
            };
            let verb = match end {
                BatchEnd::Interrupted => "interrupted before results arrived",
                BatchEnd::Unterminated => "still open at end of stream",
            };
            self.warnings.push(DeriveWarning {
                kind,
                message: format!("tool batch {verb}: {joined}"),
            });
            self.unmatched_calls.extend(missing.iter().cloned());
            self.observed_calls.extend(missing);
        }

        for call in batch.calls {
            let content = batch
                .results
                .get(&call.call_id)
                .cloned()
                .unwrap_or_else(|| MISSING_TOOL_RESULT_BODY.to_owned());
            self.messages
                .push(ModelMessage::tool(call.call_id, content));
        }
    }

    fn finish(&mut self) {
        self.flush_batch(BatchEnd::Unterminated);
    }

    fn warn_duplicate(&mut self, call_id: &str) {
        self.warnings.push(DeriveWarning {
            kind: DeriveWarningKind::DuplicateObservation {
                call_id: call_id.to_owned(),
            },
            message: format!("duplicate observation for `{call_id}` was discarded"),
        });
    }

    fn warn_corrupt(&mut self, seq: u64, reason: impl Into<String>) {
        let reason = reason.into();
        self.warnings.push(DeriveWarning {
            kind: DeriveWarningKind::CorruptEvent {
                seq,
                reason: reason.clone(),
            },
            message: format!("corrupt event at seq {seq}: {reason}"),
        });
    }
}

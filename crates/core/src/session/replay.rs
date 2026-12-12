//! Session replay v0: turn a persisted event slice into a [`ReplayReport`].
//!
//! Replay is intentionally storage-free. [`crate::session::log::SessionStore`]
//! owns reading the durable log; this module only accepts an ordered `&[Event]`
//! slice, so the same projection can be used for live previews, tests and
//! recovery.
//!
//! A corrupt on-disk event is surfaced by the store as an in-memory
//! `store/corrupted` placeholder event. Replay records that placeholder in
//! [`ReplayReport::corrupt_events`] and as a
//! [`DeriveWarningKind::CorruptEvent`](super::derive::DeriveWarningKind::CorruptEvent),
//! then keeps projecting subsequent events. Nothing is written back and the
//! input slice is never mutated.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::events::Event;

use super::derive::{derive_messages, DerivedHistory, ModelMessage};

/// A `store/corrupted` placeholder seen during replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorruptEvent {
    /// Sequence number of the event that could not be read.
    pub seq: u64,
    /// Reason recorded by the store or loader.
    pub reason: String,
}

/// Projection of one session event slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayReport {
    /// Number of input events that were replayed.
    pub replayed_events: usize,
    /// Corrupt placeholders encountered, in event order.
    pub corrupt_events: Vec<CorruptEvent>,
    /// Provider-ready history derived from the valid message events.
    pub history: DerivedHistory,
}

impl ReplayReport {
    /// Provider-ready messages in event order.
    pub fn messages(&self) -> &[ModelMessage] {
        &self.history.messages
    }

    /// Projection warnings in event order, including corrupt-event warnings.
    pub fn warnings(&self) -> &[super::derive::DeriveWarning] {
        &self.history.warnings
    }

    /// Call ids whose observations were synthesised.
    pub fn unmatched_calls(&self) -> &[String] {
        &self.history.unmatched_calls
    }
}

/// Replays an ordered event slice without touching storage.
///
/// `store/corrupted` placeholders are converted into in-memory
/// [`CorruptEvent`] records and warnings; every other non-message kind is
/// ignored by [`derive_messages`].
pub fn replay(events: &[Event]) -> ReplayReport {
    let corrupt_events = events
        .iter()
        .filter(|event| event.kind == "store/corrupted")
        .map(|event| CorruptEvent {
            seq: event.seq,
            reason: event
                .payload
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("corrupted event placeholder")
                .to_owned(),
        })
        .collect();

    ReplayReport {
        replayed_events: events.len(),
        corrupt_events,
        history: derive_messages(events),
    }
}

//! Host-owned session log abstraction.
//!
//! The engine never persists events itself: the host implements this trait to
//! write the log, update its projection and broadcast deltas.

use witcode_core::events::Event;

use crate::EngineError;

/// Append/read surface the engine uses for one session.
pub trait SessionLog: Send + Sync {
    /// Appends `event` and returns it with the store-assigned sequence number.
    fn append(&self, session_id: &str, event: Event) -> Result<Event, EngineError>;

    /// Returns all events for `session_id` in ascending sequence order.
    fn read_all(&self, session_id: &str) -> Result<Vec<Event>, EngineError>;
}

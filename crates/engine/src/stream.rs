//! Non-persistent streaming sink (P20 / decision 0022).
//!
//! Streaming deltas are a display channel: they never reach [`crate::SessionLog`],
//! the projection hub or SQLite. The engine calls these methods while it
//! consumes `ModelAdapter::stream`; the host turns them into UI events.
//!
//! Every method returns `()` on purpose. A failed host emit must never turn a
//! model call into a turn error: the final `message/assistant` event remains the
//! single source of truth.

/// Receives incremental model output during one turn.
///
/// Implementations must be cheap and non-blocking; the engine calls them from
/// the turn thread while the provider stream is open.
pub trait StreamSink: Send + Sync {
    /// One throttled chunk of assistant text.
    fn on_text_delta(&self, session_id: &str, turn_id: &str, step: u32, delta: &str);

    /// One provider tool-call argument fragment (already in arrival order).
    fn on_tool_args_delta(
        &self,
        session_id: &str,
        turn_id: &str,
        step: u32,
        index: u32,
        name: Option<&str>,
        delta: &str,
    );

    /// The stream for this step ended.
    ///
    /// The engine only emits `completed`, `cancelled` or `error` — exactly one
    /// call per step that actually streamed. Other turn terminations (budget
    /// stop, approval abort, step limit) happen after the model stream has
    /// already ended normally; the UI clears its streaming tail from the
    /// projected events and state cleanup instead.
    fn on_stream_end(&self, session_id: &str, turn_id: &str, reason: &str);
}

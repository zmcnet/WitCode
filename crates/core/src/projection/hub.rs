//! Server-side projection hub.
//!
//! A hub owns the ordered event slice for one session, the current projection
//! state and the `gen`/`rev` counters. It re-derives state after every event
//! and emits an RFC 6902 delta only when the state actually changed.

use serde_json::Value;

use crate::events::Event;

use super::{Delta, ProjectionError, ProjectionState, Snapshot};

/// Server-side projection state for one session.
#[derive(Debug, Clone)]
pub struct ProjectionHub {
    session_id: String,
    gen: u64,
    rev: u64,
    state: Value,
    events: Vec<Event>,
}

impl ProjectionHub {
    /// Opens a hub at generation 1 / revision 0 from an existing event slice.
    ///
    /// The caller is responsible for passing events in log order. The state is
    /// derived immediately, so the first [`snapshot`](Self::snapshot) is ready
    /// for subscribers.
    pub fn open(session_id: String, events: Vec<Event>) -> Self {
        let state = ProjectionState::from_events(&session_id, &events)
            .to_value()
            .expect("ProjectionState is always JSON-serializable");
        Self {
            session_id,
            gen: 1,
            rev: 0,
            state,
            events,
        }
    }

    /// Session id this hub projects.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Current projection generation.
    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// Current revision within [`gen`](Self::gen).
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Current projection state as the JSON carried by snapshots/deltas.
    pub fn state(&self) -> &Value {
        &self.state
    }

    /// Ordered event slice seen by this hub.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Current full snapshot.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            gen: self.gen,
            rev: self.rev,
            state: self.state.clone(),
        }
    }

    /// Appends `event`, re-derives state and returns a delta when it changed.
    ///
    /// No-op events return `Ok(None)` and do not advance [`rev`](Self::rev),
    /// although the event is still retained in [`events`](Self::events).
    pub fn apply(&mut self, event: Event) -> Result<Option<Delta>, ProjectionError> {
        let base_rev = self.rev;
        self.events.push(event);

        let next_state =
            match ProjectionState::from_events(&self.session_id, &self.events).to_value() {
                Ok(state) => state,
                Err(error) => {
                    self.events.pop();
                    return Err(error.into());
                }
            };

        let patch = json_patch::diff(&self.state, &next_state);
        let changed = !patch.0.is_empty();
        self.state = next_state;
        if !changed {
            return Ok(None);
        }

        self.rev += 1;
        Ok(Some(Delta {
            gen: self.gen,
            base_rev,
            patch: patch.0,
        }))
    }

    /// Starts a new generation at revision 0 and returns a full snapshot.
    ///
    /// The projection state itself is unchanged; clients must replace their
    /// cache with the snapshot instead of applying further deltas from the old
    /// generation.
    pub fn resync(&mut self) -> Snapshot {
        self.gen += 1;
        self.rev = 0;
        self.snapshot()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};

    use super::*;

    fn event(seq: u64, kind: &str, payload: Value) -> Event {
        Event::new_session("session-1", kind, payload)
            .expect("valid session event")
            .with_seq(seq)
    }

    fn open_empty() -> ProjectionHub {
        ProjectionHub::open("session-1".to_owned(), Vec::new())
    }

    #[test]
    fn open_projects_existing_events_at_rev_zero() {
        let events = vec![
            event(1, "message/user", json!({"text": "hi"})),
            event(2, "turn/started", json!({"run_count": 1})),
        ];
        let hub = ProjectionHub::open("session-1".to_owned(), events);

        let snapshot = hub.snapshot();
        assert_eq!(snapshot.gen, 1);
        assert_eq!(snapshot.rev, 0);
        assert_eq!(snapshot.state["status"], json!("running"));
        assert_eq!(snapshot.state["messages"][0]["content"], json!("hi"));
        assert_eq!(snapshot.state["last_seq"], json!(2));
        assert_eq!(hub.gen(), 1);
        assert_eq!(hub.rev(), 0);
        assert_eq!(hub.events().len(), 2);
        assert_eq!(hub.session_id(), "session-1");
    }

    #[test]
    fn no_state_change_emits_no_delta() {
        let mut hub = open_empty();
        let before = hub.state().clone();

        // seq 0 cannot raise `last_seq`; this event changes nothing else.
        let outcome = hub
            .apply(event(0, "session/resumed", json!({})))
            .expect("apply no-op event");

        assert!(outcome.is_none());
        assert_eq!(hub.rev(), 0);
        assert_eq!(hub.state(), &before);
        assert_eq!(hub.events().len(), 1);
    }

    #[test]
    fn apply_emits_delta_and_bumps_rev() {
        let mut hub = open_empty();
        let before = hub.snapshot();

        let delta = hub
            .apply(event(1, "turn/started", json!({"run_count": 1})))
            .expect("apply event")
            .expect("state changed");

        assert_eq!(delta.gen, 1);
        assert_eq!(delta.base_rev, 0);
        assert!(!delta.patch.is_empty());
        assert_eq!(hub.rev(), 1);
        assert_eq!(hub.state()["status"], json!("running"));

        let mut patched = before.state;
        json_patch::patch(&mut patched, &delta.patch).expect("delta patch applies");
        assert_eq!(&patched, hub.state());
    }

    #[test]
    fn resumed_event_adds_recovery_notice_to_state() {
        let mut hub = open_empty();
        assert_eq!(hub.state().get("recovery"), None);

        let delta = hub
            .apply(event(
                1,
                "session/resumed",
                json!({"from_seq": 0, "epoch": 2}),
            ))
            .expect("apply resumed event")
            .expect("recovery changes state");

        assert_eq!(delta.base_rev, 0);
        assert_eq!(hub.rev(), 1);
        assert_eq!(
            hub.state()["recovery"],
            json!({
                "interrupted": true,
                "epoch": 2,
                "note": "resumed from seq 0"
            })
        );

        // The notice survives later events instead of being folded away.
        hub.apply(event(2, "turn/started", json!({"run_count": 1})))
            .expect("apply turn event")
            .expect("status changes");
        assert_eq!(hub.state()["recovery"]["epoch"], json!(2));
    }

    #[test]
    fn chained_deltas_advance_base_rev() {
        let mut hub = open_empty();
        let events = [
            event(1, "message/user", json!({"text": "hi"})),
            event(2, "turn/started", json!({"run_count": 1})),
            event(3, "turn/completed", json!({"status": "ok"})),
            event(4, "message/user", json!({"text": "again"})),
        ];

        let mut expected_base_rev = 0;
        for event in events {
            let delta = hub
                .apply(event)
                .expect("apply event")
                .expect("every event changes the state");
            assert_eq!(delta.gen, 1);
            assert_eq!(delta.base_rev, expected_base_rev);
            expected_base_rev += 1;
            assert_eq!(hub.rev(), expected_base_rev);
        }
        assert_eq!(hub.rev(), 4);
        assert_eq!(
            hub.state()["messages"].as_array().expect("messages").len(),
            2
        );
    }

    #[test]
    fn resync_bumps_generation_and_resets_revision() {
        let mut hub = open_empty();
        hub.apply(event(1, "turn/started", json!({"run_count": 1})))
            .expect("apply event")
            .expect("state changed");
        assert_eq!(hub.rev(), 1);

        let state_before = hub.state().clone();
        let snapshot = hub.resync();

        assert_eq!(snapshot.gen, 2);
        assert_eq!(snapshot.rev, 0);
        assert_eq!(snapshot.state, state_before);
        assert_eq!(hub.gen(), 2);
        assert_eq!(hub.rev(), 0);
        assert_eq!(hub.snapshot(), snapshot);
    }

    fn deterministic_events() -> Vec<Event> {
        (0..100)
            .map(|index| {
                let seq = index as u64 + 1;
                let (kind, payload) = match index % 5 {
                    0 => ("message/user", json!({"text": format!("user {index}")})),
                    1 => (
                        "message/assistant",
                        json!({"text": format!("assistant {index}")}),
                    ),
                    2 => ("turn/started", json!({"run_count": index})),
                    3 => ("turn/completed", json!({"status": "ok"})),
                    _ => ("session/resumed", json!({})),
                };
                event(seq, kind, payload)
            })
            .collect()
    }

    #[test]
    fn hundred_event_projection_is_deterministic() {
        let events = deterministic_events();
        let first = ProjectionHub::open("session-1".to_owned(), events.clone());
        let second = ProjectionHub::open("session-1".to_owned(), events.clone());
        assert_eq!(first.snapshot(), second.snapshot());
        assert_eq!(first.state(), second.state());

        let mut incremental = open_empty();
        let mut delta_count = 0;
        for event in events {
            if incremental.apply(event).expect("apply event").is_some() {
                delta_count += 1;
            }
        }

        assert_eq!(incremental.events().len(), 100);
        assert_eq!(incremental.state(), first.state());
        assert!(delta_count > 0);
    }
}

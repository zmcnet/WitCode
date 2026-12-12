//! Client-side application rules for the projection protocol (decision 0004 §3).
//!
//! [`ProjectionClient`] is used by the desktop UI reducer and by tests. It
//! accepts a delta only when its generation and base revision match the local
//! cache; any gap or patch failure returns [`ApplyOutcome::ResyncRequired`]
//! without mutating the cache, so the caller can request a fresh snapshot.

use serde_json::Value;

use super::{Delta, ProjectionMessage, Snapshot};

/// Result of applying one projection message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The message was applied (snapshot replaced the cache or delta patched it).
    Applied,
    /// The cache is stale or the patch failed; request a fresh snapshot.
    ResyncRequired {
        /// Human-readable reason for diagnostics and logging.
        reason: String,
    },
}

impl ApplyOutcome {
    /// Returns `true` when the outcome is [`ApplyOutcome::Applied`].
    pub fn is_applied(&self) -> bool {
        matches!(self, Self::Applied)
    }

    /// Returns the resync reason, if the outcome requires a snapshot.
    pub fn resync_reason(&self) -> Option<&str> {
        match self {
            Self::Applied => None,
            Self::ResyncRequired { reason } => Some(reason),
        }
    }
}

/// Local projection cache implementing decision 0004 §3.
#[derive(Debug, Clone)]
pub struct ProjectionClient {
    gen: u64,
    rev: u64,
    state: Value,
    synchronized: bool,
}

impl Default for ProjectionClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectionClient {
    /// Creates an empty client that must receive a snapshot before deltas.
    pub fn new() -> Self {
        Self {
            gen: 0,
            rev: 0,
            state: Value::Null,
            synchronized: false,
        }
    }

    /// Creates a client already synchronised with `snapshot`.
    pub fn from_snapshot(snapshot: Snapshot) -> Self {
        let mut client = Self::new();
        client.apply_snapshot(snapshot);
        client
    }

    /// Replaces the local cache with a full snapshot and records its gen/rev.
    pub fn apply_snapshot(&mut self, snapshot: Snapshot) {
        self.gen = snapshot.gen;
        self.rev = snapshot.rev;
        self.state = snapshot.state;
        self.synchronized = true;
    }

    /// Applies one delta according to the hard client rules.
    ///
    /// A delta is accepted only when its `gen` equals the local generation and
    /// its `base_rev` equals the local revision. On success the revision
    /// advances by one. On any mismatch or patch error the local state is left
    /// untouched and [`ApplyOutcome::ResyncRequired`] is returned.
    pub fn apply_delta(&mut self, delta: Delta) -> ApplyOutcome {
        if delta.gen != self.gen {
            return ApplyOutcome::ResyncRequired {
                reason: format!(
                    "generation mismatch: local gen {}, delta gen {}",
                    self.gen, delta.gen
                ),
            };
        }
        if !self.synchronized {
            return ApplyOutcome::ResyncRequired {
                reason: "no snapshot has been applied".to_owned(),
            };
        }
        if delta.base_rev != self.rev {
            return ApplyOutcome::ResyncRequired {
                reason: format!(
                    "revision gap: local rev {}, delta base_rev {}",
                    self.rev, delta.base_rev
                ),
            };
        }

        let mut patched = self.state.clone();
        if let Err(error) = json_patch::patch(&mut patched, &delta.patch) {
            return ApplyOutcome::ResyncRequired {
                reason: format!("patch application failed: {error}"),
            };
        }

        self.state = patched;
        self.rev += 1;
        ApplyOutcome::Applied
    }

    /// Dispatches a tagged projection message.
    ///
    /// An explicit server `ResyncRequired` discards the local cache and expects
    /// the caller to fetch a snapshot; delta failures leave the cache intact as
    /// required by [`apply_delta`](Self::apply_delta).
    pub fn apply_message(&mut self, message: ProjectionMessage) -> ApplyOutcome {
        match message {
            ProjectionMessage::Snapshot(snapshot) => {
                self.apply_snapshot(snapshot);
                ApplyOutcome::Applied
            }
            ProjectionMessage::Delta(delta) => self.apply_delta(delta),
            ProjectionMessage::ResyncRequired { gen, reason } => {
                self.gen = gen;
                self.rev = 0;
                self.state = Value::Null;
                self.synchronized = false;
                ApplyOutcome::ResyncRequired { reason }
            }
        }
    }

    /// Current cached projection state (`null` before the first snapshot).
    pub fn state(&self) -> &Value {
        &self.state
    }

    /// Current projection generation.
    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// Current revision within [`gen`](Self::gen).
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Whether a snapshot has been applied and no resync is pending.
    pub fn is_synchronized(&self) -> bool {
        self.synchronized
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};

    use super::*;
    use crate::events::Event;
    use crate::projection::ProjectionHub;

    fn event(seq: u64, kind: &str, payload: Value) -> Event {
        Event::new_session("session-1", kind, payload)
            .expect("valid session event")
            .with_seq(seq)
    }

    fn user_event(seq: u64, text: &str) -> Event {
        event(seq, "message/user", json!({"text": text}))
    }

    #[test]
    fn new_client_requires_a_snapshot() {
        let client = ProjectionClient::new();
        assert!(!client.is_synchronized());
        assert_eq!(client.gen(), 0);
        assert_eq!(client.rev(), 0);
        assert_eq!(client.state(), &Value::Null);
    }

    #[test]
    fn delta_before_snapshot_requires_resync() {
        let mut client = ProjectionClient::new();
        let outcome = client.apply_delta(Delta {
            gen: 0,
            base_rev: 0,
            patch: Vec::new(),
        });

        let ApplyOutcome::ResyncRequired { reason } = outcome else {
            panic!("expected resync before snapshot");
        };
        assert!(reason.contains("no snapshot"));
        assert_eq!(client.state(), &Value::Null);
        assert_eq!(client.rev(), 0);
    }

    #[test]
    fn stale_delta_after_resync_message_reports_generation_mismatch() {
        let mut client = ProjectionClient::from_snapshot(Snapshot {
            gen: 1,
            rev: 1,
            state: json!({"status": "running"}),
        });
        client.apply_message(ProjectionMessage::ResyncRequired {
            gen: 2,
            reason: "server restarted".to_owned(),
        });

        let outcome = client.apply_delta(Delta {
            gen: 1,
            base_rev: 1,
            patch: Vec::new(),
        });
        let reason = outcome.resync_reason().expect("resync reason");
        assert!(reason.contains("generation mismatch"));
        assert!(!client.is_synchronized());
        assert_eq!(client.gen(), 2);
        assert_eq!(client.rev(), 0);
    }

    #[test]
    fn client_follows_hub_delta_chain() {
        let mut hub = ProjectionHub::open("session-1".to_owned(), vec![user_event(1, "hello")]);
        let mut client = ProjectionClient::from_snapshot(hub.snapshot());
        assert!(client.is_synchronized());
        assert_eq!(client.gen(), hub.gen());
        assert_eq!(client.rev(), hub.rev());
        assert_eq!(client.state(), hub.state());

        let events = [
            event(2, "turn/started", json!({"run_count": 1})),
            event(3, "message/assistant", json!({"text": "working"})),
            event(4, "turn/completed", json!({"status": "ok"})),
        ];
        for (index, event) in events.into_iter().enumerate() {
            let delta = hub
                .apply(event)
                .expect("apply event")
                .expect("state changed");
            assert_eq!(client.apply_delta(delta), ApplyOutcome::Applied);
            assert_eq!(client.rev(), index as u64 + 1);
            assert_eq!(client.state(), hub.state());
        }
    }

    #[test]
    fn client_detects_skipped_delta() {
        let mut hub = ProjectionHub::open("session-1".to_owned(), Vec::new());
        let mut client = ProjectionClient::from_snapshot(hub.snapshot());

        let delta_one = hub
            .apply(user_event(1, "one"))
            .expect("apply event")
            .expect("state changed");
        let _delta_two = hub
            .apply(event(2, "turn/started", json!({"run_count": 1})))
            .expect("apply event")
            .expect("state changed");
        let delta_three = hub
            .apply(user_event(3, "three"))
            .expect("apply event")
            .expect("state changed");

        assert_eq!(client.apply_delta(delta_one), ApplyOutcome::Applied);
        let state_before = client.state().clone();
        let rev_before = client.rev();

        let outcome = client.apply_delta(delta_three);
        assert!(matches!(outcome, ApplyOutcome::ResyncRequired { .. }));
        assert!(outcome
            .resync_reason()
            .expect("resync reason")
            .contains("revision gap"));
        assert_eq!(client.state(), &state_before);
        assert_eq!(client.rev(), rev_before);
    }

    #[test]
    fn client_rejects_generation_mismatch() {
        let mut hub = ProjectionHub::open("session-1".to_owned(), Vec::new());
        let mut client = ProjectionClient::from_snapshot(hub.snapshot());
        let mut delta = hub
            .apply(user_event(1, "hello"))
            .expect("apply event")
            .expect("state changed");
        delta.gen += 1;

        let state_before = client.state().clone();
        let outcome = client.apply_delta(delta);
        assert!(matches!(outcome, ApplyOutcome::ResyncRequired { .. }));
        assert!(outcome
            .resync_reason()
            .expect("resync reason")
            .contains("generation mismatch"));
        assert_eq!(client.state(), &state_before);
        assert_eq!(client.rev(), 0);
    }

    #[test]
    fn client_requires_resync_when_patch_fails() {
        let hub = ProjectionHub::open("session-1".to_owned(), Vec::new());
        let mut client = ProjectionClient::from_snapshot(hub.snapshot());

        // The real status is "idle"; this test operation must fail atomically.
        let bad_delta: Delta = serde_json::from_value(json!({
            "gen": client.gen(),
            "base_rev": client.rev(),
            "patch": [{"op": "test", "path": "/status", "value": "running"}]
        }))
        .expect("valid delta JSON");

        let state_before = client.state().clone();
        let outcome = client.apply_delta(bad_delta);
        assert!(matches!(outcome, ApplyOutcome::ResyncRequired { .. }));
        assert!(outcome
            .resync_reason()
            .expect("resync reason")
            .contains("patch application failed"));
        assert_eq!(client.state(), &state_before);
        assert_eq!(client.rev(), 0);
    }

    #[test]
    fn apply_message_dispatches_snapshot_delta_and_resync() {
        let snapshot = Snapshot {
            gen: 5,
            rev: 3,
            state: json!({
                "session_id": "session-1",
                "status": "idle",
                "messages": [],
                "inbox": [],
                "last_seq": 3
            }),
        };
        let mut client = ProjectionClient::new();

        assert_eq!(
            client.apply_message(ProjectionMessage::Snapshot(snapshot)),
            ApplyOutcome::Applied
        );
        assert!(client.is_synchronized());
        assert_eq!(client.gen(), 5);
        assert_eq!(client.rev(), 3);

        let delta: Delta = serde_json::from_value(json!({
            "gen": 5,
            "base_rev": 3,
            "patch": [{"op": "replace", "path": "/status", "value": "running"}]
        }))
        .expect("valid delta JSON");
        assert_eq!(
            client.apply_message(ProjectionMessage::Delta(delta)),
            ApplyOutcome::Applied
        );
        assert_eq!(client.gen(), 5);
        assert_eq!(client.rev(), 4);
        assert_eq!(client.state()["status"], json!("running"));

        let outcome = client.apply_message(ProjectionMessage::ResyncRequired {
            gen: 6,
            reason: "server restarted".to_owned(),
        });
        assert_eq!(
            outcome,
            ApplyOutcome::ResyncRequired {
                reason: "server restarted".to_owned()
            }
        );
        assert!(!client.is_synchronized());
        assert_eq!(client.gen(), 6);
        assert_eq!(client.rev(), 0);
        assert_eq!(client.state(), &Value::Null);
    }

    #[test]
    fn snapshot_replaces_previous_cache() {
        let first = Snapshot {
            gen: 1,
            rev: 9,
            state: json!({"status": "running", "messages": [{"id": "m:0"}]}),
        };
        let second = Snapshot {
            gen: 2,
            rev: 0,
            state: json!({"status": "idle", "messages": []}),
        };
        let mut client = ProjectionClient::from_snapshot(first);
        client.apply_snapshot(second.clone());

        assert_eq!(client.gen(), 2);
        assert_eq!(client.rev(), 0);
        assert_eq!(client.state(), &second.state);
        assert!(client.is_synchronized());
    }
}

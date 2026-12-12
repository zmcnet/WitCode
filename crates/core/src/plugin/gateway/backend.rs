//! Read-only capability backends for the P15 gateway.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §3.
//!
//! P15 ships only read-only session/UI backends. There is deliberately no
//! filesystem, shell or terminal backend: third-party plugins cannot proxy
//! privileged host actions through the gateway.
//!
//! [`ReadOnlyHost`] is the host seam. Production wires it to the session and
//! projection stores; tests use [`MemoryReadHost`].

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serde_json::Value;
use thiserror::Error;

/// Backend id referenced by [`super::CapabilityDef`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BackendId(String);

impl BackendId {
    /// Creates a backend id.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Borrowed id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BackendId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<&str> for BackendId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for BackendId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Built-in read-only backend id.
pub const BUILTIN_BACKEND: &str = "builtin.read_only";

/// Backend failure. Messages must stay free of payloads and file contents.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BackendError {
    /// The requested resource does not exist.
    #[error("backend resource not found: {resource} {id}")]
    NotFound {
        /// Resource kind, for example `session`.
        resource: &'static str,
        /// Resource id.
        id: String,
    },
    /// The backend rejected the request for a non-schema reason.
    #[error("backend rejected the request: {message}")]
    Rejected {
        /// Short diagnostic; never payload content.
        message: String,
    },
}

/// One capability backend.
pub trait CapabilityBackend: Send + Sync {
    /// Executes `capability` for `plugin_id`.
    ///
    /// The gateway has already validated the input schema and grant; the
    /// backend still validates resource existence and returns
    /// [`BackendError::NotFound`] rather than inventing data.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError`] when the resource is unavailable.
    fn dispatch(
        &self,
        plugin_id: &str,
        capability: &str,
        payload: &Value,
    ) -> Result<Value, BackendError>;
}

/// Host read model exposed to read-only backends.
///
/// Implementations must be side-effect free and must never expose absolute
/// paths, secrets or prompts that the plugin was not granted.
pub trait ReadOnlyHost: Send + Sync {
    /// `sessions.list` result: an array of session summaries.
    fn sessions(&self) -> Value;
    /// `session.summary` result, or `None` when the session is unknown.
    fn session_summary(&self, session_id: &str) -> Option<Value>;
    /// `session.messages` result, or `None` when the session is unknown.
    fn session_messages(&self, session_id: &str, limit: Option<u64>) -> Option<Value>;
    /// `slot.render` result, or `None` when the slot is unknown.
    fn slot_render(&self, slot_id: &str) -> Option<Value>;
    /// `notifications.list` result: an array.
    fn notifications(&self) -> Value;
}

/// Built-in backend delegating to [`ReadOnlyHost`].
pub struct BuiltinBackend {
    host: Arc<dyn ReadOnlyHost>,
}

impl fmt::Debug for BuiltinBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("BuiltinBackend")
    }
}

impl BuiltinBackend {
    /// Wraps a host read model.
    #[must_use]
    pub fn new(host: Arc<dyn ReadOnlyHost>) -> Self {
        Self { host }
    }
}

impl CapabilityBackend for BuiltinBackend {
    fn dispatch(
        &self,
        _plugin_id: &str,
        capability: &str,
        payload: &Value,
    ) -> Result<Value, BackendError> {
        match capability {
            "sessions.list" => Ok(self.host.sessions()),
            "session.summary" => {
                let session_id = required_string(payload, "sessionId")?;
                self.host
                    .session_summary(&session_id)
                    .ok_or(BackendError::NotFound {
                        resource: "session",
                        id: session_id,
                    })
            }
            "session.messages" => {
                let session_id = required_string(payload, "sessionId")?;
                let limit = payload.get("limit").and_then(Value::as_u64);
                self.host
                    .session_messages(&session_id, limit)
                    .ok_or(BackendError::NotFound {
                        resource: "session",
                        id: session_id,
                    })
            }
            "slot.render" => {
                let slot_id = required_string(payload, "slotId")?;
                self.host
                    .slot_render(&slot_id)
                    .ok_or(BackendError::NotFound {
                        resource: "slot",
                        id: slot_id,
                    })
            }
            "notifications.list" => Ok(self.host.notifications()),
            other => Err(BackendError::Rejected {
                message: format!("no built-in backend for capability {other:?}"),
            }),
        }
    }
}

fn required_string(payload: &Value, key: &str) -> Result<String, BackendError> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| BackendError::Rejected {
            message: format!("missing string field {key:?}"),
        })
}

/// Simple in-memory [`ReadOnlyHost`] used by tests and host fallbacks.
#[derive(Debug, Clone, Default)]
pub struct MemoryReadHost {
    sessions: Vec<Value>,
    messages: BTreeMap<String, Vec<Value>>,
    slots: BTreeMap<String, Value>,
    notifications: Vec<Value>,
}

impl MemoryReadHost {
    /// Empty host.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a session summary (matched by `id`).
    pub fn insert_session(&mut self, session: Value) {
        let id = session
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.sessions
            .retain(|existing| existing.get("id").and_then(Value::as_str) != Some(id.as_str()));
        self.sessions.push(session);
    }

    /// Appends one message to a session.
    pub fn push_message(&mut self, session_id: &str, message: Value) {
        self.messages
            .entry(session_id.to_owned())
            .or_default()
            .push(message);
    }

    /// Adds or replaces a rendered slot.
    pub fn insert_slot(&mut self, slot_id: &str, content: Value) {
        self.slots.insert(slot_id.to_owned(), content);
    }

    /// Appends a notification.
    pub fn push_notification(&mut self, notification: Value) {
        self.notifications.push(notification);
    }
}

impl ReadOnlyHost for MemoryReadHost {
    fn sessions(&self) -> Value {
        Value::Array(self.sessions.clone())
    }

    fn session_summary(&self, session_id: &str) -> Option<Value> {
        self.sessions
            .iter()
            .find(|session| session.get("id").and_then(Value::as_str) == Some(session_id))
            .cloned()
    }

    fn session_messages(&self, session_id: &str, limit: Option<u64>) -> Option<Value> {
        let messages = self.messages.get(session_id)?;
        let take = limit.map_or(messages.len(), |limit| {
            usize::try_from(limit)
                .unwrap_or(usize::MAX)
                .min(messages.len())
        });
        Some(Value::Array(messages.iter().take(take).cloned().collect()))
    }

    fn slot_render(&self, slot_id: &str) -> Option<Value> {
        self.slots.get(slot_id).cloned()
    }

    fn notifications(&self) -> Value {
        Value::Array(self.notifications.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn memory_host_serves_builtin_shapes() {
        let mut host = MemoryReadHost::new();
        host.insert_session(json!({"id": "s1", "title": "One"}));
        host.insert_session(json!({"id": "s2", "title": "Two"}));
        host.push_message("s1", json!({"role": "user", "text": "hi"}));
        host.push_message("s1", json!({"role": "assistant", "text": "hello"}));
        host.insert_slot("hello.sidebar", json!({"title": "Hi"}));
        host.push_notification(json!({"id": "n1"}));

        let backend = BuiltinBackend::new(Arc::new(host));
        assert_eq!(
            backend
                .dispatch("p", "sessions.list", &json!({}))
                .expect("list")
                .as_array()
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(
            backend
                .dispatch(
                    "p",
                    "session.messages",
                    &json!({"sessionId": "s1", "limit": 1})
                )
                .expect("messages")
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert!(matches!(
            backend.dispatch("p", "session.summary", &json!({"sessionId": "missing"})),
            Err(BackendError::NotFound { .. })
        ));
    }
}

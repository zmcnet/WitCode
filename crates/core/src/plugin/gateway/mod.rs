//! Capability gateway: the only path from plugin requests to host data.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §3.
//!
//! Every `call` and `subscribe` runs the same fixed pipeline:
//!
//! 1. look up the capability in the closed table;
//! 2. validate the input against the declared JSON Schema;
//! 3. check the plugin's grant set (containment chain);
//! 4. write an audit entry (no payloads, paths or prompts);
//! 5. dispatch to the registered backend.
//!
//! Unknown capabilities, unknown plugins, schema failures and missing grants
//! are always rejected. P15 ships read-only backends only; there is no
//! filesystem, shell or terminal proxy.

mod backend;
mod schema;

pub use backend::{
    BackendError, BackendId, BuiltinBackend, CapabilityBackend, MemoryReadHost, ReadOnlyHost,
    BUILTIN_BACKEND,
};

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

use crate::events::EventRegistry;

use super::audit::{AuditOutcome, PluginAuditEntry, PluginAuditLog};
use super::grants::{GrantLevel, PluginGrants};

pub use super::grants::GrantRequirement;

/// Built-in capability ids.
pub const CAP_SESSIONS_LIST: &str = "sessions.list";
/// Built-in capability id.
pub const CAP_SESSION_SUMMARY: &str = "session.summary";
/// Built-in capability id.
pub const CAP_SESSION_MESSAGES: &str = "session.messages";
/// Built-in capability id.
pub const CAP_SLOT_RENDER: &str = "slot.render";
/// Built-in capability id.
pub const CAP_NOTIFICATIONS_LIST: &str = "notifications.list";
/// Built-in subscription capability id.
pub const CAP_SESSIONS_EVENTS: &str = "sessions.events";

/// Built-in subscription backend id (subscriptions do not dispatch).
pub const BUILTIN_EVENTS_BACKEND: &str = "builtin.events";

/// Kind of capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityKind {
    /// Request/response capability.
    Call,
    /// Event subscription capability.
    Subscribe,
}

impl CapabilityKind {
    /// Stable wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Subscribe => "subscribe",
        }
    }
}

impl fmt::Display for CapabilityKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One capability table row.
#[derive(Debug, Clone, PartialEq)]
pub struct CapabilityDef {
    /// Capability id, for example `sessions.list`.
    pub id: String,
    /// Call or subscribe.
    pub kind: CapabilityKind,
    /// Input JSON Schema (supported keyword subset).
    pub input_schema: Value,
    /// Output JSON Schema (supported keyword subset).
    pub output_schema: Value,
    /// Grant required to use the capability.
    pub grant: GrantLevel,
    /// Backend that executes calls.
    pub backend: BackendId,
}

/// Public view of one capability for a plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityDefView {
    /// Capability id.
    pub id: String,
    /// Call or subscribe.
    pub kind: CapabilityKind,
    /// Required grant.
    pub grant: GrantLevel,
    /// Whether the plugin currently holds the grant.
    pub granted: bool,
    /// Input schema.
    pub input_schema: Value,
    /// Output schema.
    pub output_schema: Value,
}

/// Subscription handle returned by [`CapabilityGateway::subscribe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriptionId(u64);

impl SubscriptionId {
    /// Raw monotonically increasing id.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SubscriptionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// Active subscription description.
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionInfo {
    /// Subscription handle.
    pub id: SubscriptionId,
    /// Owning plugin.
    pub plugin_id: String,
    /// Subscribed capability.
    pub capability: String,
    /// Event filter (subset match).
    pub filter: Value,
}

/// Gateway rejection/error.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GatewayError {
    /// Capability is not in the closed table.
    #[error("unknown capability {capability:?}")]
    CapabilityNotFound {
        /// Requested capability.
        capability: String,
    },
    /// Call was made on a subscription capability or vice versa.
    #[error("capability {capability:?} does not support {operation}")]
    KindMismatch {
        /// Requested capability.
        capability: String,
        /// `call` or `subscribe`.
        operation: &'static str,
    },
    /// The plugin does not hold the required grant.
    #[error("plugin {plugin_id} is not granted {required} for {capability:?}")]
    GrantDenied {
        /// Plugin id.
        plugin_id: String,
        /// Capability id.
        capability: String,
        /// Required grant.
        required: GrantLevel,
    },
    /// Input does not match the capability input schema.
    #[error("input for {capability:?} does not match its schema: {}", .diagnostics.join("; "))]
    InputInvalid {
        /// Capability id.
        capability: String,
        /// Schema diagnostics.
        diagnostics: Vec<String>,
    },
    /// Output does not match the capability output schema.
    #[error("output for {capability:?} does not match its schema: {}", .diagnostics.join("; "))]
    OutputInvalid {
        /// Capability id.
        capability: String,
        /// Schema diagnostics.
        diagnostics: Vec<String>,
    },
    /// The capability references a backend that is not registered.
    #[error("backend for {capability:?} is unavailable")]
    BackendUnavailable {
        /// Capability id.
        capability: String,
    },
    /// The backend failed.
    #[error("backend for {capability:?} failed: {message}")]
    BackendFailed {
        /// Capability id.
        capability: String,
        /// Sanitized backend message.
        message: String,
    },
    /// Audit could not be written; the operation fails closed.
    #[error("plugin audit is unavailable: {message}")]
    AuditUnavailable {
        /// Audit error text.
        message: String,
    },
    /// Duplicate capability registration.
    #[error("duplicate capability {capability:?}")]
    DuplicateCapability {
        /// Capability id.
        capability: String,
    },
    /// Capability schema uses unsupported keywords or malformed constraints.
    #[error("invalid capability schema: {}", .diagnostics.join("; "))]
    InvalidSchema {
        /// Schema diagnostics.
        diagnostics: Vec<String>,
    },
    /// Subscription id is unknown or owned by another plugin.
    #[error("unknown subscription {subscription_id}")]
    SubscriptionNotFound {
        /// Subscription handle.
        subscription_id: SubscriptionId,
    },
}

impl GatewayError {
    /// Stable short audit error code.
    #[must_use]
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::CapabilityNotFound { .. } => "capability_not_found",
            Self::KindMismatch { .. } => "kind_mismatch",
            Self::GrantDenied { .. } => "grant_denied",
            Self::InputInvalid { .. } => "input_invalid",
            Self::OutputInvalid { .. } => "output_invalid",
            Self::BackendUnavailable { .. } => "backend_unavailable",
            Self::BackendFailed { .. } => "backend_error",
            Self::AuditUnavailable { .. } => "audit_unavailable",
            Self::DuplicateCapability { .. } => "duplicate_capability",
            Self::InvalidSchema { .. } => "invalid_schema",
            Self::SubscriptionNotFound { .. } => "subscription_not_found",
        }
    }
}

/// Event hook used to surface `plugin/call` and `plugin/subscribe`.
///
/// The hook receives no payload: events carry only ids and outcomes.
pub type GatewayEventHook = Arc<dyn Fn(&'static str, Value) + Send + Sync>;

/// Capability gateway with a closed table, per-plugin grants and audit.
pub struct CapabilityGateway {
    defs: BTreeMap<String, CapabilityDef>,
    backends: BTreeMap<BackendId, Arc<dyn CapabilityBackend>>,
    grants: Mutex<BTreeMap<String, PluginGrants>>,
    subscriptions: Mutex<BTreeMap<SubscriptionId, SubscriptionInfo>>,
    next_subscription: AtomicU64,
    audit: PluginAuditLog,
    event_hook: Option<GatewayEventHook>,
}

impl fmt::Debug for CapabilityGateway {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CapabilityGateway")
            .field("capabilities", &self.defs.len())
            .field("backends", &self.backends.len())
            .field("audit", &self.audit)
            .finish_non_exhaustive()
    }
}

/// Contract alias for the capability gateway (decision 0017 §3).
pub type PluginGateway = CapabilityGateway;

impl CapabilityGateway {
    /// Creates a gateway with the five read-only built-ins plus the
    /// `sessions.events` subscription capability.
    #[must_use]
    pub fn new(host: Arc<dyn ReadOnlyHost>, audit: PluginAuditLog) -> Self {
        let backend_id = BackendId::new(BUILTIN_BACKEND);
        let mut backends: BTreeMap<BackendId, Arc<dyn CapabilityBackend>> = BTreeMap::new();
        backends.insert(backend_id.clone(), Arc::new(BuiltinBackend::new(host)));

        let mut defs = BTreeMap::new();
        for def in builtin_capabilities(backend_id) {
            defs.insert(def.id.clone(), def);
        }

        Self {
            defs,
            backends,
            grants: Mutex::new(BTreeMap::new()),
            subscriptions: Mutex::new(BTreeMap::new()),
            next_subscription: AtomicU64::new(1),
            audit,
            event_hook: None,
        }
    }

    /// Installs an event hook for `plugin/call` / `plugin/subscribe`.
    pub fn set_event_hook(&mut self, hook: GatewayEventHook) {
        self.event_hook = Some(hook);
    }

    /// Registers a backend under `id`.
    pub fn register_backend(
        &mut self,
        id: impl Into<BackendId>,
        backend: Arc<dyn CapabilityBackend>,
    ) {
        self.backends.insert(id.into(), backend);
    }

    /// Adds a capability to the closed table.
    ///
    /// # Errors
    ///
    /// Returns [`GatewayError::InvalidSchema`] for unsupported schema
    /// keywords and [`GatewayError::DuplicateCapability`] for a repeated id.
    pub fn register_capability(&mut self, def: CapabilityDef) -> Result<(), GatewayError> {
        let mut diagnostics = Vec::new();
        if let Err(mut errors) = schema::validate_definition(&def.input_schema) {
            diagnostics.append(&mut errors);
        }
        if let Err(mut errors) = schema::validate_definition(&def.output_schema) {
            diagnostics.append(&mut errors);
        }
        if def.id.trim().is_empty() {
            diagnostics.push("capability id must not be empty".to_owned());
        }
        if !diagnostics.is_empty() {
            return Err(GatewayError::InvalidSchema { diagnostics });
        }
        if self.defs.contains_key(&def.id) {
            return Err(GatewayError::DuplicateCapability { capability: def.id });
        }
        self.defs.insert(def.id.clone(), def);
        Ok(())
    }

    /// Replaces the grants for one plugin (host syncs this from the installer).
    pub fn set_grants(&self, plugin_id: &str, grants: PluginGrants) {
        let mut store = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        store.insert(plugin_id.to_owned(), grants.normalized());
    }

    /// Removes all grants and subscriptions for a plugin (disable/uninstall).
    pub fn revoke_grants(&self, plugin_id: &str) {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(plugin_id);
        self.unsubscribe_all(plugin_id);
    }

    /// Current grants for a plugin.
    #[must_use]
    pub fn grants(&self, plugin_id: &str) -> Option<PluginGrants> {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(plugin_id)
            .copied()
    }

    /// Lists every capability with a `granted` flag for `plugin_id`.
    #[must_use]
    pub fn list_for_plugin(&self, plugin_id: &str) -> Vec<CapabilityDefView> {
        let grants = self.grants(plugin_id).unwrap_or_default();
        self.defs
            .values()
            .map(|def| CapabilityDefView {
                id: def.id.clone(),
                kind: def.kind,
                grant: def.grant,
                granted: grants.allows(def.grant),
                input_schema: def.input_schema.clone(),
                output_schema: def.output_schema.clone(),
            })
            .collect()
    }

    /// Executes a call capability through the fixed pipeline.
    ///
    /// # Errors
    ///
    /// [`GatewayError`] for unknown capabilities, kind mismatches, schema
    /// failures, missing grants, backend failures and audit failures.
    pub fn call(
        &self,
        plugin_id: &str,
        capability: &str,
        payload: Value,
    ) -> Result<Value, GatewayError> {
        let started = Instant::now();
        let Some(def) = self.defs.get(capability) else {
            self.audit_failure(PluginAuditEntry::call(
                plugin_id,
                capability,
                None,
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("capability_not_found"),
            ))?;
            return Err(GatewayError::CapabilityNotFound {
                capability: capability.to_owned(),
            });
        };

        if def.kind != CapabilityKind::Call {
            self.audit_failure(PluginAuditEntry::call(
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("kind_mismatch"),
            ))?;
            return Err(GatewayError::KindMismatch {
                capability: capability.to_owned(),
                operation: "call",
            });
        }

        let grants = self.grants_of(plugin_id);
        if let Err(diagnostics) = schema::validate(&def.input_schema, &payload) {
            self.audit_failure(PluginAuditEntry::call(
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("input_invalid"),
            ))?;
            return Err(GatewayError::InputInvalid {
                capability: capability.to_owned(),
                diagnostics,
            });
        }

        let Some(grants) = grants else {
            self.audit_failure(PluginAuditEntry::call(
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("grant_denied"),
            ))?;
            return Err(grant_denied(plugin_id, def));
        };

        if !grants.allows(def.grant) {
            self.audit_failure(PluginAuditEntry::call(
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("grant_denied"),
            ))?;
            return Err(grant_denied(plugin_id, def));
        }

        let Some(backend) = self.backends.get(&def.backend) else {
            self.audit_failure(PluginAuditEntry::call(
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Error,
                elapsed_ms(started),
                Some("backend_unavailable"),
            ))?;
            return Err(GatewayError::BackendUnavailable {
                capability: capability.to_owned(),
            });
        };

        let output = match backend.dispatch(plugin_id, capability, &payload) {
            Ok(output) => output,
            Err(error) => {
                self.audit_failure(PluginAuditEntry::call(
                    plugin_id,
                    capability,
                    Some(def.grant),
                    AuditOutcome::Error,
                    elapsed_ms(started),
                    Some("backend_error"),
                ))?;
                return Err(GatewayError::BackendFailed {
                    capability: capability.to_owned(),
                    message: error.to_string(),
                });
            }
        };

        if let Err(diagnostics) = schema::validate(&def.output_schema, &output) {
            self.audit_failure(PluginAuditEntry::call(
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Error,
                elapsed_ms(started),
                Some("output_invalid"),
            ))?;
            return Err(GatewayError::OutputInvalid {
                capability: capability.to_owned(),
                diagnostics,
            });
        }

        self.audit
            .record(&PluginAuditEntry::call(
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Ok,
                elapsed_ms(started),
                None,
            ))
            .map_err(|error| GatewayError::AuditUnavailable {
                message: error.to_string(),
            })?;

        self.emit(
            EventRegistry::PLUGIN_CALL,
            json!({
                "pluginId": plugin_id,
                "capability": capability,
                "outcome": AuditOutcome::Ok.as_str(),
            }),
        );

        Ok(output)
    }

    /// Registers a subscription capability through the same pipeline.
    ///
    /// # Errors
    ///
    /// [`GatewayError`] for unknown capabilities, kind mismatches, schema
    /// failures, missing grants and audit failures.
    pub fn subscribe(
        &self,
        plugin_id: &str,
        capability: &str,
        filter: Value,
    ) -> Result<SubscriptionId, GatewayError> {
        let started = Instant::now();
        let Some(def) = self.defs.get(capability) else {
            self.audit_failure(PluginAuditEntry::subscription(
                "subscribe",
                plugin_id,
                capability,
                None,
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("capability_not_found"),
            ))?;
            return Err(GatewayError::CapabilityNotFound {
                capability: capability.to_owned(),
            });
        };

        if def.kind != CapabilityKind::Subscribe {
            self.audit_failure(PluginAuditEntry::subscription(
                "subscribe",
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("kind_mismatch"),
            ))?;
            return Err(GatewayError::KindMismatch {
                capability: capability.to_owned(),
                operation: "subscribe",
            });
        }

        if let Err(diagnostics) = schema::validate(&def.input_schema, &filter) {
            self.audit_failure(PluginAuditEntry::subscription(
                "subscribe",
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("input_invalid"),
            ))?;
            return Err(GatewayError::InputInvalid {
                capability: capability.to_owned(),
                diagnostics,
            });
        }

        let Some(grants) = self.grants_of(plugin_id) else {
            self.audit_failure(PluginAuditEntry::subscription(
                "subscribe",
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("grant_denied"),
            ))?;
            return Err(grant_denied(plugin_id, def));
        };

        if !grants.allows(def.grant) {
            self.audit_failure(PluginAuditEntry::subscription(
                "subscribe",
                plugin_id,
                capability,
                Some(def.grant),
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("grant_denied"),
            ))?;
            return Err(grant_denied(plugin_id, def));
        }

        let id = SubscriptionId(self.next_subscription.fetch_add(1, Ordering::Relaxed));
        let info = SubscriptionInfo {
            id,
            plugin_id: plugin_id.to_owned(),
            capability: capability.to_owned(),
            filter,
        };
        self.subscriptions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, info);

        if let Err(error) = self.audit.record(&PluginAuditEntry::subscription(
            "subscribe",
            plugin_id,
            capability,
            Some(def.grant),
            AuditOutcome::Ok,
            elapsed_ms(started),
            None,
        )) {
            self.subscriptions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(GatewayError::AuditUnavailable {
                message: error.to_string(),
            });
        }

        self.emit(
            EventRegistry::PLUGIN_SUBSCRIBE,
            json!({
                "pluginId": plugin_id,
                "capability": capability,
                "subscriptionId": id.get(),
            }),
        );

        Ok(id)
    }

    /// Removes one subscription owned by `plugin_id`.
    ///
    /// # Errors
    ///
    /// [`GatewayError::SubscriptionNotFound`] when the id is unknown or owned
    /// by another plugin (the two cases are intentionally indistinguishable).
    pub fn unsubscribe(
        &self,
        plugin_id: &str,
        subscription_id: SubscriptionId,
    ) -> Result<(), GatewayError> {
        let started = Instant::now();
        let removed = {
            let mut subscriptions = self
                .subscriptions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match subscriptions.get(&subscription_id) {
                Some(info) if info.plugin_id == plugin_id => subscriptions.remove(&subscription_id),
                _ => None,
            }
        };

        let Some(info) = removed else {
            self.audit_failure(PluginAuditEntry::subscription(
                "unsubscribe",
                plugin_id,
                "-",
                None,
                AuditOutcome::Denied,
                elapsed_ms(started),
                Some("subscription_not_found"),
            ))?;
            return Err(GatewayError::SubscriptionNotFound { subscription_id });
        };

        self.audit
            .record(&PluginAuditEntry::subscription(
                "unsubscribe",
                plugin_id,
                &info.capability,
                None,
                AuditOutcome::Ok,
                elapsed_ms(started),
                None,
            ))
            .map_err(|error| GatewayError::AuditUnavailable {
                message: error.to_string(),
            })?;
        Ok(())
    }

    /// Removes every subscription owned by `plugin_id`; returns the count.
    ///
    /// Used on disable/uninstall/trust revocation. It does not audit because
    /// the lifecycle event is audited by the installer/host.
    pub fn unsubscribe_all(&self, plugin_id: &str) -> usize {
        let mut subscriptions = self
            .subscriptions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before = subscriptions.len();
        subscriptions.retain(|_, info| info.plugin_id != plugin_id);
        before - subscriptions.len()
    }

    /// Subscriptions owned by one plugin, ordered by id.
    #[must_use]
    pub fn subscriptions(&self, plugin_id: &str) -> Vec<SubscriptionInfo> {
        self.subscriptions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|info| info.plugin_id == plugin_id)
            .cloned()
            .collect()
    }

    /// Subscriptions whose filter matches `event` for `capability`.
    ///
    /// Filter matching is a recursive object-subset comparison; non-object
    /// filters must equal the event exactly. This is enough for P15 routing
    /// and is deliberately not an expression language.
    #[must_use]
    pub fn matching_subscriptions(&self, capability: &str, event: &Value) -> Vec<SubscriptionInfo> {
        self.subscriptions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|info| info.capability == capability && filter_matches(&info.filter, event))
            .cloned()
            .collect()
    }

    fn grants_of(&self, plugin_id: &str) -> Option<PluginGrants> {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(plugin_id)
            .copied()
    }

    fn audit_failure(&self, entry: PluginAuditEntry) -> Result<(), GatewayError> {
        self.audit
            .record(&entry)
            .map_err(|error| GatewayError::AuditUnavailable {
                message: error.to_string(),
            })
    }

    fn emit(&self, kind: &'static str, payload: Value) {
        if let Some(hook) = &self.event_hook {
            hook(kind, payload);
        }
    }
}

fn grant_denied(plugin_id: &str, def: &CapabilityDef) -> GatewayError {
    GatewayError::GrantDenied {
        plugin_id: plugin_id.to_owned(),
        capability: def.id.clone(),
        required: def.grant,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn filter_matches(filter: &Value, event: &Value) -> bool {
    match filter {
        Value::Object(expected) => {
            let Some(actual) = event.as_object() else {
                return false;
            };
            expected.iter().all(|(key, expected)| {
                actual
                    .get(key)
                    .is_some_and(|actual| filter_matches(expected, actual))
            })
        }
        other => other == event,
    }
}

fn empty_object_schema() -> Value {
    json!({ "type": "object", "additionalProperties": false })
}

fn array_schema() -> Value {
    json!({ "type": "array" })
}

fn object_schema() -> Value {
    json!({ "type": "object" })
}

fn session_selector_schema() -> Value {
    json!({
        "type": "object",
        "required": ["sessionId"],
        "properties": { "sessionId": { "type": "string", "minLength": 1 } },
        "additionalProperties": false
    })
}

fn builtin_capabilities(backend_id: BackendId) -> Vec<CapabilityDef> {
    vec![
        CapabilityDef {
            id: CAP_SESSIONS_LIST.to_owned(),
            kind: CapabilityKind::Call,
            input_schema: empty_object_schema(),
            output_schema: array_schema(),
            grant: GrantLevel::SessionsRead,
            backend: backend_id.clone(),
        },
        CapabilityDef {
            id: CAP_SESSION_SUMMARY.to_owned(),
            kind: CapabilityKind::Call,
            input_schema: session_selector_schema(),
            output_schema: object_schema(),
            grant: GrantLevel::SessionsRead,
            backend: backend_id.clone(),
        },
        CapabilityDef {
            id: CAP_SESSION_MESSAGES.to_owned(),
            kind: CapabilityKind::Call,
            input_schema: json!({
                "type": "object",
                "required": ["sessionId"],
                "properties": {
                    "sessionId": { "type": "string", "minLength": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000 }
                },
                "additionalProperties": false
            }),
            output_schema: array_schema(),
            grant: GrantLevel::SessionsRead,
            backend: backend_id.clone(),
        },
        CapabilityDef {
            id: CAP_SLOT_RENDER.to_owned(),
            kind: CapabilityKind::Call,
            input_schema: json!({
                "type": "object",
                "required": ["slotId"],
                "properties": { "slotId": { "type": "string", "minLength": 1 } },
                "additionalProperties": false
            }),
            output_schema: object_schema(),
            grant: GrantLevel::UiSlots,
            backend: backend_id.clone(),
        },
        CapabilityDef {
            id: CAP_NOTIFICATIONS_LIST.to_owned(),
            kind: CapabilityKind::Call,
            input_schema: empty_object_schema(),
            output_schema: array_schema(),
            grant: GrantLevel::Notifications,
            backend: backend_id,
        },
        CapabilityDef {
            id: CAP_SESSIONS_EVENTS.to_owned(),
            kind: CapabilityKind::Subscribe,
            input_schema: json!({
                "type": "object",
                "properties": { "sessionId": { "type": "string", "minLength": 1 } },
                "additionalProperties": false
            }),
            output_schema: object_schema(),
            grant: GrantLevel::SessionsRead,
            backend: BackendId::new(BUILTIN_EVENTS_BACKEND),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn gateway() -> (CapabilityGateway, TempDir) {
        let temp = TempDir::new().expect("tempdir");
        let mut host = MemoryReadHost::new();
        host.insert_session(json!({"id": "s1", "title": "One"}));
        let audit = PluginAuditLog::for_data_root(temp.path());
        let gateway = CapabilityGateway::new(Arc::new(host), audit);
        (gateway, temp)
    }

    #[test]
    fn builtins_cover_the_read_only_surface() {
        let (gateway, _temp) = gateway();
        let ids: Vec<_> = gateway
            .list_for_plugin("hello")
            .into_iter()
            .map(|view| view.id)
            .collect();
        assert_eq!(
            ids,
            vec![
                "notifications.list",
                "session.messages",
                "session.summary",
                "sessions.events",
                "sessions.list",
                "slot.render",
            ]
        );
        assert!(gateway
            .list_for_plugin("hello")
            .iter()
            .all(|view| !view.granted));

        let events = gateway
            .list_for_plugin("hello")
            .into_iter()
            .find(|view| view.id == CAP_SESSIONS_EVENTS)
            .expect("subscribe capability");
        assert_eq!(events.kind, CapabilityKind::Subscribe);
    }

    #[test]
    fn denies_without_grants_and_allows_read_grant() {
        let (gateway, temp) = gateway();
        let error = gateway
            .call("hello", CAP_SESSIONS_LIST, json!({}))
            .expect_err("no grants");
        assert_eq!(error.error_code(), "grant_denied");

        gateway.set_grants(
            "hello",
            PluginGrants::from_levels([GrantLevel::SessionsRead]),
        );
        let value = gateway
            .call("hello", CAP_SESSIONS_LIST, json!({}))
            .expect("granted");
        assert_eq!(value.as_array().map(Vec::len), Some(1));

        let denied = gateway
            .call("hello", CAP_SLOT_RENDER, json!({"slotId": "x"}))
            .expect_err("ui slot grant missing");
        assert!(matches!(denied, GatewayError::GrantDenied { .. }));

        let entries = gateway
            .audit
            .read_day(chrono::Utc::now().date_naive())
            .expect("audit");
        assert_eq!(entries.len(), 3);
        let _ = temp;
    }

    #[test]
    fn subscription_lifecycle_is_owner_scoped() {
        let (gateway, _temp) = gateway();
        gateway.set_grants(
            "hello",
            PluginGrants::from_levels([GrantLevel::SessionsRead]),
        );
        gateway.set_grants(
            "other",
            PluginGrants::from_levels([GrantLevel::SessionsRead]),
        );

        let first = gateway
            .subscribe("hello", CAP_SESSIONS_EVENTS, json!({"sessionId": "s1"}))
            .expect("subscribe");
        let second = gateway
            .subscribe("other", CAP_SESSIONS_EVENTS, json!({"sessionId": "s2"}))
            .expect("subscribe");
        assert_eq!(gateway.subscriptions("hello").len(), 1);
        assert_eq!(gateway.subscriptions("other").len(), 1);
        assert_eq!(
            gateway
                .matching_subscriptions(CAP_SESSIONS_EVENTS, &json!({"sessionId": "s1"}))
                .len(),
            1
        );
        assert_eq!(
            gateway
                .matching_subscriptions(CAP_SESSIONS_EVENTS, &json!({"sessionId": "s2"}))
                .len(),
            1
        );

        assert_eq!(
            gateway
                .unsubscribe("other", first)
                .expect_err("wrong owner"),
            GatewayError::SubscriptionNotFound {
                subscription_id: first
            }
        );
        gateway
            .unsubscribe("hello", first)
            .expect("owner unsubscribe");
        assert_eq!(gateway.unsubscribe_all("other"), 1);
        assert!(gateway.subscriptions("other").is_empty());
        assert_ne!(first, second);
    }

    #[test]
    fn schema_and_kind_failures_are_rejected() {
        let (gateway, _temp) = gateway();
        gateway.set_grants(
            "hello",
            PluginGrants::from_levels([GrantLevel::SessionsRead]),
        );

        assert!(matches!(
            gateway.call("hello", "missing.capability", json!({})),
            Err(GatewayError::CapabilityNotFound { .. })
        ));
        assert!(matches!(
            gateway.call("hello", CAP_SESSION_SUMMARY, json!({})),
            Err(GatewayError::InputInvalid { .. })
        ));
        assert!(matches!(
            gateway.call("hello", CAP_SESSIONS_EVENTS, json!({})),
            Err(GatewayError::KindMismatch { .. })
        ));
        assert!(matches!(
            gateway.subscribe("hello", CAP_SESSIONS_LIST, json!({})),
            Err(GatewayError::KindMismatch { .. })
        ));
        assert!(matches!(
            gateway.subscribe("hello", CAP_SESSIONS_EVENTS, json!({"other": true})),
            Err(GatewayError::InputInvalid { .. })
        ));
    }
}

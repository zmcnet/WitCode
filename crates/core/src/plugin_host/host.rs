//! Executable plugin host state machine (P17-A).
//!
//! Contract: `data/decisions/0019-p17-plugin-isolation.md` §2–§5.
//!
//! [`PluginHost`] owns one transport and one lifecycle:
//! `Stopped → Starting → Ready → Stopped`, with `Crashed` and `Unavailable`
//! as fail-closed terminal states. A crash fails every in-flight request,
//! clears subscriptions, terminates the transport and emits
//! `plugin/host_crashed`; the session/turn caller is unaffected. Restart is
//! always an explicit [`PluginHost::restart`] call.
//!
//! Capability calls are only forwarded; the host does not interpret payloads.
//! The caller must route them through the P15 `CapabilityGateway` before
//! calling [`PluginHost::call`] (closed table → schema → grants → audit).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

use crate::events::EventRegistry;

use super::error::HostError;
use super::protocol::{
    self, CallParams, HostMethod, InitializeParams, LogParams, PluginMessage, ShutdownParams,
    SubscribeParams,
};
use super::transport::PluginTransport;
use super::types::{
    CrashInfo, HostConfig, HostEventHook, HostState, PluginEvent, PluginTrustTier, ShutdownOutcome,
    SubscriptionView, PROTOCOL_VERSION,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Subscription {
    capability: String,
}

/// One executable plugin host instance.
///
/// The host is synchronous: [`Self::call`] and [`Self::subscribe`] wait for
/// the matching response, servicing notifications while they wait. Use
/// [`Self::poll_events`] to drain subscription events that arrived outside a
/// request wait.
pub struct PluginHost {
    plugin_id: String,
    trust_tier: PluginTrustTier,
    signature_label: Option<String>,
    config: HostConfig,
    state: HostState,
    transport: Option<Box<dyn PluginTransport>>,
    next_request_id: u64,
    pending: BTreeSet<u64>,
    abandoned: BTreeSet<u64>,
    subscriptions: BTreeMap<u64, Subscription>,
    queued_events: VecDeque<PluginEvent>,
    capabilities: Vec<String>,
    protocol_version: Option<String>,
    ready_notified: bool,
    last_crash: Option<CrashInfo>,
    event_hook: Option<HostEventHook>,
}

impl fmt::Debug for PluginHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginHost")
            .field("plugin_id", &self.plugin_id)
            .field("trust_tier", &self.trust_tier)
            .field("state", &self.state)
            .field("pending", &self.pending.len())
            .field("subscriptions", &self.subscriptions.len())
            .field("queued_events", &self.queued_events.len())
            .field("last_crash", &self.last_crash)
            .finish_non_exhaustive()
    }
}

impl PluginHost {
    /// Creates a stopped host.
    #[must_use]
    pub fn new(
        plugin_id: impl Into<String>,
        trust_tier: PluginTrustTier,
        config: HostConfig,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            trust_tier,
            signature_label: None,
            config,
            state: HostState::Stopped,
            transport: None,
            next_request_id: 1,
            pending: BTreeSet::new(),
            abandoned: BTreeSet::new(),
            subscriptions: BTreeMap::new(),
            queued_events: VecDeque::new(),
            capabilities: Vec::new(),
            protocol_version: None,
            ready_notified: false,
            last_crash: None,
            event_hook: None,
        }
    }

    /// Creates a stopped executable host with the default config.
    ///
    /// `signature_label` is display-only and never changes the trust tier.
    #[must_use]
    pub fn for_executable(plugin_id: impl Into<String>, signature_label: Option<String>) -> Self {
        let mut host = Self::new(
            plugin_id,
            PluginTrustTier::ExecutableSandboxed,
            HostConfig::default(),
        );
        host.signature_label = signature_label;
        host
    }

    /// Installs the event sink used for `plugin/host_*` session events.
    #[must_use]
    pub fn with_event_hook(mut self, hook: HostEventHook) -> Self {
        self.event_hook = Some(hook);
        self
    }

    /// Replaces the event sink.
    pub fn set_event_hook(&mut self, hook: HostEventHook) {
        self.event_hook = Some(hook);
    }

    /// Plugin id.
    #[must_use]
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// Configured trust tier.
    #[must_use]
    pub const fn trust_tier(&self) -> PluginTrustTier {
        self.trust_tier
    }

    /// Current lifecycle state.
    #[must_use]
    pub const fn state(&self) -> HostState {
        self.state
    }

    /// Negotiated protocol version, when a handshake succeeded.
    #[must_use]
    pub fn protocol_version(&self) -> Option<&str> {
        self.protocol_version.as_deref()
    }

    /// Capability ids advertised by the plugin at initialize.
    #[must_use]
    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    /// Whether the plugin sent a `ready` notification during this lifecycle.
    #[must_use]
    pub const fn ready_notified(&self) -> bool {
        self.ready_notified
    }

    /// Active subscriptions ordered by id.
    #[must_use]
    pub fn subscriptions(&self) -> Vec<SubscriptionView> {
        self.subscriptions
            .iter()
            .map(|(id, subscription)| SubscriptionView {
                subscription_id: *id,
                capability: subscription.capability.clone(),
            })
            .collect()
    }

    /// Number of in-flight host requests.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Most recent crash details, retained across restarts for status/UI.
    #[must_use]
    pub fn last_crash(&self) -> Option<&CrashInfo> {
        self.last_crash.as_ref()
    }

    /// Queued subscription events, in arrival order.
    #[must_use]
    pub fn queued_events(&self) -> &VecDeque<PluginEvent> {
        &self.queued_events
    }

    /// Drains queued subscription events.
    pub fn drain_events(&mut self) -> Vec<PluginEvent> {
        self.queued_events.drain(..).collect()
    }

    /// Starts the host and performs the `initialize` handshake.
    ///
    /// `transport` must be built through the sandbox execution world by the
    /// caller. `None` moves the host to [`HostState::Unavailable`], emits
    /// `plugin/host_unavailable` and returns [`HostError::Unavailable`]; the
    /// host never falls back to a host-process spawn.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidTrust`] for a declarative tier,
    /// [`HostError::InvalidState`] when already starting/ready/crashed (use
    /// [`Self::restart`] after a crash), and protocol/transport errors from
    /// the handshake.
    pub fn start(
        &mut self,
        transport: Option<Box<dyn PluginTransport>>,
        grants: &[String],
    ) -> Result<(), HostError> {
        if !matches!(self.state, HostState::Stopped | HostState::Unavailable) {
            return Err(HostError::InvalidState {
                expected: "Stopped or Unavailable (use restart after a crash)".to_owned(),
                actual: self.state,
            });
        }
        self.begin_start(transport, grants)
    }

    /// Explicitly restarts a crashed/stopped/unavailable host with a new
    /// transport. There is no automatic restart.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidState`] when the host is starting or ready, plus
    /// the same errors as [`Self::start`].
    pub fn restart(
        &mut self,
        transport: Box<dyn PluginTransport>,
        grants: &[String],
    ) -> Result<(), HostError> {
        if !matches!(
            self.state,
            HostState::Crashed | HostState::Stopped | HostState::Unavailable
        ) {
            return Err(HostError::InvalidState {
                expected: "Crashed, Stopped or Unavailable".to_owned(),
                actual: self.state,
            });
        }
        self.begin_start(Some(transport), grants)
    }

    fn begin_start(
        &mut self,
        transport: Option<Box<dyn PluginTransport>>,
        grants: &[String],
    ) -> Result<(), HostError> {
        if !self.trust_tier.is_sandboxed() {
            // A caller programming error must not leave a just-built
            // transport (and its sandboxed process) dangling.
            if let Some(mut transport) = transport {
                let _ = transport.terminate();
            }
            return Err(HostError::InvalidTrust {
                tier: self.trust_tier,
            });
        }

        let Some(transport) = transport else {
            self.detach_transport();
            self.reset_session_state();
            self.state = HostState::Unavailable;
            self.emit(
                EventRegistry::PLUGIN_HOST_UNAVAILABLE,
                json!({
                    "pluginId": self.plugin_id.as_str(),
                    "reason": "no sandboxed plugin transport provided",
                }),
            );
            return Err(HostError::Unavailable {
                reason: "no sandboxed plugin transport provided".to_owned(),
            });
        };

        self.detach_transport();
        self.reset_session_state();
        self.transport = Some(transport);
        self.state = HostState::Starting;

        let request_id = self.next_request_id();
        let params = InitializeParams {
            host_version: env!("CARGO_PKG_VERSION").to_owned(),
            plugin_id: self.plugin_id.clone(),
            grants: grants.to_vec(),
        };
        let response = self.request(
            request_id,
            HostMethod::Initialize,
            &params,
            self.config.request_timeout,
        );

        let outcome = match response {
            Ok(PluginMessage::Response { result, .. }) => {
                match protocol::parse_initialize_result(result) {
                    Ok(initialize) => {
                        self.protocol_version = Some(initialize.protocol_version);
                        self.capabilities = initialize.capabilities;
                        self.state = HostState::Ready;
                        self.emit(
                            EventRegistry::PLUGIN_HOST_STARTED,
                            json!({
                                "pluginId": self.plugin_id.as_str(),
                                "trustTier": self.trust_tier.as_str(),
                                "isolation": "sandboxed",
                                "signatureLabel": self.signature_label,
                                "protocolVersion": self.protocol_version,
                                "capabilities": self.capabilities,
                            }),
                        );
                        Ok(())
                    }
                    Err(error) => {
                        self.mark_crashed(error.to_string());
                        Err(error)
                    }
                }
            }
            Ok(PluginMessage::ErrorResponse { error, .. }) => {
                let host_error = HostError::RpcError {
                    code: error.code,
                    message: error.message,
                };
                self.mark_crashed(host_error.to_string());
                Err(host_error)
            }
            Ok(_) => {
                let error =
                    HostError::invalid_protocol("initialize returned a non-response message");
                self.mark_crashed(error.to_string());
                Err(error)
            }
            Err(error) => {
                self.mark_crashed(error.to_string());
                Err(error)
            }
        };
        if outcome.is_err() {
            self.detach_transport();
        }
        outcome
    }

    /// Calls one capability and waits for the plugin result.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidState`] unless ready, [`HostError::CallFailed`] for
    /// `ok: false`, [`HostError::RpcError`] for a JSON-RPC error response,
    /// [`HostError::Timeout`] for a missed deadline, and
    /// [`HostError::Crashed`] when the transport fails/protocol is violated.
    pub fn call(&mut self, capability: &str, payload: Value) -> Result<Value, HostError> {
        self.require_ready("capability/call")?;
        if capability.trim().is_empty() {
            return Err(HostError::invalid_protocol(
                "capability id must not be empty",
            ));
        }

        let request_id = self.next_request_id();
        let params = CallParams {
            request_id,
            capability: capability.to_owned(),
            payload,
        };
        let response = self.request(
            request_id,
            HostMethod::CapabilityCall,
            &params,
            self.config.request_timeout,
        )?;
        match response {
            PluginMessage::Response { result, .. } => {
                let result = match protocol::parse_call_result(result, request_id) {
                    Ok(result) => result,
                    Err(error) => {
                        self.mark_crashed(error.to_string());
                        return Err(error);
                    }
                };
                result.into_payload()
            }
            PluginMessage::ErrorResponse { error, .. } => Err(HostError::RpcError {
                code: error.code,
                message: error.message,
            }),
            other => {
                let error = HostError::invalid_protocol(format!(
                    "unexpected {other:?} for capability/call"
                ));
                self.mark_crashed(error.to_string());
                Err(error)
            }
        }
    }

    /// Subscribes to one capability and returns the plugin subscription id.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidState`] unless ready, [`HostError::RpcError`] for a
    /// JSON-RPC error response, [`HostError::Timeout`] for a missed deadline,
    /// and [`HostError::Crashed`] when the transport fails/protocol is
    /// violated.
    pub fn subscribe(&mut self, capability: &str, filter: Value) -> Result<u64, HostError> {
        self.require_ready("capability/subscribe")?;
        if capability.trim().is_empty() {
            return Err(HostError::invalid_protocol(
                "capability id must not be empty",
            ));
        }

        let request_id = self.next_request_id();
        let params = SubscribeParams {
            request_id,
            capability: capability.to_owned(),
            filter,
        };
        let response = self.request(
            request_id,
            HostMethod::CapabilitySubscribe,
            &params,
            self.config.request_timeout,
        )?;
        match response {
            PluginMessage::Response { result, .. } => {
                let result = match protocol::parse_subscribe_result(result, request_id) {
                    Ok(result) => result,
                    Err(error) => {
                        self.mark_crashed(error.to_string());
                        return Err(error);
                    }
                };
                if self.subscriptions.contains_key(&result.subscription_id) {
                    let error = HostError::invalid_protocol(format!(
                        "plugin reused subscription id {}",
                        result.subscription_id
                    ));
                    self.mark_crashed(error.to_string());
                    return Err(error);
                }
                self.subscriptions.insert(
                    result.subscription_id,
                    Subscription {
                        capability: capability.to_owned(),
                    },
                );
                Ok(result.subscription_id)
            }
            PluginMessage::ErrorResponse { error, .. } => Err(HostError::RpcError {
                code: error.code,
                message: error.message,
            }),
            other => {
                let error = HostError::invalid_protocol(format!(
                    "unexpected {other:?} for capability/subscribe"
                ));
                self.mark_crashed(error.to_string());
                Err(error)
            }
        }
    }

    /// Removes a local subscription (protocol v1 has no unsubscribe method).
    ///
    /// # Errors
    ///
    /// [`HostError::UnknownSubscription`] when the id is not active.
    pub fn unsubscribe(&mut self, subscription_id: u64) -> Result<(), HostError> {
        if self.subscriptions.remove(&subscription_id).is_some() {
            Ok(())
        } else {
            Err(HostError::UnknownSubscription { subscription_id })
        }
    }

    /// Drains queued events, or waits up to `timeout` for the next message.
    ///
    /// Logs are emitted through the event hook and are not returned here.
    /// A timeout returns an empty vector, not an error.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidState`] when not ready, and the same crash/protocol
    /// errors as [`Self::call`].
    pub fn poll_events(&mut self, timeout: Duration) -> Result<Vec<PluginEvent>, HostError> {
        if !self.queued_events.is_empty() {
            return Ok(self.drain_events());
        }
        self.require_ready("event polling")?;
        if timeout.is_zero() {
            return Ok(Vec::new());
        }

        let deadline = Instant::now().checked_add(timeout);
        loop {
            let remaining = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Ok(Vec::new());
                    }
                    deadline - now
                }
                None => timeout,
            };
            let received = match self.transport.as_mut() {
                Some(transport) => transport.recv(remaining),
                None => {
                    return Err(self.crash_error("plugin host transport is not attached"));
                }
            };
            let line = match received {
                Ok(line) => line,
                Err(HostError::Timeout { .. }) => return Ok(Vec::new()),
                Err(error) => {
                    return Err(
                        self.crash_error(format!("transport failed while polling events: {error}"))
                    );
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            let message = match protocol::decode_plugin_line(&line) {
                Ok(message) => message,
                Err(error) => {
                    self.mark_crashed(error.to_string());
                    return Err(error);
                }
            };
            match message {
                PluginMessage::Response { id, .. } | PluginMessage::ErrorResponse { id, .. } => {
                    if self.abandoned.remove(&id) {
                        continue;
                    }
                    let error = HostError::invalid_protocol(format!(
                        "unexpected response id {id} while polling events"
                    ));
                    self.mark_crashed(error.to_string());
                    return Err(error);
                }
                notification => {
                    if let Err(error) = self.handle_notification(notification) {
                        self.mark_crashed(error.to_string());
                        return Err(error);
                    }
                }
            }
            if !self.queued_events.is_empty() {
                return Ok(self.drain_events());
            }
        }
    }

    /// Returns the next subscription event, or `None` on timeout.
    ///
    /// # Errors
    ///
    /// Same as [`Self::poll_events`].
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<PluginEvent>, HostError> {
        let mut events = self.poll_events(timeout)?;
        if events.is_empty() {
            return Ok(None);
        }
        let first = events.remove(0);
        for event in events.into_iter().rev() {
            self.queued_events.push_front(event);
        }
        Ok(Some(first))
    }

    /// Sends `shutdown` and waits up to the configured grace period.
    ///
    /// A missed deadline terminates the transport and returns
    /// `graceful: false`; it never leaves the process running. The host ends
    /// in [`HostState::Stopped`] and emits `plugin/host_stopped`.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidState`] while starting.
    pub fn shutdown(&mut self) -> Result<ShutdownOutcome, HostError> {
        match self.state {
            HostState::Stopped => return Ok(ShutdownOutcome { graceful: true }),
            HostState::Unavailable => {
                self.detach_transport();
                self.reset_session_state();
                self.state = HostState::Stopped;
                return Ok(ShutdownOutcome { graceful: true });
            }
            HostState::Starting => {
                return Err(HostError::InvalidState {
                    expected: "Ready, Stopped or Crashed".to_owned(),
                    actual: self.state,
                });
            }
            HostState::Crashed => {
                self.detach_transport();
                self.reset_session_state();
                self.state = HostState::Stopped;
                self.emit(
                    EventRegistry::PLUGIN_HOST_STOPPED,
                    json!({
                        "pluginId": self.plugin_id.as_str(),
                        "graceful": false,
                    }),
                );
                return Ok(ShutdownOutcome { graceful: false });
            }
            HostState::Ready => {}
        }

        let request_id = self.next_request_id();
        let response = self.request(
            request_id,
            HostMethod::Shutdown,
            &ShutdownParams::default(),
            self.config.shutdown_timeout,
        );
        let graceful = match response {
            Ok(PluginMessage::Response { result, .. }) => {
                protocol::parse_shutdown_result(result).is_ok()
            }
            _ => false,
        };

        self.detach_transport();
        self.reset_session_state();
        self.state = HostState::Stopped;
        self.emit(
            EventRegistry::PLUGIN_HOST_STOPPED,
            json!({
                "pluginId": self.plugin_id.as_str(),
                "graceful": graceful,
            }),
        );
        Ok(ShutdownOutcome { graceful })
    }

    fn require_ready(&self, operation: &str) -> Result<(), HostError> {
        if self.state == HostState::Ready {
            Ok(())
        } else {
            Err(HostError::InvalidState {
                expected: format!("Ready for {operation}"),
                actual: self.state,
            })
        }
    }

    fn next_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        id
    }

    fn request<T: Serialize>(
        &mut self,
        request_id: u64,
        method: HostMethod,
        params: &T,
        timeout: Duration,
    ) -> Result<PluginMessage, HostError> {
        let line = protocol::encode_request(request_id, method, params)?;
        self.pending.insert(request_id);

        let sent = match self.transport.as_mut() {
            Some(transport) => transport.send(&line, timeout),
            None => Err(HostError::TransportClosed),
        };
        if let Err(error) = sent {
            self.pending.remove(&request_id);
            if matches!(error, HostError::Timeout { .. }) {
                self.abandoned.insert(request_id);
                return Err(HostError::timeout(method.as_str(), timeout));
            }
            return Err(self.crash_error(format!("transport send failed during {method}: {error}")));
        }

        let deadline = Instant::now().checked_add(timeout);
        loop {
            let remaining = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        self.pending.remove(&request_id);
                        self.abandoned.insert(request_id);
                        return Err(HostError::timeout(method.as_str(), timeout));
                    }
                    deadline - now
                }
                None => timeout,
            };
            let received = match self.transport.as_mut() {
                Some(transport) => transport.recv(remaining),
                None => Err(HostError::TransportClosed),
            };
            let line = match received {
                Ok(line) => line,
                Err(HostError::Timeout { .. }) => {
                    self.pending.remove(&request_id);
                    self.abandoned.insert(request_id);
                    return Err(HostError::timeout(method.as_str(), timeout));
                }
                Err(error) => {
                    return Err(
                        self.crash_error(format!("transport failed during {method}: {error}"))
                    );
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            let message = match protocol::decode_plugin_line(&line) {
                Ok(message) => message,
                Err(error) => {
                    self.mark_crashed(error.to_string());
                    return Err(error);
                }
            };
            match message {
                PluginMessage::Response { id, result } if id == request_id => {
                    self.pending.remove(&request_id);
                    return Ok(PluginMessage::Response { id, result });
                }
                PluginMessage::ErrorResponse { id, error } if id == request_id => {
                    self.pending.remove(&request_id);
                    return Ok(PluginMessage::ErrorResponse { id, error });
                }
                PluginMessage::Response { id, .. } | PluginMessage::ErrorResponse { id, .. } => {
                    if self.abandoned.remove(&id) {
                        continue;
                    }
                    let error = HostError::invalid_protocol(format!(
                        "response id {id} does not match in-flight request {request_id}"
                    ));
                    self.mark_crashed(error.to_string());
                    return Err(error);
                }
                notification => {
                    if let Err(error) = self.handle_notification(notification) {
                        self.mark_crashed(error.to_string());
                        return Err(error);
                    }
                }
            }
        }
    }

    fn handle_notification(&mut self, message: PluginMessage) -> Result<(), HostError> {
        match message {
            PluginMessage::Ready(params) => {
                if params.protocol_version != PROTOCOL_VERSION {
                    return Err(HostError::invalid_protocol(format!(
                        "ready protocolVersion {:?} does not match {:?}",
                        params.protocol_version, PROTOCOL_VERSION
                    )));
                }
                self.ready_notified = true;
                Ok(())
            }
            PluginMessage::Event(params) => {
                // Protocol v1 has no unsubscribe request, so a plugin may keep
                // sending events after a local unsubscribe. Stale ids are
                // dropped rather than treated as a protocol violation; a
                // malformed event shape is still rejected by the codec.
                if self.subscriptions.contains_key(&params.subscription_id) {
                    self.queued_events.push_back(PluginEvent {
                        subscription_id: params.subscription_id,
                        payload: params.payload,
                    });
                }
                Ok(())
            }
            PluginMessage::Log(params) => {
                self.emit(
                    EventRegistry::PLUGIN_HOST_MESSAGE,
                    self.log_payload(&params),
                );
                Ok(())
            }
            PluginMessage::Response { .. } | PluginMessage::ErrorResponse { .. } => Err(
                HostError::invalid_protocol("unexpected response while handling a notification"),
            ),
        }
    }

    fn log_payload(&self, params: &LogParams) -> Value {
        let (message, truncated) = truncate_utf8(&params.message, self.config.max_log_bytes);
        json!({
            "pluginId": self.plugin_id.as_str(),
            "level": params.level.as_str(),
            "message": message,
            "truncated": truncated,
        })
    }

    fn mark_crashed(&mut self, reason: impl Into<String>) {
        if self.state == HostState::Crashed {
            return;
        }
        let reason = reason.into();
        let pending_failed = self.pending.len();
        let subscriptions_cleared = self.subscriptions.len();
        self.pending.clear();
        self.abandoned.clear();
        self.subscriptions.clear();
        self.queued_events.clear();
        self.capabilities.clear();
        self.protocol_version = None;
        self.ready_notified = false;
        self.state = HostState::Crashed;
        self.last_crash = Some(CrashInfo {
            reason: reason.clone(),
            pending_failed,
            subscriptions_cleared,
        });
        self.detach_transport();
        self.emit(
            EventRegistry::PLUGIN_HOST_CRASHED,
            json!({
                "pluginId": self.plugin_id.as_str(),
                "reason": reason,
                "pendingFailed": pending_failed,
                "subscriptionsCleared": subscriptions_cleared,
            }),
        );
    }

    fn crash_error(&mut self, reason: impl Into<String>) -> HostError {
        let reason = reason.into();
        self.mark_crashed(reason.clone());
        HostError::Crashed { reason }
    }

    fn detach_transport(&mut self) {
        if let Some(mut transport) = self.transport.take() {
            let _ = transport.terminate();
        }
    }

    fn reset_session_state(&mut self) {
        self.pending.clear();
        self.abandoned.clear();
        self.subscriptions.clear();
        self.queued_events.clear();
        self.capabilities.clear();
        self.protocol_version = None;
        self.ready_notified = false;
    }

    fn emit(&self, kind: &'static str, payload: Value) {
        if let Some(hook) = &self.event_hook {
            hook(kind, payload);
        }
    }
}

fn truncate_utf8(message: &str, max_bytes: usize) -> (String, bool) {
    if message.len() <= max_bytes {
        return (message.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !message.is_char_boundary(end) {
        end -= 1;
    }
    (message[..end].to_owned(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_truncation_respects_char_boundaries() {
        assert_eq!(truncate_utf8("hello", 10), ("hello".to_owned(), false));
        assert_eq!(truncate_utf8("hello", 5), ("hello".to_owned(), false));
        // "é" is two bytes; a cap of 1 must back off to zero.
        assert_eq!(truncate_utf8("é", 1), (String::new(), true));
        assert_eq!(truncate_utf8("aé", 2), ("a".to_owned(), true));
    }

    #[test]
    fn host_starts_stopped_and_holds_its_configuration() {
        let host = PluginHost::new(
            "echo",
            PluginTrustTier::ExecutableSandboxed,
            HostConfig::default(),
        );
        assert_eq!(host.state(), HostState::Stopped);
        assert_eq!(host.plugin_id(), "echo");
        assert_eq!(host.trust_tier(), PluginTrustTier::ExecutableSandboxed);
        assert_eq!(host.pending_count(), 0);
        assert!(host.subscriptions().is_empty());
        assert!(host.last_crash().is_none());
        assert_eq!(host.protocol_version(), None);
        assert!(!host.ready_notified());
    }

    #[test]
    fn for_executable_uses_the_sandbox_tier() {
        let host = PluginHost::for_executable("echo", Some("label:demo".to_owned()));
        assert_eq!(host.trust_tier(), PluginTrustTier::ExecutableSandboxed);
        assert_eq!(host.state(), HostState::Stopped);
    }
}

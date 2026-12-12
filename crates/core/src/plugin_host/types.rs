//! Public types for the executable plugin host (P17-A).
//!
//! Contract: `data/decisions/0019-p17-plugin-isolation.md` §1–§5.
//!
//! The host itself never creates processes. It consumes a [`PluginTransport`]
//! supplied by the caller; the Tauri layer builds that transport through the
//! sandbox execution world. Missing transport means [`HostState::Unavailable`]
//! and no host process API fallback.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Protocol version implemented by this host (custom plugin protocol v1).
pub const PROTOCOL_VERSION: &str = "1";

/// Default per-request deadline (decision 0019 §2).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Default shutdown grace period before the host kills the transport
/// (decision 0019 §3).
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Default cap for one `log` notification message kept in the audit event.
pub const DEFAULT_MAX_LOG_BYTES: usize = 512;

/// Host lifecycle state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostState {
    /// No process/transport is attached.
    #[default]
    Stopped,
    /// A transport is attached and the `initialize` handshake is in progress.
    Starting,
    /// Handshake completed; calls and subscriptions are allowed.
    Ready,
    /// The transport ended, failed, or violated the protocol. Restart is
    /// explicit; the session itself is unaffected.
    Crashed,
    /// No sandboxed transport could be obtained. The host never spawns on the
    /// host process API in this state.
    Unavailable,
}

impl HostState {
    /// Stable wire/audit name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Crashed => "crashed",
            Self::Unavailable => "unavailable",
        }
    }

    /// Whether the host is ready to serve calls/subscriptions.
    #[must_use]
    pub const fn is_running(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Trust tier for a plugin (decision 0019 §4).
///
/// Declarative plugins run in-process under the P15 trust model. Executable
/// plugins are always [`Self::ExecutableSandboxed`]; a signature is a display
/// label only and never lowers the sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTrustTier {
    /// Declarative plugin, P15 in-process trust.
    DeclarativeInProcess,
    /// Executable plugin, independent process behind the capability gateway.
    ExecutableSandboxed,
}

impl PluginTrustTier {
    /// Tier for an executable plugin.
    ///
    /// `signed` only feeds the display label: both values return
    /// [`Self::ExecutableSandboxed`].
    #[must_use]
    pub const fn for_executable(_signed: bool) -> Self {
        Self::ExecutableSandboxed
    }

    /// Whether this tier is isolated in an independent process.
    #[must_use]
    pub const fn is_sandboxed(self) -> bool {
        matches!(self, Self::ExecutableSandboxed)
    }

    /// Stable wire/audit name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeclarativeInProcess => "declarative_in_process",
            Self::ExecutableSandboxed => "executable_sandboxed",
        }
    }
}

/// Host timeouts and output caps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostConfig {
    /// Deadline for `initialize`, `capability/call` and
    /// `capability/subscribe`.
    pub request_timeout: Duration,
    /// Grace period for `shutdown` before the transport is terminated.
    pub shutdown_timeout: Duration,
    /// Maximum bytes of a plugin `log` message retained in `plugin/host_message`.
    pub max_log_bytes: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            max_log_bytes: DEFAULT_MAX_LOG_BYTES,
        }
    }
}

impl HostConfig {
    /// Builds a config with the default shutdown grace period and log cap.
    #[must_use]
    pub fn with_request_timeout(request_timeout: Duration) -> Self {
        Self {
            request_timeout,
            ..Self::default()
        }
    }
}

/// One subscription event delivered by the plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEvent {
    /// Subscription id returned by `capability/subscribe`.
    pub subscription_id: u64,
    /// Event payload; forwarded by the host to the subscriber.
    pub payload: Value,
}

/// Read-only view of one active subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionView {
    /// Subscription id returned by the plugin.
    pub subscription_id: u64,
    /// Subscribed capability id.
    pub capability: String,
}

/// Details of the most recent crash, kept for status/UI display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashInfo {
    /// Transport/protocol failure reason.
    pub reason: String,
    /// Number of in-flight requests failed by the crash.
    pub pending_failed: usize,
    /// Number of subscriptions cleared by the crash.
    pub subscriptions_cleared: usize,
}

/// Result of [`crate::plugin_host::PluginHost::shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShutdownOutcome {
    /// True when the plugin answered `shutdown` inside the grace period.
    /// False means the host terminated the transport (kill semantics).
    pub graceful: bool,
}

/// Event sink for `plugin/host_*` session events.
///
/// The Tauri layer converts `(kind, payload)` into a session-domain [`Event`]
/// and appends it to the current session log.
pub type HostEventHook = Arc<dyn Fn(&'static str, Value) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_and_tiers_have_stable_names() {
        assert_eq!(HostState::default(), HostState::Stopped);
        assert_eq!(HostState::Starting.as_str(), "starting");
        assert_eq!(HostState::Ready.as_str(), "ready");
        assert_eq!(HostState::Crashed.as_str(), "crashed");
        assert_eq!(HostState::Unavailable.as_str(), "unavailable");
        assert!(HostState::Ready.is_running());
        assert!(!HostState::Starting.is_running());

        assert_eq!(
            PluginTrustTier::DeclarativeInProcess.as_str(),
            "declarative_in_process"
        );
        assert_eq!(
            PluginTrustTier::ExecutableSandboxed.as_str(),
            "executable_sandboxed"
        );
    }

    #[test]
    fn signature_never_lowers_the_sandbox_tier() {
        assert_eq!(
            PluginTrustTier::for_executable(false),
            PluginTrustTier::ExecutableSandboxed
        );
        assert_eq!(
            PluginTrustTier::for_executable(true),
            PluginTrustTier::ExecutableSandboxed
        );
        assert!(PluginTrustTier::ExecutableSandboxed.is_sandboxed());
        assert!(!PluginTrustTier::DeclarativeInProcess.is_sandboxed());
    }

    #[test]
    fn default_config_matches_the_contract() {
        let config = HostConfig::default();
        assert_eq!(config.request_timeout, Duration::from_secs(10));
        assert_eq!(config.shutdown_timeout, Duration::from_secs(2));
        assert_eq!(config.max_log_bytes, DEFAULT_MAX_LOG_BYTES);
        assert_eq!(
            HostConfig::with_request_timeout(Duration::from_millis(5)).request_timeout,
            Duration::from_millis(5)
        );
    }

    #[test]
    fn types_serialize_as_camel_case() {
        let event = PluginEvent {
            subscription_id: 7,
            payload: serde_json::json!({"a": 1}),
        };
        let value = serde_json::to_value(event).expect("serialize");
        assert_eq!(value["subscriptionId"], serde_json::json!(7));

        let crash = CrashInfo {
            reason: "exit".to_owned(),
            pending_failed: 1,
            subscriptions_cleared: 2,
        };
        let value = serde_json::to_value(crash).expect("serialize");
        assert_eq!(value["pendingFailed"], serde_json::json!(1));
        assert_eq!(value["subscriptionsCleared"], serde_json::json!(2));
    }
}

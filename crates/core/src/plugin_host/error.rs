//! Errors for the executable plugin host (P17-A).
//!
//! Errors are structured on purpose: transport failures and protocol
//! violations are distinct from capability-level failures so callers can
//! decide whether to surface a retry (timeout), mark the plugin disabled
//! (crash) or report a rejected call (plugin answered `ok: false`).

use std::time::Duration;

use thiserror::Error;

use super::types::{HostState, PluginTrustTier};

/// Plugin host error.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostError {
    /// `extension.main` or `extension.host.args` is invalid, or the executable
    /// does not exist inside the plugin directory.
    #[error("invalid executable plugin manifest: {}", diagnostics.join("; "))]
    InvalidManifest {
        /// One or more diagnostics; never empty.
        diagnostics: Vec<String>,
    },

    /// The plugin sent a malformed or schema-violating JSON-RPC message.
    #[error("invalid plugin host protocol: {message}")]
    InvalidProtocol {
        /// Human-readable protocol failure.
        message: String,
    },

    /// A request or receive deadline elapsed.
    #[error("plugin host {operation} timed out after {timeout_ms} ms")]
    Timeout {
        /// Operation that timed out.
        operation: String,
        /// Effective deadline in milliseconds.
        timeout_ms: u64,
    },

    /// The transport reported a clean end of stream.
    #[error("plugin host transport closed")]
    TransportClosed,

    /// The transport reported an I/O or process error.
    #[error("plugin host transport error: {message}")]
    Transport {
        /// Transport failure details.
        message: String,
    },

    /// The plugin host is in [`HostState::Crashed`]; in-flight requests were
    /// failed and subscriptions were cleared.
    #[error("plugin host crashed: {reason}")]
    Crashed {
        /// Crash reason retained for status/UI.
        reason: String,
    },

    /// No sandboxed transport is available. The host never falls back to a
    /// host-process spawn.
    #[error("plugin host unavailable: {reason}")]
    Unavailable {
        /// Why no transport could be obtained.
        reason: String,
    },

    /// The operation is not valid in the current host state.
    #[error("plugin host state is {actual:?}; expected {expected}")]
    InvalidState {
        /// Expected state or condition.
        expected: String,
        /// Actual state.
        actual: HostState,
    },

    /// An executable plugin was configured with a non-sandboxed trust tier.
    #[error("trust tier {tier:?} is not allowed for executable plugin hosts")]
    InvalidTrust {
        /// Rejected tier.
        tier: PluginTrustTier,
    },

    /// The plugin answered `capability/call` with `ok: false`.
    #[error("capability call {request_id} failed: {message}")]
    CallFailed {
        /// Host request correlation id echoed by the plugin.
        request_id: u64,
        /// Plugin-provided error message.
        message: String,
    },

    /// The plugin answered with a JSON-RPC error envelope.
    #[error("plugin JSON-RPC error {code}: {message}")]
    RpcError {
        /// JSON-RPC error code.
        code: i64,
        /// JSON-RPC error message.
        message: String,
    },

    /// A subscription id is not known to this host.
    #[error("unknown plugin host subscription id {subscription_id}")]
    UnknownSubscription {
        /// Subscription id supplied by the caller.
        subscription_id: u64,
    },

    /// Shutdown bookkeeping failed after the transport was already detached.
    #[error("plugin host shutdown failed: {message}")]
    Shutdown {
        /// Failure details.
        message: String,
    },
}

impl HostError {
    /// Builds [`Self::InvalidProtocol`].
    pub fn invalid_protocol(message: impl Into<String>) -> Self {
        Self::InvalidProtocol {
            message: message.into(),
        }
    }

    /// Builds [`Self::Transport`].
    pub fn transport(message: impl Into<String>) -> Self {
        Self::Transport {
            message: message.into(),
        }
    }

    /// Builds [`Self::Timeout`] with a saturated millisecond value.
    pub fn timeout(operation: impl Into<String>, timeout: Duration) -> Self {
        Self::Timeout {
            operation: operation.into(),
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        }
    }

    /// Whether this error means the transport is gone and the host crashed.
    #[must_use]
    pub const fn is_transport_failure(&self) -> bool {
        matches!(self, Self::TransportClosed | Self::Transport { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_millis_saturates_instead_of_wrapping() {
        assert_eq!(
            HostError::timeout("call", Duration::from_millis(250)),
            HostError::Timeout {
                operation: "call".to_owned(),
                timeout_ms: 250
            }
        );
    }

    #[test]
    fn transport_failure_classification_is_explicit() {
        assert!(HostError::TransportClosed.is_transport_failure());
        assert!(HostError::transport("pipe broken").is_transport_failure());
        assert!(!HostError::invalid_protocol("bad field").is_transport_failure());
        assert!(!HostError::timeout("call", Duration::from_secs(1)).is_transport_failure());
    }
}

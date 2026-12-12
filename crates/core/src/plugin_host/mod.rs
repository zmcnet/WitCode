//! Executable plugin host: independent process protocol, trust tiers, crash
//! isolation and path safety (P17-A).
//!
//! Contract: `data/decisions/0019-p17-plugin-isolation.md`.
//!
//! This module is deliberately process-agnostic. It validates the manifest
//! entry ([`validate_executable_entry`]), speaks the strict JSON-RPC line
//! protocol ([`protocol`]), and drives a caller-supplied
//! [`PluginTransport`](transport::PluginTransport) through
//! `Stopped → Starting → Ready → Stopped`, with fail-closed `Crashed` and
//! `Unavailable` states. The P17-B Tauri layer owns sandbox construction,
//! child-process stdio, stderr capture and the real kill path; this module
//! never calls `std::process` and never falls back to a host spawn.
//!
//! Use [`MemoryDuplexTransport`](transport::MemoryDuplexTransport) in tests:
//! it answers host requests deterministically and exposes a handle for
//! asynchronous `event`/`log` notifications and simulated crashes.

pub mod error;
pub mod executable;
pub mod host;
pub mod protocol;
pub mod transport;
pub mod types;

pub use error::HostError;
pub use executable::{validate_executable_entry, ExecutableEntry};
pub use host::PluginHost;
pub use protocol::{
    decode_plugin_line, encode_error_response, encode_event, encode_line, encode_log, encode_ready,
    encode_request, encode_success_response, parse_call_result, parse_initialize_result,
    parse_shutdown_result, parse_subscribe_result, CallParams, CallResult, EventParams, HostMethod,
    InitializeParams, InitializeResult, LogLevel, LogParams, PluginMessage, ReadyParams,
    RpcErrorObject, ShutdownParams, ShutdownResult, SubscribeParams, SubscribeResult,
    JSONRPC_VERSION, METHOD_CAPABILITY_CALL, METHOD_CAPABILITY_SUBSCRIBE, METHOD_INITIALIZE,
    METHOD_SHUTDOWN, NOTIFICATION_EVENT, NOTIFICATION_LOG, NOTIFICATION_READY,
};
pub use transport::{MemoryDuplexTransport, MemoryReply, MemoryTransportHandle, PluginTransport};
pub use types::{
    CrashInfo, HostConfig, HostEventHook, HostState, PluginEvent, PluginTrustTier, ShutdownOutcome,
    SubscriptionView, DEFAULT_MAX_LOG_BYTES, DEFAULT_REQUEST_TIMEOUT, DEFAULT_SHUTDOWN_TIMEOUT,
    PROTOCOL_VERSION,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_public_surface_is_reachable_from_the_module_root() {
        let _: HostState = HostState::Stopped;
        let _: PluginTrustTier = PluginTrustTier::ExecutableSandboxed;
        let _ = HostConfig::default();
        let _ = validate_executable_entry;
        let _: fn(&str) -> Option<HostMethod> = HostMethod::parse;
        let _ = PROTOCOL_VERSION;
        let _ = DEFAULT_REQUEST_TIMEOUT;
        let _ = DEFAULT_SHUTDOWN_TIMEOUT;
        let _ = DEFAULT_MAX_LOG_BYTES;
        let _ = std::mem::size_of::<PluginHost>();
        let _ = std::mem::size_of::<MemoryDuplexTransport>();
    }
}

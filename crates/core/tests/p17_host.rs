//! P17-A: executable plugin host protocol, path safety, trust, crash
//! isolation and event registry.
//!
//! Contract: `data/decisions/0019-p17-plugin-isolation.md` §1–§5, §8-A.

use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use witcode_core::events::{DispatchMode, EventDomain, EventRegistry};
use witcode_core::plugin::manifest::parse_manifest;
use witcode_core::plugin_host::{
    decode_plugin_line, encode_log, encode_ready, encode_request, encode_success_response,
    parse_call_result, parse_shutdown_result, validate_executable_entry, CallParams, HostConfig,
    HostError, HostEventHook, HostMethod, HostState, LogLevel, MemoryDuplexTransport, MemoryReply,
    PluginHost, PluginMessage, PluginTrustTier,
};
use witcode_plugin_api::manifest::PluginManifest;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn executable_manifest(main: &str, host_args: Option<Value>) -> PluginManifest {
    let mut extension = json!({
        "engines": { "witcode": "^0.1.0" },
        "activationEvents": [],
        "grants": [],
        "contributes": {}
    });
    extension["main"] = json!(main);
    if let Some(args) = host_args {
        extension["host"] = json!({ "args": args });
    }
    let value = json!({
        "name": "echo",
        "version": "0.1.0",
        "extension": extension
    });
    parse_manifest(&value.to_string()).expect("manifest must validate")
}

fn ok_response(id: u64, result: Value) -> MemoryReply {
    Ok(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))
}

fn ok_initialize(id: u64) -> MemoryReply {
    ok_response(
        id,
        json!({ "protocolVersion": "1", "capabilities": ["echo"] }),
    )
}

/// Minimal happy-path plugin: ready + initialize, echo call, subscribe,
/// shutdown.
fn happy_handler(request: &Value) -> Vec<MemoryReply> {
    let id = request["id"].as_u64().expect("request id");
    match request["method"].as_str().expect("method") {
        "initialize" => vec![
            Ok(json!({
                "jsonrpc": "2.0",
                "method": "ready",
                "params": { "protocolVersion": "1" }
            })),
            ok_initialize(id),
        ],
        "capability/call" => {
            let request_id = request["params"]["requestId"]
                .as_u64()
                .expect("call requestId");
            let payload = request["params"]["payload"].clone();
            vec![ok_response(
                id,
                json!({ "requestId": request_id, "ok": true, "payload": payload }),
            )]
        }
        "capability/subscribe" => {
            let request_id = request["params"]["requestId"]
                .as_u64()
                .expect("subscribe requestId");
            let subscription_id = request["params"]["filter"]["n"]
                .as_u64()
                .expect("subscription id in filter");
            vec![ok_response(
                id,
                json!({
                    "requestId": request_id,
                    "subscriptionId": subscription_id
                }),
            )]
        }
        "shutdown" => vec![ok_response(id, json!({}))],
        other => panic!("unexpected method {other}"),
    }
}

#[derive(Clone, Default)]
struct CapturedEvents(Arc<Mutex<Vec<(String, Value)>>>);

impl CapturedEvents {
    fn hook(&self) -> HostEventHook {
        let sink = Arc::clone(&self.0);
        Arc::new(move |kind, payload| {
            sink.lock()
                .expect("event sink")
                .push((kind.to_owned(), payload));
        })
    }

    fn find(&self, kind: &str) -> Option<Value> {
        self.0
            .lock()
            .expect("event sink")
            .iter()
            .find(|(captured, _)| captured == kind)
            .map(|(_, payload)| payload.clone())
    }
}

fn host_with_events(events: &CapturedEvents) -> PluginHost {
    PluginHost::new(
        "echo",
        PluginTrustTier::ExecutableSandboxed,
        HostConfig::default(),
    )
    .with_event_hook(events.hook())
}

// ---------------------------------------------------------------------------
// executable declaration validation
// ---------------------------------------------------------------------------

#[test]
fn executable_entry_requires_relative_existing_file_and_parses_args() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("bin")).expect("mkdir");
    fs::write(dir.path().join("bin/echo.exe"), b"stub").expect("write main");

    let entry = validate_executable_entry(
        dir.path(),
        &executable_manifest("bin/echo.exe", Some(json!(["--json", "serve"]))),
    )
    .expect("valid entry")
    .expect("executable");

    assert_eq!(entry.plugin_id, "echo");
    assert_eq!(entry.main_relative, "bin/echo.exe");
    assert_eq!(entry.args, vec!["--json".to_owned(), "serve".to_owned()]);
    assert_eq!(entry.trust_tier, PluginTrustTier::ExecutableSandboxed);
    assert!(entry.main.ends_with("echo.exe"));
    assert_eq!(
        entry.plugin_dir,
        dir.path().canonicalize().expect("canonical dir")
    );

    let declarative =
        parse_manifest(r#"{"name":"echo","version":"0.1.0"}"#).expect("declarative manifest");
    assert!(
        validate_executable_entry(dir.path(), &declarative)
            .expect("declarative")
            .is_none(),
        "no main means the P15 declarative loader keeps ownership"
    );
}

#[test]
fn executable_entry_rejects_traversal_absolute_and_missing_paths() {
    let dir = tempfile::tempdir().expect("tempdir");

    for main in [
        "../evil.exe",
        "..\\evil.exe",
        "bin/../../evil.exe",
        "/etc/passwd",
        "\\windows\\evil.exe",
        "C:\\Windows\\evil.exe",
        "C:evil.exe",
        "\\\\server\\share\\evil.exe",
    ] {
        match validate_executable_entry(dir.path(), &executable_manifest(main, None)) {
            Err(HostError::InvalidManifest { diagnostics }) => {
                assert!(
                    diagnostics
                        .iter()
                        .any(|line| line.contains("extension.main")),
                    "diagnostics for {main:?} must explain the entry: {diagnostics:?}"
                );
            }
            other => panic!("expected InvalidManifest for {main:?}, got {other:?}"),
        }
    }

    match validate_executable_entry(dir.path(), &executable_manifest("missing.exe", None)) {
        Err(HostError::InvalidManifest { diagnostics }) => {
            assert!(diagnostics
                .iter()
                .any(|line| line.contains("does not exist")));
        }
        other => panic!("expected missing-file rejection, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// protocol codec
// ---------------------------------------------------------------------------

#[test]
fn protocol_codec_is_strict_and_echoes_request_ids() {
    let line = encode_request(
        9,
        HostMethod::CapabilityCall,
        &CallParams {
            request_id: 3,
            capability: "sessions.list".to_owned(),
            payload: json!({ "limit": 1 }),
        },
    )
    .expect("encode request");
    let value: Value = serde_json::from_str(line.trim()).expect("json");
    assert_eq!(value["jsonrpc"], json!("2.0"));
    assert_eq!(value["id"], json!(9));
    assert_eq!(value["method"], json!("capability/call"));
    assert_eq!(value["params"]["requestId"], json!(3));

    let response = encode_success_response(
        9,
        json!({ "requestId": 3, "ok": true, "payload": { "text": "hi" } }),
    )
    .expect("encode response");
    match decode_plugin_line(&response).expect("decode response") {
        PluginMessage::Response { id, result } => {
            assert_eq!(id, 9);
            let call = parse_call_result(result, 3).expect("call result");
            assert_eq!(
                call.into_payload().expect("payload"),
                json!({ "text": "hi" })
            );
        }
        other => panic!("expected response, got {other:?}"),
    }

    assert!(decode_plugin_line(&encode_ready("1").expect("ready")).is_ok());
    assert!(decode_plugin_line(&encode_log(LogLevel::Info, "hello").expect("log")).is_ok());

    // Strict schema: unknown methods, unknown envelope fields and unknown
    // notification parameter fields are protocol errors.
    for bad in [
        json!({"jsonrpc": "2.0", "method": "capability/delete", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 1, "result": {}, "future": true}),
        json!({
            "jsonrpc": "2.0",
            "method": "log",
            "params": { "level": "info", "message": "x", "future": true }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "host/readFile",
            "params": {}
        }),
        json!({"jsonrpc": "2.0", "result": {}}),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {},
            "error": { "code": -32603, "message": "boom" }
        }),
    ] {
        assert!(
            matches!(
                decode_plugin_line(&bad.to_string()),
                Err(HostError::InvalidProtocol { .. })
            ),
            "message must be rejected: {bad}"
        );
    }

    // requestId echo and ok/error consistency are validated per method.
    assert!(matches!(
        parse_call_result(json!({"requestId": 4, "ok": true, "payload": null}), 3),
        Err(HostError::InvalidProtocol { .. })
    ));
    assert!(matches!(
        parse_call_result(json!({"requestId": 3, "ok": false}), 3),
        Err(HostError::InvalidProtocol { .. })
    ));
    assert!(matches!(
        parse_call_result(
            json!({"requestId": 3, "ok": false, "error": "denied", "payload": 1}),
            3
        ),
        Err(HostError::InvalidProtocol { .. })
    ));
    assert!(parse_shutdown_result(json!({})).is_ok());
    assert!(matches!(
        parse_shutdown_result(json!({ "future": true })),
        Err(HostError::InvalidProtocol { .. })
    ));
}

// ---------------------------------------------------------------------------
// lifecycle
// ---------------------------------------------------------------------------

#[test]
fn initialize_call_subscribe_events_and_shutdown() {
    let events = CapturedEvents::default();
    let (transport, handle) = MemoryDuplexTransport::new(happy_handler);
    let mut host = host_with_events(&events);

    host.start(
        Some(Box::new(transport)),
        &["sessions.read".to_owned(), "notifications".to_owned()],
    )
    .expect("start");

    assert_eq!(host.state(), HostState::Ready);
    assert_eq!(host.protocol_version(), Some("1"));
    assert_eq!(host.capabilities(), ["echo".to_owned()]);
    assert!(host.ready_notified());

    let sent = handle.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["method"], json!("initialize"));
    assert_eq!(sent[0]["params"]["pluginId"], json!("echo"));
    assert_eq!(
        sent[0]["params"]["grants"],
        json!(["sessions.read", "notifications"])
    );
    assert!(sent[0]["params"]["hostVersion"].as_str().is_some());

    let started = events.find("plugin/host_started").expect("started event");
    assert_eq!(started["pluginId"], json!("echo"));
    assert_eq!(started["trustTier"], json!("executable_sandboxed"));
    assert_eq!(started["isolation"], json!("sandboxed"));

    assert_eq!(
        host.call("echo", json!({ "text": "hello" })).expect("call"),
        json!({ "text": "hello" })
    );
    assert_eq!(host.pending_count(), 0);

    let subscription_id = host
        .subscribe("sessions.events", json!({ "n": 42 }))
        .expect("subscribe");
    assert_eq!(subscription_id, 42);
    assert_eq!(host.subscriptions().len(), 1);
    assert_eq!(host.subscriptions()[0].capability, "sessions.events");

    handle
        .push_json(&json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {
                "subscriptionId": 42,
                "payload": { "kind": "session/created", "sessionId": "s1" }
            }
        }))
        .expect("push event");
    let delivered = host
        .poll_events(Duration::from_millis(100))
        .expect("poll events");
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].subscription_id, 42);
    assert_eq!(delivered[0].payload["kind"], json!("session/created"));

    // Logs are audited through `plugin/host_message`, not queued as events.
    handle
        .push_json(&json!({
            "jsonrpc": "2.0",
            "method": "log",
            "params": { "level": "warn", "message": "slow call" }
        }))
        .expect("push log");
    assert!(host
        .poll_events(Duration::from_millis(100))
        .expect("poll log")
        .is_empty());
    let message = events.find("plugin/host_message").expect("log event");
    assert_eq!(message["level"], json!("warn"));
    assert_eq!(message["message"], json!("slow call"));
    assert_eq!(message["truncated"], json!(false));

    // Protocol v1 has no unsubscribe request: a late event after local
    // unsubscribe is dropped instead of crashing an otherwise healthy host.
    host.unsubscribe(subscription_id).expect("unsubscribe");
    assert!(host.subscriptions().is_empty());
    handle
        .push_json(&json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": { "subscriptionId": 42, "payload": { "late": true } }
        }))
        .expect("push late event");
    assert!(host
        .poll_events(Duration::from_millis(50))
        .expect("late event is ignored")
        .is_empty());
    assert_eq!(host.state(), HostState::Ready);

    let outcome = host.shutdown().expect("shutdown");
    assert!(outcome.graceful);
    assert_eq!(host.state(), HostState::Stopped);
    assert!(handle.is_terminated());
    assert_eq!(
        events.find("plugin/host_stopped").expect("stopped")["graceful"],
        json!(true)
    );
    assert!(events.find("plugin/host_crashed").is_none());
}

#[test]
fn no_transport_marks_the_host_unavailable_without_spawning() {
    let events = CapturedEvents::default();
    let mut host = host_with_events(&events);

    let error = host.start(None, &[]).expect_err("no transport");
    assert!(matches!(error, HostError::Unavailable { .. }));
    assert_eq!(host.state(), HostState::Unavailable);
    assert!(matches!(
        host.call("echo", json!({})),
        Err(HostError::InvalidState { .. })
    ));
    let unavailable = events
        .find("plugin/host_unavailable")
        .expect("unavailable event");
    assert_eq!(unavailable["pluginId"], json!("echo"));
}

#[test]
fn declarative_trust_is_rejected_for_executable_hosts() {
    let (transport, handle) = MemoryDuplexTransport::silent();
    let mut host = PluginHost::new(
        "echo",
        PluginTrustTier::DeclarativeInProcess,
        HostConfig::default(),
    );

    let error = host
        .start(Some(Box::new(transport)), &[])
        .expect_err("declarative trust must not start an executable host");
    assert!(matches!(
        error,
        HostError::InvalidTrust {
            tier: PluginTrustTier::DeclarativeInProcess
        }
    ));
    assert_eq!(host.state(), HostState::Stopped);
    assert!(handle.sent().is_empty());

    // A signature is a label only: signed and unsigned map to the same tier.
    assert_eq!(
        PluginTrustTier::for_executable(true),
        PluginTrustTier::for_executable(false)
    );
    assert_eq!(
        PluginTrustTier::for_executable(false),
        PluginTrustTier::ExecutableSandboxed
    );
}

// ---------------------------------------------------------------------------
// crash isolation
// ---------------------------------------------------------------------------

#[test]
fn transport_crash_fails_in_flight_request_clears_subscriptions_and_needs_explicit_restart() {
    fn handler(request: &Value) -> Vec<MemoryReply> {
        let id = request["id"].as_u64().expect("request id");
        match request["method"].as_str().expect("method") {
            "initialize" => vec![ok_initialize(id)],
            "capability/subscribe" => {
                let request_id = request["params"]["requestId"].as_u64().expect("requestId");
                let subscription_id = request["params"]["filter"]["n"].as_u64().expect("n");
                vec![ok_response(
                    id,
                    json!({
                        "requestId": request_id,
                        "subscriptionId": subscription_id
                    }),
                )]
            }
            "capability/call" => vec![Err(HostError::TransportClosed)],
            other => panic!("unexpected method {other}"),
        }
    }

    let events = CapturedEvents::default();
    let (transport, handle) = MemoryDuplexTransport::new(handler);
    let mut host = host_with_events(&events);
    host.start(Some(Box::new(transport)), &[]).expect("start");

    assert_eq!(
        host.subscribe("sessions.events", json!({"n": 1}))
            .expect("sub 1"),
        1
    );
    assert_eq!(
        host.subscribe("sessions.events", json!({"n": 2}))
            .expect("sub 2"),
        2
    );
    assert_eq!(host.subscriptions().len(), 2);

    let error = host.call("echo", json!({})).expect_err("transport crash");
    assert!(matches!(&error, HostError::Crashed { .. }), "{error:?}");
    assert_eq!(host.state(), HostState::Crashed);
    assert_eq!(host.pending_count(), 0);
    assert!(host.subscriptions().is_empty());
    assert!(host.queued_events().is_empty());
    assert!(handle.is_terminated(), "crash must terminate the transport");

    let crash = host.last_crash().expect("last crash");
    assert_eq!(crash.pending_failed, 1);
    assert_eq!(crash.subscriptions_cleared, 2);

    let crashed = events.find("plugin/host_crashed").expect("crash event");
    assert_eq!(crashed["pendingFailed"], json!(1));
    assert_eq!(crashed["subscriptionsCleared"], json!(2));

    // No automatic restart and no reuse of the crashed transport.
    assert!(matches!(
        host.call("echo", json!({})),
        Err(HostError::InvalidState { .. })
    ));
    let (next, _next_handle) = MemoryDuplexTransport::new(|request| {
        let id = request["id"].as_u64().expect("request id");
        vec![ok_initialize(id)]
    });
    assert!(matches!(
        host.start(Some(Box::new(next)), &[]),
        Err(HostError::InvalidState { .. })
    ));

    // Explicit restart works and keeps the last crash for status/UI.
    let (fresh, _fresh_handle) = MemoryDuplexTransport::new(|request| {
        let id = request["id"].as_u64().expect("request id");
        vec![ok_initialize(id)]
    });
    host.restart(Box::new(fresh), &[]).expect("restart");
    assert_eq!(host.state(), HostState::Ready);
    assert!(host.last_crash().is_some());
}

#[test]
fn request_timeout_keeps_the_host_ready_and_ignores_a_late_response() {
    fn handler(request: &Value) -> Vec<MemoryReply> {
        let id = request["id"].as_u64().expect("request id");
        match request["method"].as_str().expect("method") {
            "initialize" => vec![ok_initialize(id)],
            // Never answer capability/call: this is the timeout case.
            "capability/call" => Vec::new(),
            other => panic!("unexpected method {other}"),
        }
    }

    let (transport, handle) = MemoryDuplexTransport::new(handler);
    let mut host = PluginHost::new(
        "echo",
        PluginTrustTier::ExecutableSandboxed,
        HostConfig::with_request_timeout(Duration::from_millis(20)),
    );
    host.start(Some(Box::new(transport)), &[]).expect("start");

    let error = host.call("echo", json!({})).expect_err("timeout");
    assert!(matches!(&error, HostError::Timeout { .. }), "{error:?}");
    assert_eq!(host.state(), HostState::Ready);
    assert_eq!(host.pending_count(), 0);
    assert!(host.last_crash().is_none());

    // A late response for the timed-out request is ignored, not a protocol
    // violation.
    let call_id = handle.last_request().expect("call request")["id"]
        .as_u64()
        .expect("call id");
    handle
        .push_json(&json!({
            "jsonrpc": "2.0",
            "id": call_id,
            "result": { "requestId": 1, "ok": true, "payload": {} }
        }))
        .expect("late response");
    assert!(host
        .poll_events(Duration::from_millis(50))
        .expect("poll late response")
        .is_empty());
    assert_eq!(host.state(), HostState::Ready);
}

#[test]
fn mismatched_call_request_id_is_invalid_protocol_and_crashes() {
    fn handler(request: &Value) -> Vec<MemoryReply> {
        let id = request["id"].as_u64().expect("request id");
        match request["method"].as_str().expect("method") {
            "initialize" => vec![ok_initialize(id)],
            "capability/call" => {
                let request_id = request["params"]["requestId"].as_u64().expect("requestId");
                vec![ok_response(
                    id,
                    json!({
                        "requestId": request_id + 1,
                        "ok": true,
                        "payload": {}
                    }),
                )]
            }
            other => panic!("unexpected method {other}"),
        }
    }

    let events = CapturedEvents::default();
    let (transport, _handle) = MemoryDuplexTransport::new(handler);
    let mut host = host_with_events(&events);
    host.start(Some(Box::new(transport)), &[]).expect("start");

    let error = host
        .call("echo", json!({}))
        .expect_err("requestId mismatch");
    assert!(
        matches!(&error, HostError::InvalidProtocol { .. }),
        "{error:?}"
    );
    assert_eq!(host.state(), HostState::Crashed);
    assert!(host.last_crash().is_some());
    assert!(events.find("plugin/host_crashed").is_some());
}

#[test]
fn shutdown_timeout_forces_transport_termination() {
    fn handler(request: &Value) -> Vec<MemoryReply> {
        let id = request["id"].as_u64().expect("request id");
        match request["method"].as_str().expect("method") {
            "initialize" => vec![ok_initialize(id)],
            // Never answer shutdown: the host must kill after the grace period.
            "shutdown" => Vec::new(),
            other => panic!("unexpected method {other}"),
        }
    }

    let events = CapturedEvents::default();
    let (transport, handle) = MemoryDuplexTransport::new(handler);
    let config = HostConfig {
        shutdown_timeout: Duration::from_millis(20),
        ..HostConfig::default()
    };
    let mut host = PluginHost::new("echo", PluginTrustTier::ExecutableSandboxed, config)
        .with_event_hook(events.hook());
    host.start(Some(Box::new(transport)), &[]).expect("start");

    let outcome = host.shutdown().expect("shutdown");
    assert!(!outcome.graceful);
    assert_eq!(host.state(), HostState::Stopped);
    assert!(handle.is_terminated());
    assert_eq!(
        events.find("plugin/host_stopped").expect("stopped")["graceful"],
        json!(false)
    );
}

// ---------------------------------------------------------------------------
// event registry
// ---------------------------------------------------------------------------

#[test]
fn p17_host_event_kinds_are_registered_as_session_emit() {
    let registry = EventRegistry::v1();
    assert_eq!(registry.len(), 77);
    assert_eq!(EventRegistry::PLUGIN_HOST_KINDS.len(), 5);
    assert_eq!(EventRegistry::P17_KINDS, EventRegistry::PLUGIN_HOST_KINDS);

    for kind in EventRegistry::P17_KINDS {
        let spec = registry.spec(kind).expect("P17 kind registered");
        assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
        assert_eq!(spec.mode, DispatchMode::Emit, "kind {kind}");
    }

    assert_eq!(EventRegistry::PLUGIN_HOST_STARTED, "plugin/host_started");
    assert_eq!(EventRegistry::PLUGIN_HOST_CRASHED, "plugin/host_crashed");
    assert_eq!(EventRegistry::PLUGIN_HOST_STOPPED, "plugin/host_stopped");
    assert_eq!(
        EventRegistry::PLUGIN_HOST_UNAVAILABLE,
        "plugin/host_unavailable"
    );
    assert_eq!(EventRegistry::PLUGIN_HOST_MESSAGE, "plugin/host_message");
}

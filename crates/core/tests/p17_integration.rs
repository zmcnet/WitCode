//! P17-D executable plugin isolation integration tests.
//!
//! These tests use the real `test/plugins/echo-host` manifest plus the core
//! [`MemoryDuplexTransport`]; they never spawn a process. Process spawning and
//! the sandbox construction belong to the Tauri layer (P17-B).
//!
//! Coverage: manifest/entry validation (relative path, traversal, missing
//! file), `initialize` -> `ready`, capability calls, subscriptions/events,
//! timeouts, crash isolation (in-flight failure, subscription clearing,
//! explicit restart) and the fail-closed `Unavailable` path when no sandboxed
//! transport is supplied.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::tempdir;
use witcode_core::plugin::manifest::parse_manifest;
use witcode_core::plugin_host::{
    validate_executable_entry, HostConfig, HostError, HostState, MemoryDuplexTransport,
    MemoryReply, PluginHost, PluginTrustTier,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root must resolve")
}

fn echo_host_dir() -> PathBuf {
    repo_root().join("test/plugins/echo-host")
}

fn fixture_manifest() -> witcode_plugin_api::manifest::PluginManifest {
    let source = fs::read_to_string(echo_host_dir().join("plugin.json")).expect("fixture manifest");
    parse_manifest(&source).expect("fixture manifest must pass P3 validation")
}

fn reply(id: u64, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

fn event(subscription_id: u64, seq: u64) -> Value {
    notification(
        "event",
        json!({ "subscriptionId": subscription_id, "payload": { "seq": seq } }),
    )
}

fn request_method(request: &Value) -> (&str, u64) {
    (
        request["method"].as_str().expect("request method"),
        request["id"].as_u64().expect("numeric request id"),
    )
}

/// Deterministic plugin that answers initialize, call, subscribe and shutdown.
fn normal_handler(request: &Value) -> Vec<MemoryReply> {
    let (method, id) = request_method(request);
    match method {
        "initialize" => vec![
            Ok(reply(
                id,
                json!({ "protocolVersion": "1", "capabilities": ["echo", "echo.events"] }),
            )),
            Ok(notification("ready", json!({ "protocolVersion": "1" }))),
            Ok(notification(
                "log",
                json!({ "level": "info", "message": "echo-host initialized" }),
            )),
        ],
        "capability/call" => {
            let request_id = request["params"]["requestId"]
                .as_u64()
                .expect("call requestId");
            let payload = request["params"]["payload"].clone();
            vec![Ok(reply(
                id,
                json!({
                    "requestId": request_id,
                    "ok": true,
                    "payload": { "echo": payload },
                }),
            ))]
        }
        "capability/subscribe" => {
            let request_id = request["params"]["requestId"]
                .as_u64()
                .expect("subscribe requestId");
            vec![Ok(reply(
                id,
                json!({ "requestId": request_id, "subscriptionId": 7 }),
            ))]
        }
        "shutdown" => vec![Ok(reply(id, json!({})))],
        other => panic!("unexpected method in normal handler: {other}"),
    }
}

/// Plugin that answers setup, then fails the transport on the next call.
fn crashing_handler(request: &Value) -> Vec<MemoryReply> {
    let (method, id) = request_method(request);
    match method {
        "initialize" => vec![
            Ok(reply(
                id,
                json!({ "protocolVersion": "1", "capabilities": ["echo", "echo.events"] }),
            )),
            Ok(notification("ready", json!({ "protocolVersion": "1" }))),
        ],
        "capability/subscribe" => {
            let request_id = request["params"]["requestId"]
                .as_u64()
                .expect("subscribe requestId");
            vec![Ok(reply(
                id,
                json!({ "requestId": request_id, "subscriptionId": 9 }),
            ))]
        }
        "capability/call" => vec![Err(HostError::TransportClosed)],
        "shutdown" => vec![Ok(reply(id, json!({})))],
        other => panic!("unexpected method in crashing handler: {other}"),
    }
}

fn event_kinds(events: &Arc<Mutex<Vec<(String, Value)>>>) -> Vec<String> {
    events
        .lock()
        .expect("event hook lock")
        .iter()
        .map(|(kind, _)| kind.clone())
        .collect()
}

fn hooked_host(events: &Arc<Mutex<Vec<(String, Value)>>>) -> PluginHost {
    let sink = Arc::clone(events);
    PluginHost::for_executable("echo-host", None).with_event_hook(Arc::new(
        move |kind: &'static str, payload: Value| {
            sink.lock()
                .expect("event hook lock")
                .push((kind.to_owned(), payload));
        },
    ))
}

#[test]
fn echo_host_fixture_is_a_valid_executable_entry() {
    let plugin_dir = echo_host_dir();
    let manifest = fixture_manifest();

    assert_eq!(manifest.name, "echo-host");
    assert_eq!(
        plugin_dir.file_name().and_then(|name| name.to_str()),
        Some("echo-host"),
        "plugin directory name must equal manifest name"
    );

    let extension = manifest.extension.as_ref().expect("extension");
    assert_eq!(extension.main.as_deref(), Some("host.mjs"));

    let host = extension.extra.get("host").expect("extension.host");
    assert_eq!(host["args"], json!(["--fixture"]));
    assert!(
        extension
            .grants
            .iter()
            .any(|grant| grant.as_str() == Some("sessions.read")),
        "fixture must declare its read grant"
    );

    // Validate a temporary copy so the test does not depend on the checkout's
    // executable-bit semantics for a checked-in Node script.
    let temp = tempdir().expect("tempdir");
    let temp_main = temp.path().join("host.mjs");
    fs::write(&temp_main, b"#!/usr/bin/env node\n").expect("write temp main");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&temp_main)
            .expect("main metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&temp_main, permissions).expect("mark temp main executable");
    }

    let entry = validate_executable_entry(temp.path(), &manifest)
        .expect("valid executable entry")
        .expect("main must produce an executable entry");
    assert_eq!(entry.plugin_id, "echo-host");
    assert_eq!(entry.main_relative, "host.mjs");
    assert_eq!(entry.args, vec!["--fixture".to_owned()]);
    assert_eq!(entry.trust_tier, PluginTrustTier::ExecutableSandboxed);
    assert!(
        entry.main.starts_with(&entry.plugin_dir),
        "resolved main must stay inside the plugin directory"
    );

    let source = fs::read_to_string(plugin_dir.join("host.mjs")).expect("host.mjs");
    for token in [
        "initialize",
        "capability/call",
        "capability/subscribe",
        "shutdown",
        "--crash",
        "process.stderr.write",
    ] {
        assert!(source.contains(token), "host.mjs is missing {token}");
    }
    assert!(
        !source.contains("console.log"),
        "stdout must stay protocol-only"
    );
}

#[test]
fn executable_entry_rejects_traversal_and_missing_files() {
    let temp = tempdir().expect("tempdir");
    fs::write(temp.path().join("host.mjs"), b"stub").expect("write main");
    let manifest = fixture_manifest();

    let mut traversal = manifest.clone();
    traversal.extension.as_mut().expect("extension").main = Some("../host.mjs".to_owned());
    let error = validate_executable_entry(temp.path(), &traversal).expect_err("traversal");
    assert!(
        matches!(error, HostError::InvalidManifest { .. }),
        "{error:?}"
    );

    let mut missing = manifest;
    missing.extension.as_mut().expect("extension").main = Some("missing.mjs".to_owned());
    let error = validate_executable_entry(temp.path(), &missing).expect_err("missing main");
    assert!(
        matches!(error, HostError::InvalidManifest { .. }),
        "{error:?}"
    );

    let declarative =
        parse_manifest(r#"{"name":"echo-host","version":"0.1.0"}"#).expect("declarative manifest");
    assert_eq!(
        validate_executable_entry(temp.path(), &declarative).expect("declarative"),
        None
    );
}

#[test]
fn initialize_call_subscribe_events_and_shutdown_use_the_fake_transport() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut host = hooked_host(&events);
    let (transport, handle) = MemoryDuplexTransport::new(normal_handler);

    host.start(Some(Box::new(transport)), &["sessions.read".to_owned()])
        .expect("initialize handshake");
    assert_eq!(host.state(), HostState::Ready);
    assert_eq!(host.trust_tier(), PluginTrustTier::ExecutableSandboxed);
    assert_eq!(host.protocol_version(), Some("1"));
    assert_eq!(
        host.capabilities()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["echo", "echo.events"]
    );
    assert_eq!(host.pending_count(), 0);

    let first_request = handle.last_request().expect("initialize request");
    assert_eq!(first_request["method"], json!("initialize"));
    assert_eq!(first_request["params"]["pluginId"], json!("echo-host"));
    assert_eq!(first_request["params"]["grants"], json!(["sessions.read"]));
    assert!(
        first_request["params"]["hostVersion"]
            .as_str()
            .is_some_and(|version| !version.is_empty()),
        "hostVersion must be sent"
    );
    assert!(first_request["id"].is_u64(), "host request ids are numeric");

    // The handshake consumed the response; ready/log notifications are still
    // queued in the transport and must be serviced without becoming events.
    let pending = host
        .poll_events(Duration::from_millis(50))
        .expect("poll ready/log");
    assert!(pending.is_empty(), "no subscription event yet");
    assert!(host.ready_notified(), "ready notification was processed");
    let kinds = event_kinds(&events);
    assert!(kinds.contains(&"plugin/host_started".to_owned()));
    assert!(kinds.contains(&"plugin/host_message".to_owned()));

    let payload = host
        .call("echo", json!({ "hello": "world", "nested": [1, 2] }))
        .expect("capability call");
    assert_eq!(
        payload["echo"],
        json!({ "hello": "world", "nested": [1, 2] })
    );

    let call_request = handle.last_request().expect("call request");
    assert_eq!(call_request["method"], json!("capability/call"));
    assert_eq!(call_request["params"]["capability"], json!("echo"));
    assert_eq!(
        call_request["params"]["payload"],
        json!({ "hello": "world", "nested": [1, 2] })
    );
    assert!(
        call_request["params"]["requestId"].is_u64(),
        "requestId must be a numeric correlation id"
    );

    let subscription = host
        .subscribe("echo.events", json!({ "intervalMs": 20 }))
        .expect("subscribe");
    assert_eq!(subscription, 7);
    assert_eq!(host.subscriptions().len(), 1);
    assert_eq!(host.subscriptions()[0].subscription_id, 7);
    assert_eq!(host.subscriptions()[0].capability, "echo.events");

    handle.push_json(&event(7, 1)).expect("push event 1");
    handle.push_json(&event(7, 2)).expect("push event 2");

    let first = host
        .poll_events(Duration::from_millis(50))
        .expect("poll event 1");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].subscription_id, 7);
    assert_eq!(first[0].payload["seq"], json!(1));

    let second = host
        .next_event(Duration::from_millis(50))
        .expect("next event")
        .expect("event 2");
    assert_eq!(second.payload["seq"], json!(2));
    assert!(
        host.next_event(Duration::from_millis(5))
            .expect("event timeout")
            .is_none(),
        "silence is not an error"
    );

    host.unsubscribe(7).expect("unsubscribe");
    assert!(host.subscriptions().is_empty());
    let error = host.unsubscribe(7).expect_err("unknown subscription");
    assert!(matches!(
        error,
        HostError::UnknownSubscription { subscription_id: 7 }
    ));

    let outcome = host.shutdown().expect("shutdown");
    assert!(outcome.graceful);
    assert_eq!(host.state(), HostState::Stopped);
    assert!(host.capabilities().is_empty());
    assert!(handle.is_terminated(), "transport must be terminated");
    assert_eq!(
        handle.last_request().expect("shutdown request")["method"],
        json!("shutdown")
    );
    assert!(event_kinds(&events).contains(&"plugin/host_stopped".to_owned()));
}

#[test]
fn no_sandbox_transport_is_unavailable_and_never_falls_back() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut host = hooked_host(&events);

    let error = host
        .start(None, &[])
        .expect_err("missing transport must fail closed");
    assert!(matches!(error, HostError::Unavailable { .. }), "{error:?}");
    assert_eq!(host.state(), HostState::Unavailable);
    assert_eq!(host.pending_count(), 0);
    assert!(host.capabilities().is_empty());
    assert!(host.last_crash().is_none());

    let error = host.call("echo", json!({})).expect_err("not ready");
    assert!(matches!(error, HostError::InvalidState { .. }), "{error:?}");

    let outcome = host.shutdown().expect("shutdown unavailable host");
    assert!(outcome.graceful);
    assert_eq!(host.state(), HostState::Stopped);
    assert!(event_kinds(&events).contains(&"plugin/host_unavailable".to_owned()));
}

#[test]
fn crash_fails_in_flight_calls_clears_subscriptions_and_requires_restart() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut host = hooked_host(&events);
    let (transport, handle) = MemoryDuplexTransport::new(crashing_handler);

    host.start(Some(Box::new(transport)), &[]).expect("start");
    let subscription = host.subscribe("echo.events", json!({})).expect("subscribe");
    assert_eq!(subscription, 9);
    assert_eq!(host.subscriptions().len(), 1);

    // Queue an event before the call; the crash must drop it and the
    // subscription instead of leaking either to the caller.
    handle.push_json(&event(9, 1)).expect("push event");

    let error = host
        .call("echo", json!({ "boom": true }))
        .expect_err("transport failure must crash the host");
    assert!(matches!(error, HostError::Crashed { .. }), "{error:?}");

    assert_eq!(host.state(), HostState::Crashed);
    let crash = host.last_crash().expect("crash details");
    assert_eq!(crash.pending_failed, 1);
    assert_eq!(crash.subscriptions_cleared, 1);
    assert!(host.subscriptions().is_empty());
    assert!(host.queued_events().is_empty());
    assert!(host.capabilities().is_empty());
    assert_eq!(host.protocol_version(), None);
    assert_eq!(host.pending_count(), 0);
    assert!(handle.is_terminated());

    let error = host.call("echo", json!({})).expect_err("crashed host");
    assert!(matches!(error, HostError::InvalidState { .. }), "{error:?}");

    let (replacement, replacement_handle) = MemoryDuplexTransport::new(normal_handler);
    host.restart(Box::new(replacement), &[])
        .expect("explicit restart");
    assert_eq!(host.state(), HostState::Ready);
    assert!(host.last_crash().is_some(), "crash info is retained");

    let outcome = host.shutdown().expect("shutdown after restart");
    assert!(outcome.graceful);
    assert!(replacement_handle.is_terminated());

    let kinds = event_kinds(&events);
    assert!(kinds.contains(&"plugin/host_crashed".to_owned()));
    assert!(
        kinds
            .iter()
            .filter(|kind| *kind == "plugin/host_started")
            .count()
            >= 2,
        "restart must emit a second started event"
    );
    assert!(kinds.contains(&"plugin/host_stopped".to_owned()));
}

#[test]
fn invalid_initialize_result_crashes_during_start() {
    let (transport, handle) = MemoryDuplexTransport::new(|request: &Value| {
        let (_, id) = request_method(request);
        vec![Ok(reply(
            id,
            json!({ "protocolVersion": "2", "capabilities": [] }),
        ))]
    });
    let mut host = PluginHost::for_executable("echo-host", None);

    let error = host
        .start(Some(Box::new(transport)), &[])
        .expect_err("protocol mismatch");
    assert!(
        matches!(error, HostError::InvalidProtocol { .. }),
        "{error:?}"
    );
    assert_eq!(host.state(), HostState::Crashed);
    assert!(host.last_crash().is_some());
    assert!(host.capabilities().is_empty());
    assert!(handle.is_terminated());
}

#[test]
fn call_timeout_is_reported_without_crashing_a_ready_host() {
    let (transport, handle) = MemoryDuplexTransport::new(|request: &Value| {
        let (method, id) = request_method(request);
        match method {
            "initialize" => vec![Ok(reply(
                id,
                json!({ "protocolVersion": "1", "capabilities": ["echo"] }),
            ))],
            "capability/call" => Vec::new(),
            "shutdown" => vec![Ok(reply(id, json!({})))],
            other => panic!("unexpected method in timeout handler: {other}"),
        }
    });
    let config = HostConfig::with_request_timeout(Duration::from_millis(20));
    let mut host = PluginHost::new("echo-host", PluginTrustTier::ExecutableSandboxed, config);

    host.start(Some(Box::new(transport)), &["sessions.read".to_owned()])
        .expect("start");
    let error = host.call("echo", json!({})).expect_err("call timeout");
    match error {
        HostError::Timeout {
            operation,
            timeout_ms,
        } => {
            assert!(operation.contains("capability/call"), "{operation}");
            assert_eq!(timeout_ms, 20);
        }
        other => panic!("expected Timeout, got {other:?}"),
    }

    assert_eq!(host.state(), HostState::Ready);
    assert!(host.last_crash().is_none());
    assert_eq!(host.pending_count(), 0);
    assert!(host.shutdown().expect("shutdown").graceful);
    assert!(handle.is_terminated());
}

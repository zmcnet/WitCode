//! Host-level P15 tests: install/trust/grants/slot filtering, gateway
//! rejection and MCP fail-closed/HTTP projection.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};
use uuid::Uuid;
use witcode_core::mcp::McpGrants;
use witcode_core::plugin::grants::GrantLevel;
use witcode_core::plugin_host::{HostError, MemoryDuplexTransport, PluginTransport};

use super::host_manager::{
    HostLaunchSpec, HostTransportBundle, HostTransportFactory, SandboxTransportFactory,
    TransportControl,
};
use super::*;
use crate::host::ApprovalBridge;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("witcode-p15-c-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&path).expect("temp root");
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn runtime_with_store(root: &Path) -> (PluginRuntime, Arc<Mutex<SessionStore>>) {
    let store = Arc::new(Mutex::new(SessionStore::open(root).expect("session store")));
    let runtime = PluginRuntime::open_with_sink(
        root,
        PluginRuntimeWiring {
            store: Arc::clone(&store),
            hubs: Arc::new(Mutex::new(HashMap::new())),
            subscribers: Arc::new(Mutex::new(HashMap::new())),
            engines: Arc::new(Mutex::new(HashMap::new())),
            approval: Arc::new(ApprovalBridge::new()),
            current_session: Arc::new(Mutex::new(None)),
        },
    )
    .expect("plugin runtime");
    (runtime, store)
}

fn runtime(root: &Path) -> PluginRuntime {
    runtime_with_store(root).0
}

fn write_hello_fixture(root: &Path) -> PathBuf {
    let index_dir = root.join("index");
    let source = index_dir.join("hello");
    std::fs::create_dir_all(&source).expect("plugin source");
    std::fs::write(
        source.join("plugin.json"),
        serde_json::to_vec_pretty(&json!({
            "name": "hello",
            "version": "0.1.0",
            "description": "P15 test plugin",
            "extension": {
                "engines": { "witcode": "^0.1.0" },
                "activationEvents": [],
                "grants": [],
                "contributes": {
                    "ui_slots": [{
                        "id": "hello.card",
                        "slot": "main.sidebar",
                        "cardinality": "many",
                        "scope": "session",
                        "title": "Hello 卡片"
                    }]
                }
            }
        }))
        .expect("plugin json"),
    )
    .expect("write plugin.json");
    let index = index_dir.join("index.json");
    std::fs::write(
        &index,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "name": "p15-test",
            "plugins": [{
                "id": "hello",
                "version": "0.1.0",
                "source": { "kind": "local", "path": "hello" },
                "consentRevision": 1
            }]
        }))
        .expect("index json"),
    )
    .expect("write index");
    index
}

#[test]
fn pending_plugin_is_listed_but_never_loaded_or_rendered() {
    let root = TempRoot::new();
    let index = write_hello_fixture(&root.path());
    let runtime = runtime(&root.path());

    let entries = runtime
        .index_list(index.to_str().unwrap())
        .expect("index list");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "hello");

    let installed = runtime
        .install(index.to_str().unwrap(), "hello")
        .expect("install");
    assert_eq!(installed.trust, "pending");
    assert!(installed.enabled);
    assert!(!installed.consent_required);
    assert!(runtime.slots(None).is_empty(), "pending must not load");
    assert!(runtime
        .render_slot("hello.card")
        .unwrap_err()
        .contains("不可渲染"));
    assert!(runtime.call("hello", "sessions.list", json!({})).is_err());

    runtime.trust("hello").expect("trust");
    let slots = runtime.slots(None);
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].id, "hello.card");
    assert_eq!(slots[0].plugin_id, "hello");
    assert_eq!(slots[0].title, "Hello 卡片");
    assert_eq!(runtime.slots(Some("main.sidebar")).len(), 1);
    assert!(runtime.slots(Some("other.slot")).is_empty());
}

#[test]
fn slot_render_goes_through_the_gateway_grant_and_audit_path() {
    let root = TempRoot::new();
    let index = write_hello_fixture(&root.path());
    let runtime = runtime(&root.path());
    runtime
        .install(index.to_str().unwrap(), "hello")
        .expect("install");
    runtime.trust("hello").expect("trust");

    // No ui_slots grant: slot.render is rejected by the gateway.
    let error = runtime.render_slot("hello.card").unwrap_err();
    assert!(error.contains("ui_slots"), "{error}");

    runtime
        .set_grants("hello", PluginGrants::from_levels([GrantLevel::UiSlots]))
        .expect("set grants");
    let content = runtime.render_slot("hello.card").expect("render");
    assert_eq!(content.plugin_id, "hello");
    assert_eq!(content.title, "Hello 卡片");
    assert!(content.markdown.contains("Hello slot"));
    assert!(!content.markdown.contains("<script"));

    // sessions.list is not covered by ui_slots.
    assert!(runtime.call("hello", "sessions.list", json!({})).is_err());
    // Unknown capabilities are rejected, never proxied.
    assert!(runtime.call("hello", "fs.read", json!({})).is_err());
}

#[test]
fn disable_enable_and_uninstall_update_the_slot_catalog() {
    let root = TempRoot::new();
    let index = write_hello_fixture(&root.path());
    let runtime = runtime(&root.path());
    runtime
        .install(index.to_str().unwrap(), "hello")
        .expect("install");
    runtime.trust("hello").expect("trust");
    assert_eq!(runtime.slots(None).len(), 1);

    runtime.disable("hello").expect("disable");
    assert!(runtime.slots(None).is_empty());
    assert!(runtime.call("hello", "sessions.list", json!({})).is_err());

    runtime.enable("hello").expect("enable");
    assert_eq!(runtime.slots(None).len(), 1);

    runtime.uninstall("hello").expect("uninstall");
    assert!(runtime.slots(None).is_empty());
    assert!(runtime.list_plugins().expect("list").is_empty());
}

#[test]
fn installed_and_slot_views_are_camel_case() {
    let view = InstalledPluginView {
        id: "hello".to_owned(),
        name: "Hello".to_owned(),
        version: "0.1.0".to_owned(),
        digest: "sha256:aa".to_owned(),
        path: "plugins/hello".to_owned(),
        enabled: true,
        trust: "pending".to_owned(),
        consented_revision: 1,
        consent_revision: 2,
        consent_required: true,
        installed_at: "2026-12-07T00:00:00Z".to_owned(),
        description: "demo".to_owned(),
        grants: PluginGrants::default(),
        signature: "hmac-sha256:aa".to_owned(),
        signature_algorithm: "hmac-sha256-local".to_owned(),
        signature_label: Some("verified".to_owned()),
        integrity_ok: true,
    };
    let value = serde_json::to_value(view).unwrap();
    for field in [
        "consentedRevision",
        "consentRevision",
        "consentRequired",
        "installedAt",
        "signatureAlgorithm",
        "signatureLabel",
        "integrityOk",
    ] {
        assert!(value.get(field).is_some(), "missing {field}");
    }
    assert!(value.get("consented_revision").is_none());
    assert_eq!(value["grants"]["sessionsRead"], false);
    assert_eq!(value["signature"], json!("hmac-sha256:aa"));
    assert_eq!(value["signatureAlgorithm"], json!("hmac-sha256-local"));
    assert_eq!(value["signatureLabel"], json!("verified"));
    assert_eq!(value["integrityOk"], json!(true));

    let content = SlotContent {
        title: "x".to_owned(),
        markdown: "y".to_owned(),
        plugin_id: "hello".to_owned(),
    };
    let value = serde_json::to_value(content).unwrap();
    assert_eq!(value["pluginId"], "hello");
    assert!(value.get("plugin_id").is_none());
}

#[test]
fn installed_view_serializes_signature_metadata_from_the_record() {
    let root = TempRoot::new();
    let index = write_hello_fixture(&root.path());
    let runtime = runtime(&root.path());
    runtime
        .install(index.to_str().unwrap(), "hello")
        .expect("install");

    let views = runtime.list_plugins().expect("list");
    let view = views
        .iter()
        .find(|view| view.id == "hello")
        .expect("hello view");
    assert!(view.signature.starts_with("hmac-sha256:"));
    assert_eq!(view.signature_algorithm, "hmac-sha256-local");
    assert_eq!(view.signature_label, None);
    assert!(view.integrity_ok);

    let value = serde_json::to_value(view).expect("serialize view");
    assert_eq!(value["signatureAlgorithm"], json!("hmac-sha256-local"));
    assert_eq!(value["signatureLabel"], Value::Null);
    assert_eq!(value["integrityOk"], json!(true));
    assert!(value["signature"]
        .as_str()
        .is_some_and(|signature| signature.starts_with("hmac-sha256:")));
    for snake_case in ["signature_algorithm", "signature_label", "integrity_ok"] {
        assert!(value.get(snake_case).is_none(), "leaked {snake_case}");
    }
}

fn stdio_decl() -> McpServerDecl {
    serde_json::from_value(json!({
        "id": "docs",
        "name": "Docs",
        "transport": { "type": "stdio", "command": "node", "args": ["server.js"] },
        "declaration_digest": "sha256:abc"
    }))
    .expect("stdio decl")
}

fn http_decl(url: &str) -> McpServerDecl {
    serde_json::from_value(json!({
        "id": "docs",
        "name": "Docs",
        "transport": { "type": "http", "url": url },
        "declaration_digest": "sha256:abc"
    }))
    .expect("http decl")
}

#[test]
fn stdio_confirm_fails_closed_without_spawning() {
    let root = TempRoot::new();
    let runtime = runtime(&root.path());
    let installed = runtime.mcp_install(stdio_decl()).expect("install");
    assert_eq!(installed.state, "pending");
    assert!(!installed.connected);

    let error = runtime
        .mcp_confirm("docs", McpGrants { mcp: true })
        .unwrap_err();
    assert!(error.to_ascii_lowercase().contains("sandbox"), "{error}");
    let listed = runtime.mcp_list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state, "pending", "must stay pending");
    assert!(!listed[0].connected);
    assert_eq!(listed[0].tool_count, 0);
}

#[test]
fn mcp_confirm_requires_the_mcp_grant() {
    let root = TempRoot::new();
    let runtime = runtime(&root.path());
    runtime
        .mcp_install(http_decl("http://127.0.0.1:9/mcp"))
        .expect("install");
    let error = runtime
        .mcp_confirm("docs", McpGrants { mcp: false })
        .unwrap_err();
    assert!(error.contains("mcp"), "{error}");
    assert_eq!(runtime.mcp_list()[0].state, "pending");
}

/// Minimal HTTP MCP server: initialize / tools/list / tools/call.
struct MockMcpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockMcpServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock mcp");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => handle_http(stream),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
}

impl Drop for MockMcpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_http(stream: TcpStream) {
    let mut writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.is_empty() {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request: Value = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => return,
    };
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let id = request.get("id").cloned();

    if method == "notifications/initialized" {
        let _ = write!(
            writer,
            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    }

    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "mock", "version": "1.0.0" }
        }),
        "tools/list" => json!({
            "tools": [{ "name": "search", "inputSchema": { "type": "object" } }]
        }),
        "tools/call" => json!({
            "content": [{ "type": "text", "text": "ok" }],
            "isError": false
        }),
        _ => {
            let body = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "method not found" }
            })
            .to_string();
            let _ = write!(
                writer,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            return;
        }
    };
    let body = json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
    let _ = write!(
        writer,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
}

#[test]
fn http_confirm_connects_projects_tools_and_registers_engines() {
    let root = TempRoot::new();
    let runtime = runtime(&root.path());
    let server = MockMcpServer::start();
    runtime
        .mcp_install(http_decl(&server.url()))
        .expect("install");
    let confirmed = runtime
        .mcp_confirm("docs", McpGrants { mcp: true })
        .expect("confirm");
    assert_eq!(confirmed.state, "confirmed");
    assert!(confirmed.connected);
    assert_eq!(confirmed.tool_count, 1);
    assert!(confirmed.env_keys.is_empty());

    let mut registry = ToolRegistry::new();
    runtime.register_mcp_tools(&mut registry).expect("tools");
    assert_eq!(registry.names(), vec!["mcp:docs:search".to_owned()]);
    let spec = registry
        .get("mcp:docs:search")
        .expect("projected tool")
        .spec()
        .clone();
    assert_eq!(spec.name, "mcp:docs:search");
    assert!(spec.always_ask);
    assert_eq!(spec.risk_level, RiskLevel::Medium);
    assert_eq!(spec.side_effect_scope, SideEffectScope::Workspace);
    assert!(!spec.read_only);

    runtime.mcp_remove("docs").expect("remove");
    assert!(runtime.mcp_list().is_empty());
    let mut empty = ToolRegistry::new();
    runtime.register_mcp_tools(&mut empty).expect("no tools");
    assert!(empty.is_empty());
}

fn seed_session(store: &Arc<Mutex<SessionStore>>) -> String {
    let id = Uuid::now_v7().to_string();
    let store = lock(store);
    store
        .create_session(SessionMeta::new(&id, "ws-key", "C:/work/demo"))
        .expect("create session");
    for (kind, payload) in [
        (
            "session/created",
            json!({"workspace_path": "C:/work/demo", "workspace_key": "ws-key"}),
        ),
        ("message/user", json!({ "text": "backend hello" })),
        ("message/assistant", json!({ "text": "backend reply" })),
    ] {
        let event = Event::new_session(&id, kind, payload).expect("event");
        store.append(event).expect("append");
    }
    id
}

#[test]
fn gateway_read_backends_serve_session_data_with_grants() {
    let root = TempRoot::new();
    let index = write_hello_fixture(&root.path());
    let (runtime, store) = runtime_with_store(&root.path());
    runtime
        .install(index.to_str().unwrap(), "hello")
        .expect("install");
    runtime.trust("hello").expect("trust");
    let id = seed_session(&store);

    assert!(runtime.call("hello", "sessions.list", json!({})).is_err());

    runtime
        .set_grants(
            "hello",
            PluginGrants::from_levels([GrantLevel::SessionsRead]),
        )
        .expect("grant sessions.read");

    let sessions = runtime
        .call("hello", "sessions.list", json!({}))
        .expect("sessions.list");
    let sessions = sessions.as_array().expect("array");
    assert!(sessions
        .iter()
        .any(|session| session["id"] == id && session["title"] == "backend hello"));

    let summary = runtime
        .call("hello", "session.summary", json!({ "sessionId": id }))
        .expect("session.summary");
    assert_eq!(summary["id"], id);
    assert_eq!(summary["title"], "backend hello");

    let messages = runtime
        .call(
            "hello",
            "session.messages",
            json!({ "sessionId": id, "limit": 10 }),
        )
        .expect("session.messages");
    let messages = messages.as_array().expect("array");
    assert!(messages
        .iter()
        .any(|message| message["content"] == "backend hello"));
    assert!(messages
        .iter()
        .any(|message| message["content"] == "backend reply"));

    // sessions.read does not grant slot rendering.
    assert!(runtime
        .call("hello", "slot.render", json!({ "slotId": "hello.card" }))
        .is_err());
}

// ---------------------------------------------------------------------------
// P17 executable plugin host (decision 0019 §1–§6)
// ---------------------------------------------------------------------------

const ECHO_ID: &str = "echo-host";

/// Deterministic in-memory transport factory. It never creates a process.
struct TestTransportFactory {
    launches: AtomicUsize,
    specs: std::sync::Mutex<Vec<HostLaunchSpec>>,
    crash_on_call: bool,
    exit_code: i32,
    capabilities: Vec<String>,
}

impl TestTransportFactory {
    fn new(crash_on_call: bool, exit_code: i32, capabilities: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            launches: AtomicUsize::new(0),
            specs: std::sync::Mutex::new(Vec::new()),
            crash_on_call,
            exit_code,
            capabilities: capabilities
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
        })
    }

    fn launches(&self) -> usize {
        self.launches.load(Ordering::SeqCst)
    }

    fn last_spec(&self) -> HostLaunchSpec {
        lock(&self.specs)
            .last()
            .cloned()
            .expect("recorded launch spec")
    }
}

impl HostTransportFactory for TestTransportFactory {
    fn backend_id(&self) -> &str {
        "test-sandbox"
    }

    fn launch(&self, spec: &HostLaunchSpec) -> Result<HostTransportBundle, HostError> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        lock(&self.specs).push(spec.clone());
        let control = Arc::new(TransportControl::new());
        let handler_control = Arc::clone(&control);
        let crash_on_call = self.crash_on_call;
        let exit_code = self.exit_code;
        let capabilities = self.capabilities.clone();
        let (transport, _handle) = MemoryDuplexTransport::new(move |request| {
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            match request.get("method").and_then(Value::as_str).unwrap_or("") {
                "initialize" => vec![
                    Ok(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "1",
                            "capabilities": capabilities,
                        }
                    })),
                    Ok(json!({
                        "jsonrpc": "2.0",
                        "method": "ready",
                        "params": { "protocolVersion": "1" }
                    })),
                    Ok(json!({
                        "jsonrpc": "2.0",
                        "method": "log",
                        "params": {
                            "level": "info",
                            "message": "protocol log body must stay out of sessions"
                        }
                    })),
                ],
                "capability/call" => {
                    if crash_on_call {
                        handler_control.set_exit_code(exit_code);
                        vec![Err(HostError::TransportClosed)]
                    } else {
                        let params = &request["params"];
                        vec![Ok(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "requestId": params["requestId"],
                                "ok": true,
                                "payload": params["payload"],
                            }
                        }))]
                    }
                }
                "capability/subscribe" => {
                    let params = &request["params"];
                    vec![Ok(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "requestId": params["requestId"],
                            "subscriptionId": 1,
                        }
                    }))]
                }
                "shutdown" => vec![Ok(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {}
                }))],
                _ => vec![Ok(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "method not found" }
                }))],
            }
        });
        Ok(HostTransportBundle {
            transport: Box::new(transport) as Box<dyn PluginTransport>,
            control,
        })
    }
}

/// Factory that reports `Unavailable` before any launch; `launch` must never
/// be called by the manager.
struct NoSpawnFactory {
    launches: AtomicUsize,
    reason: String,
}

impl NoSpawnFactory {
    fn new(reason: &str) -> Arc<Self> {
        Arc::new(Self {
            launches: AtomicUsize::new(0),
            reason: reason.to_owned(),
        })
    }

    fn launches(&self) -> usize {
        self.launches.load(Ordering::SeqCst)
    }
}

impl HostTransportFactory for NoSpawnFactory {
    fn backend_id(&self) -> &str {
        "unavailable"
    }

    fn unavailable_reason(&self) -> Option<&str> {
        Some(&self.reason)
    }

    fn launch(&self, _spec: &HostLaunchSpec) -> Result<HostTransportBundle, HostError> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        Err(HostError::Unavailable {
            reason: self.reason.clone(),
        })
    }
}

fn write_executable_fixture(root: &Path) -> PathBuf {
    let index_dir = root.join("p17-index");
    let source = index_dir.join(ECHO_ID);
    std::fs::create_dir_all(&source).expect("plugin source");
    std::fs::write(
        source.join("plugin.json"),
        serde_json::to_vec_pretty(&json!({
            "name": ECHO_ID,
            "version": "0.1.0",
            "extension": {
                "engines": { "witcode": "^0.1.0" },
                "main": "host.exe",
                "host": { "args": ["--fixture"] },
                "activationEvents": [],
                "grants": ["sessions.read"],
                "contributes": {
                    "ui_slots": [{
                        "id": "echo-host.card",
                        "slot": "main.sidebar",
                        "cardinality": "many",
                        "scope": "session"
                    }]
                }
            }
        }))
        .expect("plugin json"),
    )
    .expect("write plugin.json");
    std::fs::write(source.join("host.exe"), b"fake executable").expect("write main");
    let index = index_dir.join("index.json");
    std::fs::write(
        &index,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "name": "p17-test",
            "plugins": [{
                "id": ECHO_ID,
                "version": "0.1.0",
                "source": { "kind": "local", "path": ECHO_ID },
                "consentRevision": 1
            }]
        }))
        .expect("index json"),
    )
    .expect("write index");
    index
}

fn runtime_with_factory(root: &Path, factory: Arc<dyn HostTransportFactory>) -> PluginRuntime {
    let store = Arc::new(Mutex::new(SessionStore::open(root).expect("session store")));
    PluginRuntime::open_with_sink_and_host_factory(
        root,
        PluginRuntimeWiring {
            store,
            hubs: Arc::new(Mutex::new(HashMap::new())),
            subscribers: Arc::new(Mutex::new(HashMap::new())),
            engines: Arc::new(Mutex::new(HashMap::new())),
            approval: Arc::new(ApprovalBridge::new()),
            current_session: Arc::new(Mutex::new(None)),
        },
        factory,
    )
    .expect("plugin runtime")
}

fn runtime_with_events(
    root: &Path,
    factory: Arc<dyn HostTransportFactory>,
) -> (PluginRuntime, Arc<Mutex<SessionStore>>, String) {
    let store = Arc::new(Mutex::new(SessionStore::open(root).expect("session store")));
    let session_id = Uuid::now_v7().to_string();
    {
        let store = lock(&store);
        store
            .create_session(SessionMeta::new(&session_id, "ws-key", "C:/work/demo"))
            .expect("create session");
    }
    let runtime = PluginRuntime::open_with_sink_and_host_factory(
        root,
        PluginRuntimeWiring {
            store: Arc::clone(&store),
            hubs: Arc::new(Mutex::new(HashMap::new())),
            subscribers: Arc::new(Mutex::new(HashMap::new())),
            engines: Arc::new(Mutex::new(HashMap::new())),
            approval: Arc::new(ApprovalBridge::new()),
            current_session: Arc::new(Mutex::new(Some(session_id.clone()))),
        },
        factory,
    )
    .expect("plugin runtime");
    (runtime, store, session_id)
}

fn install_and_trust(runtime: &PluginRuntime, root: &Path) -> PathBuf {
    let index = write_executable_fixture(root);
    runtime
        .install(index.to_str().expect("index path"), ECHO_ID)
        .expect("install");
    runtime.trust(ECHO_ID).expect("trust");
    index
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    for _ in 0..200 {
        if condition() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("condition did not become true");
}

#[test]
fn host_status_is_camel_case_and_fail_closed_by_tier() {
    let root = TempRoot::new();
    let root_path = root.path();
    let runtime = runtime_with_factory(&root_path, NoSpawnFactory::new("sandbox offline"));
    let declarative_index = write_hello_fixture(&root_path);
    runtime
        .install(declarative_index.to_str().expect("index"), "hello")
        .expect("install hello");
    write_executable_fixture(&root_path);

    let value = serde_json::to_value(runtime.host_status("hello").expect("declarative status"))
        .expect("serialize");
    assert_eq!(value["pluginId"], "hello");
    assert_eq!(value["tier"], "declarative_in_process");
    assert_eq!(value["executable"], false);
    assert_eq!(value["state"], "stopped");
    assert_eq!(value["sandbox"], "in_process");
    assert!(value.get("lastCrashAt").is_some());
    assert!(value.get("lastCrash").is_some());
    assert!(value.get("exitCode").is_some());
    assert!(value.get("capabilities").is_some());
    assert!(value.get("isolation").is_some());
    assert!(value.get("plugin_id").is_none(), "view must be camelCase");

    // The executable fixture is not installed yet, so install it first.
    let index = root_path.join("p17-index").join("index.json");
    runtime
        .install(index.to_str().expect("index"), ECHO_ID)
        .expect("install executable");
    let value = serde_json::to_value(runtime.host_status(ECHO_ID).expect("executable status"))
        .expect("serialize");
    assert_eq!(value["tier"], "executable_sandboxed");
    assert_eq!(value["executable"], true);
    assert_eq!(value["state"], "unavailable");
    assert_eq!(value["sandbox"], "unavailable");
    assert!(value["lastError"]
        .as_str()
        .expect("last error")
        .contains("sandbox offline"));

    assert!(runtime.host_status("missing").is_err());
}

#[test]
fn executable_plugin_never_enters_the_declarative_loader() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let runtime = runtime_with_factory(&root_path, factory);
    install_and_trust(&runtime, &root_path);

    // The fixture declares a ui_slot; a P15 load would expose it.
    assert!(runtime.slots(None).is_empty());
    assert!(!runtime.list_plugins().expect("list")[0].id.is_empty());
}

#[test]
fn untrusted_or_disabled_executable_never_launches() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let runtime = runtime_with_factory(&root_path, factory.clone());
    let index = write_executable_fixture(&root_path);
    runtime
        .install(index.to_str().expect("index"), ECHO_ID)
        .expect("install");

    // Pending trust: activation fails before the factory is consulted.
    let error = runtime.host_start(ECHO_ID).expect_err("untrusted start");
    assert!(error.contains("信任") || error.contains("trust"), "{error}");
    assert_eq!(factory.launches(), 0);

    runtime.trust(ECHO_ID).expect("trust");
    let status = runtime.host_start(ECHO_ID).expect("start");
    assert_eq!(status.state, "ready");
    assert_eq!(factory.launches(), 1);

    // Single instance: a second start cannot create another process.
    let error = runtime.host_start(ECHO_ID).expect_err("second start");
    assert!(error.contains("重复") || error.contains("运行"), "{error}");
    assert_eq!(factory.launches(), 1);

    runtime.disable(ECHO_ID).expect("disable");
    let error = runtime.host_start(ECHO_ID).expect_err("disabled start");
    assert!(
        error.contains("未启用") || error.contains("禁用"),
        "{error}"
    );
    assert_eq!(factory.launches(), 1);
}

#[test]
fn start_stop_restart_serialize_and_reauthorize() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let runtime = runtime_with_factory(&root_path, factory.clone());
    install_and_trust(&runtime, &root_path);

    let started = runtime.host_start(ECHO_ID).expect("start");
    assert_eq!(started.state, "ready");
    assert_eq!(started.trust_tier, "executable_sandboxed");
    assert_eq!(factory.launches(), 1);

    let stopped = runtime.host_stop(ECHO_ID).expect("stop");
    assert_eq!(stopped.state, "stopped");
    assert_eq!(
        runtime.host_stop(ECHO_ID).expect("idempotent stop").state,
        "stopped"
    );

    let restarted = runtime.host_restart(ECHO_ID).expect("restart");
    assert_eq!(restarted.state, "ready");
    assert_eq!(factory.launches(), 2);
    runtime.host_stop(ECHO_ID).expect("final stop");
}

#[test]
fn host_call_routes_gateway_and_plugin_capabilities() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let runtime = runtime_with_factory(&root_path, factory);
    install_and_trust(&runtime, &root_path);
    runtime
        .set_grants(
            ECHO_ID,
            PluginGrants::from_levels([GrantLevel::SessionsRead]),
        )
        .expect("grants");
    let _session = seed_session_for_host(&root_path);
    runtime.host_start(ECHO_ID).expect("start");

    // Host capability: closed gateway table + grant + audit.
    let result = runtime
        .host_call(ECHO_ID, "sessions.list", json!({}))
        .expect("sessions.list");
    assert_eq!(result["ok"], true);
    assert!(!result["payload"].as_array().expect("array").is_empty());

    // Plugin capability: forwarded to the executable host.
    let result = runtime
        .host_call(ECHO_ID, "echo", json!({ "hello": "world" }))
        .expect("echo");
    assert_eq!(result["ok"], true);
    assert_eq!(result["payload"]["hello"], "world");

    // Unknown plugin capability is rejected before the wire.
    let error = runtime
        .host_call(ECHO_ID, "fs.read", json!({}))
        .expect_err("unknown capability");
    assert!(error.contains("未在 initialize 中声明"), "{error}");

    runtime.host_stop(ECHO_ID).expect("stop");
}

fn seed_session_for_host(root: &Path) -> String {
    let store = SessionStore::open(root).expect("store");
    let id = Uuid::now_v7().to_string();
    store
        .create_session(SessionMeta::new(&id, "ws-key", "C:/work/demo"))
        .expect("create session");
    let event = Event::new_session(
        &id,
        "session/created",
        json!({
            "workspace_path": "C:/work/demo",
            "workspace_key": "ws-key"
        }),
    )
    .expect("event");
    store.append(event).expect("append");
    id
}

#[test]
fn crash_fails_inflight_call_disables_plugin_and_keeps_session() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(true, 7, &["echo"]);
    let (runtime, store, session_id) = runtime_with_events(&root_path, factory);
    install_and_trust(&runtime, &root_path);
    runtime.host_start(ECHO_ID).expect("start");

    let error = runtime
        .host_call(ECHO_ID, "echo", json!({ "hello": "crash" }))
        .expect_err("in-flight call must fail");
    assert!(
        error.contains("crash") || error.contains("transport"),
        "{error}"
    );

    wait_until(|| {
        runtime
            .list_plugins()
            .expect("list")
            .iter()
            .find(|plugin| plugin.id == ECHO_ID)
            .is_some_and(|plugin| !plugin.enabled)
    });

    let status = runtime.host_status(ECHO_ID).expect("status after crash");
    assert_eq!(status.state, "crashed");
    assert_eq!(status.last_exit_code, Some(7));
    assert!(status.last_crash.is_some());

    // Restart is explicit and re-runs activation; the crash disabled the
    // plugin, so it requires a fresh enable/trust decision.
    let error = runtime.host_restart(ECHO_ID).expect_err("restart disabled");
    assert!(
        error.contains("未启用") || error.contains("禁用"),
        "{error}"
    );

    // The session log itself is unaffected and still accepts events.
    let events = {
        let store = lock(&store);
        store.read_all(&session_id).expect("read session")
    };
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert!(kinds.contains(&"plugin/host_started"), "{kinds:?}");
    assert!(kinds.contains(&"plugin/host_crashed"), "{kinds:?}");
    assert!(kinds.contains(&"plugin/disabled"), "{kinds:?}");

    let extra = Event::new_session(
        &session_id,
        "message/user",
        json!({ "text": "after crash" }),
    )
    .expect("event");
    lock(&store).append(extra).expect("session still writable");
}

#[test]
fn unavailable_sandbox_never_spawns_and_emits_event() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = NoSpawnFactory::new("no execution world");
    let (runtime, store, session_id) = runtime_with_events(&root_path, factory.clone());
    install_and_trust(&runtime, &root_path);

    let error = runtime
        .host_start(ECHO_ID)
        .expect_err("must be unavailable");
    assert!(error.contains("不可用"), "{error}");
    assert_eq!(factory.launches(), 0, "Unavailable must not spawn");

    let status = runtime.host_status(ECHO_ID).expect("status");
    assert_eq!(status.state, "unavailable");
    assert!(status.last_error.is_some());

    let events = {
        let store = lock(&store);
        store.read_all(&session_id).expect("read session")
    };
    assert!(events
        .iter()
        .any(|event| event.kind == "plugin/host_unavailable"));
}

#[test]
fn host_environment_is_an_allowlist_without_secrets() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let runtime = runtime_with_factory(&root_path, factory.clone());
    install_and_trust(&runtime, &root_path);

    // A test-only process variable that must never reach the plugin.
    let secret_key = "WITCODE_P17_TEST_SECRET";
    std::env::set_var(secret_key, "super-secret-value");
    let started = runtime.host_start(ECHO_ID).expect("start");
    std::env::remove_var(secret_key);

    assert_eq!(started.state, "ready");
    let spec = factory.last_spec();
    let keys: Vec<&str> = spec.env.iter().map(|(key, _)| key.as_str()).collect();
    assert!(keys.contains(&"PATH"));
    assert!(keys.contains(&"WITCODE_PLUGIN_ID"));
    assert!(!keys.contains(&secret_key));
    assert!(!keys.contains(&"OPENAI_API_KEY"));
    let plugin_id = spec
        .env
        .iter()
        .find(|(key, _)| key == "WITCODE_PLUGIN_ID")
        .map(|(_, value)| value.as_str());
    assert_eq!(plugin_id, Some(ECHO_ID));
    assert!(spec
        .env
        .iter()
        .all(|(_, value)| !value.contains("super-secret-value")));
    assert!(spec.plugin_dir.is_dir());
    assert!(spec.main.starts_with(&spec.plugin_dir));
    assert_eq!(spec.main_relative, "host.exe");
    assert!(spec.argv.iter().any(|arg| arg == "--fixture"));

    runtime.host_stop(ECHO_ID).expect("stop");
}

#[test]
fn plugin_logs_are_audited_without_message_body() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let (runtime, store, session_id) = runtime_with_events(&root_path, factory);
    install_and_trust(&runtime, &root_path);
    runtime.host_start(ECHO_ID).expect("start");

    wait_until(|| {
        let events = lock(&store).read_all(&session_id).expect("read session");
        events
            .iter()
            .any(|event| event.kind == "plugin/host_message")
    });

    let events = lock(&store).read_all(&session_id).expect("read session");
    let serialized = serde_json::to_string(&events).expect("serialize events");
    assert!(
        !serialized.contains("protocol log body must stay out of sessions"),
        "log body leaked into the session: {serialized}"
    );
    assert!(events
        .iter()
        .any(|event| event.kind == "plugin/host_message" && event.payload["redacted"] == true));

    let audit_dir = root_path.join("plugins").join("audit");
    let audit_text = std::fs::read_dir(&audit_dir)
        .expect("audit dir")
        .filter_map(Result::ok)
        .map(|entry| std::fs::read_to_string(entry.path()).expect("audit file"))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    assert!(audit_text.contains("host.log"), "{audit_text}");

    runtime.host_stop(ECHO_ID).expect("stop");
}

#[test]
fn invalid_or_missing_main_never_reaches_the_factory() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let runtime = runtime_with_factory(&root_path, factory.clone());

    // A traversal entry installs (P3 manifest validation does not inspect
    // extension.main) but must fail before any sandbox launch.
    let index_dir = root_path.join("bad-index");
    let source = index_dir.join(ECHO_ID);
    std::fs::create_dir_all(&source).expect("plugin source");
    std::fs::write(
        source.join("plugin.json"),
        serde_json::to_vec_pretty(&json!({
            "name": ECHO_ID,
            "version": "0.1.0",
            "extension": {
                "engines": { "witcode": "^0.1.0" },
                "main": "../evil.exe",
                "activationEvents": [],
                "grants": []
            }
        }))
        .expect("plugin json"),
    )
    .expect("write plugin.json");
    std::fs::write(root_path.join("evil.exe"), b"outside").expect("evil");
    let index = index_dir.join("index.json");
    std::fs::write(
        &index,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "name": "p17-bad",
            "plugins": [{
                "id": ECHO_ID,
                "version": "0.1.0",
                "source": { "kind": "local", "path": ECHO_ID },
                "consentRevision": 1
            }]
        }))
        .expect("index json"),
    )
    .expect("write index");
    runtime
        .install(index.to_str().expect("index"), ECHO_ID)
        .expect("install");
    runtime.trust(ECHO_ID).expect("trust");
    let error = runtime.host_start(ECHO_ID).expect_err("traversal main");
    assert!(
        error.contains("relative") || error.contains("..") || error.contains("invalid"),
        "{error}"
    );
    assert_eq!(factory.launches(), 0, "invalid main must not spawn");

    // A declarative plugin cannot use the executable host path.
    let hello_index = write_hello_fixture(&root_path);
    runtime
        .install(hello_index.to_str().expect("index"), "hello")
        .expect("install hello");
    runtime.trust("hello").expect("trust hello");
    let error = runtime.host_start("hello").expect_err("declarative start");
    assert!(
        error.contains("声明式") || error.contains("main"),
        "{error}"
    );
    assert_eq!(factory.launches(), 0);
}

#[test]
fn digest_change_revokes_trust_and_stops_the_running_host() {
    let root = TempRoot::new();
    let root_path = root.path();
    let factory = TestTransportFactory::new(false, 0, &["echo"]);
    let runtime = runtime_with_factory(&root_path, factory.clone());
    install_and_trust(&runtime, &root_path);
    runtime.host_start(ECHO_ID).expect("start");
    assert_eq!(factory.launches(), 1);

    // Change the installed declaration: `list_plugins` detects the digest
    // change, resets trust and must stop the already-running host.
    let manifest = root_path.join("plugins").join(ECHO_ID).join("plugin.json");
    let mut value: Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).expect("manifest")).expect("json");
    value["description"] = json!("digest change");
    std::fs::write(&manifest, serde_json::to_vec_pretty(&value).expect("json")).expect("write");

    let plugins = runtime.list_plugins().expect("list after digest change");
    assert_eq!(plugins[0].trust, "pending");
    let status = runtime.host_status(ECHO_ID).expect("status");
    assert_eq!(status.state, "stopped");
}

// ---------------------------------------------------------------------------
// P17 real sandbox transport (Windows)
// ---------------------------------------------------------------------------

/// Installs a copy of `test/plugins/echo-host` with the requested host args.
#[cfg(windows)]
fn write_real_echo_fixture(root: &Path, args: &[&str]) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test/plugins/echo-host");
    let index_dir = root.join("p17-real-index");
    let destination = index_dir.join(ECHO_ID);
    std::fs::create_dir_all(&destination).expect("plugin dir");
    for file in ["plugin.json", "host.mjs"] {
        std::fs::copy(source.join(file), destination.join(file)).expect("copy fixture");
    }
    let manifest = destination.join("plugin.json");
    let mut value: Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).expect("manifest")).expect("json");
    value["extension"]["host"]["args"] = json!(args);
    std::fs::write(&manifest, serde_json::to_vec_pretty(&value).expect("json"))
        .expect("write manifest");
    let index = index_dir.join("index.json");
    std::fs::write(
        &index,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "name": "p17-real",
            "plugins": [{
                "id": ECHO_ID,
                "version": "0.1.0",
                "source": { "kind": "local", "path": ECHO_ID },
                "consentRevision": 1
            }]
        }))
        .expect("index json"),
    )
    .expect("write index");
    index
}

#[cfg(windows)]
#[test]
fn real_sandbox_echo_host_starts_calls_and_stops() {
    let root = TempRoot::new();
    let root_path = root.path();
    let index = write_real_echo_fixture(&root_path, &["--fixture"]);
    let factory: Arc<dyn HostTransportFactory> = Arc::new(SandboxTransportFactory::new(&root_path));
    let runtime = runtime_with_factory(&root_path, factory);
    runtime
        .install(index.to_str().expect("index"), ECHO_ID)
        .expect("install");
    runtime.trust(ECHO_ID).expect("trust");

    let started = runtime.host_start(ECHO_ID).expect("real sandbox start");
    assert_eq!(started.state, "ready");
    assert_eq!(started.trust_tier, "executable_sandboxed");
    assert!(started.capabilities.iter().any(|cap| cap == "echo"));

    let result = runtime
        .host_call(ECHO_ID, "echo", json!({ "hello": "real-sandbox" }))
        .expect("real echo");
    assert_eq!(result["ok"], true);
    assert_eq!(result["payload"]["echo"]["hello"], "real-sandbox");

    let stopped = runtime.host_stop(ECHO_ID).expect("stop");
    assert_eq!(stopped.state, "stopped");
}

#[cfg(windows)]
#[test]
fn real_sandbox_echo_host_crash_marks_crashed_and_disables() {
    let root = TempRoot::new();
    let root_path = root.path();
    let index = write_real_echo_fixture(&root_path, &["--crash"]);
    let factory: Arc<dyn HostTransportFactory> = Arc::new(SandboxTransportFactory::new(&root_path));
    let runtime = runtime_with_factory(&root_path, factory);
    runtime
        .install(index.to_str().expect("index"), ECHO_ID)
        .expect("install");
    runtime.trust(ECHO_ID).expect("trust");

    let error = runtime.host_start(ECHO_ID).expect_err("crash on start");
    assert!(
        error.to_ascii_lowercase().contains("crash")
            || error.to_ascii_lowercase().contains("transport"),
        "{error}"
    );
    wait_until(|| {
        runtime
            .list_plugins()
            .expect("list")
            .iter()
            .find(|plugin| plugin.id == ECHO_ID)
            .is_some_and(|plugin| !plugin.enabled)
    });

    let status = runtime.host_status(ECHO_ID).expect("status");
    assert_eq!(status.state, "crashed");
    assert!(status.last_crash.is_some());
    assert!(status.last_exit_code.is_some());
    assert!(
        runtime.host_start(ECHO_ID).is_err(),
        "restart requires enable"
    );
}

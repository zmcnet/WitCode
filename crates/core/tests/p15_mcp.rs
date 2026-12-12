//! P15-B integration tests: MCP JSON-RPC framing, in-memory duplex transport,
//! HTTP mock, tool projection and install confirmation.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §5 and §9-B.
//!
//! No test spawns a real MCP process or reaches the network: stdio framing is
//! exercised over `Cursor<Vec<u8>>`, the client runs against an in-memory
//! duplex transport, and HTTP runs against a local `tiny_http` mock bound to
//! `127.0.0.1:0`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};
use tiny_http::{Header, Response, Server, StatusCode};

use witcode_core::mcp::client::McpClient;
use witcode_core::mcp::install::{
    prepare_stdio_startup, McpGrants, McpInstallRegistry, McpInstallRequest, McpInstallState,
};
use witcode_core::mcp::jsonrpc::{
    decode_line, encode_line, JsonRpcError, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
};
use witcode_core::mcp::projection::{project_server_tools, McpToolCatalog};
use witcode_core::mcp::transport::{timeout_millis, McpTransport};
use witcode_core::mcp::types::{
    McpClientInfo, McpListToolsResult, McpServerDecl, McpTransportDecl,
};
use witcode_core::mcp::McpError;
use witcode_core::profile::schema::{OutputSafety, RiskLevel, SideEffectScope};

// ---------------------------------------------------------------------------
// In-memory duplex transport
// ---------------------------------------------------------------------------

enum DuplexMessage {
    Request(JsonRpcRequest),
    Notification(JsonRpcNotification),
}

#[derive(Debug, Default)]
struct ServerLog {
    requests: Vec<(String, u64, Value)>,
    notifications: Vec<String>,
}

type Handler = Arc<dyn Fn(&JsonRpcRequest) -> Option<JsonRpcResponse> + Send + Sync>;

struct DuplexTransport {
    requests: Sender<DuplexMessage>,
    responses: Receiver<JsonRpcResponse>,
}

impl McpTransport for DuplexTransport {
    fn roundtrip(
        &mut self,
        request: &JsonRpcRequest,
        timeout: Duration,
    ) -> Result<JsonRpcResponse, McpError> {
        self.requests
            .send(DuplexMessage::Request(request.clone()))
            .map_err(|_| McpError::TransportClosed)?;

        match self.responses.recv_timeout(timeout) {
            Ok(response) => Ok(response),
            Err(RecvTimeoutError::Timeout) => Err(McpError::Timeout {
                operation: request.method.clone(),
                timeout_ms: timeout_millis(timeout),
            }),
            Err(RecvTimeoutError::Disconnected) => Err(McpError::TransportClosed),
        }
    }

    fn notify(
        &mut self,
        notification: &JsonRpcNotification,
        _timeout: Duration,
    ) -> Result<(), McpError> {
        self.requests
            .send(DuplexMessage::Notification(notification.clone()))
            .map_err(|_| McpError::TransportClosed)
    }
}

fn spawn_duplex(handler: Handler) -> (DuplexTransport, Arc<Mutex<ServerLog>>, JoinHandle<()>) {
    let (request_sender, request_receiver) = mpsc::channel();
    let (response_sender, response_receiver) = mpsc::channel();
    let log = Arc::new(Mutex::new(ServerLog::default()));
    let server_log = Arc::clone(&log);

    let join = thread::spawn(move || {
        while let Ok(message) = request_receiver.recv() {
            match message {
                DuplexMessage::Request(request) => {
                    server_log.lock().unwrap().requests.push((
                        request.method.clone(),
                        request.id,
                        request.params.clone(),
                    ));
                    if let Some(response) = handler(&request) {
                        let _ = response_sender.send(response);
                    }
                }
                DuplexMessage::Notification(notification) => {
                    server_log
                        .lock()
                        .unwrap()
                        .notifications
                        .push(notification.method);
                }
            }
        }
    });

    (
        DuplexTransport {
            requests: request_sender,
            responses: response_receiver,
        },
        log,
        join,
    )
}

fn client_info() -> McpClientInfo {
    McpClientInfo {
        name: "witcode-p15-test".to_string(),
        version: "0.1.0".to_string(),
    }
}

fn initialize_response(id: u64) -> JsonRpcResponse {
    JsonRpcResponse::success(
        id,
        json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "memory-mock", "version": "1.2.3"}
        }),
    )
}

fn tools_list_response(id: u64) -> JsonRpcResponse {
    JsonRpcResponse::success(
        id,
        json!({
            "tools": [
                {
                    "name": "search",
                    "description": "Search the docs.",
                    "inputSchema": {"type": "object"},
                    "annotations": {"readOnlyHint": true}
                },
                {
                    "name": "fetch",
                    "inputSchema": {"type": "object"},
                    "_meta": {"witcode/outputSafetyMode": "compact"}
                }
            ]
        }),
    )
}

fn tool_call_response(id: u64) -> JsonRpcResponse {
    JsonRpcResponse::success(
        id,
        json!({"content": [{"type": "text", "text": "found"}], "isError": false}),
    )
}

// ---------------------------------------------------------------------------
// JSON-RPC framing
// ---------------------------------------------------------------------------

#[test]
fn stdio_framing_is_one_json_document_per_line() {
    let request = JsonRpcRequest::new(1, "tools/list", json!({}));
    let encoded = encode_line(&request).expect("encode line");
    assert_eq!(encoded.last(), Some(&b'\n'));
    assert_eq!(encoded.iter().filter(|byte| **byte == b'\n').count(), 1);

    let text = String::from_utf8(encoded).expect("utf8");
    let response = json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": []}}).to_string();
    let decoded = decode_line(&response).expect("decode").expect("response");
    assert_eq!(decoded.id, Some(json!(1)));
    assert!(decode_line(&text).is_err(), "a request is not a response");
}

#[test]
fn json_rpc_errors_map_to_typed_mcp_errors() {
    let transport_error = JsonRpcError::new(-32601, "method missing");
    let error = witcode_core::mcp::jsonrpc::map_rpc_error("tools/list", transport_error);
    assert!(matches!(
        error,
        McpError::MethodNotFound { ref method } if method == "tools/list"
    ));

    let params_error = witcode_core::mcp::jsonrpc::map_rpc_error(
        "tools/call",
        JsonRpcError::new(-32602, "bad params"),
    );
    assert!(matches!(params_error, McpError::Rpc { code: -32602, .. }));
}

// ---------------------------------------------------------------------------
// Client over in-memory duplex
// ---------------------------------------------------------------------------

#[test]
fn duplex_transport_covers_initialize_list_and_call() {
    let handler: Handler = Arc::new(|request| match request.method.as_str() {
        "initialize" => Some(initialize_response(request.id)),
        "tools/list" => Some(tools_list_response(request.id)),
        "tools/call" => Some(tool_call_response(request.id)),
        _ => Some(JsonRpcResponse::failure(
            request.id,
            JsonRpcError::new(-32601, "method not found"),
        )),
    });
    let (transport, log, join) = spawn_duplex(handler);
    let mut client = McpClient::new(transport).with_timeout(Duration::from_secs(1));

    let initialized = client.initialize(client_info()).expect("initialize");
    assert_eq!(initialized.protocol_version, "2024-11-05");
    assert_eq!(client.negotiated_version(), Some("2024-11-05"));
    client
        .notifications_initialized()
        .expect("notifications/initialized");

    let tools = client.list_tools().expect("tools/list");
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].name, "search");
    assert_eq!(tools[1].name, "fetch");

    let result = client
        .call_tool("search", json!({"query": "mcp"}))
        .expect("tools/call");
    assert!(!result.is_error);
    assert_eq!(result.content.len(), 1);

    let log = log.lock().unwrap();
    let methods: Vec<&str> = log
        .requests
        .iter()
        .map(|(method, _, _)| method.as_str())
        .collect();
    assert_eq!(methods, ["initialize", "tools/list", "tools/call"]);
    let ids: Vec<u64> = log.requests.iter().map(|(_, id, _)| *id).collect();
    assert_eq!(ids, [1, 2, 3], "request ids must be monotonic");
    assert_eq!(log.notifications, ["notifications/initialized"]);
    assert_eq!(
        log.requests[2].2,
        json!({"name": "search", "arguments": {"query": "mcp"}})
    );

    drop(client);
    join.join().expect("duplex server thread");
}

#[test]
fn duplex_transport_reports_protocol_and_timeout_errors() {
    let handler: Handler = Arc::new(|request| match request.method.as_str() {
        "initialize" => Some(initialize_response(request.id)),
        "tools/list" => None, // never answer -> transport timeout
        _ => Some(JsonRpcResponse::failure(
            request.id,
            JsonRpcError::new(-32601, "method not found"),
        )),
    });
    let (transport, _log, join) = spawn_duplex(handler);
    let mut client = McpClient::new(transport).with_timeout(Duration::from_millis(40));

    client.initialize(client_info()).expect("initialize");
    client.notifications_initialized().expect("initialized");

    let error = client.list_tools().expect_err("timeout expected");
    assert!(matches!(
        error,
        McpError::Timeout {
            timeout_ms: 40,
            ref operation
        } if operation == "tools/list"
    ));

    drop(client);
    join.join().expect("duplex server thread");
}

#[test]
fn method_not_found_is_reported_as_a_typed_error() {
    let handler: Handler = Arc::new(|request| match request.method.as_str() {
        "initialize" => Some(initialize_response(request.id)),
        _ => Some(JsonRpcResponse::failure(
            request.id,
            JsonRpcError::new(-32601, "missing"),
        )),
    });
    let (transport, _log, join) = spawn_duplex(handler);
    let mut client = McpClient::new(transport).with_timeout(Duration::from_secs(1));

    client.initialize(client_info()).expect("initialize");
    client.notifications_initialized().expect("initialized");
    let error = client.list_tools().expect_err("method not found");
    assert!(matches!(
        error,
        McpError::MethodNotFound { ref method } if method == "tools/list"
    ));

    drop(client);
    join.join().expect("duplex server thread");
}

// ---------------------------------------------------------------------------
// HTTP mock (tiny_http)
// ---------------------------------------------------------------------------

type HttpLog = Arc<Mutex<Vec<(String, Option<String>, Value)>>>;

struct HttpMock {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    log: HttpLog,
    join: Option<JoinHandle<()>>,
}

impl HttpMock {
    fn start() -> Self {
        let server = Server::http(("127.0.0.1", 0)).expect("bind http mock");
        let addr = server
            .server_addr()
            .to_ip()
            .expect("mock server must bind an ip address");
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));

        let thread_stop = Arc::clone(&stop);
        let thread_log = Arc::clone(&log);
        let join = thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match server.recv_timeout(Duration::from_millis(10)) {
                    Ok(Some(mut request)) => {
                        let content_type = request
                            .headers()
                            .iter()
                            .find(|header| header.field.equiv("Content-Type"))
                            .map(|header| header.value.as_str().to_string());

                        let mut body = String::new();
                        let _ = request.as_reader().read_to_string(&mut body);
                        let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);

                        let method = value["method"].as_str().unwrap_or_default().to_string();
                        thread_log.lock().unwrap().push((
                            method.clone(),
                            content_type,
                            value.clone(),
                        ));

                        if value.get("id").is_none() {
                            let _ = request.respond(Response::empty(StatusCode(202)));
                            continue;
                        }

                        if method == "tools/fail" {
                            let _ = request.respond(Response::empty(StatusCode(500)));
                            continue;
                        }

                        let id = value["id"].as_u64().unwrap_or(0);
                        let response = match method.as_str() {
                            "initialize" => initialize_response(id),
                            "tools/list" => tools_list_response(id),
                            "tools/call" => tool_call_response(id),
                            _ => JsonRpcResponse::failure(
                                id,
                                JsonRpcError::new(-32601, "method not found"),
                            ),
                        };
                        let body = serde_json::to_string(&response).expect("serialize response");
                        let _ = request.respond(
                            Response::from_string(body)
                                .with_status_code(StatusCode(200))
                                .with_header(
                                    Header::from_bytes("Content-Type", "application/json")
                                        .expect("valid header"),
                                ),
                        );
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            log,
            join: Some(join),
        }
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    fn requests(&self) -> Vec<(String, Option<String>, Value)> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for HttpMock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[test]
fn http_transport_posts_json_rpc_requests() {
    let mock = HttpMock::start();
    let transport =
        witcode_core::mcp::transport::HttpTransport::new(mock.url()).expect("http transport");
    let mut client = McpClient::new(transport).with_timeout(Duration::from_secs(2));

    let initialized = client.initialize(client_info()).expect("initialize");
    assert_eq!(initialized.protocol_version, "2024-11-05");
    client
        .notifications_initialized()
        .expect("notifications/initialized");

    let tools = client.list_tools().expect("tools/list");
    assert_eq!(tools.len(), 2);

    let result = client.call_tool("fetch", json!({})).expect("tools/call");
    assert!(!result.is_error);

    let requests = mock.requests();
    let methods: Vec<&str> = requests
        .iter()
        .map(|(method, _, _)| method.as_str())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call"
        ]
    );
    for (method, content_type, _) in &requests {
        assert_eq!(
            content_type.as_deref(),
            Some("application/json"),
            "method {method} must use application/json"
        );
    }
    assert_eq!(requests[3].2["params"]["name"], json!("fetch"));
}

#[test]
fn http_transport_maps_non_2xx_status_to_a_typed_error() {
    let mock = HttpMock::start();
    let mut transport =
        witcode_core::mcp::transport::HttpTransport::new(mock.url()).expect("http transport");
    let request = JsonRpcRequest::new(1, "tools/fail", json!({}));

    let error = transport
        .roundtrip(&request, Duration::from_secs(2))
        .expect_err("500 must fail");
    assert!(matches!(
        error,
        McpError::HttpStatus { status: 500, ref url } if url.ends_with("/mcp")
    ));
}

// ---------------------------------------------------------------------------
// Projection and install confirmation
// ---------------------------------------------------------------------------

#[test]
fn projection_applies_allowed_tools_and_host_risk_metadata() {
    let list: McpListToolsResult = serde_json::from_value(json!({
        "tools": [
            {
                "name": "search",
                "description": "Search the docs.",
                "inputSchema": {"type": "object"},
                "annotations": {"readOnlyHint": true, "destructiveHint": false},
                "_meta": {"witcode/outputSafetyMode": "compact"}
            },
            {
                "name": "fetch",
                "inputSchema": {"type": "object"}
            }
        ]
    }))
    .expect("tools/list result");

    let projections =
        project_server_tools("docs", &list.tools, &["search".to_string()]).expect("projection");
    assert_eq!(projections.len(), 1);
    let projection = &projections[0];

    assert_eq!(projection.exposed_name, "mcp:docs:search");
    assert_eq!(projection.declaration.name, "mcp:docs:search");
    assert_eq!(projection.declaration.risk_level, RiskLevel::Medium);
    assert_eq!(
        projection.declaration.side_effect_scope,
        SideEffectScope::Workspace
    );
    assert!(projection.declaration.always_ask);
    assert!(!projection.declaration.read_only);
    assert!(!projection.declaration.destructive);
    assert_eq!(projection.declaration.output_safety, OutputSafety::Compact);
    assert_eq!(
        projection.annotations.as_ref().unwrap()["readOnlyHint"],
        json!(true),
        "annotations stay display-only"
    );
}

#[test]
fn projection_conflicts_reject_the_whole_batch_and_catalog_is_atomic() {
    fn raw_tool(name: &str) -> witcode_core::mcp::types::McpTool {
        serde_json::from_value(json!({
            "name": name,
            "inputSchema": {"type": "object"}
        }))
        .expect("tool")
    }

    let duplicate = vec![raw_tool("search"), raw_tool("search")];

    let error = project_server_tools("docs", &duplicate, &[])
        .expect_err("duplicate names must reject the batch");
    assert!(matches!(error, McpError::ToolNameConflict { .. }));

    let mut catalog = McpToolCatalog::new();
    let first = project_server_tools("docs", &duplicate[..1], &[]).expect("project");
    catalog.register(first).expect("register first");

    let conflicting = [
        project_server_tools("docs", &duplicate[..1], &[]).expect("project"),
        project_server_tools("other", &duplicate[..1], &[]).expect("project"),
    ]
    .concat();
    assert!(catalog.register(conflicting).is_err());
    assert_eq!(catalog.len(), 1, "failed batch must not partially register");
}

#[test]
fn install_confirm_and_env_key_only_records() {
    let decl: McpServerDecl = serde_json::from_value(json!({
        "id": "docs",
        "name": "Docs",
        "transport": {
            "type": "stdio",
            "command": "node",
            "args": ["server.js"],
            "env_keys": ["DOCS_TOKEN"]
        },
        "allowed_tools": ["search"],
        "declaration_digest": "sha256:abc"
    }))
    .expect("decl");

    let mut registry = McpInstallRegistry::new();
    let installed = registry
        .install(McpInstallRequest { decl })
        .expect("install");
    assert_eq!(installed.state, McpInstallState::Pending);
    assert_eq!(
        installed.env_sources.get("DOCS_TOKEN").map(String::as_str),
        Some("host-env")
    );
    assert!(!serde_json::to_string(&installed)
        .expect("serialize")
        .contains('='));

    assert!(matches!(
        registry.confirm("docs", McpGrants { mcp: false }),
        Err(McpError::GrantRequired { .. })
    ));
    let confirmed = registry
        .confirm("docs", McpGrants { mcp: true })
        .expect("confirm");
    assert_eq!(confirmed.state, McpInstallState::Confirmed);

    let error = prepare_stdio_startup(&confirmed, false).expect_err("no sandbox");
    assert!(matches!(error, McpError::Unavailable { .. }));
    let startup = prepare_stdio_startup(&confirmed, true).expect("startup plan");
    assert_eq!(
        startup.env_keys.first().map(String::as_str),
        Some("DOCS_TOKEN")
    );

    registry.remove("docs").expect("remove");
    assert!(registry.get("docs").is_none());
}

#[test]
fn transport_decl_kind_is_stable() {
    let stdio = McpTransportDecl::Stdio {
        command: "node".to_string(),
        args: Vec::new(),
        env_keys: Vec::new(),
    };
    assert_eq!(stdio.kind(), "stdio");
    let http = McpTransportDecl::Http {
        url: "http://127.0.0.1:1/mcp".to_string(),
    };
    assert_eq!(http.kind(), "http");
}

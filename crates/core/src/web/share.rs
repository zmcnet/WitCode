//! Read-only share server lifecycle and HTTP routing.

use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::session::paths::is_valid_session_id;

use super::assets::ShareAssets;
use super::page::{render_session_html, render_session_json, EXECUTION_LOCATION};

/// Bytes in a share token. The token is hex-encoded in the URL (64 chars).
pub const SHARE_TOKEN_BYTES: usize = 32;

/// Maximum number of messages rendered in one share page/JSON payload.
///
/// The share is a review surface, not an export: very long sessions are
/// truncated from the front so the most recent messages stay visible.
pub const SHARE_MAX_MESSAGES: usize = 2_000;

/// One rendered chat message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareMessage {
    /// `user`, `assistant` or `tool`.
    pub role: String,
    /// Plain-text body (never interpreted as HTML/Markdown).
    pub content: String,
}

impl ShareMessage {
    /// Builds one message row.
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
        }
    }
}

/// Immutable session snapshot served by a [`ReadOnlyShare`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareContent {
    /// Session id (also part of every URL).
    pub session_id: String,
    /// Human-readable session title.
    pub title: String,
    /// Workspace path recorded for the session.
    pub workspace: String,
    /// Projection status (`idle`, `running`, `closed`).
    pub status: String,
    /// Highest event sequence included in the snapshot.
    pub last_seq: u64,
    /// Messages in projection order.
    pub messages: Vec<ShareMessage>,
}

impl ShareContent {
    /// Builds a snapshot, truncating messages to [`SHARE_MAX_MESSAGES`].
    pub fn new(
        session_id: impl Into<String>,
        title: impl Into<String>,
        workspace: impl Into<String>,
        status: impl Into<String>,
        last_seq: u64,
        mut messages: Vec<ShareMessage>,
    ) -> Self {
        if messages.len() > SHARE_MAX_MESSAGES {
            let excess = messages.len() - SHARE_MAX_MESSAGES;
            messages.drain(0..excess);
        }
        Self {
            session_id: session_id.into(),
            title: title.into(),
            workspace: workspace.into(),
            status: status.into(),
            last_seq,
            messages,
        }
    }
}

/// Public information returned by `web_share_start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareInfo {
    /// Page URL (`http://127.0.0.1:<port>/share/<token>/<session_id>/`).
    pub url: String,
    /// Random 32-byte token, hex encoded.
    pub token: String,
    /// Bound TCP port on the loopback interface.
    pub port: u16,
}

/// Snapshot returned by `web_share_status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareStatus {
    /// Whether a share server currently runs.
    pub running: bool,
    /// Page URL while running.
    pub url: Option<String>,
    /// Token while running.
    pub token: Option<String>,
    /// Port while running.
    pub port: Option<u16>,
    /// Session id while running.
    pub session_id: Option<String>,
    /// Execution location label (always read-only, local).
    pub execution_location: String,
}

/// Errors returned while starting a share.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ShareError {
    /// A share is already running; stop it first.
    #[error("已有分享在运行：{url}（请先停止）")]
    AlreadyRunning {
        /// URL of the running share.
        url: String,
    },
    /// The loopback listener could not be created.
    #[error("无法绑定本地端口：{0}")]
    Bind(String),
    /// The session id is not a canonical UUID.
    #[error("无效的会话 id：{0}")]
    InvalidSession(String),
}

struct RunningShare {
    info: ShareInfo,
    session_id: String,
    stop: Arc<AtomicBool>,
    /// `None` once shutdown has dropped the last handle. tiny_http keeps the
    /// listener in a detached accept thread, so an explicit drop (rather than
    /// waiting for `RunningShare` to be dropped) documents and controls when
    /// the close flag is set.
    server: Option<Arc<Server>>,
    thread: Option<JoinHandle<()>>,
}

impl RunningShare {
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake `recv_timeout`; the loop also checks `stop` on every wakeup.
        if let Some(server) = self.server.as_ref() {
            server.unblock();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(server) = self.server.take() {
            let port = self.info.port;
            // `Server::drop` sets tiny_http's close flag and self-connects to
            // wake the accept thread. The thread closes the listener
            // asynchronously, so wait briefly until a connect is refused.
            drop(server);
            let _ = wait_until_refused(port, Duration::from_millis(500));
        }
    }
}

/// Singleton localhost read-only share server.
#[derive(Default)]
pub struct ReadOnlyShare {
    inner: Mutex<Option<RunningShare>>,
}

impl ReadOnlyShare {
    /// Creates a stopped share holder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts serving `content` on `127.0.0.1:0`.
    ///
    /// The built Web client is discovered from [`ShareAssets::discover`]; when
    /// no valid build exists the legacy self-contained page is served.
    ///
    /// Fails with [`ShareError::AlreadyRunning`] when a share is already
    /// running; call [`Self::stop`] first.
    pub fn start(&self, content: ShareContent) -> Result<ShareInfo, ShareError> {
        if !is_valid_session_id(&content.session_id) {
            return Err(ShareError::InvalidSession(content.session_id));
        }
        self.start_with_assets(content, ShareAssets::discover())
    }

    /// Starts serving `content` with an explicit asset set.
    ///
    /// `None` pins the legacy HTML page (used by tests and as the fail-safe
    /// path when no frontend build is available).
    pub fn start_with_assets(
        &self,
        content: ShareContent,
        assets: Option<ShareAssets>,
    ) -> Result<ShareInfo, ShareError> {
        if !is_valid_session_id(&content.session_id) {
            return Err(ShareError::InvalidSession(content.session_id));
        }
        let mut slot = lock(&self.inner);
        if let Some(running) = slot.as_ref() {
            return Err(ShareError::AlreadyRunning {
                url: running.info.url.clone(),
            });
        }

        let token = random_token();
        let server = Server::http("127.0.0.1:0")
            .map_err(|err| ShareError::Bind(err.to_string()))
            .map(Arc::new)?;
        let port = server
            .server_addr()
            .to_ip()
            .map(|addr| addr.port())
            .ok_or_else(|| ShareError::Bind("loopback listener has no IP address".to_owned()))?;
        let url = share_url(port, &token, &content.session_id);
        let info = ShareInfo {
            url: url.clone(),
            token: token.clone(),
            port,
        };

        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            let server = Arc::clone(&server);
            let token = token.clone();
            let content = content.clone();
            thread::Builder::new()
                .name("witcode-web-share".to_owned())
                .spawn(move || serve(server, token, content, assets, stop))
                .map_err(|err| ShareError::Bind(format!("无法启动分享线程：{err}")))?
        };

        *slot = Some(RunningShare {
            info: info.clone(),
            session_id: content.session_id.clone(),
            stop,
            server: Some(server),
            thread: Some(thread),
        });
        Ok(info)
    }

    /// Stops the running share (idempotent). Returns whether one was stopped.
    pub fn stop(&self) -> bool {
        let running = lock(&self.inner).take();
        match running {
            Some(mut running) => {
                running.shutdown();
                true
            }
            None => false,
        }
    }

    /// Current share status.
    pub fn status(&self) -> ShareStatus {
        let slot = lock(&self.inner);
        match slot.as_ref() {
            Some(running) => ShareStatus {
                running: true,
                url: Some(running.info.url.clone()),
                token: Some(running.info.token.clone()),
                port: Some(running.info.port),
                session_id: Some(running.session_id.clone()),
                execution_location: EXECUTION_LOCATION.to_owned(),
            },
            None => ShareStatus {
                running: false,
                url: None,
                token: None,
                port: None,
                session_id: None,
                execution_location: EXECUTION_LOCATION.to_owned(),
            },
        }
    }
}

impl Drop for ReadOnlyShare {
    fn drop(&mut self) {
        if let Some(mut running) = lock(&self.inner).take() {
            running.shutdown();
        }
    }
}

fn share_url(port: u16, token: &str, session_id: &str) -> String {
    format!("http://127.0.0.1:{port}/share/{token}/{session_id}/")
}

/// Polls the loopback port until a connect is refused.
///
/// tiny_http closes its listener on a detached accept thread, so right after
/// `Server::drop` a connect can still be accepted for a short window. A
/// successful probe connection is closed and retried. Returns `true` when the
/// port stopped accepting before `timeout`; `false` means the wait expired (the
/// share itself is still logically stopped).
fn wait_until_refused(port: u16, timeout: Duration) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect_timeout(&addr, Duration::from_millis(50)) {
            Ok(stream) => drop(stream),
            // Windows may report a closed loopback port as `TimedOut` rather
            // than `ConnectionRefused`; any failed connect means this listener
            // is not accepting. The share is already logically stopped.
            Err(_) => return true,
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn serve(
    server: Arc<Server>,
    token: String,
    content: ShareContent,
    assets: Option<ShareAssets>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::SeqCst) {
        match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(request)) => respond(request, &token, &content, assets.as_ref()),
            Ok(None) => {}
            // `unblock` surfaces as an error; any accept error ends the loop.
            Err(_) => break,
        }
    }
}

/// CSP for the legacy, script-free page.
const LEGACY_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

/// CSP for the built client: same-origin module/style assets only.
const SPA_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
     img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'none'";

/// CSP for JSON and plain-text responses.
const DATA_CSP: &str = "default-src 'none'; base-uri 'none'; form-action 'none'";

fn respond(request: Request, token: &str, content: &ShareContent, assets: Option<&ShareAssets>) {
    let method_ok = request.method() == &Method::Get;
    let route = route(request.url(), token, &content.session_id);

    // The built client references `./assets/...`. A slash-free page URL would
    // resolve those against the parent segment, so canonicalise it before the
    // browser loads the document. The legacy page keeps its old 200 behaviour.
    if method_ok && route == Route::Page && assets.is_some() {
        let url = request.url();
        let (path, query) = url
            .split_once('?')
            .map_or((url, ""), |(path, query)| (path, query));
        if !path.ends_with('/') && !path.ends_with("/web.html") {
            let location = if query.is_empty() {
                format!("{path}/")
            } else {
                format!("{path}/?{query}")
            };
            let mut response = Response::empty(StatusCode(308));
            for header in [
                ("Location", location.as_str()),
                ("Cache-Control", "no-store"),
                ("X-Content-Type-Options", "nosniff"),
                ("Content-Security-Policy", DATA_CSP),
                ("Referrer-Policy", "no-referrer"),
                ("Connection", "close"),
            ] {
                if let Ok(header) = Header::from_bytes(header.0.as_bytes(), header.1.as_bytes()) {
                    response.add_header(header);
                }
            }
            let _ = request.respond(response);
            return;
        }
    }

    let (status, content_type, body, csp) = match (method_ok, route) {
        (false, _) => (
            StatusCode(405),
            "text/plain; charset=utf-8",
            b"405 method not allowed\n".to_vec(),
            DATA_CSP,
        ),
        (true, Route::Page) => match assets {
            Some(assets) => (
                StatusCode(200),
                "text/html; charset=utf-8",
                assets.index_html().as_bytes().to_vec(),
                SPA_CSP,
            ),
            None => (
                StatusCode(200),
                "text/html; charset=utf-8",
                render_session_html(content).into_bytes(),
                LEGACY_CSP,
            ),
        },
        (true, Route::Api) => (
            StatusCode(200),
            "application/json; charset=utf-8",
            render_session_json(content),
            DATA_CSP,
        ),
        (true, Route::Asset(name)) => match assets.and_then(|assets| assets.read_asset(&name)) {
            Some((content_type, body)) => (StatusCode(200), content_type, body, DATA_CSP),
            None => (
                StatusCode(404),
                "text/plain; charset=utf-8",
                b"404 not found\n".to_vec(),
                DATA_CSP,
            ),
        },
        (true, Route::NotFound) => (
            StatusCode(404),
            "text/plain; charset=utf-8",
            b"404 not found\n".to_vec(),
            DATA_CSP,
        ),
    };

    let mut response = Response::from_data(body).with_status_code(status);
    for header in [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Content-Security-Policy", csp),
        ("Referrer-Policy", "no-referrer"),
        ("Connection", "close"),
    ] {
        if let Ok(header) = Header::from_bytes(header.0.as_bytes(), header.1.as_bytes()) {
            response.add_header(header);
        }
    }
    let _ = request.respond(response);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    Page,
    Api,
    /// One flat file name under `/assets/`; the asset reader re-validates it.
    Asset(String),
    NotFound,
}

/// Matches `/share/<token>/<session_id>/`, `/api/session` and `/assets/<file>`.
///
/// The token is checked before the session id; both a wrong token and an
/// unknown child path are reported as [`Route::NotFound`] so request paths
/// cannot be used to probe for sessions.
fn route(url: &str, token: &str, session_id: &str) -> Route {
    let path = url.split('?').next().unwrap_or(url);
    let Some(rest) = path.strip_prefix("/share/") else {
        return Route::NotFound;
    };
    let mut parts = rest.split('/');
    let Some(candidate_token) = parts.next() else {
        return Route::NotFound;
    };
    if !secure_eq(candidate_token.as_bytes(), token.as_bytes()) {
        return Route::NotFound;
    }
    let Some(candidate_session) = parts.next() else {
        return Route::NotFound;
    };
    if candidate_session != session_id {
        return Route::NotFound;
    }
    match (parts.next(), parts.next(), parts.next()) {
        // `/share/token/session` or `/share/token/session/`
        (None, None, None) | (Some(""), None, None) => Route::Page,
        (Some("web.html"), None, None) => Route::Page,
        (Some("api"), Some("session"), None) => Route::Api,
        (Some("assets"), Some(file), None) => Route::Asset(file.to_owned()),
        _ => Route::NotFound,
    }
}

/// Compares two byte strings without an early return on the first mismatch.
fn secure_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn random_token() -> String {
    let mut bytes = [0u8; SHARE_TOKEN_BYTES];
    // getrandom failures are unrecoverable for a security token; fail loudly
    // instead of falling back to a predictable value.
    getrandom::fill(&mut bytes).expect("operating system RNG must be available");
    let mut token = String::with_capacity(SHARE_TOKEN_BYTES * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(token, "{byte:02x}");
    }
    token
}

/// Serialises a session snapshot as the `/api/session` payload.
pub(crate) fn session_payload(content: &ShareContent) -> Value {
    let mut value = serde_json::to_value(content).expect("share content is serialisable");
    if let Value::Object(object) = &mut value {
        object.insert(
            "executionLocation".to_owned(),
            Value::String(EXECUTION_LOCATION.to_owned()),
        );
    }
    value
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    use super::super::page::{escape_html, render_session_html};
    use super::*;

    fn session() -> ShareContent {
        ShareContent::new(
            "0199c0f0-0000-7000-8000-0000000000aa",
            "审查 <计划> & 截图",
            "C:/work/a&b",
            "idle",
            7,
            vec![
                ShareMessage::new("user", "请检查 <script>alert('x')</script>"),
                ShareMessage::new("assistant", "已检查 \"引号\" & 括号\n第二行"),
                ShareMessage::new("tool", "tool output"),
            ],
        )
    }

    fn request_parts(port: u16, method: &str, path: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect share server");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        )
        .expect("write request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read response");
        let text = String::from_utf8(raw).expect("utf-8 response");
        let (head, body) = text.split_once("\r\n\r\n").expect("HTTP header separator");
        let status = head
            .lines()
            .next()
            .expect("status line")
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse::<u16>()
            .expect("numeric status");
        (status, head.to_owned(), body.to_owned())
    }

    fn request(port: u16, method: &str, path: &str) -> (u16, String) {
        let (status, _, body) = request_parts(port, method, path);
        (status, body)
    }

    fn get(port: u16, path: &str) -> (u16, String) {
        request(port, "GET", path)
    }

    /// Explicitly serves the legacy page so tests do not depend on whether a
    /// frontend build happens to exist near the test executable.
    fn legacy_share(content: ShareContent) -> (ReadOnlyShare, ShareInfo) {
        let share = ReadOnlyShare::new();
        let info = share
            .start_with_assets(content, None)
            .expect("legacy share starts");
        (share, info)
    }

    fn spa_build() -> (tempfile::TempDir, ShareAssets) {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(temp.path().join("assets")).expect("assets dir");
        std::fs::write(
            temp.path().join("web.html"),
            "<!doctype html><html lang=\"zh-CN\"><head><title>WitCode 只读分享</title></head>\
             <body><div id=\"root\"></div>\
             <script type=\"module\" src=\"./assets/web-test.js\"></script></body></html>",
        )
        .expect("web.html");
        std::fs::write(
            temp.path().join("assets/web-test.js"),
            "console.log('witcode web')",
        )
        .expect("asset");
        let assets = ShareAssets::load(temp.path()).expect("assets load");
        (temp, assets)
    }

    /// Waits up to one second for the stopped listener to refuse connects.
    ///
    /// tiny_http closes its listener on a detached accept thread; an immediate
    /// single connect can still succeed for a short window. A successful probe
    /// is closed and retried instead of failing the test.
    fn assert_eventually_refused(port: u16) {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
                Ok(stream) => drop(stream),
                // Any failed connect means the old listener is not accepting;
                // only a successful connection is retried.
                Err(_) => return,
            }
            if Instant::now() >= deadline {
                panic!("stopped share still accepts connections on 127.0.0.1:{port}");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn token_is_32_random_bytes_hex_encoded() {
        let first = random_token();
        let second = random_token();
        assert_eq!(first.len(), SHARE_TOKEN_BYTES * 2);
        assert!(first.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_ne!(first, second);
        assert!(secure_eq(first.as_bytes(), first.as_bytes()));
        assert!(!secure_eq(first.as_bytes(), second.as_bytes()));
        assert!(!secure_eq(b"abc", b"abcd"));
    }

    #[test]
    fn html_escape_covers_markup_and_quotes() {
        assert_eq!(
            escape_html("<script>\"x\" & 'y'</script>"),
            "&lt;script&gt;&quot;x&quot; &amp; &#39;y&#39;&lt;/script&gt;"
        );
    }

    #[test]
    fn page_contains_no_script_or_external_reference() {
        let html = render_session_html(&session());
        assert!(!html.contains("<script"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        assert!(!html.contains("<a "));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains(EXECUTION_LOCATION));
        assert!(html.contains("审查 &lt;计划&gt; &amp; 截图"));
    }

    #[test]
    fn start_serves_escaped_html_and_json() {
        let (share, info) = legacy_share(session());
        assert_eq!(
            info.url,
            format!(
                "http://127.0.0.1:{}/share/{}/{}/",
                info.port,
                info.token,
                session().session_id
            )
        );
        assert_eq!(
            info.token,
            share.status().token.expect("status carries the token")
        );
        assert!(share.status().running);
        assert_eq!(share.status().execution_location, EXECUTION_LOCATION);

        let path = format!("/share/{}/{}/", info.token, session().session_id);
        let (status, head, body) = request_parts(info.port, "GET", &path);
        assert_eq!(status, 200);
        assert!(body.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"));
        assert!(body.contains("&quot;引号&quot; &amp; 括号"));
        assert!(!body.contains("<script>"));
        assert!(head.contains("default-src 'none'; style-src 'unsafe-inline'"));

        let (status, body) = get(info.port, &format!("{path}api/session"));
        assert_eq!(status, 200);
        let json: serde_json::Value = serde_json::from_str(&body).expect("valid JSON");
        assert_eq!(json["sessionId"], session().session_id);
        assert_eq!(json["executionLocation"], EXECUTION_LOCATION);
        assert_eq!(json["lastSeq"], 7);
        assert_eq!(json["messages"].as_array().unwrap().len(), 3);
        assert_eq!(json["messages"][0]["role"], "user");
    }

    #[test]
    fn spa_page_serves_assets_only_under_the_token() {
        let (_temp, assets) = spa_build();
        let share = ReadOnlyShare::new();
        let content = session();
        let info = share
            .start_with_assets(content.clone(), Some(assets))
            .expect("spa share starts");
        let path = format!("/share/{}/{}/", info.token, content.session_id);

        let (status, head, body) = request_parts(info.port, "GET", &path);
        assert_eq!(status, 200);
        assert!(body.contains("id=\"root\""));
        assert!(body.contains("./assets/web-test.js"));
        // The shell is data-free: no session text is baked into the document.
        assert!(!body.contains("请检查"));
        assert!(head.contains("script-src 'self'"));
        assert!(!head.contains("unsafe-eval"));
        assert!(head.contains("connect-src 'self'"));

        // `web.html` is an alias for the share page.
        let (status, body) = get(info.port, &format!("{path}web.html"));
        assert_eq!(status, 200);
        assert!(body.contains("id=\"root\""));

        // The slash-free page form canonicalises so relative ./assets resolve
        // under the session; the query (theme pin) survives the redirect.
        let slashless = format!("/share/{}/{}", info.token, content.session_id);
        let (status, head, _) = request_parts(info.port, "GET", &slashless);
        assert_eq!(status, 308);
        assert!(head
            .to_ascii_lowercase()
            .contains(&format!("location: {slashless}/")));
        let (status, head, _) = request_parts(info.port, "GET", &format!("{slashless}?theme=dark"));
        assert_eq!(status, 308);
        assert!(head
            .to_ascii_lowercase()
            .contains(&format!("location: {slashless}/?theme=dark")));

        let (status, head, body) =
            request_parts(info.port, "GET", &format!("{path}assets/web-test.js"));
        assert_eq!(status, 200);
        assert!(body.contains("console.log('witcode web')"));
        assert!(head.contains("text/javascript"));

        // Assets use the same token/session gate.
        let (status, _) = get(
            info.port,
            &format!(
                "/share/{}/assets/web-test.js",
                "0".repeat(SHARE_TOKEN_BYTES * 2)
            ),
        );
        assert_eq!(status, 404);
        let (status, _) = get(
            info.port,
            &format!(
                "/share/{}/{}/assets/web-test.js",
                "0".repeat(SHARE_TOKEN_BYTES * 2),
                content.session_id
            ),
        );
        assert_eq!(status, 404);
    }

    #[test]
    fn spa_asset_traversal_and_unknown_files_are_404() {
        let (_temp, assets) = spa_build();
        let share = ReadOnlyShare::new();
        let content = session();
        let info = share
            .start_with_assets(content.clone(), Some(assets))
            .expect("spa share starts");
        let path = format!("/share/{}/{}/", info.token, content.session_id);

        for suffix in [
            "assets/../web.html",
            "assets/%2e%2e/web.html",
            "assets/..%2fweb.html",
            "assets/",
            "assets/missing.js",
            "assets/web-test.html",
            "assets/nested/web-test.js",
        ] {
            let (status, _) = get(info.port, &format!("{path}{suffix}"));
            assert_eq!(status, 404, "must 404: {suffix}");
        }

        // A POST is rejected before the asset reader runs.
        let (status, _) = request(info.port, "POST", &format!("{path}assets/web-test.js"));
        assert_eq!(status, 405);
    }

    #[test]
    fn legacy_share_is_used_when_no_build_is_available() {
        let share = ReadOnlyShare::new();
        let info = share
            .start_with_assets(session(), None)
            .expect("legacy share starts");
        let path = format!("/share/{}/{}/", info.token, session().session_id);
        let (status, head, body) = request_parts(info.port, "GET", &path);
        assert_eq!(status, 200);
        assert!(!body.contains("<script"));
        assert!(body.contains(EXECUTION_LOCATION));
        assert!(head.contains("default-src 'none'; style-src 'unsafe-inline'"));

        // Assets are not served without a build.
        let (status, _) = get(info.port, &format!("{path}assets/web-test.js"));
        assert_eq!(status, 404);
    }

    #[test]
    fn wrong_token_session_and_routes_are_404() {
        let (_share, info) = legacy_share(session());
        let content = session();

        for path in [
            format!("/share/{}/{}/", "0".repeat(64), content.session_id),
            format!(
                "/share/{}/{}/",
                info.token, "0199c0f0-0000-7000-8000-0000000000bb"
            ),
            format!(
                "/share/{}/{}/api/session",
                "f".repeat(64),
                content.session_id
            ),
            format!("/share/{}/{}/intent", info.token, content.session_id),
            format!("/share/{}/{}/api/execute", info.token, content.session_id),
            format!("/share/{}/{}/extra", info.token, content.session_id),
            format!(
                "/share/{}/{}/assets/web-test.js",
                "f".repeat(64),
                content.session_id
            ),
            "/api/session".to_owned(),
            "/".to_owned(),
        ] {
            let (status, _) = get(info.port, &path);
            assert_eq!(status, 404, "path must 404: {path}");
        }

        // The trailing-slash-free page form remains readable.
        let (status, _) = get(
            info.port,
            &format!("/share/{}/{}", info.token, content.session_id),
        );
        assert_eq!(status, 200);
    }

    #[test]
    fn non_get_methods_are_405() {
        let (_share, info) = legacy_share(session());
        let path = format!("/share/{}/{}/", info.token, session().session_id);
        for method in ["POST", "PUT", "DELETE"] {
            let (status, _) = request(info.port, method, &path);
            assert_eq!(status, 405, "method {method}");
        }
    }

    #[test]
    fn singleton_rejects_second_start_and_stop_releases_the_port() {
        let share = ReadOnlyShare::new();
        let first = share
            .start_with_assets(session(), None)
            .expect("first share starts");
        let err = share.start_with_assets(session(), None).unwrap_err();
        assert!(matches!(err, ShareError::AlreadyRunning { .. }));

        assert!(share.stop());
        assert!(!share.status().running);
        assert!(!share.stop(), "stopping twice is idempotent");
        assert_eventually_refused(first.port);

        let second = share
            .start_with_assets(session(), None)
            .expect("restart after stop");
        assert!(share.status().running);
        assert!(second.port > 0);
        assert!(share.stop());
    }

    #[test]
    fn invalid_session_id_is_rejected_before_binding() {
        let share = ReadOnlyShare::new();
        let mut content = session();
        content.session_id = "../escape".to_owned();
        let err = share.start(content).unwrap_err();
        assert_eq!(err, ShareError::InvalidSession("../escape".to_owned()));
        assert!(!share.status().running);
    }

    #[test]
    fn oversized_message_lists_keep_the_most_recent_messages() {
        let messages: Vec<ShareMessage> = (0..SHARE_MAX_MESSAGES + 5)
            .map(|index| ShareMessage::new("user", format!("m{index}")))
            .collect();
        let content = ShareContent::new("id", "t", "w", "idle", 0, messages);
        assert_eq!(content.messages.len(), SHARE_MAX_MESSAGES);
        assert_eq!(content.messages[0].content, "m5");
    }

    /// End-to-end check against the real multi-page Vite output.
    ///
    /// Ignored by default because it depends on a frontend build; the P19 web
    /// acceptance should run `npm --prefix ui run build` first and then this
    /// test with `--ignored`.
    #[test]
    #[ignore = "requires `npm --prefix ui run build`"]
    fn real_vite_build_is_served_with_its_hashed_assets() {
        let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
        let assets = ShareAssets::load(&dist).expect("run `npm --prefix ui run build` first");
        let share = ReadOnlyShare::new();
        let content = session();
        let info = share
            .start_with_assets(content.clone(), Some(assets))
            .expect("real build share starts");
        let path = format!("/share/{}/{}/", info.token, content.session_id);

        let (status, head, body) = request_parts(info.port, "GET", &path);
        assert_eq!(status, 200);
        assert!(body.contains("id=\"root\""));
        assert!(head.contains("script-src 'self'"));
        let asset = body
            .split("src=\"./assets/")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("web.html references a hashed script");
        assert!(!asset.is_empty());

        let (status, head, body) =
            request_parts(info.port, "GET", &format!("{path}assets/{asset}"));
        assert_eq!(status, 200);
        assert!(head.contains("text/javascript"));
        assert!(!body.is_empty());
        assert!(share.status().running);
    }
}

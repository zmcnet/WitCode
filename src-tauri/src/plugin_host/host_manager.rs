//! P17-B executable plugin host manager.
//!
//! Contract: `data/decisions/0019-p17-plugin-isolation.md` §1–§6, §9-B.
//!
//! This module owns the host-facing half of the split with `core/plugin_host`
//! (P17-A):
//!
//! - the installed `plugin.json` decides whether a plugin is executable
//!   (`extension.main`) or declarative (P15 in-process loader);
//! - executable plugins start only after the installed record passes the
//!   enabled / workspace-trust / consent activation gate;
//! - the child process must come from a sandbox transport factory. On Windows
//!   it is launched through `ExecutionWorld::spawn_streaming` (AppContainer
//!   read-only path); unsupported platforms fail closed with `Unavailable`.
//!   This host never spawns an executable plugin through `std::process`;
//! - the child runs with `cwd = plugin directory`, a minimal environment
//!   (`PATH` plus `WITCODE_PLUGIN_ID`, no host secrets) and stdio dedicated to
//!   the line protocol; stderr stays in a bounded ring and is recorded in the
//!   P15 audit log without content;
//! - a transport failure marks the host `Crashed`, fails the in-flight call,
//!   auto-disables the plugin and keeps the session untouched;
//! - `plugin_host_call` routes host capabilities through the P15
//!   `CapabilityGateway` (closed table → schema → grant → audit) and forwards
//!   plugin-defined capabilities to the A host after the same activation gate.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use witcode_core::events::EventRegistry;
use witcode_core::plugin::audit::{AuditOutcome, PluginAuditEntry};
use witcode_core::plugin::gateway::CapabilityGateway;
use witcode_core::plugin::grants::{GrantLevel, PluginGrants};
use witcode_core::plugin_host::executable::{validate_executable_entry, ExecutableEntry};
use witcode_core::plugin_host::transport::PluginTransport;
use witcode_core::plugin_host::{HostError, HostState, PluginHost, PluginTrustTier};
use witcode_core::plugin_market::{InstalledPlugin, PluginInstaller};
use witcode_sandbox::{ExecutionWorld, SandboxChild, SandboxError, SandboxMode, SandboxPolicy};
#[cfg(windows)]
use witcode_sandbox::{SandboxProvider, WindowsSandboxProvider};

use super::PluginEventSink;

/// Cap of one stderr line retained by the in-memory ring.
#[allow(dead_code)]
const MAX_STDERR_LINE_BYTES: usize = 512;
/// Number of stderr lines retained per host session.
#[allow(dead_code)]
const STDERR_RING_LINES: usize = 32;
/// Total bytes retained per stderr ring.
#[allow(dead_code)]
const STDERR_RING_BYTES: usize = 8 * 1024;
/// Monitor cadence; also the worst-case extra latency a call sees while the
/// idle monitor owns the host lock.
const MONITOR_POLL: Duration = Duration::from_millis(50);

/// Human-readable reason used when the current platform has no streaming
/// sandbox backend (non-Windows builds).
#[allow(dead_code)]
pub(crate) const SANDBOX_UNAVAILABLE_REASON: &str =
    "当前平台没有可用的流式沙箱后端（仅 Windows 支持 ExecutionWorld::spawn_streaming），拒绝在宿主进程启动可执行插件";

/// One host view for the plugin isolation panel.
///
/// Fields are camelCase because the Tauri layer returns this struct directly.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginHostStatusView {
    /// Plugin id.
    pub plugin_id: String,
    /// `executable_sandboxed` / `declarative_in_process`.
    #[serde(rename = "tier")]
    pub trust_tier: String,
    /// Whether the installed manifest declares `extension.main`.
    pub executable: bool,
    /// `stopped` / `starting` / `ready` / `crashed` / `unavailable`.
    pub state: String,
    /// Human-readable isolation description.
    pub isolation: String,
    /// Last crash timestamp (RFC3339), independent of the current state.
    pub last_crash_at: Option<String>,
    /// Last crash details.
    pub last_crash: Option<HostCrashView>,
    /// Exit code of the most recent host process.
    #[serde(rename = "exitCode")]
    pub last_exit_code: Option<i32>,
    /// Capabilities advertised by the plugin at `initialize`.
    pub capabilities: Vec<String>,
    /// Sandbox backend id, `in_process` for declarative plugins or
    /// `unavailable` when no sandbox transport exists.
    pub sandbox: Option<String>,
    /// In-flight host requests.
    pub pending_calls: usize,
    /// Active host subscriptions.
    pub subscriptions: usize,
    /// Last start/lifecycle error, for retryable UI display.
    pub last_error: Option<String>,
}

/// Crash details surfaced to the isolation panel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostCrashView {
    /// Crash timestamp (RFC3339).
    pub at: String,
    /// Transport/protocol failure reason.
    pub reason: String,
    /// Process exit code when the transport reported one.
    pub exit_code: Option<i32>,
}

/// One validated executable plugin launch request.
///
/// The sandbox transport factory receives exactly the argv, cwd and
/// environment the plugin must run with. It must create the process through
/// the sandbox provider; it must not fall back to a host spawn.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct HostLaunchSpec {
    /// Plugin id (`manifest.name`).
    pub plugin_id: String,
    /// Canonical plugin directory; the process working directory.
    pub plugin_dir: PathBuf,
    /// Canonical entry path inside the plugin directory.
    pub main: PathBuf,
    /// Entry path as declared in `extension.main`.
    pub main_relative: String,
    /// `extension.host.args`, in declaration order.
    pub args: Vec<String>,
    /// Arguments passed to the sandbox launcher (interpreter plus entry).
    pub argv: Vec<String>,
    /// Minimal allowlisted environment, never host secrets.
    pub env: Vec<(String, String)>,
}

impl HostLaunchSpec {
    pub(crate) fn from_entry(entry: &ExecutableEntry, env: Vec<(String, String)>) -> Self {
        let mut argv = Vec::with_capacity(entry.args.len() + 1);
        if is_script_entry(&entry.main) {
            // The fixture and common Node plugins ship a `.mjs`/`.js` entry.
            // Resolve node from the host PATH so CreateProcess does not depend
            // on its own search rules inside a restricted token.
            argv.push(script_interpreter());
            // AppContainer cannot lstat the drive root, so Node's default
            // realpathSync(main) fails with EPERM. Preserve the main module's
            // path instead; relative imports still resolve from cwd.
            argv.push("--preserve-symlinks-main".to_owned());
            argv.push(entry.main_relative.clone());
        } else {
            argv.push(entry.main.display().to_string());
        }
        argv.extend(entry.args.iter().cloned());
        Self {
            plugin_id: entry.plugin_id.clone(),
            plugin_dir: entry.plugin_dir.clone(),
            main: entry.main.clone(),
            main_relative: entry.main_relative.clone(),
            args: entry.args.clone(),
            argv,
            env,
        }
    }
}

fn script_interpreter() -> String {
    #[cfg(windows)]
    {
        if let Some(path) = std::env::var_os("PATH") {
            for directory in std::env::split_paths(&path) {
                let candidate = directory.join("node.exe");
                if candidate.is_file() {
                    return candidate.display().to_string();
                }
            }
        }
        "node.exe".to_owned()
    }
    #[cfg(not(windows))]
    {
        "node".to_owned()
    }
}

fn is_script_entry(main: &Path) -> bool {
    matches!(
        main.extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("js" | "mjs" | "cjs")
    )
}

/// Per-session transport control channel shared with the factory.
///
/// The factory (or its reader thread) records the process exit code and the
/// stderr tail here; the host manager reads them for status and audit without
/// ever placing stderr content in an event payload.
#[derive(Debug, Default)]
pub(crate) struct TransportControl {
    exit_code: Mutex<Option<i32>>,
    stderr: Mutex<StderrRing>,
}

#[allow(dead_code)]
impl TransportControl {
    /// Creates an empty control channel.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Records the child exit code.
    pub(crate) fn set_exit_code(&self, code: i32) {
        *lock(&self.exit_code) = Some(code);
    }

    /// Last recorded child exit code.
    pub(crate) fn exit_code(&self) -> Option<i32> {
        *lock(&self.exit_code)
    }

    /// Appends one stderr line (truncated), retaining a bounded tail.
    pub(crate) fn push_stderr(&self, line: impl AsRef<str>) {
        lock(&self.stderr).push(line.as_ref());
    }

    /// Number of stderr bytes currently retained.
    pub(crate) fn stderr_bytes(&self) -> usize {
        lock(&self.stderr).bytes
    }

    /// Retained stderr ring, for crash bookkeeping only.
    pub(crate) fn stderr_tail(&self) -> Vec<String> {
        lock(&self.stderr).lines.iter().cloned().collect()
    }
}

#[allow(dead_code)]
#[derive(Debug, Default)]
struct StderrRing {
    lines: VecDeque<String>,
    bytes: usize,
}

#[allow(dead_code)]
impl StderrRing {
    fn push(&mut self, line: &str) {
        let mut text = line.trim_end_matches(['\r', '\n']).to_owned();
        if text.len() > MAX_STDERR_LINE_BYTES {
            let mut end = MAX_STDERR_LINE_BYTES;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        if text.is_empty() {
            return;
        }
        self.bytes += text.len();
        self.lines.push_back(text);
        while self.lines.len() > STDERR_RING_LINES || self.bytes > STDERR_RING_BYTES {
            if let Some(removed) = self.lines.pop_front() {
                self.bytes = self.bytes.saturating_sub(removed.len());
            } else {
                break;
            }
        }
    }
}

/// A launched transport plus its exit-code/stderr side channel.
pub(crate) struct HostTransportBundle {
    /// Protocol transport moved into [`PluginHost`].
    pub transport: Box<dyn PluginTransport>,
    /// Exit code / stderr bookkeeping kept by the manager.
    pub control: Arc<TransportControl>,
}

/// Sandbox transport factory seam.
///
/// Implementations must build the child through
/// `ExecutionWorld`/`SandboxProvider`. When no backend is available they report
/// `Unavailable` and the manager passes `None` to [`PluginHost::start`] so
/// fail-closed state and event emission stay in the A host.
pub(crate) trait HostTransportFactory: Send + Sync {
    /// Stable backend id shown in the isolation view.
    fn backend_id(&self) -> &str;

    /// `Some(reason)` when this factory cannot launch anything.
    fn unavailable_reason(&self) -> Option<&str> {
        None
    }

    /// Launches one sandboxed plugin transport.
    ///
    /// The implementation must:
    ///
    /// - create the child through `ExecutionWorld`/`SandboxProvider` (no
    ///   `std::process` host fallback when confinement is unavailable);
    /// - use `spec.plugin_dir` as cwd and exactly `spec.env` as the child
    ///   environment;
    /// - dedicate stdin/stdout to newline-delimited JSON-RPC and pump stderr
    ///   into `TransportControl::push_stderr` (bounded ring, no event body);
    /// - record the exit code in the returned control channel.
    fn launch(&self, spec: &HostLaunchSpec) -> Result<HostTransportBundle, HostError>;
}

/// Real sandbox transport factory.
///
/// The Windows provider is created lazily on the first launch so runtimes that
/// never start an executable plugin do not probe the sandbox at startup. The
/// factory only exposes a confined `ExecutionWorld`; it never falls back to a
/// host spawn.
pub(crate) struct SandboxTransportFactory {
    data_root: PathBuf,
    world: Mutex<Option<Arc<ExecutionWorld>>>,
    reason: Option<String>,
}

impl SandboxTransportFactory {
    /// Builds the factory rooted at the desktop data directory.
    pub(crate) fn new(data_root: &Path) -> Self {
        Self {
            data_root: data_root.to_path_buf(),
            world: Mutex::new(None),
            #[cfg(windows)]
            reason: None,
            #[cfg(not(windows))]
            reason: Some(SANDBOX_UNAVAILABLE_REASON.to_owned()),
        }
    }

    fn world(&self) -> Result<Arc<ExecutionWorld>, String> {
        let mut slot = lock(&self.world);
        if let Some(world) = slot.as_ref() {
            return Ok(Arc::clone(world));
        }

        #[cfg(windows)]
        {
            let provider = WindowsSandboxProvider::with_data_dir(self.data_root.join("sandbox"));
            let capabilities = provider.capabilities().clone();
            if !capabilities.write_isolation {
                return Err(format!(
                    "Windows sandbox unavailable: {}",
                    if capabilities.degraded_reasons.is_empty() {
                        "write isolation probe failed".to_owned()
                    } else {
                        capabilities.degraded_reasons.join("; ")
                    }
                ));
            }
            let world = Arc::new(ExecutionWorld::new(Arc::new(provider)));
            *slot = Some(Arc::clone(&world));
            Ok(world)
        }
        #[cfg(not(windows))]
        {
            Err(SANDBOX_UNAVAILABLE_REASON.to_owned())
        }
    }
}

impl HostTransportFactory for SandboxTransportFactory {
    fn backend_id(&self) -> &str {
        if self.reason.is_some() {
            "unavailable"
        } else {
            "windows-appcontainer-restricted-token"
        }
    }

    fn unavailable_reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    fn launch(&self, spec: &HostLaunchSpec) -> Result<HostTransportBundle, HostError> {
        let world = self
            .world()
            .map_err(|reason| HostError::Unavailable { reason })?;
        // Plugin hosts run read-only: the child may read its own directory but
        // cannot modify it or the host workspace. This uses the AppContainer
        // path, which also initializes modern runtimes (Node) reliably; the
        // workspace-write restricted-token path is retained for batch tools
        // but currently fails Node DLL initialization with 0xC0000142.
        let policy = SandboxPolicy::new(SandboxMode::ReadOnly, &spec.plugin_dir);
        let child = world
            .spawn_streaming(&spec.argv, &policy, &spec.plugin_dir, &spec.env)
            .map_err(map_sandbox_error)?;
        let control = Arc::new(TransportControl::new());
        let transport = PipePluginTransport::new(child, Arc::clone(&control))
            .map_err(|error| HostError::transport(format!("pipe setup failed: {error}")))?;
        Ok(HostTransportBundle {
            transport: Box::new(transport),
            control,
        })
    }
}

fn map_sandbox_error(error: SandboxError) -> HostError {
    match error {
        SandboxError::Unavailable { reasons, .. } => HostError::Unavailable {
            reason: reasons.join("; "),
        },
        SandboxError::PolicyViolation { reason } => HostError::Unavailable { reason },
        other => HostError::transport(other.to_string()),
    }
}

/// Line-oriented [`PluginTransport`] over a live sandbox child.
struct PipePluginTransport {
    stdin: witcode_sandbox::SandboxStdin,
    lines: mpsc::Receiver<Result<String, HostError>>,
    child: SandboxChild,
    control: Arc<TransportControl>,
    stdout_thread: Option<thread::JoinHandle<()>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
    terminated: bool,
}

impl PipePluginTransport {
    fn new(child: SandboxChild, control: Arc<TransportControl>) -> std::io::Result<Self> {
        let stdin = child.stdin.try_clone()?;
        let stdout = child.stdout.try_clone()?;
        let stderr = child.stderr.try_clone()?;

        let (sender, lines) = mpsc::channel();
        let stdout_thread = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let text = line.trim_end_matches(['\r', '\n']).to_owned();
                        if sender.send(Ok(text)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Err(HostError::transport(format!(
                            "plugin stdout read failed: {error}"
                        ))));
                        break;
                    }
                }
            }
        });

        let stderr_control = Arc::clone(&control);
        let stderr_thread = thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => stderr_control.push_stderr(&line),
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            stdin,
            lines,
            child,
            control,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
            terminated: false,
        })
    }

    fn record_exit(&mut self) {
        if let Ok(Some(code)) = self.child.try_wait() {
            self.control.set_exit_code(code);
        }
    }

    fn reap_after_eof(&mut self) {
        self.record_exit();
        if self.control.exit_code().is_none() {
            // stdout closed but the process may still be finishing. Give it a
            // short grace period; a still-running orphan is killed.
            if let Ok(Some(code)) = self.child.wait(Duration::from_millis(500)) {
                self.control.set_exit_code(code);
            }
        }
    }
}

impl PluginTransport for PipePluginTransport {
    fn send(&mut self, line: &str, _timeout: Duration) -> Result<(), HostError> {
        if self.terminated {
            return Err(HostError::TransportClosed);
        }
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|error| HostError::transport(format!("plugin stdin write failed: {error}")))
    }

    fn recv(&mut self, timeout: Duration) -> Result<String, HostError> {
        if self.terminated {
            return Err(HostError::TransportClosed);
        }
        match self.lines.recv_timeout(timeout) {
            Ok(Ok(line)) => Ok(line),
            Ok(Err(error)) => {
                self.record_exit();
                Err(error)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Err(HostError::timeout("receive", timeout)),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.reap_after_eof();
                Err(HostError::TransportClosed)
            }
        }
    }

    fn terminate(&mut self) -> Result<(), HostError> {
        if self.terminated {
            return Ok(());
        }
        self.terminated = true;
        let _ = self.child.kill();
        self.record_exit();
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
        Ok(())
    }
}

impl Drop for PipePluginTransport {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

/// Executable plugin host lifecycle, keyed by plugin id.
pub(crate) struct HostRuntime {
    installer: Arc<PluginInstaller>,
    gateway: Arc<CapabilityGateway>,
    sink: Arc<PluginEventSink>,
    factory: Arc<dyn HostTransportFactory>,
    sessions: Mutex<HashMap<String, Arc<Mutex<HostEntry>>>>,
}

struct HostEntry {
    host: PluginHost,
    lifecycle: HostState,
    sandbox: String,
    control: Option<Arc<TransportControl>>,
    crashed_at: Option<DateTime<Utc>>,
    last_exit_code: Option<i32>,
    last_error: Option<String>,
    crash_handled: bool,
    monitor_stop: Arc<AtomicBool>,
}

impl HostEntry {
    fn starting(host: PluginHost, sandbox: String) -> Self {
        Self {
            host,
            lifecycle: HostState::Starting,
            sandbox,
            control: None,
            crashed_at: None,
            last_exit_code: None,
            last_error: None,
            crash_handled: false,
            monitor_stop: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for HostRuntime {
    fn drop(&mut self) {
        for entry in lock(&self.sessions).values() {
            let mut entry = lock(entry);
            entry.monitor_stop.store(true, Ordering::SeqCst);
            let _ = entry.host.shutdown();
        }
    }
}

impl HostRuntime {
    /// Builds the host runtime.
    pub(crate) fn new(
        installer: Arc<PluginInstaller>,
        gateway: Arc<CapabilityGateway>,
        sink: Arc<PluginEventSink>,
        factory: Arc<dyn HostTransportFactory>,
    ) -> Self {
        Self {
            installer,
            gateway,
            sink,
            factory,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    // -----------------------------------------------------------------------
    // Commands
    // -----------------------------------------------------------------------

    /// Returns the isolation view for one installed plugin.
    pub(crate) fn status(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        let record = self.installed(plugin_id)?;
        if !record.enabled || !record.trust.is_trusted() {
            // A status probe can be the first place a digest/consent change is
            // noticed; a running host must not outlive its authorization. A
            // crashed host keeps its `Crashed` view for the UI.
            let running = lock(&self.sessions).get(plugin_id).is_some_and(|entry| {
                matches!(
                    lock(entry).lifecycle,
                    HostState::Starting | HostState::Ready
                )
            });
            if running {
                self.shutdown_quiet(plugin_id);
            }
        }
        let raw_main = self.raw_main(plugin_id);
        let executable = raw_main.is_some();
        let tier = tier_for(executable);
        let entry = lock(&self.sessions).get(plugin_id).cloned();

        let mut view = PluginHostStatusView {
            plugin_id: plugin_id.to_owned(),
            trust_tier: tier.as_str().to_owned(),
            executable,
            state: HostState::Stopped.as_str().to_owned(),
            isolation: isolation_label(tier),
            last_crash_at: None,
            last_crash: None,
            last_exit_code: None,
            capabilities: Vec::new(),
            sandbox: Some(if executable {
                self.factory.backend_id().to_owned()
            } else {
                "in_process".to_owned()
            }),
            pending_calls: 0,
            subscriptions: 0,
            last_error: None,
        };

        if executable {
            if let Some(reason) = self.factory.unavailable_reason() {
                view.state = HostState::Unavailable.as_str().to_owned();
                view.sandbox = Some("unavailable".to_owned());
                view.last_error = Some(reason.to_owned());
            }
        } else {
            view.state = HostState::Stopped.as_str().to_owned();
        }

        if let Some(entry) = entry {
            let entry = lock(&entry);
            view.state = entry.lifecycle.as_str().to_owned();
            view.sandbox = Some(entry.sandbox.clone());
            view.last_exit_code = entry.last_exit_code;
            view.last_error = entry.last_error.clone();
            view.pending_calls = entry.host.pending_count();
            view.subscriptions = entry.host.subscriptions().len();
            view.capabilities = entry.host.capabilities().to_vec();
            if let Some(at) = entry.crashed_at {
                let reason = entry
                    .last_error
                    .clone()
                    .or_else(|| entry.host.last_crash().map(|crash| crash.reason.clone()))
                    .unwrap_or_else(|| "plugin host crashed".to_owned());
                view.last_crash_at = Some(at.to_rfc3339());
                view.last_crash = Some(HostCrashView {
                    at: at.to_rfc3339(),
                    reason,
                    exit_code: entry.last_exit_code,
                });
            }
        }

        Ok(view)
    }

    /// Starts one executable plugin after the activation gate.
    pub(crate) fn start(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        let record = self.installed(plugin_id)?;
        if !record.enabled {
            return Err(format!("插件 {plugin_id} 未启用；启动前请先启用并授权"));
        }
        let activation = match self.installer.activation(plugin_id) {
            Ok(activation) => activation,
            Err(error) => {
                // Disabled/trust/consent revocation also stops a host that was
                // started under the previous decision.
                self.shutdown_quiet(plugin_id);
                return Err(market_error(error));
            }
        };
        let entry = validate_executable_entry(&activation.directory, &activation.manifest)
            .map_err(host_error)?
            .ok_or_else(|| {
                format!(
                    "插件 {plugin_id} 是声明式插件（没有 extension.main），不能作为可执行插件启动"
                )
            })?;

        let grants = self.effective_grants(plugin_id, activation.grants);
        let spec = HostLaunchSpec::from_entry(&entry, host_environment(plugin_id));
        let mut host = PluginHost::for_executable(plugin_id, entry.signature_label.clone());
        let sink = Arc::clone(&self.sink);
        let installer = Arc::clone(&self.installer);
        host.set_event_hook(Arc::new(move |kind, payload| {
            if kind == EventRegistry::PLUGIN_HOST_MESSAGE {
                // Protocol `log` notifications are audit-only (decision 0019
                // §2). Keep the kind visible but strip the message body so a
                // plugin cannot smuggle content into the session log.
                audit_host_log(&installer, &payload);
                let level = payload
                    .get("level")
                    .and_then(Value::as_str)
                    .unwrap_or("log");
                sink.emit(
                    kind,
                    json!({
                        "pluginId": payload.get("pluginId").cloned().unwrap_or(Value::Null),
                        "level": level,
                        "redacted": true,
                    }),
                );
            } else {
                sink.emit(kind, payload);
            }
        }));

        // Single instance: a concurrent or repeated start must not launch a
        // second process. The placeholder is inserted before the blocking
        // handshake so a second caller observes `Starting`.
        let entry_arc = {
            let mut sessions = lock(&self.sessions);
            if let Some(existing) = sessions.get(plugin_id) {
                let existing = lock(existing);
                if matches!(existing.lifecycle, HostState::Starting | HostState::Ready) {
                    return Err(format!(
                        "插件 {plugin_id} 的宿主已在{}，不能重复启动",
                        if existing.lifecycle == HostState::Ready {
                            "运行"
                        } else {
                            "启动"
                        }
                    ));
                }
                existing.monitor_stop.store(true, Ordering::SeqCst);
            }
            let arc = Arc::new(Mutex::new(HostEntry::starting(
                host,
                self.factory.backend_id().to_owned(),
            )));
            sessions.insert(plugin_id.to_owned(), Arc::clone(&arc));
            arc
        };

        // No sandbox: hand `None` to the A host so it moves to `Unavailable`
        // and emits `plugin/host_unavailable`; no process is created.
        if let Some(reason) = self.factory.unavailable_reason() {
            let mut entry = lock(&entry_arc);
            let _ = entry.host.start(None, &grants);
            entry.lifecycle = entry.host.state();
            entry.sandbox = "unavailable".to_owned();
            entry.last_error = Some(reason.to_owned());
            drop(entry);
            self.audit(
                plugin_id,
                "host.unavailable",
                AuditOutcome::Denied,
                Some("sandbox_unavailable"),
            );
            return Err(format!("插件沙箱不可用：{reason}"));
        }

        let bundle = match self.factory.launch(&spec) {
            Ok(bundle) => bundle,
            Err(error) => {
                let mut entry = lock(&entry_arc);
                let _ = entry.host.start(None, &grants);
                entry.lifecycle = entry.host.state();
                entry.sandbox = "unavailable".to_owned();
                entry.last_error = Some(error.to_string());
                drop(entry);
                self.audit(
                    plugin_id,
                    "host.unavailable",
                    AuditOutcome::Denied,
                    Some("sandbox_unavailable"),
                );
                return Err(format!("插件沙箱不可用：{error}"));
            }
        };

        let control = Arc::clone(&bundle.control);
        let started = {
            let mut entry = lock(&entry_arc);
            entry.control = Some(Arc::clone(&control));
            entry.sandbox = self.factory.backend_id().to_owned();
            let started = entry.host.start(Some(bundle.transport), &grants);
            match &started {
                Ok(()) => {
                    entry.lifecycle = HostState::Ready;
                    entry.last_error = None;
                }
                Err(error) => {
                    entry.lifecycle = entry.host.state();
                    entry.last_error = Some(error.to_string());
                    entry.last_exit_code = control.exit_code();
                    if entry.lifecycle == HostState::Crashed {
                        entry.crashed_at = Some(Utc::now());
                    }
                }
            }
            started
        };

        match started {
            Ok(()) => {
                self.spawn_monitor(plugin_id.to_owned(), Arc::clone(&entry_arc));
                self.status(plugin_id)
            }
            Err(error) => {
                if lock(&entry_arc).lifecycle == HostState::Crashed {
                    self.handle_crash(plugin_id, &entry_arc);
                }
                Err(host_error(error))
            }
        }
    }

    /// Stops one host; idempotent when nothing is running.
    pub(crate) fn stop(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        let _record = self.installed(plugin_id)?;
        let entry = lock(&self.sessions).get(plugin_id).cloned();
        let Some(entry) = entry else {
            return self.status(plugin_id);
        };
        let mut entry = lock(&entry);
        entry.monitor_stop.store(true, Ordering::SeqCst);
        if matches!(entry.lifecycle, HostState::Stopped) {
            drop(entry);
            return self.status(plugin_id);
        }
        let outcome = entry.host.shutdown();
        entry.lifecycle = entry.host.state();
        entry.last_exit_code = entry
            .control
            .as_ref()
            .and_then(|control| control.exit_code());
        match outcome {
            Ok(_) => {
                entry.last_error = None;
                drop(entry);
                self.audit(plugin_id, "host.stop", AuditOutcome::Ok, None);
                self.status(plugin_id)
            }
            Err(error) => {
                entry.last_error = Some(error.to_string());
                drop(entry);
                self.audit(
                    plugin_id,
                    "host.stop",
                    AuditOutcome::Error,
                    Some("shutdown_failed"),
                );
                Err(host_error(error))
            }
        }
    }

    /// Explicitly restarts a plugin. The start path re-runs activation, so a
    /// crash-disabled plugin requires a fresh enable/trust decision.
    pub(crate) fn restart(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        self.stop(plugin_id)?;
        self.start(plugin_id)
    }

    /// Invokes one capability.
    ///
    /// Host capabilities (`sessions.list`, `slot.render`, ...) go through the
    /// P15 gateway; plugin-defined capabilities are forwarded to the A host
    /// after the same activation gate. The returned value is the UI envelope
    /// `{requestId, ok, payload, error}`.
    pub(crate) fn call(
        &self,
        plugin_id: &str,
        capability: &str,
        payload: Value,
    ) -> Result<Value, String> {
        if capability.trim().is_empty() {
            return Err("capability 不能为空".to_owned());
        }
        let _record = self.installed(plugin_id)?;
        if let Err(error) = self.installer.activation(plugin_id) {
            self.shutdown_quiet(plugin_id);
            return Err(market_error(error));
        }

        // Host capability: the closed gateway table is the only host data path.
        let host_capability = self
            .gateway
            .list_for_plugin(plugin_id)
            .iter()
            .any(|definition| definition.id == capability);
        if host_capability {
            let result = self
                .gateway
                .call(plugin_id, capability, payload)
                .map_err(|error| error.to_string())?;
            return Ok(call_envelope(result));
        }

        // Plugin capability: require a ready executable host and the
        // capability advertised at initialize.
        let entry_arc = lock(&self.sessions)
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| format!("插件 {plugin_id} 的宿主尚未启动；请先启动后再调用"))?;
        let mut entry = lock(&entry_arc);
        if entry.lifecycle != HostState::Ready {
            return Err(format!(
                "插件 {plugin_id} 的宿主状态为 {}，不能调用",
                entry.lifecycle.as_str()
            ));
        }
        if !entry
            .host
            .capabilities()
            .iter()
            .any(|advertised| advertised == capability)
        {
            return Err(format!(
                "插件 {plugin_id} 未在 initialize 中声明能力 {capability:?}"
            ));
        }
        let result = entry.host.call(capability, payload);
        let crashed = entry.host.state() == HostState::Crashed;
        if crashed {
            entry.lifecycle = HostState::Crashed;
            entry.crashed_at = Some(Utc::now());
            entry.last_exit_code = entry
                .control
                .as_ref()
                .and_then(|control| control.exit_code());
            entry.last_error = entry.host.last_crash().map(|crash| crash.reason.clone());
        }
        drop(entry);

        match result {
            Ok(value) => {
                self.audit(plugin_id, capability, AuditOutcome::Ok, None);
                Ok(call_envelope(value))
            }
            Err(error) => {
                self.audit(
                    plugin_id,
                    capability,
                    AuditOutcome::Error,
                    Some(error_code(&error)),
                );
                if crashed {
                    self.handle_crash(plugin_id, &entry_arc);
                }
                Err(host_error(error))
            }
        }
    }

    /// Stops a running host without requiring activation (disable, update,
    /// uninstall). Failures are best-effort because the process must not
    /// outlive the record that authorized it.
    pub(crate) fn shutdown_quiet(&self, plugin_id: &str) {
        let entry = lock(&self.sessions).get(plugin_id).cloned();
        if let Some(entry) = entry {
            let mut entry = lock(&entry);
            entry.monitor_stop.store(true, Ordering::SeqCst);
            let _ = entry.host.shutdown();
            entry.lifecycle = entry.host.state();
            entry.last_exit_code = entry
                .control
                .as_ref()
                .and_then(|control| control.exit_code());
        }
    }

    /// Whether the installed manifest declares `extension.main`.
    pub(crate) fn is_executable(&self, plugin_id: &str) -> bool {
        self.raw_main(plugin_id).is_some()
    }

    // -----------------------------------------------------------------------
    // Internals
    // -----------------------------------------------------------------------

    fn installed(&self, plugin_id: &str) -> Result<InstalledPlugin, String> {
        self.installer.get(plugin_id).map_err(market_error)
    }

    fn raw_main(&self, plugin_id: &str) -> Option<String> {
        let path = self
            .installer
            .plugins_root()
            .join(plugin_id)
            .join("plugin.json");
        let text = std::fs::read_to_string(path).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        value
            .get("extension")
            .and_then(|extension| extension.get("main"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn effective_grants(&self, plugin_id: &str, declared: PluginGrants) -> Vec<String> {
        let effective = match self.gateway.grants(plugin_id) {
            Some(granted) => declared
                .levels()
                .into_iter()
                .filter(|level| granted.allows(*level))
                .collect::<Vec<GrantLevel>>(),
            None => declared.levels(),
        };
        effective
            .into_iter()
            .map(|level| level.as_str().to_owned())
            .collect()
    }

    fn spawn_monitor(&self, plugin_id: String, entry: Arc<Mutex<HostEntry>>) {
        let sink = Arc::clone(&self.sink);
        let installer = Arc::clone(&self.installer);
        let gateway = Arc::clone(&self.gateway);
        thread::spawn(move || loop {
            let (events, crashed, stopped) = {
                let mut entry = lock(&entry);
                if entry.monitor_stop.load(Ordering::SeqCst) {
                    break;
                }
                if entry.lifecycle != HostState::Ready {
                    let crashed = entry.lifecycle == HostState::Crashed;
                    (Vec::new(), crashed, !crashed)
                } else {
                    let events = entry.host.poll_events(MONITOR_POLL).unwrap_or_default();
                    let crashed = entry.host.state() == HostState::Crashed;
                    if crashed {
                        entry.lifecycle = HostState::Crashed;
                        entry.crashed_at = Some(Utc::now());
                        entry.last_exit_code = entry
                            .control
                            .as_ref()
                            .and_then(|control| control.exit_code());
                        entry.last_error =
                            entry.host.last_crash().map(|crash| crash.reason.clone());
                    }
                    (events, crashed, false)
                }
            };

            for event in events {
                sink.emit(
                    EventRegistry::PLUGIN_HOST_MESSAGE,
                    json!({
                        "pluginId": plugin_id,
                        "kind": "event",
                        "subscriptionId": event.subscription_id,
                        "payload": event.payload,
                    }),
                );
            }

            if crashed {
                disable_crashed(&installer, &gateway, &plugin_id, &entry);
                break;
            }
            if stopped {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        });
    }

    fn handle_crash(&self, plugin_id: &str, entry: &Arc<Mutex<HostEntry>>) {
        disable_crashed(&self.installer, &self.gateway, plugin_id, entry);
    }

    fn audit(
        &self,
        plugin_id: &str,
        capability: &str,
        outcome: AuditOutcome,
        error_code: Option<&str>,
    ) {
        let entry = PluginAuditEntry {
            ts: Utc::now(),
            plugin_id: plugin_id.to_owned(),
            capability: capability.to_owned(),
            kind: "host".to_owned(),
            grant: "-".to_owned(),
            outcome,
            duration_ms: 0,
            error_code: error_code.map(str::to_owned),
        };
        if let Err(error) = self.installer.audit().record(&entry) {
            eprintln!("witcode: plugin host audit failed: {error}");
        }
    }
}

/// Records one plugin `log` notification without its message body.
fn audit_host_log(installer: &Arc<PluginInstaller>, payload: &Value) {
    let plugin_id = payload
        .get("pluginId")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let level = payload
        .get("level")
        .and_then(Value::as_str)
        .filter(|level| matches!(*level, "debug" | "info" | "warn" | "error"))
        .unwrap_or("log");
    let entry = PluginAuditEntry {
        ts: Utc::now(),
        plugin_id: plugin_id.to_owned(),
        capability: "host.log".to_owned(),
        kind: "host".to_owned(),
        grant: "-".to_owned(),
        outcome: AuditOutcome::Ok,
        duration_ms: 0,
        error_code: Some(level.to_owned()),
    };
    if let Err(error) = installer.audit().record(&entry) {
        eprintln!("witcode: plugin host log audit failed: {error}");
    }
}

/// Auto-disable a crashed plugin and record it. The A host already emitted
/// `plugin/host_crashed`; disabling emits `plugin/disabled` through the
/// installer hook, so the session log carries both.
fn disable_crashed(
    installer: &Arc<PluginInstaller>,
    gateway: &Arc<CapabilityGateway>,
    plugin_id: &str,
    entry: &Arc<Mutex<HostEntry>>,
) {
    let (already_handled, stderr_bytes) = {
        let mut entry = lock(entry);
        let handled = entry.crash_handled;
        entry.crash_handled = true;
        (
            handled,
            entry
                .control
                .as_ref()
                .map_or(0, |control| control.stderr_bytes()),
        )
    };
    if already_handled {
        return;
    }

    if let Ok(record) = installer.get(plugin_id) {
        if record.enabled {
            if let Err(error) = installer.disable(plugin_id) {
                eprintln!("witcode: cannot disable crashed plugin {plugin_id}: {error}");
            }
        }
    }
    gateway.unsubscribe_all(plugin_id);

    let crash = PluginAuditEntry {
        ts: Utc::now(),
        plugin_id: plugin_id.to_owned(),
        capability: "host.crash".to_owned(),
        kind: "host".to_owned(),
        grant: "-".to_owned(),
        outcome: AuditOutcome::Error,
        duration_ms: 0,
        error_code: Some("crashed".to_owned()),
    };
    if let Err(error) = installer.audit().record(&crash) {
        eprintln!("witcode: plugin host crash audit failed: {error}");
    }
    if stderr_bytes > 0 {
        let stderr = PluginAuditEntry {
            ts: Utc::now(),
            plugin_id: plugin_id.to_owned(),
            capability: "host.stderr".to_owned(),
            kind: "host".to_owned(),
            grant: "-".to_owned(),
            outcome: AuditOutcome::Error,
            duration_ms: 0,
            error_code: Some("stderr_output".to_owned()),
        };
        if let Err(error) = installer.audit().record(&stderr) {
            eprintln!("witcode: plugin host stderr audit failed: {error}");
        }
    }
}

/// Builds the minimal environment for a child host.
///
/// Only `PATH` (the executable search path) and `WITCODE_PLUGIN_ID` cross the
/// boundary; on Windows the two system-root variables are required by many
/// runtimes. API keys, tokens and every other host variable are dropped.
fn host_environment(plugin_id: &str) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        env.push(("PATH".to_owned(), path.to_string_lossy().into_owned()));
    }
    env.push(("WITCODE_PLUGIN_ID".to_owned(), plugin_id.to_owned()));
    #[cfg(windows)]
    for key in [
        "SYSTEMROOT",
        "WINDIR",
        "SYSTEMDRIVE",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "COMMONPROGRAMFILES",
        "HOMEDRIVE",
        "HOMEPATH",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "OS",
    ] {
        if let Some(value) = std::env::var_os(key) {
            env.push((key.to_owned(), value.to_string_lossy().into_owned()));
        }
    }
    env
}

fn tier_for(executable: bool) -> PluginTrustTier {
    if executable {
        PluginTrustTier::ExecutableSandboxed
    } else {
        PluginTrustTier::DeclarativeInProcess
    }
}

fn isolation_label(tier: PluginTrustTier) -> String {
    match tier {
        PluginTrustTier::ExecutableSandboxed => {
            "独立沙箱进程：经 ExecutionWorld/SandboxProvider 启动，stdin/stdout 只承载 JSON-RPC，stderr 进审计环"
                .to_owned()
        }
        PluginTrustTier::DeclarativeInProcess => {
            "声明式插件：在宿主进程内受信加载（P15），能力调用经宿主网关审计".to_owned()
        }
    }
}

fn call_envelope(payload: Value) -> Value {
    json!({
        "requestId": Value::Null,
        "ok": true,
        "payload": payload,
        "error": Value::Null,
    })
}

fn error_code(error: &HostError) -> &'static str {
    match error {
        HostError::InvalidManifest { .. } => "invalid_manifest",
        HostError::InvalidProtocol { .. } => "invalid_protocol",
        HostError::Timeout { .. } => "timeout",
        HostError::TransportClosed => "transport_closed",
        HostError::Transport { .. } => "transport",
        HostError::Crashed { .. } => "crashed",
        HostError::Unavailable { .. } => "unavailable",
        HostError::InvalidState { .. } => "invalid_state",
        HostError::InvalidTrust { .. } => "invalid_trust",
        HostError::CallFailed { .. } => "call_failed",
        HostError::RpcError { .. } => "rpc_error",
        HostError::UnknownSubscription { .. } => "unknown_subscription",
        HostError::Shutdown { .. } => "shutdown",
    }
}

fn host_error(error: HostError) -> String {
    error.to_string()
}

fn market_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

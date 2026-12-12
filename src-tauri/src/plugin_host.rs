//! P15 plugin host glue: installer lifecycle, capability gateway, slot UI and
//! MCP projection.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1–§6.
//!
//! Boundaries held here:
//! - the installer owns `installed.json`, trust, consent and activation;
//! - the gateway is the only plugin → host data path (read-only backends);
//! - `slot_list` exposes only trusted+enabled plugins (the manager only loads
//!   those, and the catalog is refreshed after every lifecycle change);
//! - plugin lifecycle/call events are appended to the current session log;
//! - MCP stdio is never spawned in P15: without a sandbox execution world the
//!   confirm path fails closed. HTTP servers connect after explicit confirm.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::ipc::Channel;
use witcode_core::events::{Event, EventRegistry};
use witcode_core::mcp::jsonrpc::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse};
use witcode_core::mcp::{
    prepare_stdio_startup, project_server_tools, HttpTransport, McpClient, McpClientInfo, McpError,
    McpGrants, McpInstallRegistry, McpInstallRequest, McpInstallState, McpServerDecl,
    McpServerRecord, McpToolCatalog, McpToolProjection, McpTransport, McpTransportDecl,
};
use witcode_core::plugin::gateway::{CapabilityGateway, ReadOnlyHost, SubscriptionId};
use witcode_core::plugin::grants::PluginGrants;
use witcode_core::plugin::loader::PluginManager;
use witcode_core::plugin::manifest::host_version;
use witcode_core::plugin::registry::ContributionRegistry;
use witcode_core::plugin_market::{
    load_index, Activation, IndexPlugin, InstalledPlugin, MarketError, PluginInstaller,
};
use witcode_core::projection::{ProjectionHub, ProjectionMessage, ProjectionState};
use witcode_core::session::{paths::is_valid_session_id, SessionMeta, SessionStore};
use witcode_tools::{
    RiskLevel, SideEffectScope, Tool, ToolContext, ToolRegistry, ToolResult, ToolSpec,
};

use crate::host::{ApprovalBridge, SessionEngineEntry};

mod host_manager;

pub(crate) use host_manager::{HostRuntime, HostTransportFactory, PluginHostStatusView};

/// One trusted+enabled slot exposed by `slot_list` (decision 0017 §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotView {
    /// Contribution id (`<plugin>.<local-id>`).
    pub id: String,
    /// Owning plugin id.
    pub plugin_id: String,
    /// Target slot (`main.sidebar`, ...).
    pub slot: String,
    /// `one` / `many`.
    pub cardinality: String,
    /// `session` / `global`.
    pub scope: String,
    /// Display title (manifest `title` extra, else the local id).
    pub title: String,
}

/// Rendered slot content returned by `slot_render`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotContent {
    /// Card title.
    pub title: String,
    /// Plain Markdown; never HTML or script.
    pub markdown: String,
    /// Owning plugin id.
    pub plugin_id: String,
}

/// One installation row for the plugin panel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPluginView {
    /// Plugin id.
    pub id: String,
    /// Manifest display name.
    pub name: String,
    /// Installed version.
    pub version: String,
    /// `sha256:<hex>` declaration digest.
    pub digest: String,
    /// Installed directory relative to the data root.
    pub path: String,
    /// User enabled activation.
    pub enabled: bool,
    /// `pending` / `trusted`.
    pub trust: String,
    /// Consented manifest revision.
    pub consented_revision: u64,
    /// Current manifest consent revision (0 when undeclared).
    pub consent_revision: u64,
    /// Whether consent must be renewed before activation.
    pub consent_required: bool,
    /// Installation timestamp (RFC3339).
    pub installed_at: String,
    /// Manifest description.
    pub description: String,
    /// User-granted capabilities (empty when never set).
    pub grants: PluginGrants,
    /// Local HMAC signature (`hmac-sha256:<hex>`); empty for legacy records.
    pub signature: String,
    /// Signature algorithm (`hmac-sha256-local`).
    pub signature_algorithm: String,
    /// Display-only index label (`official`/`verified`/`community`).
    pub signature_label: Option<String>,
    /// Whether the last integrity verification succeeded.
    pub integrity_ok: bool,
}

/// One MCP server row for the settings panel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerView {
    /// Server id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `stdio` / `http`.
    pub transport_kind: String,
    /// Transport declaration (env values are never present).
    pub transport: Value,
    /// Allowed raw tool names.
    pub allowed_tools: Vec<String>,
    /// Env keys requested by the declaration (no values).
    pub env_keys: Vec<String>,
    /// Declaration digest.
    pub declaration_digest: String,
    /// `pending` / `confirmed`.
    pub state: String,
    /// Whether a client is currently connected and tools are registered.
    pub connected: bool,
    /// Number of projected tools.
    pub tool_count: usize,
    /// `mcp` grant recorded at confirm time.
    pub granted: bool,
}

// ---------------------------------------------------------------------------
// Read-only host + slot catalog
// ---------------------------------------------------------------------------

/// Slots that are currently loadable (trusted + enabled).
#[derive(Debug, Default)]
pub(crate) struct SlotCatalog {
    entries: Mutex<BTreeMap<String, SlotView>>,
}

impl SlotCatalog {
    /// Empty catalog.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Replaces the catalog with the slots currently registered by loaded
    /// (trusted + enabled) plugins.
    pub(crate) fn refresh_from(&self, registry: &ContributionRegistry) {
        let mut entries = BTreeMap::new();
        for slot in registry.slots() {
            let Some((plugin_id, local_id)) = slot.id.split_once('.') else {
                continue;
            };
            let title = slot
                .extra
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or(local_id)
                .to_owned();
            entries.insert(
                slot.id.clone(),
                SlotView {
                    id: slot.id.clone(),
                    plugin_id: plugin_id.to_owned(),
                    slot: slot.slot.clone(),
                    cardinality: slot.cardinality.clone(),
                    scope: slot.scope.clone(),
                    title,
                },
            );
        }
        *lock(&self.entries) = entries;
    }

    /// Lists slots, optionally filtered by target slot name.
    pub(crate) fn list(&self, slot: Option<&str>) -> Vec<SlotView> {
        lock(&self.entries)
            .values()
            .filter(|entry| slot.is_none_or(|slot| entry.slot == slot))
            .cloned()
            .collect()
    }

    /// Looks up one slot; only trusted+enabled slots are present.
    pub(crate) fn get(&self, slot_id: &str) -> Option<SlotView> {
        lock(&self.entries).get(slot_id).cloned()
    }
}

/// `ReadOnlyHost` over the desktop session store and projection hubs.
pub(crate) struct DesktopReadOnlyHost {
    store: Arc<Mutex<SessionStore>>,
    hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
    engines: Arc<Mutex<HashMap<String, SessionEngineEntry>>>,
    approval: Arc<ApprovalBridge>,
    slots: Arc<SlotCatalog>,
}

impl DesktopReadOnlyHost {
    /// Wires the host read model to desktop state primitives.
    pub(crate) fn new(
        store: Arc<Mutex<SessionStore>>,
        hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
        engines: Arc<Mutex<HashMap<String, SessionEngineEntry>>>,
        approval: Arc<ApprovalBridge>,
        slots: Arc<SlotCatalog>,
    ) -> Self {
        Self {
            store,
            hubs,
            engines,
            approval,
            slots,
        }
    }

    fn summaries(&self) -> Vec<Value> {
        let mut sessions = {
            let store = lock(&self.store);
            match store.list_sessions() {
                Ok(sessions) => sessions,
                Err(error) => {
                    eprintln!("witcode: plugin sessions.list failed: {error}");
                    return Vec::new();
                }
            }
        };
        sessions.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.session_id.cmp(&right.session_id))
        });

        sessions
            .iter()
            .filter_map(|meta| self.summary_value(meta).ok())
            .collect()
    }

    fn summary_value(&self, meta: &SessionMeta) -> Result<Value, String> {
        let (title, last_seq) = {
            let store = lock(&self.store);
            (
                crate::state::session_title(&store, &meta.session_id)?,
                store
                    .last_seq(&meta.session_id)
                    .map_err(|error| error.to_string())?,
            )
        };
        let running = {
            let engines = lock(&self.engines);
            engines
                .get(&meta.session_id)
                .is_some_and(|entry| entry.engine.is_running(&meta.session_id))
        };
        Ok(json!({
            "id": meta.session_id,
            "title": title,
            "workspace": meta.workspace_path.display().to_string(),
            "createdAt": meta.created_at.to_rfc3339(),
            "updatedAt": meta.updated_at.to_rfc3339(),
            "status": meta.status.as_str(),
            "lastSeq": last_seq,
            "running": running,
        }))
    }

    fn messages_value(&self, session_id: &str, limit: Option<u64>) -> Option<Value> {
        if !is_valid_session_id(session_id) {
            return None;
        }
        let events = {
            let store = lock(&self.store);
            store.read_all(session_id).ok()?
        };
        // Hubs may hold a newer in-memory state than the log; prefer the hub
        // snapshot when the session is open, otherwise project the log.
        let state = {
            let hubs = lock(&self.hubs);
            hubs.get(session_id)
                .map(|hub| hub.state().clone())
                .map(|value| serde_json::from_value::<ProjectionState>(value).ok())
                .unwrap_or_else(|| Some(ProjectionState::from_events(session_id, &events)))
        }?;
        let mut messages = state.messages;
        if let Some(limit) = limit {
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            messages.truncate(limit);
        }
        serde_json::to_value(messages).ok()
    }

    fn slot_markdown(view: &SlotView) -> String {
        format!(
            "## Hello slot\n\n- 插件：`{}`\n- 贡献：`{}`\n- 目标：`{}`（{}）\n\n本卡片由宿主通过能力网关 `slot.render` 静态渲染，只读，不包含 HTML 或脚本。",
            view.plugin_id, view.id, view.slot, view.cardinality
        )
    }
}

impl ReadOnlyHost for DesktopReadOnlyHost {
    fn sessions(&self) -> Value {
        Value::Array(self.summaries())
    }

    fn session_summary(&self, session_id: &str) -> Option<Value> {
        self.summaries()
            .into_iter()
            .find(|summary| summary.get("id").and_then(Value::as_str) == Some(session_id))
    }

    fn session_messages(&self, session_id: &str, limit: Option<u64>) -> Option<Value> {
        self.messages_value(session_id, limit)
    }

    fn slot_render(&self, slot_id: &str) -> Option<Value> {
        let view = self.slots.get(slot_id)?;
        serde_json::to_value(SlotContent {
            title: view.title.clone(),
            markdown: Self::slot_markdown(&view),
            plugin_id: view.plugin_id.clone(),
        })
        .ok()
    }

    fn notifications(&self) -> Value {
        Value::Array(self.approval.pending_summaries())
    }
}

// ---------------------------------------------------------------------------
// SessionLog bridge for plugin lifecycle and gateway events
// ---------------------------------------------------------------------------

/// Appends `plugin/*` and `mcp/*` events to the most recently opened session.
///
/// The sink intentionally holds only the primitives it needs (no
/// `DesktopState`), so installer/gateway hooks cannot create an `Arc` cycle.
pub(crate) struct PluginEventSink {
    store: Arc<Mutex<SessionStore>>,
    hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
    subscribers: Arc<Mutex<HashMap<String, Vec<Channel<ProjectionMessage>>>>>,
    current_session: Arc<Mutex<Option<String>>>,
}

impl PluginEventSink {
    /// Builds the sink from desktop state primitives.
    pub(crate) fn new(
        store: Arc<Mutex<SessionStore>>,
        hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
        subscribers: Arc<Mutex<HashMap<String, Vec<Channel<ProjectionMessage>>>>>,
        current_session: Arc<Mutex<Option<String>>>,
    ) -> Self {
        Self {
            store,
            hubs,
            subscribers,
            current_session,
        }
    }

    /// Appends one event; failures are logged, never propagated into a plugin
    /// command that already succeeded.
    pub(crate) fn emit(&self, kind: &str, payload: Value) {
        let Some(session_id) = lock(&self.current_session).clone() else {
            return;
        };
        if !is_valid_session_id(&session_id) {
            return;
        }
        let event = match Event::new_session(&session_id, kind, payload) {
            Ok(event) => event,
            Err(error) => {
                eprintln!("witcode: failed to build {kind}: {error}");
                return;
            }
        };
        let stored = {
            let store = lock(&self.store);
            match store.append(event) {
                Ok(stored) => stored,
                Err(error) => {
                    eprintln!("witcode: failed to append {kind}: {error}");
                    return;
                }
            }
        };
        let delta = {
            let mut hubs = lock(&self.hubs);
            hubs.get_mut(&session_id)
                .and_then(|hub| hub.apply(stored).ok().flatten())
        };
        if let Some(delta) = delta {
            self.broadcast(&session_id, ProjectionMessage::Delta(delta));
        }
    }

    fn broadcast(&self, session_id: &str, message: ProjectionMessage) {
        let channels: Vec<Channel<ProjectionMessage>> = {
            let subscribers = lock(&self.subscribers);
            subscribers
                .get(session_id)
                .map(|list| list.to_vec())
                .unwrap_or_default()
        };
        if channels.is_empty() {
            return;
        }
        let mut failed = Vec::new();
        for channel in &channels {
            if channel.send(message.clone()).is_err() {
                failed.push(channel.id());
            }
        }
        if failed.is_empty() {
            return;
        }
        let mut subscribers = lock(&self.subscribers);
        if let Some(list) = subscribers.get_mut(session_id) {
            list.retain(|channel| !failed.contains(&channel.id()));
        }
    }
}

// ---------------------------------------------------------------------------
// Plugin runtime
// ---------------------------------------------------------------------------

/// Installer + manager + gateway + slot catalog + MCP runtime + P17 hosts.
pub(crate) struct PluginRuntime {
    installer: Arc<PluginInstaller>,
    manager: Mutex<PluginManager>,
    gateway: Arc<CapabilityGateway>,
    slots: Arc<SlotCatalog>,
    subscriptions: Mutex<HashMap<u64, (String, SubscriptionId)>>,
    mcp: Mutex<McpRuntime>,
    sink: Arc<PluginEventSink>,
    hosts: HostRuntime,
}

/// One connected MCP client (transport object hides stdio/HTTP details).
type McpConnection = Arc<Mutex<McpClient<BoxTransport>>>;

/// In-memory MCP install table, connected clients and projected tools.
#[derive(Default)]
struct McpRuntime {
    registry: McpInstallRegistry,
    catalog: McpToolCatalog,
    clients: BTreeMap<String, McpConnection>,
}

impl PluginRuntime {
    fn activate_startup_plugins(&mut self) {
        let records = match self.installer.list() {
            Ok(records) => records,
            Err(error) => {
                eprintln!("witcode: cannot read installed plugins: {error}");
                return;
            }
        };
        let mut manager = lock(&self.manager);
        for record in records {
            // Restore the persisted grant set before any plugin can call the
            // gateway; runtime grants are not allowed to outlive a restart.
            self.gateway.set_grants(&record.id, record.grants);
            if !record.enabled || !record.trust.is_trusted() {
                continue;
            }
            // Executable plugins never enter the P15 in-process loader; they
            // are started explicitly through `plugin_host_start`.
            if self.hosts.is_executable(&record.id) {
                continue;
            }
            if let Err(error) = self.installer.activate_into(&mut manager, &record.id) {
                eprintln!("witcode: plugin {} not activated: {error}", record.id);
            }
        }
        self.slots.refresh_from(manager.registry());
    }

    /// Lists installed plugins for the panel.
    pub(crate) fn list_plugins(&self) -> Result<Vec<InstalledPluginView>, String> {
        let records = self.installer.list().map_err(market_error)?;
        let mut views = Vec::with_capacity(records.len());
        for record in records {
            // `get` re-checks the installed declaration: a changed digest
            // resets trust to pending. Unload immediately in that case so the
            // slot catalog never advertises a plugin whose trust was revoked.
            match self.installer.get(&record.id) {
                Ok(updated) => {
                    if record.trust.is_trusted() && !updated.trust.is_trusted() {
                        // A digest change revoked trust; a running executable
                        // host must not outlive the decision that authorized it.
                        self.hosts.shutdown_quiet(&record.id);
                        self.deactivate(&record.id);
                    }
                    views.push(self.installed_view(&updated));
                }
                Err(error) => {
                    eprintln!(
                        "witcode: installed plugin {} is inconsistent: {error}",
                        record.id
                    );
                    self.hosts.shutdown_quiet(&record.id);
                    self.deactivate(&record.id);
                    views.push(self.installed_view(&record));
                }
            }
        }
        Ok(views)
    }

    /// Parses one local index file without installing.
    pub(crate) fn index_list(&self, index_path: &str) -> Result<Vec<IndexPlugin>, String> {
        if index_path.trim().is_empty() {
            return Err("索引路径不能为空".to_owned());
        }
        let index = load_index(Path::new(index_path)).map_err(market_error)?;
        Ok(index.plugins)
    }

    /// Installs a local index entry; the record starts pending.
    pub(crate) fn install(
        &self,
        index_path: &str,
        plugin_id: &str,
    ) -> Result<InstalledPluginView, String> {
        if index_path.trim().is_empty() {
            return Err("索引路径不能为空".to_owned());
        }
        let record = self
            .installer
            .install_local(Path::new(index_path), plugin_id)
            .map_err(market_error)?;
        Ok(self.installed_view(&record))
    }

    /// Updates an installed plugin; success resets trust to pending.
    pub(crate) fn update(
        &self,
        index_path: &str,
        plugin_id: &str,
    ) -> Result<InstalledPluginView, String> {
        if index_path.trim().is_empty() {
            return Err("更新需要本地索引路径".to_owned());
        }
        self.hosts.shutdown_quiet(plugin_id);
        self.deactivate(plugin_id);
        let updated = self.installer.update(Path::new(index_path), plugin_id);
        match updated {
            Ok(record) => Ok(self.installed_view(&record)),
            Err(error) => {
                // The old directory/record survived the failed update; try to
                // restore the previous activation instead of leaving a hole.
                if let Err(reactivate) = self.activate(plugin_id) {
                    eprintln!("witcode: plugin {plugin_id} reactivation failed: {reactivate}");
                }
                Err(market_error(error))
            }
        }
    }

    /// Deletes the plugin and every runtime artefact.
    pub(crate) fn uninstall(&self, plugin_id: &str) -> Result<(), String> {
        self.hosts.shutdown_quiet(plugin_id);
        self.deactivate(plugin_id);
        self.gateway.revoke_grants(plugin_id);
        self.installer.uninstall(plugin_id).map_err(market_error)
    }

    /// Enables and activates (trust + consent permitting).
    pub(crate) fn enable(&self, plugin_id: &str) -> Result<InstalledPluginView, String> {
        let record = self.installer.enable(plugin_id).map_err(market_error)?;
        if let Err(error) = self.activate(plugin_id) {
            // Keep the record consistent with the registry: a plugin that
            // cannot be loaded must not stay marked enabled.
            let _ = self.installer.disable(plugin_id);
            return Err(error);
        }
        Ok(self.installed_view(&record))
    }

    /// Disables and unloads; grants are kept for a later re-enable.
    pub(crate) fn disable(&self, plugin_id: &str) -> Result<InstalledPluginView, String> {
        self.hosts.shutdown_quiet(plugin_id);
        let record = self.installer.disable(plugin_id).map_err(market_error)?;
        self.deactivate(plugin_id);
        self.gateway.unsubscribe_all(plugin_id);
        Ok(self.installed_view(&record))
    }

    /// Marks the current digest trusted and activates when enabled.
    pub(crate) fn trust(&self, plugin_id: &str) -> Result<InstalledPluginView, String> {
        let record = self
            .installer
            .trust_plugin(plugin_id)
            .map_err(market_error)?;
        if record.enabled {
            self.activate(plugin_id)?;
        }
        Ok(self.installed_view(&record))
    }

    /// Replaces the runtime grant set for one plugin.
    ///
    /// Saving grants is also the UI's consent action (decision 0017 §2): the
    /// current manifest revision is recorded so a later enable/trust does not
    /// keep failing with `ConsentRequired`.
    pub(crate) fn set_grants(
        &self,
        plugin_id: &str,
        grants: PluginGrants,
    ) -> Result<InstalledPluginView, String> {
        // Persist first: a restart must restore exactly what the user approved.
        self.installer
            .set_grants(plugin_id, grants)
            .map_err(market_error)?;
        let record = self.installer.consent(plugin_id).map_err(market_error)?;
        self.gateway.set_grants(plugin_id, grants);
        if record.enabled && record.trust.is_trusted() {
            // A consent renewal may unblock an activation that previously
            // failed; surface load errors instead of silently staying inactive.
            self.activate(plugin_id)?;
        }
        Ok(self.installed_view(&record))
    }

    /// Executes one gateway capability after the trust/enabled/consent gate.
    pub(crate) fn call(
        &self,
        plugin_id: &str,
        capability: &str,
        payload: Value,
    ) -> Result<Value, String> {
        self.ensure_active(plugin_id)?;
        self.gateway
            .call(plugin_id, capability, payload)
            .map_err(|error| error.to_string())
    }

    /// Subscribes through the gateway and remembers the owner for unsubscribe.
    pub(crate) fn subscribe(
        &self,
        plugin_id: &str,
        capability: &str,
        filter: Value,
    ) -> Result<u64, String> {
        self.ensure_active(plugin_id)?;
        let id = self
            .gateway
            .subscribe(plugin_id, capability, filter)
            .map_err(|error| error.to_string())?;
        lock(&self.subscriptions).insert(id.get(), (plugin_id.to_owned(), id));
        Ok(id.get())
    }

    /// Removes one subscription; the owner is resolved from the runtime map
    /// when the caller does not provide it.
    pub(crate) fn unsubscribe(
        &self,
        plugin_id: Option<&str>,
        subscription_id: u64,
    ) -> Result<(), String> {
        let (owner, id) = {
            let subscriptions = lock(&self.subscriptions);
            match subscriptions.get(&subscription_id) {
                Some((owner, id)) => (owner.clone(), *id),
                None => {
                    return Err(format!("未知订阅：{subscription_id}"));
                }
            }
        };
        if plugin_id.is_some_and(|plugin_id| plugin_id != owner) {
            return Err(format!("订阅 {subscription_id} 不属于插件 {plugin_id:?}"));
        }
        self.gateway
            .unsubscribe(&owner, id)
            .map_err(|error| error.to_string())?;
        lock(&self.subscriptions).remove(&subscription_id);
        Ok(())
    }

    /// Lists trusted+enabled slots.
    pub(crate) fn slots(&self, slot: Option<&str>) -> Vec<SlotView> {
        self.slots.list(slot)
    }

    /// Renders one slot through `plugin_call("slot.render")`, so the call is
    /// grant-checked and audited like every other capability.
    pub(crate) fn render_slot(&self, slot_id: &str) -> Result<SlotContent, String> {
        let view = self
            .slots
            .get(slot_id)
            .ok_or_else(|| format!("插件卡片不可渲染：{slot_id}"))?;
        self.ensure_active(&view.plugin_id)?;
        let output = self
            .gateway
            .call(
                &view.plugin_id,
                witcode_core::plugin::gateway::CAP_SLOT_RENDER,
                json!({ "slotId": slot_id }),
            )
            .map_err(|error| error.to_string())?;
        serde_json::from_value(output).map_err(|error| format!("插件卡片内容无效：{error}"))
    }

    /// Registers projected MCP tools into a fresh engine registry.
    pub(crate) fn register_mcp_tools(&self, registry: &mut ToolRegistry) -> Result<(), String> {
        let mcp = lock(&self.mcp);
        for projection in mcp.catalog.iter() {
            let client = mcp
                .clients
                .get(&projection.server_id)
                .cloned()
                .ok_or_else(|| format!("MCP server {} 未连接", projection.server_id))?;
            registry
                .register(Arc::new(HostMcpTool::new(projection, client)))
                .map_err(|error| format!("注册 MCP 工具失败：{error}"))?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // MCP
    // -----------------------------------------------------------------------

    /// Records a pending MCP server declaration.
    pub(crate) fn mcp_install(&self, decl: McpServerDecl) -> Result<McpServerView, String> {
        let mut mcp = lock(&self.mcp);
        let record = mcp
            .registry
            .install(McpInstallRequest { decl })
            .map_err(mcp_error)?;
        let view = mcp_view(&mcp, &record);
        drop(mcp);
        self.sink.emit(
            EventRegistry::MCP_INSTALLED,
            json!({
                "serverId": record.id,
                "transport": record.transport.kind(),
            }),
        );
        Ok(view)
    }

    /// Confirms a pending server and connects it.
    ///
    /// stdio declarations fail closed without a sandbox execution world: the
    /// record stays pending and no process is spawned. HTTP servers use the
    /// minimal Streamable-HTTP transport.
    pub(crate) fn mcp_confirm(
        &self,
        server_id: &str,
        grants: McpGrants,
    ) -> Result<McpServerView, String> {
        let mut mcp = lock(&self.mcp);
        let record = mcp
            .registry
            .get(server_id)
            .cloned()
            .ok_or_else(|| format!("MCP server 未安装：{server_id}"))?;

        match &record.transport {
            McpTransportDecl::Stdio { .. } => {
                if !grants.mcp {
                    return Err(mcp_error(McpError::GrantRequired {
                        server_id: server_id.to_owned(),
                    }));
                }
                // Probe a confirmed copy: `prepare_stdio_startup` is the
                // fail-closed gate that returns `Unavailable` without a
                // sandbox. The record itself stays pending, so a later retry
                // cannot accidentally treat it as connected.
                let mut probe = record.clone();
                probe.state = McpInstallState::Confirmed;
                probe.grants = Some(grants);
                let error = prepare_stdio_startup(&probe, false).err();
                Err(mcp_error(error.unwrap_or(McpError::Unavailable {
                    reason: "stdio MCP server cannot be started".to_owned(),
                })))
            }
            McpTransportDecl::Http { url } => {
                let confirmed = mcp.registry.confirm(server_id, grants).map_err(mcp_error)?;
                if mcp.clients.contains_key(server_id) {
                    let mut view = mcp_view(&mcp, &confirmed);
                    view.tool_count = mcp
                        .catalog
                        .iter()
                        .filter(|projection| projection.server_id == server_id)
                        .count();
                    let tool_count = view.tool_count;
                    drop(mcp);
                    self.sink.emit(
                        EventRegistry::MCP_CONFIRMED,
                        json!({ "serverId": server_id, "tools": tool_count }),
                    );
                    return Ok(view);
                }
                let connect = connect_http(server_id, url, &confirmed.allowed_tools);
                match connect {
                    Ok((client, projections)) => {
                        if let Err(error) = mcp.catalog.register(projections) {
                            // Whole batch rejected; leave the install pending so
                            // the user can remove it or resolve the conflict.
                            let decl = record_to_decl(&confirmed);
                            let _ = mcp.registry.remove(server_id);
                            let _ = mcp.registry.install(McpInstallRequest { decl });
                            return Err(mcp_error(error));
                        }
                        mcp.clients.insert(server_id.to_owned(), client);
                        let mut view = mcp_view(&mcp, &confirmed);
                        view.tool_count = mcp
                            .catalog
                            .iter()
                            .filter(|projection| projection.server_id == server_id)
                            .count();
                        let tool_count = view.tool_count;
                        drop(mcp);
                        self.sink.emit(
                            EventRegistry::MCP_CONFIRMED,
                            json!({ "serverId": server_id, "tools": tool_count }),
                        );
                        Ok(view)
                    }
                    Err(error) => {
                        // Keep the confirmed record so the user can retry; no
                        // tools are registered without a successful handshake.
                        Err(error)
                    }
                }
            }
        }
    }

    /// Lists every MCP install record (no env values).
    pub(crate) fn mcp_list(&self) -> Vec<McpServerView> {
        let mcp = lock(&self.mcp);
        mcp.registry
            .list()
            .iter()
            .map(|record| {
                let mut view = mcp_view(&mcp, record);
                view.tool_count = mcp
                    .catalog
                    .iter()
                    .filter(|projection| projection.server_id == record.id)
                    .count();
                view
            })
            .collect()
    }

    /// Removes an MCP server, its client and every projected tool.
    pub(crate) fn mcp_remove(&self, server_id: &str) -> Result<(), String> {
        let mut mcp = lock(&self.mcp);
        mcp.registry.remove(server_id).map_err(mcp_error)?;
        mcp.clients.remove(server_id);
        mcp.catalog.remove_server(server_id);
        drop(mcp);
        self.sink
            .emit(EventRegistry::MCP_REMOVED, json!({ "serverId": server_id }));
        Ok(())
    }

    // -----------------------------------------------------------------------
    // P17 executable plugin host
    // -----------------------------------------------------------------------

    /// Returns the isolation view for one installed plugin.
    pub(crate) fn host_status(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        self.hosts.status(plugin_id)
    }

    /// Starts an executable plugin after trust/enabled/consent checks.
    pub(crate) fn host_start(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        self.hosts.start(plugin_id)
    }

    /// Stops a running executable plugin host.
    pub(crate) fn host_stop(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        self.hosts.stop(plugin_id)
    }

    /// Explicitly restarts an executable plugin host.
    pub(crate) fn host_restart(&self, plugin_id: &str) -> Result<PluginHostStatusView, String> {
        self.hosts.restart(plugin_id)
    }

    /// Routes one capability through the gateway or the executable host.
    pub(crate) fn host_call(
        &self,
        plugin_id: &str,
        capability: &str,
        payload: Value,
    ) -> Result<Value, String> {
        self.hosts.call(plugin_id, capability, payload)
    }

    // -----------------------------------------------------------------------
    // Internal lifecycle helpers
    // -----------------------------------------------------------------------

    fn installed_view(&self, record: &InstalledPlugin) -> InstalledPluginView {
        let (name, description, revision) = manifest_metadata(&self.installer, record);
        InstalledPluginView {
            id: record.id.clone(),
            name,
            version: record.version.clone(),
            digest: record.digest.clone(),
            path: record.path.clone(),
            enabled: record.enabled,
            trust: record.trust.as_str().to_owned(),
            consented_revision: record.consented_revision,
            consent_revision: revision,
            consent_required: revision > record.consented_revision,
            installed_at: record.installed_at.to_rfc3339(),
            description,
            grants: record.grants,
            signature: record.signature.clone(),
            signature_algorithm: record.signature_algorithm.clone(),
            signature_label: record.signature_label.clone(),
            integrity_ok: record.integrity_ok,
        }
    }

    fn ensure_active(&self, plugin_id: &str) -> Result<Activation, String> {
        self.installer.activation(plugin_id).map_err(market_error)
    }

    fn activate(&self, plugin_id: &str) -> Result<(), String> {
        // Compatibility layer (decision 0019 §7): a manifest with
        // `extension.main` is executable and must never enter the P15
        // in-process loader, even when enabled/trusted.
        if self.hosts.is_executable(plugin_id) {
            return Ok(());
        }
        let mut manager = lock(&self.manager);
        self.installer
            .activate_into(&mut manager, plugin_id)
            .map_err(market_error)?;
        self.slots.refresh_from(manager.registry());
        Ok(())
    }

    fn deactivate(&self, plugin_id: &str) {
        let mut manager = lock(&self.manager);
        if let Err(error) = self.installer.deactivate(&mut manager, plugin_id) {
            eprintln!("witcode: plugin {plugin_id} unload failed: {error}");
        }
        self.slots.refresh_from(manager.registry());
        self.gateway.unsubscribe_all(plugin_id);
        lock(&self.subscriptions).retain(|_, (owner, _)| owner != plugin_id);
    }
}

/// Desktop primitives shared with the plugin runtime.
pub(crate) struct PluginRuntimeWiring {
    /// Session store shared with the desktop state.
    pub store: Arc<Mutex<SessionStore>>,
    /// Projection hubs.
    pub hubs: Arc<Mutex<HashMap<String, ProjectionHub>>>,
    /// Projection subscribers.
    pub subscribers: Arc<Mutex<HashMap<String, Vec<Channel<ProjectionMessage>>>>>,
    /// Engine entries (for `running` flags).
    pub engines: Arc<Mutex<HashMap<String, SessionEngineEntry>>>,
    /// Approval bridge (for `notifications.list`).
    pub approval: Arc<ApprovalBridge>,
    /// Most recently opened session.
    pub current_session: Arc<Mutex<Option<String>>>,
}

impl PluginRuntime {
    /// Production constructor: connects every hook to the desktop session log.
    pub(crate) fn open_with_sink(
        data_root: &Path,
        wiring: PluginRuntimeWiring,
    ) -> Result<Self, String> {
        Self::open_with_sink_and_host_factory(
            data_root,
            wiring,
            Arc::new(host_manager::SandboxTransportFactory::new(data_root)),
        )
    }

    /// Constructor used by tests to inject a deterministic host transport.
    pub(crate) fn open_with_sink_and_host_factory(
        data_root: &Path,
        wiring: PluginRuntimeWiring,
        host_factory: Arc<dyn HostTransportFactory>,
    ) -> Result<Self, String> {
        let PluginRuntimeWiring {
            store,
            hubs,
            subscribers,
            engines,
            approval,
            current_session,
        } = wiring;
        let slots = Arc::new(SlotCatalog::new());
        let host = Arc::new(DesktopReadOnlyHost::new(
            Arc::clone(&store),
            Arc::clone(&hubs),
            engines,
            approval,
            Arc::clone(&slots),
        ));
        let sink = Arc::new(PluginEventSink::new(
            store,
            hubs,
            subscribers,
            current_session,
        ));
        let audit = witcode_core::plugin::audit::PluginAuditLog::for_data_root(data_root);
        let mut gateway = CapabilityGateway::new(host, audit);
        let sink_hook = Arc::clone(&sink);
        gateway.set_event_hook(Arc::new(move |kind, payload| {
            sink_hook.emit(kind, payload);
        }));
        let mut installer = PluginInstaller::new(data_root);
        let sink_hook = Arc::clone(&sink);
        installer.set_event_hook(Arc::new(move |kind, payload| {
            sink_hook.emit(kind, payload);
        }));
        let installer = Arc::new(installer);
        let gateway = Arc::new(gateway);
        let manager = PluginManager::new(host_version(), None);
        let hosts = HostRuntime::new(
            Arc::clone(&installer),
            Arc::clone(&gateway),
            Arc::clone(&sink),
            host_factory,
        );
        let mut runtime = Self {
            installer,
            manager: Mutex::new(manager),
            gateway,
            slots,
            subscriptions: Mutex::new(HashMap::new()),
            mcp: Mutex::new(McpRuntime::default()),
            sink,
            hosts,
        };
        runtime.activate_startup_plugins();
        Ok(runtime)
    }
}

// ---------------------------------------------------------------------------
// MCP transport/tool glue
// ---------------------------------------------------------------------------

/// `McpTransport` object for `McpClient`.
struct BoxTransport(Box<dyn McpTransport>);

impl McpTransport for BoxTransport {
    fn roundtrip(
        &mut self,
        request: &JsonRpcRequest,
        timeout: std::time::Duration,
    ) -> Result<JsonRpcResponse, McpError> {
        self.0.roundtrip(request, timeout)
    }

    fn notify(
        &mut self,
        notification: &JsonRpcNotification,
        timeout: std::time::Duration,
    ) -> Result<(), McpError> {
        self.0.notify(notification, timeout)
    }
}

fn connect_http(
    server_id: &str,
    url: &str,
    allowed_tools: &[String],
) -> Result<(McpConnection, Vec<McpToolProjection>), String> {
    let transport = HttpTransport::new(url).map_err(mcp_error)?;
    let mut client = McpClient::new(BoxTransport(Box::new(transport)));
    client
        .initialize(McpClientInfo {
            name: "witcode-desktop".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
        .map_err(mcp_error)?;
    client.notifications_initialized().map_err(mcp_error)?;
    let tools = client.list_tools().map_err(mcp_error)?;
    let projections = project_server_tools(server_id, &tools, allowed_tools).map_err(mcp_error)?;
    Ok((Arc::new(Mutex::new(client)), projections))
}

/// One projected MCP tool exposed to the engine registry.
struct HostMcpTool {
    spec: ToolSpec,
    raw_name: String,
    client: McpConnection,
}

impl HostMcpTool {
    fn new(projection: &McpToolProjection, client: McpConnection) -> Self {
        let declaration = &projection.declaration;
        Self {
            spec: ToolSpec {
                name: projection.exposed_name.clone(),
                description: declaration.description.clone(),
                input_schema: declaration.input_schema.clone(),
                output_safety: match declaration.output_safety {
                    witcode_core::profile::schema::OutputSafety::Compact => {
                        witcode_tools::OutputSafety::Compact
                    }
                    witcode_core::profile::schema::OutputSafety::Passthrough => {
                        witcode_tools::OutputSafety::Passthrough
                    }
                    witcode_core::profile::schema::OutputSafety::Exact => {
                        witcode_tools::OutputSafety::Exact
                    }
                },
                risk_level: RiskLevel::Medium,
                side_effect_scope: SideEffectScope::Workspace,
                read_only: false,
                destructive: false,
                always_ask: true,
            },
            raw_name: projection.raw_name.clone(),
            client,
        }
    }
}

impl Tool for HostMcpTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, _ctx: &mut ToolContext, args: Value) -> ToolResult {
        let mut client = lock(&self.client);
        match client.call_tool(&self.raw_name, args) {
            Ok(result) => {
                let body = serde_json::to_string(&result).unwrap_or_else(|_| "{}".to_owned());
                if result.is_error {
                    ToolResult::error_with_body(
                        "mcp_tool_error",
                        format!("MCP 工具 `{}` 返回错误", self.raw_name),
                        body,
                    )
                } else {
                    ToolResult::ok_with_body(format!("MCP 工具 `{}` 已完成", self.raw_name), body)
                }
            }
            Err(error) => ToolResult::error("mcp_error", error.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn manifest_metadata(
    installer: &PluginInstaller,
    record: &InstalledPlugin,
) -> (String, String, u64) {
    let path = installer
        .plugins_root()
        .join(&record.id)
        .join("plugin.json");
    let value = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let name = value
        .as_ref()
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(&record.id)
        .to_owned();
    let description = value
        .as_ref()
        .and_then(|value| value.get("description"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let revision = value
        .as_ref()
        .and_then(|value| {
            value.get("consentRevision").or_else(|| {
                value
                    .get("extension")
                    .and_then(|ext| ext.get("consentRevision"))
            })
        })
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (name, description, revision)
}

fn record_to_decl(record: &McpServerRecord) -> McpServerDecl {
    McpServerDecl {
        id: record.id.clone(),
        name: record.name.clone(),
        transport: record.transport.clone(),
        allowed_tools: record.allowed_tools.clone(),
        declaration_digest: record.declaration_digest.clone(),
        extra: record.extra.clone(),
    }
}

fn mcp_view(mcp: &McpRuntime, record: &McpServerRecord) -> McpServerView {
    let connected = mcp.clients.contains_key(&record.id);
    McpServerView {
        id: record.id.clone(),
        name: record.name.clone(),
        transport_kind: record.transport.kind().to_owned(),
        transport: serde_json::to_value(&record.transport).unwrap_or(Value::Null),
        allowed_tools: record.allowed_tools.clone(),
        env_keys: record.transport.env_keys().to_vec(),
        declaration_digest: record.declaration_digest.clone(),
        state: match record.state {
            McpInstallState::Pending => "pending",
            McpInstallState::Confirmed => "confirmed",
        }
        .to_owned(),
        connected,
        tool_count: 0,
        granted: record.grants.is_some_and(|grants| grants.mcp),
    }
}

fn market_error(error: MarketError) -> String {
    error.to_string()
}

fn mcp_error(error: McpError) -> String {
    error.to_string()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests;

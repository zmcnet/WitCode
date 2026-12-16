//! WitCode desktop shell: Tauri commands and application wiring.
//!
//! Command/ACL boundary is fixed by decision 0004 §4:
//!
//! - every command below is registered in `build.rs` (`AppManifest::commands`),
//!   `generate_handler!` and `capabilities/default.json`;
//! - the UI only reads projections and submits intents; it never mutates
//!   session state directly.

mod commands;
mod host;
mod plugin_host;
mod runtime_host;
mod state;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::Manager;
use tauri::State;
use witcode_core::projection::{ProjectionMessage, Snapshot, UserIntent};
use witcode_core::settings::Settings;

use commands::{
    FileEntryView, FileStatView, FileTextSliceView, MemoryCandidateView, MemoryPolicyInput,
    MemoryPolicyView, MemoryRecallView, MemoryRecordInput, MemoryRecordView, PartnerPanelView,
    PartnerProfileView, SecretsStatusView, SettingsView, SystemInfoView, WorkspaceEnsureView,
};
use host::ProviderTestView;
use runtime_host::{
    RuntimeCloseView, RuntimeDescriptorView, RuntimeDetectView, RuntimeLaunchView,
    RuntimeOutputView, RuntimeResumeView, RuntimeSendView, RuntimeSessionView, RuntimeStateView,
};
use state::{DesktopState, IntentResult, SessionSummary, SessionUsage};

/// Minimal, pure data returned to the UI. No business logic.
#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
}

#[tauri::command]
fn app_info() -> AppInfo {
    AppInfo {
        name: "WitCode".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// Creates or opens a session and returns its current projection snapshot.
#[tauri::command]
fn projection_open(
    state: State<'_, DesktopState>,
    session_id: Option<String>,
    workspace_path: Option<String>,
) -> Result<Snapshot, String> {
    state.open_session(session_id, workspace_path)
}

/// Re-fetches the snapshot for an open session.
#[tauri::command]
fn projection_snapshot(
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<Snapshot, String> {
    state.snapshot(&session_id)
}

/// Registers a projection channel. The initial snapshot is sent before the
/// channel is registered, per decision 0004 §4.
#[tauri::command]
fn projection_subscribe(
    state: State<'_, DesktopState>,
    session_id: String,
    channel: Channel<ProjectionMessage>,
) -> Result<(), String> {
    state.subscribe(&session_id, channel)
}

/// Applies a user intent: append to the log, update the hub, broadcast deltas.
#[tauri::command]
fn submit_intent(
    state: State<'_, DesktopState>,
    session_id: String,
    intent: UserIntent,
) -> Result<IntentResult, String> {
    state.submit_intent(&session_id, intent)
}

// H1 command wrappers. `p4_acl.rs` scans this file for `#[tauri::command]`, so
// every registered command keeps a thin annotated wrapper here even though the
// implementation lives in `commands.rs`.

/// Reads settings and secret availability; never includes key material.
#[tauri::command]
fn settings_get(state: State<'_, DesktopState>) -> Result<SettingsView, String> {
    commands::settings_get(state)
}

/// Validates and persists settings, then invalidates old engines.
#[tauri::command]
fn settings_save(state: State<'_, DesktopState>, settings: Settings) -> Result<(), String> {
    commands::settings_save(state, settings)
}

/// Reports whether the encrypted store exists and is unlocked.
#[tauri::command]
fn secrets_status(state: State<'_, DesktopState>) -> Result<SecretsStatusView, String> {
    commands::secrets_status(state)
}

/// Creates the encrypted store with a new master password and unlocks it.
#[tauri::command]
fn secrets_initialize(state: State<'_, DesktopState>, password: String) -> Result<(), String> {
    commands::secrets_initialize(state, password)
}

/// Decrypts the store into memory for this process.
#[tauri::command]
fn secrets_unlock(state: State<'_, DesktopState>, password: String) -> Result<(), String> {
    commands::secrets_unlock(state, password)
}

/// Forgets the in-memory secrets and stops engines holding old credentials.
#[tauri::command]
fn secrets_lock(state: State<'_, DesktopState>) -> Result<(), String> {
    commands::secrets_lock(state)
}

/// Encrypts one provider API key; the key is never echoed back.
#[tauri::command]
fn secrets_set_api_key(
    state: State<'_, DesktopState>,
    provider_id: String,
    api_key: String,
) -> Result<(), String> {
    commands::secrets_set_api_key(state, provider_id, api_key)
}

/// Removes a provider API key and re-encrypts the store.
#[tauri::command]
fn secrets_clear_api_key(
    state: State<'_, DesktopState>,
    provider_id: String,
) -> Result<(), String> {
    commands::secrets_clear_api_key(state, provider_id)
}

/// Sends one minimal non-streaming request to a configured provider.
#[tauri::command]
fn provider_test(
    state: State<'_, DesktopState>,
    provider_id: String,
) -> Result<ProviderTestView, String> {
    commands::provider_test(state, provider_id)
}

/// Resolves one pending approval by correlation id (closed-set decision).
#[tauri::command]
fn approval_answer(
    state: State<'_, DesktopState>,
    correlation_id: String,
    decision: String,
    reason: Option<String>,
    scope: Option<String>,
) -> Result<(), String> {
    commands::approval_answer(state, correlation_id, decision, reason, scope)
}

/// Lists sessions newest-updated first for the sidebar (decision 0015 §3.1).
#[tauri::command]
fn session_list(state: State<'_, DesktopState>) -> Result<Vec<SessionSummary>, String> {
    commands::session_list(state)
}

/// Aggregates token/cost usage for one session (decision 0015 §3.1).
#[tauri::command]
fn session_usage(
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<SessionUsage, String> {
    commands::session_usage(state, session_id)
}

// P14 partner commands. Every command stays a thin wrapper so `p4_acl.rs`
// sees the same annotated set that `generate_handler!` dispatches.

/// Lists built-in partner profiles (no credentials).
#[tauri::command]
fn partner_list(state: State<'_, DesktopState>) -> Result<Vec<PartnerProfileView>, String> {
    commands::partner_list(state)
}

/// Runs one partner consult for the current session.
#[tauri::command]
fn partner_consult(
    state: State<'_, DesktopState>,
    question: String,
    quorum: String,
    verbosity: String,
    partner_ids: Option<Vec<String>>,
) -> Result<PartnerPanelView, String> {
    commands::partner_consult(state, question, quorum, verbosity, partner_ids)
}

/// Rebuilds consult history from session events.
#[tauri::command]
fn partner_panels(
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<Vec<PartnerPanelView>, String> {
    commands::partner_panels(state, session_id)
}

// P14 memory commands.

/// Lists memory records with an optional filter.
#[tauri::command]
fn memory_list(
    state: State<'_, DesktopState>,
    filter: Option<commands::MemoryFilterInput>,
) -> Result<Vec<MemoryRecordView>, String> {
    commands::memory_list(state, filter)
}

/// Lists pending memory candidates.
#[tauri::command]
fn memory_candidates(
    state: State<'_, DesktopState>,
    session_id: Option<String>,
) -> Result<Vec<MemoryCandidateView>, String> {
    commands::memory_candidates(state, session_id)
}

/// Adds one user-authored memory record.
#[tauri::command]
fn memory_add(
    state: State<'_, DesktopState>,
    record: MemoryRecordInput,
) -> Result<MemoryRecordView, String> {
    commands::memory_add(state, record)
}

/// Confirms a pending candidate.
#[tauri::command]
fn memory_confirm(
    state: State<'_, DesktopState>,
    candidate_id: String,
) -> Result<MemoryRecordView, String> {
    commands::memory_confirm(state, candidate_id)
}

/// Rejects a pending candidate.
#[tauri::command]
fn memory_reject(state: State<'_, DesktopState>, candidate_id: String) -> Result<(), String> {
    commands::memory_reject(state, candidate_id)
}

/// Soft-deletes one memory record.
#[tauri::command]
fn memory_forget(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    commands::memory_forget(state, id)
}

/// Cascades a soft delete over one scope key.
#[tauri::command]
fn memory_forget_scope(
    state: State<'_, DesktopState>,
    scope: String,
    scope_key: String,
) -> Result<usize, String> {
    commands::memory_forget_scope(state, scope, scope_key)
}

/// Recall preview for the memory panel.
#[tauri::command]
fn memory_recall(
    state: State<'_, DesktopState>,
    query: String,
    top_k: Option<u64>,
) -> Result<Vec<MemoryRecallView>, String> {
    commands::memory_recall(state, query, top_k)
}

/// Updates the memory policy.
#[tauri::command]
fn memory_set_policy(
    state: State<'_, DesktopState>,
    policy: MemoryPolicyInput,
) -> Result<MemoryPolicyView, String> {
    commands::memory_set_policy(state, policy)
}

/// Enables/disables incognito for one session.
#[tauri::command]
fn memory_set_incognito(
    state: State<'_, DesktopState>,
    session_id: String,
    enabled: bool,
) -> Result<(), String> {
    commands::memory_set_incognito(state, session_id, enabled)
}

// P15 read-only web share commands.

/// Starts a localhost read-only share and returns `{url, token, port}`.
#[tauri::command]
fn web_share_start(
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<witcode_core::web::ShareInfo, String> {
    commands::web_share_start(state, session_id)
}

/// Stops the running share.
#[tauri::command]
fn web_share_stop(state: State<'_, DesktopState>) -> Result<bool, String> {
    commands::web_share_stop(state)
}

/// Reports whether a share runs and its URL/token/port.
#[tauri::command]
fn web_share_status(
    state: State<'_, DesktopState>,
) -> Result<witcode_core::web::ShareStatus, String> {
    commands::web_share_status(state)
}

// P15 plugin ecosystem commands. Views are camelCase; every command is a thin
// wrapper so `p4_acl.rs` sees the exact dispatch set.

/// Parses a local plugin index without installing.
#[tauri::command]
fn plugin_index_list(
    state: State<'_, DesktopState>,
    index_path: String,
) -> Result<Vec<witcode_core::plugin_market::IndexPlugin>, String> {
    commands::plugin_index_list(state, index_path)
}

/// Installs one local index entry.
#[tauri::command]
fn plugin_install(
    state: State<'_, DesktopState>,
    index_path: String,
    plugin_id: String,
) -> Result<plugin_host::InstalledPluginView, String> {
    commands::plugin_install(state, index_path, plugin_id)
}

/// Updates one installed plugin from a local index entry.
#[tauri::command]
fn plugin_update(
    state: State<'_, DesktopState>,
    index_path: String,
    plugin_id: String,
) -> Result<plugin_host::InstalledPluginView, String> {
    commands::plugin_update(state, index_path, plugin_id)
}

/// Uninstalls one plugin.
#[tauri::command]
fn plugin_uninstall(state: State<'_, DesktopState>, plugin_id: String) -> Result<(), String> {
    commands::plugin_uninstall(state, plugin_id)
}

/// Enables and activates one plugin.
#[tauri::command]
fn plugin_enable(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<plugin_host::InstalledPluginView, String> {
    commands::plugin_enable(state, plugin_id)
}

/// Disables and unloads one plugin.
#[tauri::command]
fn plugin_disable(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<plugin_host::InstalledPluginView, String> {
    commands::plugin_disable(state, plugin_id)
}

/// Marks the current declaration digest trusted.
#[tauri::command]
fn plugin_trust(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<plugin_host::InstalledPluginView, String> {
    commands::plugin_trust(state, plugin_id)
}

/// Lists installed plugins with trust/consent/grants.
#[tauri::command]
fn plugin_list(
    state: State<'_, DesktopState>,
) -> Result<Vec<plugin_host::InstalledPluginView>, String> {
    commands::plugin_list(state)
}

/// Replaces one plugin's grant set.
#[tauri::command]
fn plugin_grants_set(
    state: State<'_, DesktopState>,
    plugin_id: String,
    grants: witcode_core::plugin::grants::PluginGrants,
) -> Result<plugin_host::InstalledPluginView, String> {
    commands::plugin_grants_set(state, plugin_id, grants)
}

/// Alias for the plugin panel's frozen `plugin_set_grants` name.
#[tauri::command]
fn plugin_set_grants(
    state: State<'_, DesktopState>,
    plugin_id: String,
    grants: witcode_core::plugin::grants::PluginGrants,
) -> Result<plugin_host::InstalledPluginView, String> {
    commands::plugin_set_grants(state, plugin_id, grants)
}

/// Executes one capability through the plugin gateway.
#[tauri::command]
fn plugin_call(
    state: State<'_, DesktopState>,
    plugin_id: String,
    capability: String,
    payload: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    commands::plugin_call(state, plugin_id, capability, payload)
}

/// Subscribes one plugin to a gateway capability.
#[tauri::command]
fn plugin_subscribe(
    state: State<'_, DesktopState>,
    plugin_id: String,
    capability: String,
    filter: Option<serde_json::Value>,
) -> Result<u64, String> {
    commands::plugin_subscribe(state, plugin_id, capability, filter)
}

/// Removes one plugin subscription.
#[tauri::command]
fn plugin_unsubscribe(
    state: State<'_, DesktopState>,
    plugin_id: Option<String>,
    subscription_id: u64,
) -> Result<(), String> {
    commands::plugin_unsubscribe(state, plugin_id, subscription_id)
}

// P17 executable plugin host commands (decision 0019 §6). These are the
// frozen command names the isolation panel invokes.

/// Returns the isolation status for one installed plugin.
#[tauri::command]
fn plugin_host_status(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<plugin_host::PluginHostStatusView, String> {
    commands::plugin_host_status(state, plugin_id)
}

/// Starts one executable plugin after trust/enabled/consent checks.
#[tauri::command]
fn plugin_host_start(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<plugin_host::PluginHostStatusView, String> {
    commands::plugin_host_start(state, plugin_id)
}

/// Stops one running executable plugin host.
#[tauri::command]
fn plugin_host_stop(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<plugin_host::PluginHostStatusView, String> {
    commands::plugin_host_stop(state, plugin_id)
}

/// Explicitly restarts one executable plugin host.
#[tauri::command]
fn plugin_host_restart(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<plugin_host::PluginHostStatusView, String> {
    commands::plugin_host_restart(state, plugin_id)
}

/// Invokes one host or plugin capability through the P17 host path.
#[tauri::command]
fn plugin_host_call(
    state: State<'_, DesktopState>,
    plugin_id: String,
    capability: String,
    payload: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    commands::plugin_host_call(state, plugin_id, capability, payload)
}

/// Lists trusted+enabled plugin slots.
#[tauri::command]
fn slot_list(
    state: State<'_, DesktopState>,
    slot: Option<String>,
) -> Result<Vec<plugin_host::SlotView>, String> {
    commands::slot_list(state, slot)
}

/// Renders one slot through the gateway.
#[tauri::command]
fn slot_render(
    state: State<'_, DesktopState>,
    slot_id: String,
) -> Result<plugin_host::SlotContent, String> {
    commands::slot_render(state, slot_id)
}

/// Records a pending MCP server declaration.
#[tauri::command]
fn mcp_install(
    state: State<'_, DesktopState>,
    decl: witcode_core::mcp::McpServerDecl,
) -> Result<plugin_host::McpServerView, String> {
    commands::mcp_install(state, decl)
}

/// Confirms and connects a pending MCP server.
#[tauri::command]
fn mcp_confirm(
    state: State<'_, DesktopState>,
    id: String,
    grants: witcode_core::mcp::McpGrants,
) -> Result<plugin_host::McpServerView, String> {
    commands::mcp_confirm(state, id, grants)
}

/// Lists MCP servers.
#[tauri::command]
fn mcp_list(state: State<'_, DesktopState>) -> Result<Vec<plugin_host::McpServerView>, String> {
    commands::mcp_list(state)
}

/// Removes an MCP server and its projected tools.
#[tauri::command]
fn mcp_remove(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    commands::mcp_remove(state, id)
}

// P16 external runtime commands. Every command stays a thin wrapper so
// `p4_acl.rs` sees the same annotated set that `generate_handler!` dispatches.

/// Lists built-in + user external runtime descriptors.
#[tauri::command]
fn runtime_descriptors(
    state: State<'_, DesktopState>,
) -> Result<Vec<RuntimeDescriptorView>, String> {
    commands::runtime_descriptors(state)
}

/// Detects installed external runtimes (read-only process/env hints).
#[tauri::command]
fn runtime_detect(state: State<'_, DesktopState>) -> Result<Vec<RuntimeDetectView>, String> {
    commands::runtime_detect(state)
}

/// Launches an external runtime after approval.
#[tauri::command]
fn runtime_launch(
    state: State<'_, DesktopState>,
    descriptor_id: String,
    workspace: Option<String>,
    pane_id: Option<String>,
) -> Result<RuntimeLaunchView, String> {
    commands::runtime_launch(state, descriptor_id, workspace, pane_id)
}

/// Sends text to a runtime after an explicit approval; rejected by default.
#[tauri::command]
fn runtime_send_text(
    state: State<'_, DesktopState>,
    runtime_id: String,
    text: String,
) -> Result<RuntimeSendView, String> {
    commands::runtime_send_text(state, runtime_id, text)
}

/// Returns the arbitrated runtime state + explain chain.
#[tauri::command]
fn runtime_state(
    state: State<'_, DesktopState>,
    runtime_id: String,
) -> Result<RuntimeStateView, String> {
    commands::runtime_state(state, runtime_id)
}

/// Returns incremental output since `since_seq`.
#[tauri::command]
fn runtime_output(
    state: State<'_, DesktopState>,
    runtime_id: String,
    since_seq: Option<u64>,
) -> Result<RuntimeOutputView, String> {
    commands::runtime_output(state, runtime_id, since_seq)
}

/// Closes a runtime PTY and keeps metadata unless `forget` is true.
#[tauri::command]
fn runtime_close(
    state: State<'_, DesktopState>,
    runtime_id: String,
    forget: Option<bool>,
) -> Result<RuntimeCloseView, String> {
    commands::runtime_close(state, runtime_id, forget)
}

/// Lists persisted runtime panes for layout restoration.
#[tauri::command]
fn runtime_sessions(state: State<'_, DesktopState>) -> Result<Vec<RuntimeSessionView>, String> {
    commands::runtime_sessions(state)
}

/// Resumes a persisted runtime using its resume template.
#[tauri::command]
fn runtime_resume(
    state: State<'_, DesktopState>,
    runtime_id: String,
) -> Result<RuntimeResumeView, String> {
    commands::runtime_resume(state, runtime_id)
}

/// Pins/unpins a runtime pane.
#[tauri::command]
fn runtime_pin(
    state: State<'_, DesktopState>,
    runtime_id: String,
    pinned: bool,
) -> Result<RuntimeSessionView, String> {
    commands::runtime_pin(state, runtime_id, pinned)
}

/// Stores or clears the native session reference used by resume.
#[tauri::command]
fn runtime_set_native_session_ref(
    state: State<'_, DesktopState>,
    runtime_id: String,
    session_ref: Option<String>,
) -> Result<RuntimeSessionView, String> {
    commands::runtime_set_native_session_ref(state, runtime_id, session_ref)
}

/// Injects an external hook/OSC state signal (fail-closed on bad values).
#[tauri::command]
fn runtime_ingest_signal(
    state: State<'_, DesktopState>,
    runtime_id: String,
    source: String,
    status: String,
    rule_id: Option<String>,
    evidence: Option<String>,
) -> Result<RuntimeStateView, String> {
    commands::runtime_ingest_signal(state, runtime_id, source, status, rule_id, evidence)
}

// ZCode UI adapter commands. Thin wrappers keep `p4_acl.rs`'s annotated set in
// sync with the dispatch table; argument names are sent camelCase by the UI.

/// Returns desktop shell facts (`homedir`, `platform`).
#[tauri::command]
fn zcode_system_info() -> SystemInfoView {
    commands::zcode_system_info()
}

/// Ensures `<data_root>/workspaces/default` exists.
#[tauri::command]
fn zcode_workspace_ensure(state: State<'_, DesktopState>) -> Result<WorkspaceEnsureView, String> {
    commands::zcode_workspace_ensure(state)
}

/// Lists one directory (non-recursive, dotfiles hidden by default).
#[tauri::command]
fn zcode_fs_readdir(
    state: State<'_, DesktopState>,
    path: String,
    include_hidden: Option<bool>,
) -> Result<Vec<FileEntryView>, String> {
    commands::zcode_fs_readdir(state, path, include_hidden)
}

/// Stats one path (follows symlinks).
#[tauri::command]
fn zcode_fs_stat(state: State<'_, DesktopState>, path: String) -> Result<FileStatView, String> {
    commands::zcode_fs_stat(state, path)
}

/// Reads a bounded UTF-8 slice of one regular file.
#[tauri::command]
fn zcode_fs_read_text(
    state: State<'_, DesktopState>,
    path: String,
    offset: Option<u64>,
    length: Option<u64>,
) -> Result<FileTextSliceView, String> {
    commands::zcode_fs_read_text(state, path, offset, length)
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            // `WITCODE_DATA_DIR` lets development builds keep settings,
            // secrets, sessions and artifacts in a scratch directory.
            let data_dir = match std::env::var_os("WITCODE_DATA_DIR") {
                Some(path) if !path.is_empty() => std::path::PathBuf::from(path),
                _ => app.path().app_data_dir()?,
            };
            let state = DesktopState::new(data_dir)
                .map_err(|err| -> Box<dyn std::error::Error> { err.into() })?;
            state.attach_app_handle(app.handle().clone());
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            projection_open,
            projection_snapshot,
            projection_subscribe,
            submit_intent,
            settings_get,
            settings_save,
            secrets_status,
            secrets_initialize,
            secrets_unlock,
            secrets_lock,
            secrets_set_api_key,
            secrets_clear_api_key,
            provider_test,
            approval_answer,
            session_list,
            session_usage,
            partner_list,
            partner_consult,
            partner_panels,
            memory_list,
            memory_candidates,
            memory_add,
            memory_confirm,
            memory_reject,
            memory_forget,
            memory_forget_scope,
            memory_recall,
            memory_set_policy,
            memory_set_incognito,
            web_share_start,
            web_share_stop,
            web_share_status,
            plugin_index_list,
            plugin_install,
            plugin_update,
            plugin_uninstall,
            plugin_enable,
            plugin_disable,
            plugin_trust,
            plugin_list,
            plugin_grants_set,
            plugin_set_grants,
            plugin_call,
            plugin_subscribe,
            plugin_unsubscribe,
            plugin_host_status,
            plugin_host_start,
            plugin_host_stop,
            plugin_host_restart,
            plugin_host_call,
            slot_list,
            slot_render,
            mcp_install,
            mcp_confirm,
            mcp_list,
            mcp_remove,
            runtime_descriptors,
            runtime_detect,
            runtime_launch,
            runtime_send_text,
            runtime_state,
            runtime_output,
            runtime_close,
            runtime_sessions,
            runtime_resume,
            runtime_pin,
            runtime_set_native_session_ref,
            runtime_ingest_signal,
            zcode_system_info,
            zcode_workspace_ensure,
            zcode_fs_readdir,
            zcode_fs_stat,
            zcode_fs_read_text
        ])
        .run(tauri::generate_context!())
        .expect("error while running WitCode");
}

//! H1 Tauri commands: settings, encrypted secrets, provider test and approval
//! answers (decision 0014 §6).
//!
//! Every command returns a readable error string; the UI surfaces it verbatim.
//! None of these commands returns an API key: only "configured" provider ids.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use witcode_core::approval::ApprovalDecision;
use witcode_core::mcp::{McpGrants, McpServerDecl};
use witcode_core::memory::{
    MemoryAutoExtract, MemoryDurability, MemoryFilter, MemoryKind, MemoryPolicy, MemoryRecord,
    MemoryScope, MemorySource, MemoryStatus,
};
use witcode_core::partner::{
    ConsultEnvelope, ConsultPanel, ConsultSynthesis, PartnerConsultResult, PartnerProfile,
    ProjectionVerbosity, Quorum,
};
use witcode_core::plugin::grants::PluginGrants;
use witcode_core::plugin_market::IndexPlugin;
use witcode_core::secrets::SecretsStatus;
use witcode_core::settings::Settings;
use witcode_core::web::{ShareInfo, ShareStatus};

use crate::plugin_host::{
    InstalledPluginView, McpServerView, PluginHostStatusView, SlotContent, SlotView,
};
use crate::runtime_host::{
    RuntimeCloseView, RuntimeDescriptorView, RuntimeDetectView, RuntimeLaunchView,
    RuntimeOutputView, RuntimeResumeView, RuntimeSendView, RuntimeSessionView, RuntimeStateView,
};

use crate::host::ProviderTestView;
use crate::state::{DesktopState, SessionSummary, SessionUsage};

/// Snapshot returned by `settings_get` (no credentials).
///
/// The `Settings` document is flattened into the root so the UI receives the
/// provider list, active id, workspace and budget directly, matching decision
/// 0014 §6's `SettingsView`; `secrets`/`configured_providers` are additive.
#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    #[serde(flatten)]
    pub settings: Settings,
    pub secrets: SecretsStatusView,
    pub configured_providers: Vec<String>,
}

/// Whether the encrypted store exists and is currently unlocked in memory.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SecretsStatusView {
    pub initialized: bool,
    pub unlocked: bool,
}

fn secrets_status_view(state: &DesktopState) -> Result<SecretsStatusView, String> {
    let unlocked = state
        .secrets
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some();
    let initialized = match state.secrets_store.status() {
        Ok(SecretsStatus::NotInitialized) => false,
        Ok(SecretsStatus::Locked) => true,
        Err(err) => return Err(err.to_string()),
    };
    Ok(SecretsStatusView {
        initialized,
        unlocked,
    })
}

fn configured_providers(state: &DesktopState) -> Vec<String> {
    let settings = state.settings_snapshot();
    let secrets = state
        .secrets
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(session) = secrets.as_ref() else {
        return Vec::new();
    };
    settings
        .providers
        .iter()
        .filter(|provider| {
            session
                .get(&provider.id)
                .map(|key| !key.trim().is_empty())
                .unwrap_or(false)
        })
        .map(|provider| provider.id.clone())
        .collect()
}

/// Reads settings and secret availability; never includes key material.
pub fn settings_get(state: State<'_, DesktopState>) -> Result<SettingsView, String> {
    Ok(SettingsView {
        settings: state.settings_snapshot(),
        secrets: secrets_status_view(&state)?,
        configured_providers: configured_providers(&state),
    })
}

/// Validates and persists settings, then drops engines built for the old
/// configuration. Running turns are cancelled.
pub fn settings_save(state: State<'_, DesktopState>, settings: Settings) -> Result<(), String> {
    state
        .settings_store
        .save(&settings)
        .map_err(|err| format!("保存设置失败：{err}"))?;
    let saved = state
        .settings_store
        .load()
        .map_err(|err| format!("重新读取设置失败：{err}"))?;
    let memory_policy = {
        let mut current = state
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *current = saved;
        current.memory_policy.clone()
    };
    state
        .memory
        .set_policy(memory_policy)
        .map_err(|err| format!("同步记忆策略失败：{err}"))?;
    state.invalidate_engines();
    Ok(())
}

/// Reports whether the secrets file exists and is unlocked in this process.
pub fn secrets_status(state: State<'_, DesktopState>) -> Result<SecretsStatusView, String> {
    secrets_status_view(&state)
}

/// Creates the encrypted store with a new master password and unlocks it.
pub fn secrets_initialize(state: State<'_, DesktopState>, password: String) -> Result<(), String> {
    let mut slot = state
        .secrets
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.is_some() {
        return Err("密钥库已解锁，无需重复初始化".to_owned());
    }
    let session = state
        .secrets_store
        .initialize(&password)
        .map_err(|err| format!("初始化密钥库失败：{err}"))?;
    *slot = Some(session);
    drop(slot);
    state.invalidate_engines();
    Ok(())
}

/// Decrypts the store into memory for this process.
pub fn secrets_unlock(state: State<'_, DesktopState>, password: String) -> Result<(), String> {
    let mut slot = state
        .secrets
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.is_some() {
        return Ok(());
    }
    let session = state
        .secrets_store
        .unlock(&password)
        .map_err(|err| format!("解锁密钥库失败：{err}"))?;
    *slot = Some(session);
    drop(slot);
    state.invalidate_engines();
    Ok(())
}

/// Forgets the in-memory secrets and stops engines holding old credentials.
pub fn secrets_lock(state: State<'_, DesktopState>) -> Result<(), String> {
    let session = state
        .secrets
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(mut session) = session {
        session.lock();
    }
    state.invalidate_engines();
    Ok(())
}

/// Encrypts one provider API key; the key is never echoed back.
pub fn secrets_set_api_key(
    state: State<'_, DesktopState>,
    provider_id: String,
    api_key: String,
) -> Result<(), String> {
    if api_key.trim().is_empty() {
        return Err("API key 不能为空".to_owned());
    }
    {
        let mut slot = state
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = slot
            .as_mut()
            .ok_or_else(|| "密钥库未解锁：请先解锁密钥库".to_owned())?;
        session
            .set(&provider_id, api_key.trim())
            .map_err(|err| format!("写入 API key 失败：{err}"))?;
        session
            .save(&state.secrets_store)
            .map_err(|err| format!("保存密钥库失败：{err}"))?;
    }
    state.invalidate_engines();
    Ok(())
}

/// Removes a provider API key and re-encrypts the store.
pub fn secrets_clear_api_key(
    state: State<'_, DesktopState>,
    provider_id: String,
) -> Result<(), String> {
    {
        let mut slot = state
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = slot
            .as_mut()
            .ok_or_else(|| "密钥库未解锁：请先解锁密钥库".to_owned())?;
        session
            .remove(&provider_id)
            .map_err(|err| format!("清除 API key 失败：{err}"))?;
        session
            .save(&state.secrets_store)
            .map_err(|err| format!("保存密钥库失败：{err}"))?;
    }
    state.invalidate_engines();
    Ok(())
}

/// Sends one minimal non-streaming request to a configured provider.
pub fn provider_test(
    state: State<'_, DesktopState>,
    provider_id: String,
) -> Result<ProviderTestView, String> {
    state.test_provider(&provider_id)
}

/// Resolves one pending approval by correlation id (closed-set decision).
pub fn approval_answer(
    state: State<'_, DesktopState>,
    correlation_id: String,
    decision: String,
    reason: Option<String>,
    scope: Option<String>,
) -> Result<(), String> {
    let decision = parse_approval_decision(&decision, reason, scope)?;
    state.approval.answer(&correlation_id, decision)
}

/// Lists sessions for the sidebar, newest `updated_at` first.
pub fn session_list(state: State<'_, DesktopState>) -> Result<Vec<SessionSummary>, String> {
    state.session_summaries()
}

/// Aggregates recorded token/cost usage for one session.
pub fn session_usage(
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<SessionUsage, String> {
    state.session_usage(&session_id)
}

// ---------------------------------------------------------------------------
// P15 read-only web share (decision 0017 §8)
// ---------------------------------------------------------------------------

/// Starts a localhost read-only share for one session.
///
/// Returns `{url, token, port}`; the page is served only under that token.
pub fn web_share_start(
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<ShareInfo, String> {
    state.start_share(&session_id)
}

/// Stops the running share; `false` means nothing was running.
pub fn web_share_stop(state: State<'_, DesktopState>) -> Result<bool, String> {
    Ok(state.stop_share())
}

/// Reports whether a share runs and its URL/token/port.
pub fn web_share_status(state: State<'_, DesktopState>) -> Result<ShareStatus, String> {
    Ok(state.share_status())
}

// ---------------------------------------------------------------------------
// P15 plugin ecosystem commands (decision 0017 §1–§4)
// ---------------------------------------------------------------------------

/// Parses one local index file; nothing is installed.
pub fn plugin_index_list(
    state: State<'_, DesktopState>,
    index_path: String,
) -> Result<Vec<IndexPlugin>, String> {
    state.plugins.index_list(&index_path)
}

/// Installs one local index entry; the new record starts pending.
pub fn plugin_install(
    state: State<'_, DesktopState>,
    index_path: String,
    plugin_id: String,
) -> Result<InstalledPluginView, String> {
    state.plugins.install(&index_path, &plugin_id)
}

/// Updates an installed plugin from a local index entry.
pub fn plugin_update(
    state: State<'_, DesktopState>,
    index_path: String,
    plugin_id: String,
) -> Result<InstalledPluginView, String> {
    state.plugins.update(&index_path, &plugin_id)
}

/// Deletes an installed plugin and unloads its contributions.
pub fn plugin_uninstall(state: State<'_, DesktopState>, plugin_id: String) -> Result<(), String> {
    state.plugins.uninstall(&plugin_id)
}

/// Enables and activates one installed plugin.
pub fn plugin_enable(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<InstalledPluginView, String> {
    state.plugins.enable(&plugin_id)
}

/// Disables and unloads one installed plugin.
pub fn plugin_disable(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<InstalledPluginView, String> {
    state.plugins.disable(&plugin_id)
}

/// Marks the current declaration digest trusted.
pub fn plugin_trust(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<InstalledPluginView, String> {
    state.plugins.trust(&plugin_id)
}

/// Lists installed plugins with trust/consent/grants.
pub fn plugin_list(state: State<'_, DesktopState>) -> Result<Vec<InstalledPluginView>, String> {
    state.plugins.list_plugins()
}

/// Replaces the runtime grant set for one plugin.
pub fn plugin_grants_set(
    state: State<'_, DesktopState>,
    plugin_id: String,
    grants: PluginGrants,
) -> Result<InstalledPluginView, String> {
    state.plugins.set_grants(&plugin_id, grants)
}

/// Alias kept for the plugin panel's frozen command name.
pub fn plugin_set_grants(
    state: State<'_, DesktopState>,
    plugin_id: String,
    grants: PluginGrants,
) -> Result<InstalledPluginView, String> {
    state.plugins.set_grants(&plugin_id, grants)
}

/// Executes one gateway capability for a trusted+enabled plugin.
pub fn plugin_call(
    state: State<'_, DesktopState>,
    plugin_id: String,
    capability: String,
    payload: Option<Value>,
) -> Result<Value, String> {
    state.plugins.call(
        &plugin_id,
        &capability,
        payload.unwrap_or_else(|| json!({})),
    )
}

/// Subscribes a plugin to one capability; returns the subscription id.
pub fn plugin_subscribe(
    state: State<'_, DesktopState>,
    plugin_id: String,
    capability: String,
    filter: Option<Value>,
) -> Result<u64, String> {
    state
        .plugins
        .subscribe(&plugin_id, &capability, filter.unwrap_or_else(|| json!({})))
}

/// Removes one plugin subscription.
pub fn plugin_unsubscribe(
    state: State<'_, DesktopState>,
    plugin_id: Option<String>,
    subscription_id: u64,
) -> Result<(), String> {
    state
        .plugins
        .unsubscribe(plugin_id.as_deref(), subscription_id)
}

// ---------------------------------------------------------------------------
// P17 executable plugin host commands (decision 0019 §6)
// ---------------------------------------------------------------------------

/// Returns the isolation status for one installed plugin.
pub fn plugin_host_status(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<PluginHostStatusView, String> {
    state.plugins.host_status(&plugin_id)
}

/// Starts one executable plugin after the trust/enabled/consent gate.
pub fn plugin_host_start(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<PluginHostStatusView, String> {
    state.plugins.host_start(&plugin_id)
}

/// Stops one running executable plugin host.
pub fn plugin_host_stop(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<PluginHostStatusView, String> {
    state.plugins.host_stop(&plugin_id)
}

/// Explicitly restarts one executable plugin host.
pub fn plugin_host_restart(
    state: State<'_, DesktopState>,
    plugin_id: String,
) -> Result<PluginHostStatusView, String> {
    state.plugins.host_restart(&plugin_id)
}

/// Invokes one host or plugin capability through the P17 host path.
pub fn plugin_host_call(
    state: State<'_, DesktopState>,
    plugin_id: String,
    capability: String,
    payload: Option<Value>,
) -> Result<Value, String> {
    state.plugins.host_call(
        &plugin_id,
        &capability,
        payload.unwrap_or_else(|| json!({})),
    )
}

/// Lists trusted+enabled plugin slots, optionally filtered by target slot.
pub fn slot_list(
    state: State<'_, DesktopState>,
    slot: Option<String>,
) -> Result<Vec<SlotView>, String> {
    Ok(state.plugins.slots(slot.as_deref()))
}

/// Renders one slot through the audited `slot.render` capability.
pub fn slot_render(state: State<'_, DesktopState>, slot_id: String) -> Result<SlotContent, String> {
    state.plugins.render_slot(&slot_id)
}

// ---------------------------------------------------------------------------
// P15 MCP commands (decision 0017 §5)
// ---------------------------------------------------------------------------

/// Records a pending MCP server declaration.
pub fn mcp_install(
    state: State<'_, DesktopState>,
    decl: McpServerDecl,
) -> Result<McpServerView, String> {
    state.plugins.mcp_install(decl)
}

/// Confirms a pending MCP server and connects it (HTTP only in P15 without a
/// sandbox execution world; stdio fails closed and never spawns).
pub fn mcp_confirm(
    state: State<'_, DesktopState>,
    id: String,
    grants: McpGrants,
) -> Result<McpServerView, String> {
    let view = state.plugins.mcp_confirm(&id, grants)?;
    state.invalidate_engines();
    Ok(view)
}

/// Lists MCP servers and their connection/tool counts.
pub fn mcp_list(state: State<'_, DesktopState>) -> Result<Vec<McpServerView>, String> {
    Ok(state.plugins.mcp_list())
}

/// Removes an MCP server, its client and projected tools.
pub fn mcp_remove(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    state.plugins.mcp_remove(&id)?;
    state.invalidate_engines();
    Ok(())
}

// ---------------------------------------------------------------------------
// P16 external agent runtime commands
// ---------------------------------------------------------------------------

/// Lists built-in + user descriptors with current detection status.
pub fn runtime_descriptors(
    state: State<'_, DesktopState>,
) -> Result<Vec<RuntimeDescriptorView>, String> {
    Ok(state.runtimes.descriptors())
}

/// Runs read-only detection (`tasklist` process names + env hints).
pub fn runtime_detect(state: State<'_, DesktopState>) -> Result<Vec<RuntimeDetectView>, String> {
    Ok(state.runtimes.detect())
}

/// Launches one descriptor in the session workspace after approval.
pub fn runtime_launch(
    state: State<'_, DesktopState>,
    descriptor_id: String,
    workspace: Option<String>,
    pane_id: Option<String>,
) -> Result<RuntimeLaunchView, String> {
    let session = state.current_session_id();
    let settings = state.settings_snapshot();
    let workspace = workspace
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            session
                .as_deref()
                .map(|id| state.effective_workspace(&settings, id))
        })
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|path| path.display().to_string())
        })
        .ok_or_else(|| "无法确定运行时工作区".to_owned())?;
    state
        .runtimes
        .launch(session, &descriptor_id, &workspace, pane_id)
}

/// Sends one approved line to a runtime; denied by default.
pub fn runtime_send_text(
    state: State<'_, DesktopState>,
    runtime_id: String,
    text: String,
) -> Result<RuntimeSendView, String> {
    let session = state.current_session_id();
    state.runtimes.send_text(session, &runtime_id, &text)
}

/// Returns the arbitrated state and explain chain.
pub fn runtime_state(
    state: State<'_, DesktopState>,
    runtime_id: String,
) -> Result<RuntimeStateView, String> {
    state.runtimes.state(&runtime_id)
}

/// Reads output lines with `seq >= since_seq`.
pub fn runtime_output(
    state: State<'_, DesktopState>,
    runtime_id: String,
    since_seq: Option<u64>,
) -> Result<RuntimeOutputView, String> {
    state
        .runtimes
        .output(&runtime_id, since_seq.unwrap_or_default())
}

/// Terminates the PTY; metadata is kept unless `forget` is true.
pub fn runtime_close(
    state: State<'_, DesktopState>,
    runtime_id: String,
    forget: Option<bool>,
) -> Result<RuntimeCloseView, String> {
    state.runtimes.close(&runtime_id, forget.unwrap_or(false))
}

/// Lists persisted panes merged with live status.
pub fn runtime_sessions(state: State<'_, DesktopState>) -> Result<Vec<RuntimeSessionView>, String> {
    Ok(state.runtimes.sessions())
}

/// Resumes a persisted pane; unavailable references keep the pane.
pub fn runtime_resume(
    state: State<'_, DesktopState>,
    runtime_id: String,
) -> Result<RuntimeResumeView, String> {
    let session = state.current_session_id();
    state.runtimes.resume(session, &runtime_id)
}

/// Pins/unpins a runtime pane; pinned panes are never auto-replaced.
pub fn runtime_pin(
    state: State<'_, DesktopState>,
    runtime_id: String,
    pinned: bool,
) -> Result<RuntimeSessionView, String> {
    state.runtimes.pin(&runtime_id, pinned)
}

/// Stores/clears the native session reference used by `runtime_resume`.
pub fn runtime_set_native_session_ref(
    state: State<'_, DesktopState>,
    runtime_id: String,
    session_ref: Option<String>,
) -> Result<RuntimeSessionView, String> {
    state
        .runtimes
        .set_native_session_ref(&runtime_id, session_ref)
}

/// Injects an external hook/OSC state signal into a live runtime pane.
///
/// `source` is limited to `hook|osc` and `status` to the frozen vocabulary;
/// unknown runtimes and invalid values fail closed (decision 0020 §4).
pub fn runtime_ingest_signal(
    state: State<'_, DesktopState>,
    runtime_id: String,
    source: String,
    status: String,
    rule_id: Option<String>,
    evidence: Option<String>,
) -> Result<RuntimeStateView, String> {
    state
        .runtimes
        .ingest_signal(&runtime_id, &source, &status, rule_id, evidence)
}

// ---------------------------------------------------------------------------
// Partner views/commands (P14, decision 0016 §1/§3)
// ---------------------------------------------------------------------------

/// One partner profile row (camelCase view).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerProfileView {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub model: String,
    pub tags: Vec<String>,
    pub verbosity: String,
    pub deadline_ms: u64,
    pub max_tokens: u64,
    pub max_usd: f64,
    pub enabled: bool,
}

/// Snapshot-anchored evidence view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerEvidenceView {
    pub path: String,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
    pub excerpt: Option<String>,
    pub snapshot_digest: String,
}

/// Partner risk view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerRiskView {
    pub description: String,
    pub severity: String,
    pub evidence: Vec<PartnerEvidenceView>,
}

/// Validated partner result view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerResultView {
    pub verdict: String,
    pub guidance: String,
    pub risks: Vec<PartnerRiskView>,
    pub confidence: Option<f32>,
    pub assumptions: Vec<String>,
    pub blocking: bool,
    pub requested_info: Vec<String>,
}

/// One consult attempt view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerEnvelopeView {
    pub partner_id: String,
    pub profile_id: String,
    pub transport: String,
    pub attempt: u32,
    pub status: String,
    pub result: Option<PartnerResultView>,
    pub validation_errors: Vec<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
}

/// Quorum view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerQuorumView {
    pub kind: String,
    pub min: u32,
}

/// Synthesis view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerSynthesisView {
    pub verdict: String,
    pub guidance: String,
    pub dissent: Vec<String>,
    pub blocking_risks: Vec<PartnerRiskView>,
}

/// Panel view returned by `partner_consult` and `partner_panels`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerPanelView {
    pub decision_point_id: String,
    pub quorum: PartnerQuorumView,
    pub quorum_met: bool,
    pub envelopes: Vec<PartnerEnvelopeView>,
    pub synthesis: Option<PartnerSynthesisView>,
    pub created_at: Option<String>,
}

/// Lists partner profiles (never includes credentials).
pub fn partner_list(state: State<'_, DesktopState>) -> Result<Vec<PartnerProfileView>, String> {
    Ok(state
        .partner_registry()
        .list()
        .iter()
        .map(partner_profile_view)
        .collect())
}

/// Runs one manual consult for the current session.
pub fn partner_consult(
    state: State<'_, DesktopState>,
    question: String,
    quorum: String,
    verbosity: String,
    partner_ids: Option<Vec<String>>,
) -> Result<PartnerPanelView, String> {
    let quorum = parse_quorum_kind(&quorum)?;
    let verbosity = parse_verbosity(&verbosity)?;
    let panel = state.consult_partners(&question, quorum, verbosity, partner_ids)?;
    Ok(partner_panel_view(panel, None))
}

/// Rebuilds consult history from `partner/consulted` events.
pub fn partner_panels(
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<Vec<PartnerPanelView>, String> {
    let panels = state.partner_panels(&session_id)?;
    Ok(panels
        .into_iter()
        .map(|panel| partner_panel_view(panel, None))
        .collect())
}

fn partner_profile_view(profile: &PartnerProfile) -> PartnerProfileView {
    PartnerProfileView {
        id: profile.id.clone(),
        display_name: profile.display_name.clone(),
        description: profile.description.clone(),
        model: profile.model.clone(),
        tags: profile.tags.clone(),
        verbosity: profile.projection.as_str().to_owned(),
        deadline_ms: profile.deadline_ms,
        max_tokens: profile.max_tokens,
        max_usd: profile.max_usd,
        enabled: profile.enabled,
    }
}

fn partner_panel_view(panel: ConsultPanel, created_at: Option<String>) -> PartnerPanelView {
    PartnerPanelView {
        decision_point_id: panel.decision_point_id,
        quorum: PartnerQuorumView {
            kind: panel.quorum.kind.as_str().to_owned(),
            min: panel.quorum.min,
        },
        quorum_met: panel.quorum_met,
        envelopes: panel.envelopes.iter().map(partner_envelope_view).collect(),
        synthesis: panel.synthesis.as_ref().map(partner_synthesis_view),
        created_at,
    }
}

fn partner_envelope_view(envelope: &ConsultEnvelope) -> PartnerEnvelopeView {
    PartnerEnvelopeView {
        partner_id: envelope.partner_id.clone(),
        profile_id: envelope.profile_id.clone(),
        transport: envelope.transport.as_str().to_owned(),
        attempt: envelope.attempt,
        status: envelope.status.as_str().to_owned(),
        result: envelope.result.as_ref().map(partner_result_view),
        validation_errors: envelope.validation_errors.clone(),
        started_at: Some(envelope.started_at.to_rfc3339()),
        ended_at: Some(envelope.ended_at.to_rfc3339()),
    }
}

fn partner_result_view(result: &PartnerConsultResult) -> PartnerResultView {
    PartnerResultView {
        verdict: result.verdict.as_str().to_owned(),
        guidance: result.guidance.clone(),
        risks: result
            .risks
            .iter()
            .map(|risk| PartnerRiskView {
                description: risk.description.clone(),
                severity: risk.severity.as_str().to_owned(),
                evidence: risk
                    .evidence
                    .iter()
                    .map(|evidence| PartnerEvidenceView {
                        path: evidence.path.clone(),
                        start_line: evidence.start_line,
                        end_line: evidence.end_line,
                        excerpt: evidence.excerpt.clone(),
                        snapshot_digest: evidence.snapshot_digest.clone(),
                    })
                    .collect(),
            })
            .collect(),
        confidence: result.confidence,
        assumptions: result.assumptions.clone(),
        blocking: result.blocking,
        requested_info: result.requested_info.clone(),
    }
}

fn partner_synthesis_view(synthesis: &ConsultSynthesis) -> PartnerSynthesisView {
    PartnerSynthesisView {
        verdict: synthesis.verdict.as_str().to_owned(),
        guidance: synthesis.guidance.clone(),
        dissent: synthesis.dissent.clone(),
        blocking_risks: synthesis
            .blocking_risks
            .iter()
            .map(|risk| PartnerRiskView {
                description: risk.description.clone(),
                severity: risk.severity.as_str().to_owned(),
                evidence: risk
                    .evidence
                    .iter()
                    .map(|evidence| PartnerEvidenceView {
                        path: evidence.path.clone(),
                        start_line: evidence.start_line,
                        end_line: evidence.end_line,
                        excerpt: evidence.excerpt.clone(),
                        snapshot_digest: evidence.snapshot_digest.clone(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn parse_quorum_kind(raw: &str) -> Result<Quorum, String> {
    match raw.trim() {
        "any" | "" => Ok(Quorum::any()),
        "majority" => Ok(Quorum::majority()),
        "all" => Ok(Quorum::all()),
        other => Err(format!("未知 quorum：{other}（可选 any/majority/all）")),
    }
}

fn parse_verbosity(raw: &str) -> Result<ProjectionVerbosity, String> {
    match raw.trim() {
        "min" | "" => Ok(ProjectionVerbosity::Min),
        "std" => Ok(ProjectionVerbosity::Std),
        "deep" => Ok(ProjectionVerbosity::Deep),
        other => Err(format!("未知 verbosity：{other}（可选 min/std/deep）")),
    }
}

// ---------------------------------------------------------------------------
// Memory views/commands (P14, decision 0016 §2/§3)
// ---------------------------------------------------------------------------

/// Memory source view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySourceView {
    pub session_id: Option<String>,
    pub message_ids: Vec<String>,
    pub artifact_ref: Option<String>,
}

/// Embedding metadata view (model/version/vector ref only; no key material).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEmbeddingView {
    pub model: String,
    pub version: String,
    pub vector_ref: String,
}

/// One memory record view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRecordView {
    pub memory_id: String,
    pub scope: String,
    pub scope_key: Option<String>,
    pub kind: String,
    pub content: String,
    pub tags: Vec<String>,
    pub importance: f64,
    pub durability: String,
    pub source: MemorySourceView,
    pub embedding: Option<MemoryEmbeddingView>,
    pub supersedes: Vec<String>,
    pub superseded_by: Option<String>,
    pub access_count: u64,
    pub last_accessed_at: Option<String>,
    pub created_at: String,
    pub forgotten_at: Option<String>,
    pub status: String,
}

/// Pending candidate view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCandidateView {
    pub candidate_id: String,
    pub record: MemoryRecordView,
    pub confidence: f32,
    pub reason: String,
}

/// Recall preview view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRecallView {
    pub record: MemoryRecordView,
    pub score: f64,
    pub matched_terms: Vec<String>,
    pub vector_ref: String,
}

/// Policy view (camelCase).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPolicyView {
    pub auto_extract: String,
    pub require_review: bool,
    pub inject_top_k: u64,
    pub min_score: f64,
    pub incognito_default: bool,
    pub scopes_enabled: Vec<String>,
}

/// Filter accepted by `memory_list`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryFilterInput {
    pub scope: Option<String>,
    #[serde(alias = "scope_key")]
    pub scope_key: Option<String>,
    pub kind: Option<String>,
    pub durability: Option<String>,
    pub tags: Vec<String>,
    pub status: Option<String>,
    #[serde(alias = "include_superseded")]
    pub include_superseded: bool,
    pub query: Option<String>,
}

/// Record accepted by `memory_add` (camelCase).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRecordInput {
    pub scope: String,
    #[serde(alias = "scope_key")]
    pub scope_key: Option<String>,
    pub kind: String,
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub importance: Option<f64>,
    pub durability: Option<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(alias = "session_id")]
    pub session_id: Option<String>,
    #[serde(default, alias = "message_ids")]
    pub message_ids: Vec<String>,
    #[serde(alias = "artifact_ref")]
    pub artifact_ref: Option<String>,
}

/// Partial policy update accepted by `memory_set_policy`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryPolicyInput {
    #[serde(alias = "auto_extract")]
    pub auto_extract: Option<String>,
    #[serde(alias = "require_review")]
    pub require_review: Option<bool>,
    #[serde(alias = "inject_top_k")]
    pub inject_top_k: Option<u64>,
    #[serde(alias = "min_score")]
    pub min_score: Option<f64>,
    #[serde(alias = "incognito_default")]
    pub incognito_default: Option<bool>,
    #[serde(alias = "scopes_enabled")]
    pub scopes_enabled: Option<Vec<String>>,
}

/// Lists memory records (default: everything except superseded).
pub fn memory_list(
    state: State<'_, DesktopState>,
    filter: Option<MemoryFilterInput>,
) -> Result<Vec<MemoryRecordView>, String> {
    let filter = memory_filter(filter.unwrap_or_default())?;
    Ok(state.memory.with_store(|store| {
        store
            .list(filter)
            .iter()
            .map(|record| memory_record_view(record))
            .collect()
    }))
}

/// Lists pending candidates; an optional session id filters by source.
pub fn memory_candidates(
    state: State<'_, DesktopState>,
    session_id: Option<String>,
) -> Result<Vec<MemoryCandidateView>, String> {
    Ok(state.memory.with_store(|store| {
        store
            .list_candidates()
            .iter()
            .filter(|candidate| {
                session_id.as_deref().is_none_or(|session| {
                    candidate.record.source.session_id.as_deref() == Some(session)
                })
            })
            .map(|candidate| MemoryCandidateView {
                candidate_id: candidate.candidate_id.clone(),
                record: memory_record_view(&candidate.record),
                confidence: candidate.confidence,
                reason: candidate.reason.clone(),
            })
            .collect()
    }))
}

/// Adds one user-authored memory record.
pub fn memory_add(
    state: State<'_, DesktopState>,
    record: MemoryRecordInput,
) -> Result<MemoryRecordView, String> {
    let record = build_memory_record(&state, record)?;
    let stored = state
        .memory
        .with_store(|store| store.put(record))
        .map_err(|err| err.to_string())?;
    audit_memory(
        &state,
        "memory/confirmed",
        json!({
            "memory_id": &stored.memory_id,
            "scope": scope_name(stored.scope),
            "kind": kind_name(stored.kind),
            "mode": "manual",
        }),
    );
    Ok(memory_record_view(&stored))
}

/// Confirms a pending candidate.
pub fn memory_confirm(
    state: State<'_, DesktopState>,
    candidate_id: String,
) -> Result<MemoryRecordView, String> {
    let record = state
        .memory
        .with_store(|store| store.confirm(&candidate_id))
        .map_err(|err| err.to_string())?;
    audit_memory(
        &state,
        "memory/confirmed",
        json!({
            "memory_id": record.memory_id,
            "candidate_id": candidate_id,
            "scope": scope_name(record.scope),
            "kind": kind_name(record.kind),
            "mode": "review",
        }),
    );
    Ok(memory_record_view(&record))
}

/// Rejects a pending candidate (no memory record is created).
pub fn memory_reject(state: State<'_, DesktopState>, candidate_id: String) -> Result<(), String> {
    state
        .memory
        .with_store(|store| store.reject(&candidate_id))
        .map_err(|err| err.to_string())
}

/// Soft-deletes one memory record.
pub fn memory_forget(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    state
        .memory
        .with_store(|store| store.forget(&id))
        .map_err(|err| err.to_string())?;
    audit_memory(&state, "memory/forgotten", json!({ "memory_id": id }));
    Ok(())
}

/// Cascades a soft delete over one scope key.
pub fn memory_forget_scope(
    state: State<'_, DesktopState>,
    scope: String,
    scope_key: String,
) -> Result<usize, String> {
    let scope = parse_scope(&scope)?;
    let count = state
        .memory
        .with_store(|store| store.forget_scope(scope, &scope_key))
        .map_err(|err| err.to_string())?;
    audit_memory(
        &state,
        "memory/forgotten",
        json!({
            "scope": scope_name(scope),
            "scope_key": scope_key,
            "count": count,
        }),
    );
    Ok(count)
}

/// Recall preview (no injection).
pub fn memory_recall(
    state: State<'_, DesktopState>,
    query: String,
    top_k: Option<u64>,
) -> Result<Vec<MemoryRecallView>, String> {
    if query.trim().is_empty() {
        return Err("召回查询不能为空".to_owned());
    }
    let session = state.current_session_id();
    if let Some(session) = session.as_deref() {
        if state.memory.is_incognito(session) {
            return Err("当前会话处于 Incognito：记忆召回已禁用".to_owned());
        }
    }
    let policy = state.memory.policy();
    let context = witcode_core::memory::RecallContext {
        scopes: policy.enabled_scopes(),
        scope_key: state.current_workspace_key(),
        session_id: session.clone(),
        kinds: Vec::new(),
    };
    let top_k = top_k.unwrap_or(policy.inject_top_k).max(1);
    let recalled = state.memory.with_store(|store| {
        store.recall(
            &query,
            context,
            usize::try_from(top_k).unwrap_or(usize::MAX),
            policy.min_score,
        )
    });
    if let Some(session) = session {
        let ids: Vec<&str> = recalled
            .iter()
            .map(|hit| hit.record.memory_id.as_str())
            .collect();
        let scores: Vec<f64> = recalled.iter().map(|hit| hit.score).collect();
        audit_memory(
            &state,
            "memory/retrieved",
            json!({
                "query": query,
                "memory_ids": ids,
                "scores": scores,
                "manual": true,
                "session_id": session,
            }),
        );
    }
    Ok(recalled
        .into_iter()
        .map(|hit| MemoryRecallView {
            record: memory_record_view(&hit.record),
            score: hit.score,
            matched_terms: hit.matched_terms,
            vector_ref: hit.vector_ref,
        })
        .collect())
}

/// Replaces/extends the memory policy.
pub fn memory_set_policy(
    state: State<'_, DesktopState>,
    policy: MemoryPolicyInput,
) -> Result<MemoryPolicyView, String> {
    let mut next = state.memory.policy();
    if let Some(auto_extract) = policy.auto_extract {
        next.auto_extract = parse_auto_extract(&auto_extract)?;
    }
    if let Some(require_review) = policy.require_review {
        next.require_review = require_review;
    }
    if let Some(inject_top_k) = policy.inject_top_k {
        next.inject_top_k = inject_top_k;
    }
    if let Some(min_score) = policy.min_score {
        next.min_score = min_score;
    }
    if let Some(incognito_default) = policy.incognito_default {
        next.incognito_default = incognito_default;
    }
    if let Some(scopes) = policy.scopes_enabled {
        next.scopes_enabled = scopes
            .iter()
            .map(|scope| parse_scope(scope))
            .collect::<Result<Vec<_>, _>>()?;
    }
    state
        .memory
        .set_policy(next.clone())
        .map_err(|err| err.to_string())?;
    audit_memory(
        &state,
        "memory/policy",
        json!({
            "action": "updated",
            "policy": memory_policy_view(&next),
        }),
    );
    Ok(memory_policy_view(&next))
}

/// Enables/disables incognito for one session (zero read/write while on).
pub fn memory_set_incognito(
    state: State<'_, DesktopState>,
    session_id: String,
    enabled: bool,
) -> Result<(), String> {
    if session_id.trim().is_empty() {
        return Err("session_id 不能为空".to_owned());
    }
    state.memory.set_incognito(&session_id, enabled);
    if let Err(error) = state.append_audit_event(
        &session_id,
        "memory/policy",
        json!({
            "action": if enabled { "incognito" } else { "incognito_off" },
            "incognito": enabled,
        }),
    ) {
        eprintln!("witcode: failed to audit incognito toggle: {error}");
    }
    Ok(())
}

fn memory_record_view(record: &MemoryRecord) -> MemoryRecordView {
    MemoryRecordView {
        memory_id: record.memory_id.clone(),
        scope: scope_name(record.scope).to_owned(),
        scope_key: record.scope_key.clone(),
        kind: kind_name(record.kind).to_owned(),
        content: record.content.clone(),
        tags: record.tags.clone(),
        importance: record.importance,
        durability: durability_name(record.durability).to_owned(),
        source: MemorySourceView {
            session_id: record.source.session_id.clone(),
            message_ids: record.source.message_ids.clone(),
            artifact_ref: record.source.artifact_ref.clone(),
        },
        embedding: record
            .embedding
            .as_ref()
            .map(|embedding| MemoryEmbeddingView {
                model: embedding.model.clone(),
                version: embedding.version.clone(),
                vector_ref: embedding.vector_ref.clone(),
            }),
        supersedes: record.supersedes.clone(),
        superseded_by: record.superseded_by.clone(),
        access_count: record.access_count,
        last_accessed_at: record.last_accessed_at.clone(),
        created_at: record.created_at.clone(),
        forgotten_at: record.forgotten_at.clone(),
        status: status_name(record.status()).to_owned(),
    }
}

fn memory_policy_view(policy: &MemoryPolicy) -> MemoryPolicyView {
    MemoryPolicyView {
        auto_extract: auto_extract_name(policy.auto_extract).to_owned(),
        require_review: policy.require_review,
        inject_top_k: policy.inject_top_k,
        min_score: policy.min_score,
        incognito_default: policy.incognito_default,
        scopes_enabled: policy
            .scopes_enabled
            .iter()
            .map(|scope| scope_name(*scope).to_owned())
            .collect(),
    }
}

fn build_memory_record(
    state: &DesktopState,
    input: MemoryRecordInput,
) -> Result<MemoryRecord, String> {
    let scope = parse_scope(&input.scope)?;
    let kind = parse_kind(&input.kind)?;
    let durability = match input.durability.as_deref() {
        Some(raw) => parse_durability(raw)?,
        None => match kind {
            MemoryKind::Preference => MemoryDurability::Permanent,
            MemoryKind::Episode => MemoryDurability::Session,
            _ => MemoryDurability::Long,
        },
    };
    let mut record = MemoryRecord::new(
        scope,
        kind,
        input.content,
        input.importance.unwrap_or(0.5),
        durability,
    );
    record.scope_key = match scope {
        MemoryScope::Project | MemoryScope::Workspace => input
            .scope_key
            .filter(|key| !key.trim().is_empty())
            .or_else(|| state.current_workspace_key()),
        _ => input.scope_key,
    };
    if matches!(scope, MemoryScope::Project | MemoryScope::Workspace)
        && record.scope_key.as_deref().unwrap_or("").trim().is_empty()
    {
        return Err(format!(
            "scope `{}` 需要 scopeKey（工作区标识）",
            scope_name(scope)
        ));
    }
    record.tags = input.tags;
    record.supersedes = input.supersedes;
    record.source = MemorySource {
        session_id: input.session_id.or_else(|| state.current_session_id()),
        message_ids: input.message_ids,
        artifact_ref: input.artifact_ref,
    };
    Ok(record)
}

fn memory_filter(input: MemoryFilterInput) -> Result<MemoryFilter, String> {
    Ok(MemoryFilter {
        scope: input.scope.as_deref().map(parse_scope).transpose()?,
        scope_key: input.scope_key,
        kind: input.kind.as_deref().map(parse_kind).transpose()?,
        durability: input
            .durability
            .as_deref()
            .map(parse_durability)
            .transpose()?,
        tags: input.tags,
        status: input.status.as_deref().map(parse_status).transpose()?,
        include_superseded: input.include_superseded,
        query: input.query,
    })
}

fn parse_scope(raw: &str) -> Result<MemoryScope, String> {
    match raw.trim() {
        "user" => Ok(MemoryScope::User),
        "project" => Ok(MemoryScope::Project),
        "workspace" => Ok(MemoryScope::Workspace),
        "local" => Ok(MemoryScope::Local),
        other => Err(format!(
            "未知 scope：{other}（可选 user/project/workspace/local）"
        )),
    }
}

fn parse_kind(raw: &str) -> Result<MemoryKind, String> {
    match raw.trim() {
        "preference" => Ok(MemoryKind::Preference),
        "fact" => Ok(MemoryKind::Fact),
        "decision" => Ok(MemoryKind::Decision),
        "convention" => Ok(MemoryKind::Convention),
        "episode" => Ok(MemoryKind::Episode),
        other => Err(format!(
            "未知记忆类型：{other}（可选 preference/fact/decision/convention/episode）"
        )),
    }
}

fn parse_durability(raw: &str) -> Result<MemoryDurability, String> {
    match raw.trim() {
        "permanent" => Ok(MemoryDurability::Permanent),
        "long" => Ok(MemoryDurability::Long),
        "session" => Ok(MemoryDurability::Session),
        other => Err(format!(
            "未知 durability：{other}（可选 permanent/long/session）"
        )),
    }
}

fn parse_status(raw: &str) -> Result<MemoryStatus, String> {
    match raw.trim() {
        "pending" => Ok(MemoryStatus::Pending),
        "active" => Ok(MemoryStatus::Active),
        "forgotten" => Ok(MemoryStatus::Forgotten),
        other => Err(format!(
            "未知记忆状态：{other}（可选 pending/active/forgotten）"
        )),
    }
}

fn parse_auto_extract(raw: &str) -> Result<MemoryAutoExtract, String> {
    match raw.trim() {
        "off" => Ok(MemoryAutoExtract::Off),
        "ask" => Ok(MemoryAutoExtract::Ask),
        "auto" => Ok(MemoryAutoExtract::Auto),
        other => Err(format!("未知 autoExtract：{other}（可选 off/ask/auto）")),
    }
}

fn scope_name(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::User => "user",
        MemoryScope::Project => "project",
        MemoryScope::Workspace => "workspace",
        MemoryScope::Local => "local",
    }
}

fn kind_name(kind: MemoryKind) -> &'static str {
    kind.as_str()
}

fn durability_name(durability: MemoryDurability) -> &'static str {
    durability.as_str()
}

fn status_name(status: MemoryStatus) -> &'static str {
    match status {
        MemoryStatus::Pending => "pending",
        MemoryStatus::Active => "active",
        MemoryStatus::Forgotten => "forgotten",
    }
}

fn auto_extract_name(mode: MemoryAutoExtract) -> &'static str {
    match mode {
        MemoryAutoExtract::Off => "off",
        MemoryAutoExtract::Ask => "ask",
        MemoryAutoExtract::Auto => "auto",
    }
}

/// Best-effort audit event against the current session.
fn audit_memory(state: &DesktopState, kind: &str, payload: Value) {
    let Some(session) = state.current_session_id() else {
        return;
    };
    if let Err(error) = state.append_audit_event(&session, kind, payload) {
        eprintln!("witcode: failed to append {kind}: {error}");
    }
}

/// Maps the UI's closed action set to the core `ApprovalDecision`.
///
/// Only `session` scope exists in P9's automatic grant path; asking for a
/// workspace/user grant is rejected instead of silently downgrading it.
pub fn parse_approval_decision(
    decision: &str,
    reason: Option<String>,
    scope: Option<String>,
) -> Result<ApprovalDecision, String> {
    if let Some(scope) = scope.as_deref() {
        if scope != "session" {
            return Err(format!("当前版本仅支持会话范围批准，无法授予 {scope} 范围"));
        }
    }
    match decision {
        "approve" => Ok(ApprovalDecision::Approved),
        "approve_for_session" => Ok(ApprovalDecision::ApprovedForSession),
        "deny" => Ok(ApprovalDecision::Denied {
            rejection: reason
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| "已拒绝，不要重试".to_owned()),
        }),
        "abort" => Ok(ApprovalDecision::Abort),
        other => Err(format!("未知的审批决定：{other}")),
    }
}

// ZCode UI adapter helpers. They are read-only workspace/filesystem probes
// plus creating the default workspace directory; none of them exposes or
// mutates session state.

/// Returned by `zcode_system_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfoView {
    pub homedir: String,
    pub platform: String,
}

/// Returned by `zcode_workspace_ensure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEnsureView {
    pub path: String,
    pub created: bool,
}

/// One directory entry returned by `zcode_fs_readdir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryView {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub is_symbolic_link: bool,
}

/// Metadata returned by `zcode_fs_stat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStatView {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<u64>,
}

/// Bounded text slice returned by `zcode_fs_read_text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileTextSliceView {
    pub path: String,
    pub content: String,
    pub offset: u64,
    pub bytes_read: u64,
    pub total_bytes: u64,
    pub truncated: bool,
    pub is_binary: bool,
}

/// Default bounded read window for one text slice (256 KiB).
const MAX_READ_BYTES: u64 = 256 * 1024;
/// Hard cap for any single text slice request (1 MiB).
const MAX_READ_HARD_LIMIT_BYTES: u64 = 1024 * 1024;

fn platform_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "unknown"
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(|value| PathBuf::from(value).display().to_string())
}

#[allow(deprecated)]
fn fallback_home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

fn home_directory() -> String {
    #[cfg(target_os = "windows")]
    {
        if let Some(value) = non_empty_env("USERPROFILE") {
            return value;
        }
        if let Some(drive) = non_empty_env("HOMEDRIVE") {
            if let Some(path) = non_empty_env("HOMEPATH") {
                return format!("{drive}{path}");
            }
        }
        if let Some(value) = non_empty_env("HOME") {
            return value;
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(value) = non_empty_env("HOME") {
            return value;
        }
    }
    fallback_home_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_default()
}

fn system_info() -> SystemInfoView {
    SystemInfoView {
        homedir: home_directory(),
        platform: platform_name().to_owned(),
    }
}

/// Returns desktop shell facts (home directory and platform name).
pub fn zcode_system_info() -> SystemInfoView {
    system_info()
}

fn ensure_workspace_dir(root: &Path) -> Result<WorkspaceEnsureView, String> {
    let dir = root.join("workspaces").join("default");
    let existed = dir.is_dir();
    fs::create_dir_all(&dir)
        .map_err(|err| format!("创建工作区目录失败（{}）：{err}", dir.display()))?;
    Ok(WorkspaceEnsureView {
        path: dir.display().to_string(),
        created: !existed,
    })
}

/// Creates `<data_root>/workspaces/default` when missing.
pub fn zcode_workspace_ensure(
    state: State<'_, DesktopState>,
) -> Result<WorkspaceEnsureView, String> {
    ensure_workspace_dir(state.data_root())
}

fn map_path_error(
    action: &str,
    not_found: &str,
    denied: &str,
    path: &str,
    err: &std::io::Error,
) -> String {
    match err.kind() {
        std::io::ErrorKind::NotFound => format!("{not_found}：{path}"),
        std::io::ErrorKind::PermissionDenied => format!("{denied}：{path}"),
        _ => format!("{action}（{path}）：{err}"),
    }
}

fn readdir_view(path: &str, include_hidden: bool) -> Result<Vec<FileEntryView>, String> {
    if path.trim().is_empty() {
        return Err("目录路径不能为空".to_owned());
    }
    let reader = fs::read_dir(path).map_err(|err| {
        map_path_error("读取目录失败", "目录不存在", "没有权限读取目录", path, &err)
    })?;
    let mut entries = Vec::new();
    for entry in reader {
        let entry = entry.map_err(|err| format!("读取目录项失败（{path}）：{err}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        let entry_path = entry.path();
        let link_meta = fs::symlink_metadata(&entry_path)
            .map_err(|err| format!("读取目录项信息失败（{}）：{err}", entry_path.display()))?;
        let is_symlink = link_meta.file_type().is_symlink();
        let is_dir = if is_symlink {
            // `symlink_metadata` never follows links; consult the target only
            // to classify the entry for navigation. Broken links count as files.
            fs::metadata(&entry_path)
                .map(|meta| meta.is_dir())
                .unwrap_or(false)
        } else {
            link_meta.is_dir()
        };
        entries.push(FileEntryView {
            name,
            path: entry_path.display().to_string(),
            kind: if is_dir {
                "directory".to_owned()
            } else {
                "file".to_owned()
            },
            is_symbolic_link: is_symlink,
        });
    }
    entries.sort_by(|left, right| {
        let left_dir = left.kind == "directory";
        let right_dir = right.kind == "directory";
        right_dir
            .cmp(&left_dir)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(entries)
}

/// Lists one directory (non-recursive); dot-prefixed entries are hidden unless
/// `include_hidden` is true. Special files (sockets/devices) are reported as
/// `"file"`; symlinks are flagged without following them for the flag.
pub fn zcode_fs_readdir(
    _state: State<'_, DesktopState>,
    path: String,
    include_hidden: Option<bool>,
) -> Result<Vec<FileEntryView>, String> {
    readdir_view(&path, include_hidden.unwrap_or(false))
}

fn stat_view(path: &str) -> Result<FileStatView, String> {
    if path.trim().is_empty() {
        return Err("路径不能为空".to_owned());
    }
    let metadata = fs::metadata(path).map_err(|err| {
        map_path_error(
            "读取路径信息失败",
            "路径不存在",
            "没有权限访问路径",
            path,
            &err,
        )
    })?;
    let kind = if metadata.is_dir() {
        "directory"
    } else {
        "file"
    };
    let size = if metadata.is_file() {
        Some(metadata.len())
    } else {
        None
    };
    let mtime_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|duration| u64::try_from(duration.as_millis()).ok());
    Ok(FileStatView {
        path: path.to_owned(),
        kind: kind.to_owned(),
        size,
        mtime_ms,
    })
}

/// Stats one path (follows symlinks); `size` is only present for files.
pub fn zcode_fs_stat(
    _state: State<'_, DesktopState>,
    path: String,
) -> Result<FileStatView, String> {
    stat_view(&path)
}

fn is_utf8_continuation(byte: u8) -> bool {
    (byte & 0xC0) == 0x80
}

fn utf8_lead_len(byte: u8) -> Option<usize> {
    match byte {
        0x00..=0x7F => Some(1),
        0xC2..=0xDF => Some(2),
        0xE0..=0xEF => Some(3),
        0xF0..=0xF4 => Some(4),
        _ => None,
    }
}

/// Advances `offset` to the next UTF-8 scalar boundary when it points inside a
/// multi-byte character; otherwise returns `offset` unchanged.
fn align_offset_to_char_boundary(
    file: &mut File,
    offset: u64,
    total_bytes: u64,
) -> Result<u64, std::io::Error> {
    if offset == 0 || offset >= total_bytes {
        return Ok(offset);
    }
    let back = offset.min(3);
    let window_start = offset - back;
    let window_len = (back + 1) as usize;
    let mut window = [0u8; 4];
    file.seek(SeekFrom::Start(window_start))?;
    file.read_exact(&mut window[..window_len])?;
    if !is_utf8_continuation(window[window_len - 1]) {
        return Ok(offset);
    }
    let mut lead_index = None;
    for index in (0..window_len - 1).rev() {
        if !is_utf8_continuation(window[index]) {
            lead_index = Some(index);
            break;
        }
    }
    let Some(lead_index) = lead_index else {
        return Ok(offset);
    };
    let Some(expected) = utf8_lead_len(window[lead_index]) else {
        return Ok(offset);
    };
    let bytes_into_char = (window_len - 1 - lead_index) as u64;
    if expected as u64 <= bytes_into_char {
        return Ok(offset);
    }
    let aligned = offset.saturating_add(expected as u64 - bytes_into_char);
    if aligned > total_bytes {
        return Ok(offset);
    }
    Ok(aligned)
}

fn binary_slice_view(
    path: &str,
    offset: u64,
    bytes_read: u64,
    total_bytes: u64,
) -> FileTextSliceView {
    FileTextSliceView {
        path: path.to_owned(),
        content: String::new(),
        offset,
        bytes_read,
        total_bytes,
        truncated: offset.saturating_add(bytes_read) < total_bytes,
        is_binary: true,
    }
}

fn read_text_view(
    path: &str,
    offset: Option<u64>,
    length: Option<u64>,
) -> Result<FileTextSliceView, String> {
    if path.trim().is_empty() {
        return Err("文件路径不能为空".to_owned());
    }
    let metadata = fs::metadata(path).map_err(|err| {
        map_path_error(
            "读取文件信息失败",
            "文件不存在",
            "没有权限读取文件",
            path,
            &err,
        )
    })?;
    if !metadata.is_file() {
        return Err(format!("不是普通文件：{path}"));
    }
    let total_bytes = metadata.len();
    let requested_offset = offset.unwrap_or(0);
    let limit = length
        .unwrap_or(MAX_READ_BYTES)
        .min(MAX_READ_HARD_LIMIT_BYTES);
    let mut file = File::open(path).map_err(|err| {
        map_path_error("打开文件失败", "文件不存在", "没有权限读取文件", path, &err)
    })?;
    let effective_offset = align_offset_to_char_boundary(&mut file, requested_offset, total_bytes)
        .map_err(|err| format!("读取文件失败（{path}）：{err}"))?;
    file.seek(SeekFrom::Start(effective_offset))
        .map_err(|err| format!("读取文件失败（{path}）：{err}"))?;

    let read_capacity = limit.min(total_bytes.saturating_sub(effective_offset));
    let mut bytes = Vec::with_capacity(usize::try_from(read_capacity).unwrap_or(0));
    if limit > 0 {
        let mut limited = (&mut file).take(limit);
        limited
            .read_to_end(&mut bytes)
            .map_err(|err| format!("读取文件失败（{path}）：{err}"))?;
    }

    // A tiny caller-requested length can stop inside the first multi-byte
    // character. Pull at most the remaining bytes of that scalar (UTF-8
    // scalars are at most 4 bytes) so the slice makes progress.
    if limit > 0
        && limit < 4
        && !bytes.is_empty()
        && !bytes.contains(&0u8)
        && effective_offset.saturating_add(bytes.len() as u64) < total_bytes
    {
        let incomplete_first = matches!(
            std::str::from_utf8(&bytes),
            Err(err) if err.error_len().is_none() && err.valid_up_to() == 0
        );
        if incomplete_first && bytes.len() < 4 {
            let remaining = (4 - bytes.len()) as u64;
            let mut extra = Vec::new();
            (&mut file)
                .take(remaining)
                .read_to_end(&mut extra)
                .map_err(|err| format!("读取文件失败（{path}）：{err}"))?;
            bytes.extend_from_slice(&extra);
        }
    }

    let raw_len = bytes.len() as u64;
    if bytes.contains(&0u8) {
        return Ok(binary_slice_view(
            path,
            effective_offset,
            raw_len,
            total_bytes,
        ));
    }
    let at_eof = effective_offset.saturating_add(raw_len) >= total_bytes;
    let (valid_len, is_binary) = match std::str::from_utf8(&bytes) {
        Ok(_) => (bytes.len(), false),
        Err(err) => {
            if err.error_len().is_none() && !at_eof {
                (err.valid_up_to(), false)
            } else {
                (0, true)
            }
        }
    };
    if is_binary {
        return Ok(binary_slice_view(
            path,
            effective_offset,
            raw_len,
            total_bytes,
        ));
    }
    let content = match std::str::from_utf8(&bytes[..valid_len]) {
        Ok(text) => text.to_owned(),
        Err(_) => {
            return Ok(binary_slice_view(
                path,
                effective_offset,
                raw_len,
                total_bytes,
            ))
        }
    };
    let bytes_read = valid_len as u64;
    Ok(FileTextSliceView {
        path: path.to_owned(),
        content,
        offset: effective_offset,
        bytes_read,
        total_bytes,
        truncated: effective_offset.saturating_add(bytes_read) < total_bytes,
        is_binary: false,
    })
}

/// Reads a bounded UTF-8 slice of one regular file. NUL bytes or invalid UTF-8
/// mark the slice as binary with empty content; offsets inside multi-byte
/// characters advance to the next scalar boundary; incomplete trailing scalars
/// are deferred to the next read instead of being replaced with U+FFFD.
pub fn zcode_fs_read_text(
    _state: State<'_, DesktopState>,
    path: String,
    offset: Option<u64>,
    length: Option<u64>,
) -> Result<FileTextSliceView, String> {
    read_text_view(&path, offset, length)
}

#[cfg(test)]
mod zcode_tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("witcode-zcode-{tag}-{}", uuid::Uuid::now_v7()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn display(path: &Path) -> String {
        path.display().to_string()
    }

    #[test]
    fn system_info_serializes_contract_fields() {
        let info = system_info();
        let value = serde_json::to_value(&info).unwrap();
        assert!(value["homedir"].is_string());
        assert_eq!(value["platform"], platform_name());
        assert!(
            ["windows", "macos", "linux", "unknown"].contains(&value["platform"].as_str().unwrap())
        );
        assert!(value.get("homeDir").is_none());
    }

    #[test]
    fn workspace_ensure_creates_once_then_reuses() {
        let temp = TempDir::new("workspace");
        let first = ensure_workspace_dir(temp.path()).unwrap();
        let expected = temp.path().join("workspaces").join("default");
        assert!(first.created);
        assert_eq!(PathBuf::from(&first.path), expected);
        assert!(expected.is_dir());

        let second = ensure_workspace_dir(temp.path()).unwrap();
        assert!(!second.created);
        assert_eq!(second.path, first.path);

        let value = serde_json::to_value(&second).unwrap();
        assert_eq!(value["path"], first.path);
        assert_eq!(value["created"], false);
    }

    #[test]
    fn readdir_filters_hidden_and_sorts_dirs_first_case_insensitive() {
        let temp = TempDir::new("readdir");
        fs::create_dir_all(temp.path().join("BetaDir")).unwrap();
        fs::create_dir_all(temp.path().join("adir")).unwrap();
        fs::write(temp.path().join("z.txt"), "z").unwrap();
        fs::write(temp.path().join("A.txt"), "a").unwrap();
        fs::write(temp.path().join(".hidden"), "h").unwrap();

        let base = display(temp.path());
        let entries = readdir_view(&base, false).unwrap();
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["adir", "BetaDir", "A.txt", "z.txt"]);
        assert_eq!(entries[0].kind, "directory");
        assert_eq!(entries[1].kind, "directory");
        assert_eq!(entries[2].kind, "file");
        assert_eq!(entries[3].kind, "file");
        assert!(entries.iter().all(|entry| !entry.is_symbolic_link));
        assert!(entries[0].path.ends_with("adir"));

        let with_hidden = readdir_view(&base, true).unwrap();
        assert!(with_hidden.iter().any(|entry| entry.name == ".hidden"));
        let value = serde_json::to_value(&with_hidden[0]).unwrap();
        for field in ["name", "path", "type", "isSymbolicLink"] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert!(value.get("is_symbolic_link").is_none());

        let missing = temp.path().join("missing-dir");
        let err = readdir_view(&display(&missing), false).unwrap_err();
        assert!(err.contains("目录不存在"), "{err}");
        assert!(err.contains(&display(&missing)), "{err}");
    }

    #[test]
    fn readdir_marks_symbolic_links_without_following_flag() {
        let temp = TempDir::new("symlink");
        let target = temp.path().join("target.txt");
        fs::write(&target, "x").unwrap();
        let link = temp.path().join("link.txt");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let created = false;
        if !created {
            return;
        }

        let entries = readdir_view(&display(temp.path()), false).unwrap();
        let link_entry = entries
            .iter()
            .find(|entry| entry.name == "link.txt")
            .expect("symlink entry");
        assert!(link_entry.is_symbolic_link);
        assert_eq!(link_entry.kind, "file");
        let target_entry = entries
            .iter()
            .find(|entry| entry.name == "target.txt")
            .expect("target entry");
        assert!(!target_entry.is_symbolic_link);
    }

    #[test]
    fn stat_reports_file_directory_and_missing_errors() {
        let temp = TempDir::new("stat");
        let file = temp.path().join("sample.txt");
        fs::write(&file, "hello").unwrap();

        let file_stat = stat_view(&display(&file)).unwrap();
        assert_eq!(file_stat.path, display(&file));
        assert_eq!(file_stat.kind, "file");
        assert_eq!(file_stat.size, Some(5));
        assert!(file_stat.mtime_ms.is_some());
        let value = serde_json::to_value(&file_stat).unwrap();
        assert_eq!(value["type"], "file");
        assert_eq!(value["size"], 5);
        assert!(value.get("mtimeMs").is_some());
        assert!(value.get("mtime_ms").is_none());

        let dir_stat = stat_view(&display(temp.path())).unwrap();
        assert_eq!(dir_stat.kind, "directory");
        assert_eq!(dir_stat.size, None);
        let value = serde_json::to_value(&dir_stat).unwrap();
        assert!(value.get("size").is_none());
        assert!(value.get("mtimeMs").is_some());

        let missing = temp.path().join("missing.txt");
        let err = stat_view(&display(&missing)).unwrap_err();
        assert!(err.contains("不存在"), "{err}");
        assert!(err.contains(&display(&missing)), "{err}");
    }

    #[test]
    fn read_text_returns_full_utf8_and_offset_slices() {
        let temp = TempDir::new("read-text");
        let file = temp.path().join("plain.txt");
        let text = "hello 世界\n";
        fs::write(&file, text).unwrap();

        let full = read_text_view(&display(&file), None, None).unwrap();
        assert_eq!(full.content, text);
        assert_eq!(full.offset, 0);
        assert_eq!(full.bytes_read, text.len() as u64);
        assert_eq!(full.total_bytes, text.len() as u64);
        assert!(!full.truncated);
        assert!(!full.is_binary);
        let value = serde_json::to_value(&full).unwrap();
        for field in [
            "path",
            "content",
            "offset",
            "bytesRead",
            "totalBytes",
            "truncated",
            "isBinary",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert!(value.get("bytes_read").is_none());

        let digits = temp.path().join("digits.txt");
        fs::write(&digits, "0123456789").unwrap();
        let slice = read_text_view(&display(&digits), Some(2), Some(4)).unwrap();
        assert_eq!(slice.content, "2345");
        assert_eq!(slice.offset, 2);
        assert_eq!(slice.bytes_read, 4);
        assert_eq!(slice.total_bytes, 10);
        assert!(slice.truncated);

        let end = read_text_view(&display(&digits), Some(6), Some(4)).unwrap();
        assert_eq!(end.content, "6789");
        assert_eq!(end.bytes_read, 4);
        assert!(!end.truncated);

        let past = read_text_view(&display(&digits), Some(50), None).unwrap();
        assert_eq!(past.content, "");
        assert_eq!(past.offset, 50);
        assert_eq!(past.bytes_read, 0);
        assert!(!past.truncated);
    }

    #[test]
    fn read_text_detects_nul_and_invalid_utf8_as_binary() {
        let temp = TempDir::new("binary");
        let nul = temp.path().join("nul.bin");
        fs::write(&nul, [b'A', 0, b'B']).unwrap();
        let slice = read_text_view(&display(&nul), None, None).unwrap();
        assert!(slice.is_binary);
        assert_eq!(slice.content, "");
        assert_eq!(slice.bytes_read, 3);
        assert_eq!(slice.total_bytes, 3);
        assert!(!slice.truncated);

        let invalid = temp.path().join("invalid.bin");
        fs::write(&invalid, [0xF0, 0x28, 0x8C, 0x28]).unwrap();
        let slice = read_text_view(&display(&invalid), None, None).unwrap();
        assert!(slice.is_binary);
        assert_eq!(slice.content, "");

        let incomplete = temp.path().join("incomplete.bin");
        fs::write(&incomplete, [0xE4, 0xBD]).unwrap();
        let slice = read_text_view(&display(&incomplete), None, None).unwrap();
        assert!(slice.is_binary);
        assert_eq!(slice.content, "");
    }

    #[test]
    fn read_text_handles_multibyte_offsets_and_boundaries() {
        let temp = TempDir::new("utf8");
        let file = temp.path().join("utf8.txt");
        fs::write(&file, "你好世界").unwrap();

        // Offset 1 is inside "你" (bytes 0..3).
        let slice = read_text_view(&display(&file), Some(1), Some(6)).unwrap();
        assert_eq!(slice.offset, 3);
        assert_eq!(slice.content, "好世");
        assert_eq!(slice.bytes_read, 6);
        assert_eq!(slice.total_bytes, 12);
        assert!(slice.truncated);
        assert!(!slice.content.contains('\u{FFFD}'));

        // A length ending inside "好" must yield the complete prefix only.
        let head = read_text_view(&display(&file), Some(0), Some(4)).unwrap();
        assert_eq!(head.offset, 0);
        assert_eq!(head.content, "你");
        assert_eq!(head.bytes_read, 3);
        assert!(head.truncated);
        assert!(!head.content.contains('\u{FFFD}'));

        let rest = read_text_view(&display(&file), Some(3), Some(9)).unwrap();
        assert_eq!(rest.offset, 3);
        assert_eq!(rest.content, "好世界");
        assert_eq!(rest.bytes_read, 9);
        assert!(!rest.truncated);

        // Tiny length still yields one whole scalar instead of looping.
        let tiny = read_text_view(&display(&file), Some(0), Some(2)).unwrap();
        assert_eq!(tiny.content, "你");
        assert_eq!(tiny.bytes_read, 3);
        assert!(tiny.truncated);
    }

    #[test]
    fn read_text_enforces_default_and_hard_byte_caps() {
        let temp = TempDir::new("caps");
        let big = temp.path().join("big.txt");
        fs::write(&big, "x".repeat((MAX_READ_BYTES + 16) as usize)).unwrap();
        let slice = read_text_view(&display(&big), None, None).unwrap();
        assert_eq!(slice.bytes_read, MAX_READ_BYTES);
        assert_eq!(slice.content.len() as u64, MAX_READ_BYTES);
        assert!(slice.truncated);

        let huge = temp.path().join("huge.txt");
        fs::write(&huge, "y".repeat((MAX_READ_HARD_LIMIT_BYTES + 16) as usize)).unwrap();
        let slice = read_text_view(
            &display(&huge),
            None,
            Some(MAX_READ_HARD_LIMIT_BYTES + 1024),
        )
        .unwrap();
        assert_eq!(slice.bytes_read, MAX_READ_HARD_LIMIT_BYTES);
        assert_eq!(slice.content.len() as u64, MAX_READ_HARD_LIMIT_BYTES);
        assert!(slice.truncated);
    }

    #[test]
    fn read_text_rejects_directories_and_missing_files() {
        let temp = TempDir::new("errors");
        let err = read_text_view(&display(temp.path()), None, None).unwrap_err();
        assert!(err.contains("不是普通文件"), "{err}");

        let missing = temp.path().join("missing.txt");
        let err = read_text_view(&display(&missing), None, None).unwrap_err();
        assert!(err.contains("不存在"), "{err}");
        assert!(err.contains(&display(&missing)), "{err}");
    }

    #[test]
    fn zcode_commands_are_granted_in_capability() {
        let raw = include_str!("../capabilities/default.json");
        let value: Value = serde_json::from_str(raw).expect("capability JSON");
        let permissions: Vec<&str> = value["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .map(|entry| entry.as_str().expect("string permission"))
            .collect();
        for command in [
            "zcode_system_info",
            "zcode_workspace_ensure",
            "zcode_fs_readdir",
            "zcode_fs_stat",
            "zcode_fs_read_text",
        ] {
            let expected = format!("allow-{}", command.replace('_', "-"));
            assert!(
                permissions.contains(&expected.as_str()),
                "missing capability permission {expected}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p15_capability_permissions_cover_every_plugin_command() {
        let raw = include_str!("../capabilities/default.json");
        let value: Value = serde_json::from_str(raw).expect("capability JSON");
        let permissions: Vec<&str> = value["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .map(|entry| entry.as_str().expect("string permission"))
            .collect();
        for command in [
            "plugin_index_list",
            "plugin_install",
            "plugin_update",
            "plugin_uninstall",
            "plugin_enable",
            "plugin_disable",
            "plugin_trust",
            "plugin_list",
            "plugin_grants_set",
            "plugin_set_grants",
            "plugin_call",
            "plugin_subscribe",
            "plugin_unsubscribe",
            "slot_list",
            "slot_render",
            "mcp_install",
            "mcp_confirm",
            "mcp_list",
            "mcp_remove",
            "web_share_start",
            "web_share_stop",
            "web_share_status",
        ] {
            let expected = format!("allow-{}", command.replace('_', "-"));
            assert!(
                permissions.contains(&expected.as_str()),
                "missing capability permission {expected}"
            );
        }
    }

    #[test]
    fn approval_decisions_map_closed_set() {
        assert_eq!(
            parse_approval_decision("approve", None, None).unwrap(),
            ApprovalDecision::Approved
        );
        assert_eq!(
            parse_approval_decision("approve_for_session", None, Some("session".into())).unwrap(),
            ApprovalDecision::ApprovedForSession
        );
        assert_eq!(
            parse_approval_decision("abort", None, None).unwrap(),
            ApprovalDecision::Abort
        );
        assert!(matches!(
            parse_approval_decision("deny", Some("太危险".into()), None).unwrap(),
            ApprovalDecision::Denied { rejection } if rejection == "太危险"
        ));
        assert!(matches!(
            parse_approval_decision("deny", None, None).unwrap(),
            ApprovalDecision::Denied { rejection } if rejection.contains("已拒绝，不要重试")
        ));
    }

    #[test]
    fn unknown_decisions_and_non_session_scopes_fail_closed() {
        assert!(parse_approval_decision("allow_everything", None, None).is_err());
        assert!(parse_approval_decision("approve", None, Some("workspace".into())).is_err());
        assert!(parse_approval_decision("approve", None, Some("user".into())).is_err());
    }

    #[test]
    fn settings_view_serializes_without_key_fields() {
        let settings = Settings::default();
        let view = SettingsView {
            settings,
            secrets: SecretsStatusView {
                initialized: true,
                unlocked: false,
            },
            configured_providers: Vec::new(),
        };
        let value = serde_json::to_value(&view).unwrap();
        let text = value.to_string().to_ascii_lowercase();
        for forbidden in ["api_key", "apikey", "password"] {
            assert!(
                !text.contains(forbidden),
                "settings view leaked {forbidden}"
            );
        }
        assert_eq!(value["providers"], serde_json::json!([]));
    }

    fn temp_state() -> (std::path::PathBuf, DesktopState) {
        let root = std::env::temp_dir().join(format!("witcode-p14-c-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let state = DesktopState::new(&root).expect("state");
        (root, state)
    }

    #[test]
    fn partner_profile_and_panel_views_are_camel_case() {
        let profile = PartnerProfile::new("architect", "架构师", "model")
            .with_description("design")
            .with_tags(vec!["architecture".to_owned()])
            .with_projection(ProjectionVerbosity::Deep);
        let value = serde_json::to_value(partner_profile_view(&profile)).unwrap();
        for field in [
            "id",
            "displayName",
            "description",
            "model",
            "tags",
            "verbosity",
            "deadlineMs",
            "maxTokens",
            "maxUsd",
            "enabled",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert!(value.get("display_name").is_none());
        assert_eq!(value["verbosity"], serde_json::json!("deep"));

        let panel = ConsultPanel {
            decision_point_id: "dp".to_owned(),
            quorum: Quorum::majority(),
            quorum_met: true,
            envelopes: Vec::new(),
            synthesis: None,
        };
        let value = serde_json::to_value(partner_panel_view(panel, None)).unwrap();
        for field in [
            "decisionPointId",
            "quorum",
            "quorumMet",
            "envelopes",
            "synthesis",
            "createdAt",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert_eq!(value["quorum"]["kind"], serde_json::json!("majority"));
    }

    #[test]
    fn memory_record_and_policy_views_are_camel_case_and_secret_free() {
        let mut record = MemoryRecord::new(
            MemoryScope::Project,
            MemoryKind::Convention,
            "run fmt before commit",
            0.8,
            MemoryDurability::Long,
        );
        record.memory_id = "mem-1".to_owned();
        record.scope_key = Some("aabb".to_owned());
        record.created_at = "2026-12-07T00:00:00.000Z".to_owned();
        record.source = MemorySource {
            session_id: Some("sess".to_owned()),
            message_ids: vec!["m1".to_owned()],
            artifact_ref: None,
        };
        let value = serde_json::to_value(memory_record_view(&record)).unwrap();
        for field in [
            "memoryId",
            "scopeKey",
            "importance",
            "durability",
            "source",
            "supersedes",
            "supersededBy",
            "accessCount",
            "lastAccessedAt",
            "createdAt",
            "forgottenAt",
            "status",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert!(value.get("memory_id").is_none());
        assert_eq!(value["status"], serde_json::json!("active"));
        assert_eq!(value["source"]["sessionId"], serde_json::json!("sess"));

        let policy = MemoryPolicy::default();
        let value = serde_json::to_value(memory_policy_view(&policy)).unwrap();
        for field in [
            "autoExtract",
            "requireReview",
            "injectTopK",
            "minScore",
            "incognitoDefault",
            "scopesEnabled",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        let text = value.to_string().to_ascii_lowercase();
        for forbidden in ["api_key", "apikey", "password", "secret"] {
            assert!(!text.contains(forbidden), "policy view leaked {forbidden}");
        }
    }

    #[test]
    fn memory_filter_and_policy_inputs_accept_camel_case() {
        let filter: MemoryFilterInput =
            serde_json::from_str(r#"{"scopeKey":"abc","includeSuperseded":true,"query":"fmt"}"#)
                .unwrap();
        let filter = memory_filter(filter).unwrap();
        assert_eq!(filter.scope_key.as_deref(), Some("abc"));
        assert!(filter.include_superseded);
        assert_eq!(filter.query.as_deref(), Some("fmt"));

        let policy: MemoryPolicyInput = serde_json::from_str(
            r#"{"autoExtract":"auto","requireReview":true,"injectTopK":5,"minScore":0.4,"scopesEnabled":["user","project"]}"#,
        )
        .unwrap();
        assert_eq!(parse_auto_extract("auto").unwrap(), MemoryAutoExtract::Auto);
        assert_eq!(policy.require_review, Some(true));
        assert_eq!(policy.inject_top_k, Some(5));
        assert_eq!(policy.min_score, Some(0.4));
        assert_eq!(
            policy.scopes_enabled.as_deref(),
            Some(&["user".to_owned(), "project".to_owned()][..])
        );
    }

    #[test]
    fn memory_add_fills_workspace_key_from_the_current_session() {
        let (root, state) = temp_state();
        state
            .open_session(None, Some(root.display().to_string()))
            .unwrap();
        let record = build_memory_record(
            &state,
            MemoryRecordInput {
                scope: "workspace".to_owned(),
                scope_key: None,
                kind: "convention".to_owned(),
                content: "use cargo fmt".to_owned(),
                tags: vec!["rust".to_owned()],
                importance: Some(0.9),
                durability: None,
                supersedes: Vec::new(),
                session_id: None,
                message_ids: Vec::new(),
                artifact_ref: None,
            },
        )
        .unwrap();
        assert!(record.scope_key.is_some());
        assert_eq!(record.source.session_id, state.current_session_id());
        assert_eq!(record.durability, MemoryDurability::Long);
        assert!((record.importance - 0.9).abs() < f64::EPSILON);

        let err = build_memory_record(
            &state,
            MemoryRecordInput {
                scope: "nope".to_owned(),
                scope_key: None,
                kind: "fact".to_owned(),
                content: "x".to_owned(),
                tags: Vec::new(),
                importance: None,
                durability: None,
                supersedes: Vec::new(),
                session_id: None,
                message_ids: Vec::new(),
                artifact_ref: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("未知 scope"), "{err}");
    }

    #[test]
    fn memory_commands_round_trip_against_the_runtime() {
        let (root, state) = temp_state();
        state
            .open_session(None, Some(root.display().to_string()))
            .unwrap();
        let input = MemoryRecordInput {
            scope: "user".to_owned(),
            scope_key: None,
            kind: "preference".to_owned(),
            content: "prefer small commits".to_owned(),
            tags: Vec::new(),
            importance: None,
            durability: None,
            supersedes: Vec::new(),
            session_id: None,
            message_ids: Vec::new(),
            artifact_ref: None,
        };
        let record = build_memory_record(&state, input).unwrap();
        let stored = state.memory.with_store(|store| store.put(record)).unwrap();
        assert_eq!(
            state
                .memory
                .with_store(|store| store.list(MemoryFilter::default()).len()),
            1
        );
        state
            .memory
            .with_store(|store| store.forget(&stored.memory_id))
            .unwrap();
        let active = state.memory.with_store(|store| {
            store
                .list(MemoryFilter {
                    status: Some(MemoryStatus::Active),
                    ..MemoryFilter::default()
                })
                .len()
        });
        assert_eq!(active, 0);
        let _ = std::fs::remove_dir_all(root);
    }
}

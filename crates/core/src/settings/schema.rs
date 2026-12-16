//! Settings data model and defaults (decision 0014 §2).

use serde::{Deserialize, Serialize};

/// Current settings schema version.
pub const SETTINGS_VERSION: u32 = 1;

/// File name below the host data directory.
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// Default provider context window.
pub const DEFAULT_CONTEXT_WINDOW: u32 = 128_000;

/// Default per-request output token limit.
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8_192;

/// Default cost class when a provider omits one.
pub const DEFAULT_COST_CLASS: &str = "standard";

/// Default pricing currency.
pub const DEFAULT_PRICING_CURRENCY: &str = "USD";

/// Default pricing table version for user-supplied prices.
pub const DEFAULT_PRICING_VERSION: &str = "user-v1";

/// Default non-streaming request timeout.
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 120;

/// Default streaming idle timeout.
pub const DEFAULT_STREAM_IDLE_TIMEOUT_SECS: u64 = 60;

/// Default main-loop step budget per turn.
pub const DEFAULT_MAX_STEPS_PER_TURN: u32 = 16;

/// Lower bound used when clamping the step budget.
pub const MIN_MAX_STEPS_PER_TURN: u32 = 1;

/// Upper bound used when clamping the step budget (fail-closed guardrail).
pub const MAX_MAX_STEPS_PER_TURN: u32 = 64;

/// Maximum accepted system prompt length, in characters.
pub const MAX_SYSTEM_PROMPT_CHARS: usize = 64 * 1024;

/// Maximum provider id length, in characters.
pub const MAX_PROVIDER_ID_LEN: usize = 40;

/// Built-in editable system prompt.
///
/// Verbatim copy of the resolved Claude Code Chinese system prompt
/// (`system-prompt-zh/system-prompt-main-system-prompt-zh.md`, ccVersion
/// 2.0.77), adapted to WitCode tool names (`read_file`/`edit`/`write_file`/
/// `shell_exec`). Kept as a separate resource file so the text stays readable
/// and diffable.
pub const DEFAULT_SYSTEM_PROMPT: &str = include_str!("default_system_prompt.md");

/// Previous built-in English default system prompt.
///
/// Retained only so [`super::SettingsStore::load`] can migrate existing
/// installations that still persist this exact value to
/// [`DEFAULT_SYSTEM_PROMPT`]. User-customised prompts are never matched.
pub(crate) const LEGACY_DEFAULT_SYSTEM_PROMPT: &str =
    "You are WitCode, a careful coding agent working inside the user's workspace. \
Use the available tools when they help, keep changes minimal, and briefly explain what you did and verified.";

/// Wire protocol used to talk to a provider (decision 0014 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderProtocol {
    /// OpenAI-compatible `/v1/chat/completions`.
    #[serde(
        rename = "openai_compatible",
        alias = "open_ai_compatible",
        alias = "openai-compatible"
    )]
    OpenAiCompatible,
    /// Anthropic Messages API (`/v1/messages`).
    #[serde(rename = "anthropic")]
    Anthropic,
}

/// Per-provider pricing used by the budget guard (decision 0014 §2).
///
/// All prices are USD per million tokens; `currency` is descriptive and must be
/// a three-letter uppercase code. Defaults are all zero, meaning "pricing not
/// configured" — USD budgets only take effect once the user fills these in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PricingConfig {
    /// Billable input price per million tokens.
    #[serde(default)]
    pub input_per_mtok: f64,
    /// Cache-hit input price per million tokens.
    #[serde(default)]
    pub cached_input_per_mtok: f64,
    /// Cache-write input price per million tokens.
    #[serde(default)]
    pub cache_write_per_mtok: f64,
    /// Output price per million tokens.
    #[serde(default)]
    pub output_per_mtok: f64,
    /// ISO-4217-style three-letter code.
    #[serde(default = "default_currency")]
    pub currency: String,
    /// Free-form price table version, e.g. `user-v1`.
    #[serde(default = "default_pricing_version")]
    pub version: String,
}

impl Default for PricingConfig {
    fn default() -> Self {
        Self {
            input_per_mtok: 0.0,
            cached_input_per_mtok: 0.0,
            cache_write_per_mtok: 0.0,
            output_per_mtok: 0.0,
            currency: default_currency(),
            version: default_pricing_version(),
        }
    }
}

/// One configured provider (decision 0014 §2).
///
/// The struct deliberately has no credential field; keys are stored in
/// [`crate::secrets::SecretsStore`] and injected at runtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// Stable provider id, `[a-z0-9-]{1,40}`.
    pub id: String,
    /// Human-readable name shown by the host UI.
    #[serde(default)]
    pub display_name: String,
    /// Wire protocol.
    pub protocol: ProviderProtocol,
    /// Provider root URL. OpenAI-compatible: root without `/v1`; Anthropic:
    /// `https://api.anthropic.com`.
    pub base_url: String,
    /// Model name.
    pub model: String,
    /// Context window in tokens.
    #[serde(default = "default_context_window")]
    pub context_window: u32,
    /// Maximum input tokens; `0` on disk means "use `context_window`".
    #[serde(default)]
    pub max_input_tokens: u32,
    /// Maximum output tokens.
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    /// Cost class: `frontier`, `standard` or `economy`.
    #[serde(default = "default_cost_class")]
    pub cost_class: String,
    /// Non-streaming request timeout in seconds.
    #[serde(default = "default_request_timeout_secs")]
    pub request_timeout_secs: u64,
    /// Streaming read idle timeout in seconds.
    #[serde(default = "default_stream_idle_timeout_secs")]
    pub stream_idle_timeout_secs: u64,
    /// Token pricing used to enforce USD budgets.
    #[serde(default)]
    pub pricing: PricingConfig,
    /// Optional embedding model for OpenAI-compatible `/v1/embeddings`
    /// (decision 0020 §6). `None` or an empty string keeps the deterministic
    /// hashed embedder; Anthropic providers fall back to hashed embeddings.
    #[serde(default)]
    pub embedding_model: Option<String>,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            display_name: String::new(),
            protocol: ProviderProtocol::OpenAiCompatible,
            base_url: String::new(),
            model: String::new(),
            context_window: DEFAULT_CONTEXT_WINDOW,
            max_input_tokens: DEFAULT_CONTEXT_WINDOW,
            max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
            cost_class: DEFAULT_COST_CLASS.to_owned(),
            request_timeout_secs: DEFAULT_REQUEST_TIMEOUT_SECS,
            stream_idle_timeout_secs: DEFAULT_STREAM_IDLE_TIMEOUT_SECS,
            pricing: PricingConfig::default(),
            embedding_model: None,
        }
    }
}

impl ProviderConfig {
    /// Fills the `max_input_tokens <- context_window` default for files that
    /// omit the field, matching decision 0014 §2.
    pub fn normalize(&mut self) {
        if self.max_input_tokens == 0 {
            self.max_input_tokens = self.context_window;
        }
        // An explicitly empty/whitespace embedding model means "not configured"
        // rather than a provider request with a blank model name.
        self.embedding_model = self
            .embedding_model
            .take()
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty());
    }
}

/// Whole-host settings document (decision 0014 §2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Schema version; only [`SETTINGS_VERSION`] is accepted.
    #[serde(default = "default_version")]
    pub version: u32,
    /// Provider id used for new turns, if any.
    #[serde(default)]
    pub active_provider: Option<String>,
    /// Configured providers.
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    /// Workspace root chosen by the user.
    #[serde(default)]
    pub workspace_root: Option<String>,
    /// Optional per-session spend cap in USD.
    #[serde(default)]
    pub session_budget_usd: Option<f64>,
    /// Main-loop step budget per turn; clamped to `1..=64`.
    #[serde(default = "default_max_steps_per_turn")]
    pub max_steps_per_turn: u32,
    /// Editable system prompt prepended to every turn.
    #[serde(default = "default_system_prompt")]
    pub system_prompt: String,
    /// Long-term memory policy (SPEC §10.7, decision 0016 §2).
    ///
    /// The host mirrors this into `MemoryRuntime` on load/save so the memory
    /// panel and the settings panel cannot disagree after a restart.
    #[serde(default)]
    pub memory_policy: crate::memory::MemoryPolicy,
    /// 是否对支持流式的 provider 使用增量输出（P20/S1）。默认开启。
    #[serde(default = "default_streaming_enabled")]
    pub streaming_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            active_provider: None,
            providers: Vec::new(),
            workspace_root: None,
            session_budget_usd: None,
            max_steps_per_turn: DEFAULT_MAX_STEPS_PER_TURN,
            system_prompt: DEFAULT_SYSTEM_PROMPT.to_owned(),
            memory_policy: crate::memory::MemoryPolicy::default(),
            streaming_enabled: default_streaming_enabled(),
        }
    }
}

impl Settings {
    /// Applies every non-failing default/clamp rule.
    ///
    /// Called by [`crate::settings::SettingsStore`] before validation so an
    /// omitted `max_input_tokens` and an out-of-range step budget are repaired
    /// rather than rejected. Validation still enforces the hard bounds.
    pub fn normalize(&mut self) {
        self.max_steps_per_turn = self
            .max_steps_per_turn
            .clamp(MIN_MAX_STEPS_PER_TURN, MAX_MAX_STEPS_PER_TURN);
        for provider in &mut self.providers {
            provider.normalize();
        }
    }
}

fn default_version() -> u32 {
    SETTINGS_VERSION
}

fn default_context_window() -> u32 {
    DEFAULT_CONTEXT_WINDOW
}

fn default_max_output_tokens() -> u32 {
    DEFAULT_MAX_OUTPUT_TOKENS
}

fn default_cost_class() -> String {
    DEFAULT_COST_CLASS.to_owned()
}

fn default_request_timeout_secs() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_SECS
}

fn default_stream_idle_timeout_secs() -> u64 {
    DEFAULT_STREAM_IDLE_TIMEOUT_SECS
}

fn default_max_steps_per_turn() -> u32 {
    DEFAULT_MAX_STEPS_PER_TURN
}

fn default_system_prompt() -> String {
    DEFAULT_SYSTEM_PROMPT.to_owned()
}

fn default_streaming_enabled() -> bool {
    true
}

fn default_currency() -> String {
    DEFAULT_PRICING_CURRENCY.to_owned()
}

fn default_pricing_version() -> String {
    DEFAULT_PRICING_VERSION.to_owned()
}

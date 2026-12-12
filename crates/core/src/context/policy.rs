//! Compaction policy: thresholds, hysteresis/cooldown accounting and token
//! estimation (P12).
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §1 and
//! `data/SPEC-v2.md` §10.1.
//!
//! The policy is pure data plus pure helpers. It never touches storage and
//! never mutates the canonical transcript: callers evaluate it before a model
//! call and project a compacted request from the result.
//!
//! Thresholds are percentages of the **input budget**
//! (`context_window - max_output_tokens`), so the reserved output window can
//! never be consumed by compaction. Explicit overrides remain available through
//! [`ContextPolicy::trigger_tokens_of_window`].
//!
//! There is no tokenizer dependency in P12: [`estimate_text_tokens`] uses
//! `ceil(chars / 4)`, the same cheap convention as the rest of the context
//! pipeline. Estimates are conservative lower bounds, never exact counts.

use serde::{Deserialize, Serialize};

use super::{ContextError, Layer};
use crate::session::derive::ModelMessage;

/// Characters per token used by the default estimator.
pub const DEFAULT_CHARS_PER_TOKEN: u64 = 4;

/// Context window used by [`ContextPolicy::default`].
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;

/// Output tokens reserved out of the context window by default.
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 8_192;

/// Default L0 threshold for inlining a single tool result.
pub const DEFAULT_INLINE_TOOL_RESULT_TOKENS: u64 = 8_192;

/// Default L1 trigger (percent of the input budget).
pub const DEFAULT_TOOL_CLEAR_TRIGGER_PCT: u8 = 60;

/// Default L2 trigger (percent of the input budget).
pub const DEFAULT_SUMMARY_TRIGGER_PCT: u8 = 70;

/// Default number of most recent tool call/result pairs kept by L1.
pub const DEFAULT_KEEP_TOOL_PAIRS: usize = 5;

/// Default number of most recent turns kept verbatim by L2.
pub const DEFAULT_KEEP_RECENT_TURNS: usize = 4;

/// Lower bound used when deriving the default `clear_at_least_tokens` floor.
pub const DEFAULT_CLEAR_AT_LEAST_MIN_TOKENS: u64 = 2_048;

/// Fraction of the window used by the default `clear_at_least` floor (5%).
pub const MIN_CLEAR_AT_LEAST_PCT: u8 = 5;

/// Default hysteresis band (percent of the window).
pub const DEFAULT_HYSTERESIS_PCT: u8 = 5;

/// Default minimum hysteresis band in tokens (4k).
pub const DEFAULT_HYSTERESIS_MIN_TOKENS: u64 = 4_096;

/// Default number of rounds during which compaction is suppressed.
pub const DEFAULT_COOLDOWN_ROUNDS: u32 = 2;

/// Default post-summary target usage (percent of the input budget).
pub const DEFAULT_TARGET_PCT: u8 = 70;

/// Per-message overhead added by [`estimate_messages_tokens`].
pub const MESSAGE_OVERHEAD_TOKENS: u64 = 4;

/// Compaction configuration for one session/model.
///
/// Field names and defaults come from decision 0012 §1. Values are validated by
/// [`ContextPolicy::validate`]; an invalid policy must be rejected, not
/// silently clamped, because a too-large `max_output_tokens` would allow the
/// request to exceed the provider window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPolicy {
    /// Full provider context window.
    pub context_window: u64,
    /// Tokens reserved for the model's output.
    pub max_output_tokens: u64,
    /// L0 threshold: tool results larger than this are offloaded.
    pub inline_tool_result_tokens: u64,
    /// L1 trigger as a percent of the input budget.
    pub tool_clear_trigger_pct: u8,
    /// L2 trigger as a percent of the input budget.
    pub summary_trigger_pct: u8,
    /// Number of most recent tool call/result pairs kept by L1.
    pub keep_tool_pairs: usize,
    /// Number of most recent turns kept verbatim by L2.
    pub keep_recent_turns: usize,
    /// Minimum recoverable tokens that make L1 worth a cache break.
    pub clear_at_least_tokens: u64,
    /// Hysteresis band as a percent of the window.
    pub hysteresis_pct: u8,
    /// Lower bound of the hysteresis band in tokens.
    pub hysteresis_min_tokens: u64,
    /// Rounds during which no new compaction may start.
    pub cooldown_rounds: u32,
    /// Target usage after a summary, as a percent of the input budget.
    pub target_pct: u8,
}

impl ContextPolicy {
    /// Builds a policy for a provider window with the decision-0012 defaults.
    ///
    /// `clear_at_least_tokens` is derived as
    /// `max(5% context_window, 2_048)`.
    pub const fn new(context_window: u64, max_output_tokens: u64) -> Self {
        Self {
            context_window,
            max_output_tokens,
            inline_tool_result_tokens: DEFAULT_INLINE_TOOL_RESULT_TOKENS,
            tool_clear_trigger_pct: DEFAULT_TOOL_CLEAR_TRIGGER_PCT,
            summary_trigger_pct: DEFAULT_SUMMARY_TRIGGER_PCT,
            keep_tool_pairs: DEFAULT_KEEP_TOOL_PAIRS,
            keep_recent_turns: DEFAULT_KEEP_RECENT_TURNS,
            clear_at_least_tokens: default_clear_at_least_tokens(context_window),
            hysteresis_pct: DEFAULT_HYSTERESIS_PCT,
            hysteresis_min_tokens: DEFAULT_HYSTERESIS_MIN_TOKENS,
            cooldown_rounds: DEFAULT_COOLDOWN_ROUNDS,
            target_pct: DEFAULT_TARGET_PCT,
        }
    }

    /// Usable input budget after reserving `max_output_tokens`.
    pub const fn input_budget(&self) -> u64 {
        self.context_window.saturating_sub(self.max_output_tokens)
    }

    /// Trigger tokens for `percent` of the input budget.
    pub const fn trigger_tokens(&self, percent: u8) -> u64 {
        trigger_tokens(percent, self.input_budget())
    }

    /// Trigger tokens for `percent` of the full context window.
    ///
    /// Use this only when the caller already accounts for output tokens
    /// separately; the default methods below use [`Self::input_budget`].
    pub const fn trigger_tokens_of_window(&self, percent: u8) -> u64 {
        trigger_tokens(percent, self.context_window)
    }

    /// L1 trigger in tokens.
    pub const fn tool_clear_trigger_tokens(&self) -> u64 {
        self.trigger_tokens(self.tool_clear_trigger_pct)
    }

    /// L2 trigger in tokens.
    pub const fn summary_trigger_tokens(&self) -> u64 {
        self.trigger_tokens(self.summary_trigger_pct)
    }

    /// Target usage in tokens after a summary.
    pub const fn target_tokens(&self) -> u64 {
        self.trigger_tokens(self.target_pct)
    }

    /// Effective hysteresis band in tokens.
    pub fn hysteresis_threshold(&self) -> u64 {
        hysteresis_threshold(self)
    }

    /// Effective L1 worthiness floor in tokens.
    pub fn clear_at_least(&self) -> u64 {
        clear_at_least(self)
    }

    /// Returns `Ok(())` when the policy can be used for a model call.
    ///
    /// Checks are intentionally limited to hard invariants; tunable values
    /// such as `keep_tool_pairs`, zero thresholds (compact immediately) and a
    /// zero output reservation are accepted so callers/tests can build
    /// deliberate edge cases.
    pub fn validate(&self) -> Result<(), ContextError> {
        if self.context_window == 0 {
            return Err(ContextError::InvalidPolicy(
                "context_window must be greater than zero".to_owned(),
            ));
        }
        if self.max_output_tokens >= self.context_window {
            return Err(ContextError::InvalidPolicy(format!(
                "max_output_tokens ({}) must be smaller than context_window ({})",
                self.max_output_tokens, self.context_window
            )));
        }
        for (name, percent) in [
            ("tool_clear_trigger_pct", self.tool_clear_trigger_pct),
            ("summary_trigger_pct", self.summary_trigger_pct),
            ("hysteresis_pct", self.hysteresis_pct),
            ("target_pct", self.target_pct),
        ] {
            if percent > 100 {
                return Err(ContextError::InvalidPolicy(format!(
                    "{name} must be in 0..=100, got {percent}"
                )));
            }
        }
        Ok(())
    }

    /// Evaluates the next compaction action for `input_tokens`.
    ///
    /// The evaluation order is: hard window overflow, cooldown, hysteresis,
    /// L2 trigger, L1 trigger. A caller that runs L1 before L2 can still do so
    /// when [`PolicyDecision::action`] is [`PolicyAction::Summarize`].
    pub fn evaluate(&self, state: &ContextState, input_tokens: u64) -> PolicyDecision {
        if input_tokens > self.input_budget() {
            return PolicyDecision::new(
                PolicyAction::Rebuild,
                PolicyReason::WindowExceeded,
                input_tokens,
                self.input_budget(),
            );
        }
        if state.in_cooldown() {
            return PolicyDecision::new(
                PolicyAction::None,
                PolicyReason::Cooldown,
                input_tokens,
                self.tool_clear_trigger_tokens(),
            );
        }
        if state.hysteresis_blocks(input_tokens, self) {
            return PolicyDecision::new(
                PolicyAction::None,
                PolicyReason::Hysteresis,
                input_tokens,
                self.tool_clear_trigger_tokens(),
            );
        }
        if input_tokens >= self.summary_trigger_tokens() {
            return PolicyDecision::new(
                PolicyAction::Summarize,
                PolicyReason::SummaryThreshold,
                input_tokens,
                self.summary_trigger_tokens(),
            );
        }
        if input_tokens >= self.tool_clear_trigger_tokens() {
            return PolicyDecision::new(
                PolicyAction::ClearToolResults,
                PolicyReason::ToolClearThreshold,
                input_tokens,
                self.tool_clear_trigger_tokens(),
            );
        }
        PolicyDecision::new(
            PolicyAction::None,
            PolicyReason::BelowThreshold,
            input_tokens,
            self.tool_clear_trigger_tokens(),
        )
    }

    /// Returns `true` when L1 should run for `input_tokens`.
    ///
    /// `estimated_recoverable_tokens` is the caller's estimate of the tokens
    /// that clearing the oldest eligible pairs would actually free. It must
    /// reach [`clear_at_least`] or the cache break is not worthwhile.
    pub fn should_clear_tools(
        &self,
        state: &ContextState,
        input_tokens: u64,
        estimated_recoverable_tokens: u64,
    ) -> bool {
        input_tokens >= self.tool_clear_trigger_tokens()
            && !state.in_cooldown()
            && !state.hysteresis_blocks(input_tokens, self)
            && estimated_recoverable_tokens >= clear_at_least(self)
    }

    /// Returns `true` when L2 should run for `input_tokens`.
    pub fn should_summarize(&self, state: &ContextState, input_tokens: u64) -> bool {
        input_tokens >= self.summary_trigger_tokens()
            && !state.in_cooldown()
            && !state.hysteresis_blocks(input_tokens, self)
    }
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self::new(DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_OUTPUT_TOKENS)
    }
}

/// Mutable per-session compaction accounting.
///
/// This is the only state the policy needs between model calls. It is kept
/// separate from [`ContextPolicy`] so tests and restarts can persist it
/// independently.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextState {
    /// Round of the last applied compaction, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_compaction_round: Option<u64>,
    /// Input tokens measured when the last compaction was applied.
    pub tokens_at_last_compaction: u64,
    /// Remaining rounds in which compaction is suppressed.
    pub cooldown_remaining: u32,
    /// Layer of the last applied compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_layer: Option<Layer>,
}

impl ContextState {
    /// Builds fresh state (no compaction yet, no cooldown).
    pub const fn new() -> Self {
        Self {
            last_compaction_round: None,
            tokens_at_last_compaction: 0,
            cooldown_remaining: 0,
            last_layer: None,
        }
    }

    /// Returns `true` while a post-compaction cooldown is active.
    pub const fn in_cooldown(&self) -> bool {
        self.cooldown_remaining > 0
    }

    /// Advances one round, decrementing the cooldown and returning what is left.
    pub fn tick_round(&mut self) -> u32 {
        self.cooldown_remaining = self.cooldown_remaining.saturating_sub(1);
        self.cooldown_remaining
    }

    /// Records an applied compaction and arms the cooldown.
    pub fn record_compaction(
        &mut self,
        round: u64,
        tokens: u64,
        layer: Layer,
        cooldown_rounds: u32,
    ) {
        self.last_compaction_round = Some(round);
        self.tokens_at_last_compaction = tokens;
        self.last_layer = Some(layer);
        self.cooldown_remaining = cooldown_rounds;
    }

    /// Convenience wrapper using the policy's cooldown.
    pub fn record_compaction_with_policy(
        &mut self,
        round: u64,
        tokens: u64,
        layer: Layer,
        policy: &ContextPolicy,
    ) {
        self.record_compaction(round, tokens, layer, policy.cooldown_rounds);
    }

    /// Returns `true` when token growth since the last compaction is still
    /// inside the hysteresis band.
    ///
    /// Before the first compaction there is no band to apply, so this returns
    /// `false`.
    pub fn hysteresis_blocks(&self, input_tokens: u64, policy: &ContextPolicy) -> bool {
        if self.last_compaction_round.is_none() {
            return false;
        }
        input_tokens.saturating_sub(self.tokens_at_last_compaction) < hysteresis_threshold(policy)
    }

    /// Clears all recorded compaction state.
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

/// Action selected by policy evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyAction {
    /// No compaction needed.
    None,
    /// L1: clear the oldest paired tool results.
    ClearToolResults,
    /// L2: fold older turns into a structured summary.
    Summarize,
    /// L3: rebuild from a snapshot (fail-closed fallback).
    Rebuild,
}

impl PolicyAction {
    /// Compaction layer implied by the action.
    pub const fn layer(self) -> Option<Layer> {
        match self {
            Self::None => None,
            Self::ClearToolResults => Some(Layer::L1),
            Self::Summarize => Some(Layer::L2),
            Self::Rebuild => Some(Layer::L3),
        }
    }

    /// Stable snake_case name used in logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClearToolResults => "clear_tool_results",
            Self::Summarize => "summarize",
            Self::Rebuild => "rebuild",
        }
    }
}

impl std::fmt::Display for PolicyAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why policy evaluation selected its action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyReason {
    /// Input is below every trigger.
    BelowThreshold,
    /// L1 trigger reached.
    ToolClearThreshold,
    /// L2 trigger reached.
    SummaryThreshold,
    /// The projection is already larger than the usable input budget.
    WindowExceeded,
    /// A post-compaction cooldown is active.
    Cooldown,
    /// Token growth since the last compaction is inside the hysteresis band.
    Hysteresis,
}

impl PolicyReason {
    /// Stable snake_case name used in logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BelowThreshold => "below_threshold",
            Self::ToolClearThreshold => "tool_clear_threshold",
            Self::SummaryThreshold => "summary_threshold",
            Self::WindowExceeded => "window_exceeded",
            Self::Cooldown => "cooldown",
            Self::Hysteresis => "hysteresis",
        }
    }
}

impl std::fmt::Display for PolicyReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Result of one [`ContextPolicy::evaluate`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    /// Selected action.
    pub action: PolicyAction,
    /// Why the action was selected.
    pub reason: PolicyReason,
    /// Input tokens used for this evaluation.
    pub input_tokens: u64,
    /// Threshold that produced the decision.
    pub trigger_tokens: u64,
}

impl PolicyDecision {
    /// Builds a decision.
    pub const fn new(
        action: PolicyAction,
        reason: PolicyReason,
        input_tokens: u64,
        trigger_tokens: u64,
    ) -> Self {
        Self {
            action,
            reason,
            input_tokens,
            trigger_tokens,
        }
    }

    /// Returns `true` when a compaction layer was selected.
    pub const fn is_compaction(&self) -> bool {
        !matches!(self.action, PolicyAction::None)
    }

    /// Layers implied by the decision (empty for [`PolicyAction::None`]).
    pub const fn layer(&self) -> Option<Layer> {
        self.action.layer()
    }
}

/// Evaluates `policy` for `input_tokens` without a state object.
///
/// This is a convenience for callers that do not keep [`ContextState`]; it is
/// equivalent to evaluating with fresh state (no cooldown, no hysteresis).
pub fn evaluate_policy(policy: &ContextPolicy, input_tokens: u64) -> PolicyDecision {
    policy.evaluate(&ContextState::new(), input_tokens)
}

/// Returns `percent` of `total`, rounded down.
///
/// `percent` is clamped to `0..=100` so a corrupt configuration cannot produce
/// a threshold above the window.
pub const fn percent_of(total: u64, percent: u8) -> u64 {
    let percent = if percent > 100 { 100 } else { percent };
    ((total as u128) * (percent as u128) / 100) as u64
}

/// Returns `percent` of `window` in tokens.
pub const fn trigger_tokens(percent: u8, window: u64) -> u64 {
    percent_of(window, percent)
}

/// Derives the default `clear_at_least_tokens` floor for a window:
/// `max(5% window, 2_048)`.
pub const fn default_clear_at_least_tokens(window: u64) -> u64 {
    let five_percent = percent_of(window, MIN_CLEAR_AT_LEAST_PCT);
    if five_percent > DEFAULT_CLEAR_AT_LEAST_MIN_TOKENS {
        five_percent
    } else {
        DEFAULT_CLEAR_AT_LEAST_MIN_TOKENS
    }
}

/// Effective L1 worthiness floor: at least 5% of the window and 2k tokens.
pub fn clear_at_least(policy: &ContextPolicy) -> u64 {
    policy
        .clear_at_least_tokens
        .max(default_clear_at_least_tokens(policy.context_window))
}

/// Effective hysteresis band: `max(hysteresis_pct% window, min tokens)`.
pub fn hysteresis_threshold(policy: &ContextPolicy) -> u64 {
    percent_of(policy.context_window, policy.hysteresis_pct).max(policy.hysteresis_min_tokens)
}

/// Returns `true` when clearing `estimated_recoverable_tokens` is worthwhile.
pub fn is_clear_worthwhile(policy: &ContextPolicy, estimated_recoverable_tokens: u64) -> bool {
    estimated_recoverable_tokens >= clear_at_least(policy)
}

/// Cheap token estimator seam.
///
/// P12 uses [`CharTokenEstimator`]; P13 can inject a real tokenizer without
/// changing call sites.
pub trait TokenEstimator: Send + Sync {
    /// Estimates the tokens of `text`.
    fn estimate_text(&self, text: &str) -> u64;

    /// Alias used by call sites that name the operation `estimate`.
    fn estimate(&self, text: &str) -> u64 {
        self.estimate_text(text)
    }

    /// Alias matching the free [`estimate_tokens`] helper.
    fn estimate_tokens(&self, text: &str) -> u64 {
        self.estimate_text(text)
    }

    /// Estimates one projection message, including role/separator overhead.
    fn estimate_message(&self, message: &ModelMessage) -> u64 {
        let content = self.estimate_text(&message.content);
        let tool_calls = message.tool_calls.iter().fold(0_u64, |total, call| {
            let args =
                serde_json::to_string(&call.args).map_or(0, |args| self.estimate_text(&args));
            total
                .saturating_add(self.estimate_text(&call.name))
                .saturating_add(args)
                .saturating_add(MESSAGE_OVERHEAD_TOKENS)
        });
        content
            .saturating_add(tool_calls)
            .saturating_add(MESSAGE_OVERHEAD_TOKENS)
    }

    /// Estimates a projection slice.
    fn estimate_messages(&self, messages: &[ModelMessage]) -> u64 {
        messages
            .iter()
            .map(|message| self.estimate_message(message))
            .sum()
    }
}

/// Character-count estimator (`ceil(chars / chars_per_token)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharTokenEstimator {
    chars_per_token: u64,
}

impl CharTokenEstimator {
    /// Builds an estimator using [`DEFAULT_CHARS_PER_TOKEN`].
    pub const fn new() -> Self {
        Self {
            chars_per_token: DEFAULT_CHARS_PER_TOKEN,
        }
    }

    /// Builds an estimator with an explicit characters-per-token ratio.
    ///
    /// Zero is clamped to one so estimation can never divide by zero.
    pub const fn with_chars_per_token(chars_per_token: u64) -> Self {
        Self {
            chars_per_token: if chars_per_token == 0 {
                1
            } else {
                chars_per_token
            },
        }
    }

    /// Configured ratio.
    pub const fn chars_per_token(&self) -> u64 {
        self.chars_per_token
    }
}

impl Default for CharTokenEstimator {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenEstimator for CharTokenEstimator {
    fn estimate_text(&self, text: &str) -> u64 {
        estimate_chars(text, self.chars_per_token)
    }
}

/// Estimates tokens for `text` as `ceil(chars / 4)`.
pub fn estimate_text_tokens(text: &str) -> u64 {
    estimate_chars(text, DEFAULT_CHARS_PER_TOKEN)
}

/// Alias for [`estimate_text_tokens`] used by tool-level call sites.
pub fn estimate_tokens(text: &str) -> u64 {
    estimate_text_tokens(text)
}

/// Estimates tokens for a projection slice with the default estimator.
pub fn estimate_messages_tokens(messages: &[ModelMessage]) -> u64 {
    CharTokenEstimator::new().estimate_messages(messages)
}

/// Estimates one projection message with the default estimator.
pub fn estimate_message_tokens(message: &ModelMessage) -> u64 {
    CharTokenEstimator::new().estimate_message(message)
}

fn estimate_chars(text: &str, chars_per_token: u64) -> u64 {
    let chars_per_token = chars_per_token.max(1);
    (text.chars().count() as u64).div_ceil(chars_per_token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::derive::ToolCall;

    fn message(role: &str, content: &str) -> ModelMessage {
        ModelMessage {
            role: role.to_owned(),
            content: content.to_owned(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    #[test]
    fn default_policy_matches_decision_0012() {
        let policy = ContextPolicy::default();
        assert_eq!(policy.context_window, 128_000);
        assert_eq!(policy.max_output_tokens, 8_192);
        assert_eq!(policy.inline_tool_result_tokens, 8_192);
        assert_eq!(policy.tool_clear_trigger_pct, 60);
        assert_eq!(policy.summary_trigger_pct, 70);
        assert_eq!(policy.keep_tool_pairs, 5);
        assert_eq!(policy.keep_recent_turns, 4);
        assert_eq!(policy.clear_at_least_tokens, 6_400);
        assert_eq!(policy.hysteresis_pct, 5);
        assert_eq!(policy.hysteresis_min_tokens, 4_096);
        assert_eq!(policy.cooldown_rounds, 2);
        assert_eq!(policy.target_pct, 70);
        policy.validate().expect("defaults are valid");
    }

    #[test]
    fn thresholds_use_the_input_budget() {
        let policy = ContextPolicy::new(200_000, 20_000);
        assert_eq!(policy.input_budget(), 180_000);
        assert_eq!(policy.trigger_tokens(50), 90_000);
        assert_eq!(policy.trigger_tokens_of_window(50), 100_000);
        assert_eq!(policy.tool_clear_trigger_tokens(), 108_000);
        assert_eq!(policy.summary_trigger_tokens(), 126_000);
        assert_eq!(policy.target_tokens(), 126_000);
        assert_eq!(trigger_tokens(60, 200_000), 120_000);
        assert_eq!(trigger_tokens(60, 0), 0);
    }

    #[test]
    fn clear_at_least_and_hysteresis_have_documented_floors() {
        let small = ContextPolicy::new(10_000, 1_000);
        assert_eq!(default_clear_at_least_tokens(10_000), 2_048);
        assert_eq!(clear_at_least(&small), 2_048);
        assert_eq!(hysteresis_threshold(&small), 4_096);

        let mut large = ContextPolicy::new(200_000, 10_000);
        large.clear_at_least_tokens = 1;
        assert_eq!(clear_at_least(&large), 10_000);
        assert_eq!(hysteresis_threshold(&large), 10_000);

        assert!(is_clear_worthwhile(&large, 10_000));
        assert!(!is_clear_worthwhile(&large, 9_999));
    }

    #[test]
    fn validation_rejects_windows_that_cannot_reserve_output() {
        let policy = ContextPolicy {
            max_output_tokens: DEFAULT_CONTEXT_WINDOW,
            ..ContextPolicy::default()
        };
        assert!(matches!(
            policy.validate(),
            Err(ContextError::InvalidPolicy(_))
        ));

        let policy = ContextPolicy {
            tool_clear_trigger_pct: 101,
            ..ContextPolicy::default()
        };
        assert!(matches!(
            policy.validate(),
            Err(ContextError::InvalidPolicy(_))
        ));

        let policy = ContextPolicy {
            context_window: 0,
            ..ContextPolicy::default()
        };
        assert!(policy.validate().is_err());

        let zeroes = ContextPolicy {
            max_output_tokens: 0,
            inline_tool_result_tokens: 0,
            tool_clear_trigger_pct: 0,
            ..ContextPolicy::default()
        };
        assert!(zeroes.validate().is_ok());
    }

    #[test]
    fn estimation_rounds_characters_up() {
        assert_eq!(estimate_text_tokens(""), 0);
        assert_eq!(estimate_text_tokens("abcd"), 1);
        assert_eq!(estimate_text_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("abcdefgh"), 2);
        assert_eq!(
            CharTokenEstimator::with_chars_per_token(2).estimate_text("abc"),
            2
        );
        assert_eq!(
            CharTokenEstimator::with_chars_per_token(0).chars_per_token(),
            1
        );
        // Multi-byte characters count as one character each.
        assert_eq!(estimate_text_tokens("你好"), 1);
    }

    #[test]
    fn message_estimation_counts_tool_calls_and_overhead() {
        let plain = [message("user", "hello")];
        let mut with_call = plain.clone();
        with_call[0].tool_calls.push(ToolCall {
            call_id: "call-1".to_owned(),
            name: "read_file".to_owned(),
            args: serde_json::json!({"path": "src/lib.rs"}),
        });
        assert_eq!(estimate_messages_tokens(&plain), 6);
        assert!(estimate_messages_tokens(&with_call) > estimate_messages_tokens(&plain));
        assert_eq!(
            CharTokenEstimator::new().estimate_messages(&plain),
            estimate_messages_tokens(&plain)
        );
    }

    #[test]
    fn state_arms_cooldown_and_hysteresis() {
        let policy = ContextPolicy::new(100_000, 10_000);
        let mut state = ContextState::new();
        assert!(!state.in_cooldown());
        assert!(!state.hysteresis_blocks(90_000, &policy));

        state.record_compaction_with_policy(1, 50_000, Layer::L1, &policy);
        assert!(state.in_cooldown());
        assert_eq!(state.tick_round(), 1);
        assert_eq!(state.tick_round(), 0);
        assert!(!state.in_cooldown());

        // 5% of 100k = 5k, so growth below 5k is inside the band.
        assert!(state.hysteresis_blocks(54_999, &policy));
        assert!(!state.hysteresis_blocks(55_000, &policy));

        state.reset();
        assert_eq!(state, ContextState::new());
    }

    #[test]
    fn evaluate_orders_window_cooldown_hysteresis_and_triggers() {
        let policy = ContextPolicy::new(100_000, 10_000);
        let mut state = ContextState::new();

        let below = policy.evaluate(&state, 10_000);
        assert_eq!(below.action, PolicyAction::None);
        assert_eq!(below.reason, PolicyReason::BelowThreshold);

        let clear = policy.evaluate(&state, 55_000);
        assert_eq!(clear.action, PolicyAction::ClearToolResults);
        assert_eq!(clear.layer(), Some(Layer::L1));
        assert_eq!(clear.reason, PolicyReason::ToolClearThreshold);

        let summarize = policy.evaluate(&state, 64_000);
        assert_eq!(summarize.action, PolicyAction::Summarize);
        assert_eq!(summarize.reason, PolicyReason::SummaryThreshold);

        let overflow = policy.evaluate(&state, 90_001);
        assert_eq!(overflow.action, PolicyAction::Rebuild);
        assert_eq!(overflow.reason, PolicyReason::WindowExceeded);
        assert!(overflow.is_compaction());

        state.record_compaction(1, 64_000, Layer::L2, 2);
        let cooling = policy.evaluate(&state, 80_000);
        assert_eq!(cooling.action, PolicyAction::None);
        assert_eq!(cooling.reason, PolicyReason::Cooldown);

        state.tick_round();
        state.tick_round();
        let hysteretic = policy.evaluate(&state, 66_000);
        assert_eq!(hysteretic.action, PolicyAction::None);
        assert_eq!(hysteretic.reason, PolicyReason::Hysteresis);

        assert!(policy.should_summarize(&state, 70_000));
        assert!(!policy.should_clear_tools(&state, 70_000, 1));
        assert!(policy.should_clear_tools(&state, 70_000, 5_000));
    }

    #[test]
    fn evaluation_without_state_matches_fresh_state() {
        let policy = ContextPolicy::default();
        assert_eq!(
            evaluate_policy(&policy, 80_000),
            policy.evaluate(&ContextState::new(), 80_000)
        );
        assert_eq!(PolicyAction::None.to_string(), "none");
        assert_eq!(PolicyReason::Hysteresis.to_string(), "hysteresis");
    }

    #[test]
    fn policy_and_state_roundtrip_through_json() {
        let policy = ContextPolicy::default();
        let state = ContextState {
            last_compaction_round: Some(3),
            tokens_at_last_compaction: 70_000,
            cooldown_remaining: 1,
            last_layer: Some(Layer::L1),
        };
        let policy_json = serde_json::to_string(&policy).expect("policy serializes");
        let state_json = serde_json::to_string(&state).expect("state serializes");
        assert_eq!(
            serde_json::from_str::<ContextPolicy>(&policy_json).expect("policy parses"),
            policy
        );
        assert_eq!(
            serde_json::from_str::<ContextState>(&state_json).expect("state parses"),
            state
        );
    }
}

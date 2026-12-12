//! L1 clearing of the oldest paired tool results (P12).
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §3 and
//! `data/SPEC-v2.md` §10.1/§10.4.
//!
//! L1 is a projection-only compaction layer. It walks the provider message
//! sequence, pairs every assistant `tool_calls[]` entry with its observation,
//! and replaces the oldest eligible tool results with
//! `<persisted-output ref="artifact://…"/>` pointers.
//!
//! Invariants:
//!
//! - the assistant tool call itself is never removed, so call/result pairing
//!   stays structurally valid; only the result body becomes a pointer;
//! - the most recent [`L1Config::keep_tool_pairs`] complete pairs stay verbatim;
//! - failed/truncated results and protected classes (approval, user
//!   instructions, partner conclusions, stack traces) are never auto-cleared;
//! - the full result is persisted **before** the projection is changed; a
//!   store failure aborts the pass and leaves every message untouched;
//! - clearing only happens when the estimated recovery reaches
//!   [`L1Config::clear_at_least_tokens`], otherwise the cache break is not
//!   worthwhile and the pass is skipped;
//! - orphan tool results (no matching call) and calls without a result are
//!   never candidates, so a clear can never split a pair.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::output_safety::{protection_reason, ToolOutputContent};
use super::policy::{estimate_messages_tokens, estimate_text_tokens};
use super::{
    CacheBreakEstimate, CompactionSkipReason, ContextError, ContextPolicy, Layer, ToolResultStatus,
};
use crate::recall::{ArtifactRef, ArtifactStore};
use crate::session::derive::ModelMessage;

/// Opening tag of an L1 replacement pointer.
pub const PERSISTED_OUTPUT_TAG: &str = "<persisted-output";

/// Media type used for persisted tool results.
pub const TOOL_RESULT_MEDIA_TYPE: &str = "text/plain; charset=utf-8";

/// Configuration for one L1 pass.
///
/// Use [`L1Config::from_policy`] to derive the values from a
/// [`ContextPolicy`]; the maps are fed from the event log/tool metadata because
/// [`ModelMessage`] itself carries neither status nor tool name for results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L1Config {
    /// Most recent complete pairs kept verbatim.
    pub keep_tool_pairs: usize,
    /// Minimum estimated recovery that makes the cache break worthwhile.
    pub clear_at_least_tokens: u64,
    /// Input-token trigger; `0` disables the token trigger.
    pub trigger_tokens: u64,
    /// Tool names that are never cleared (case-insensitive exact match).
    pub exclude_tools: Vec<String>,
    /// Observation status per call id. Missing ids are inferred from content.
    pub statuses: HashMap<String, ToolResultStatus>,
    /// Tool name per call id. Missing ids fall back to the assistant call name.
    pub tool_names: HashMap<String, String>,
    /// Skip results that already contain an `artifact://` pointer (default on),
    /// so L1 never creates nested pointers.
    pub skip_existing_pointers: bool,
}

impl L1Config {
    /// Builds a config from policy thresholds.
    pub fn from_policy(policy: &ContextPolicy) -> Self {
        Self {
            keep_tool_pairs: policy.keep_tool_pairs,
            clear_at_least_tokens: policy.clear_at_least(),
            trigger_tokens: policy.tool_clear_trigger_tokens(),
            exclude_tools: Vec::new(),
            statuses: HashMap::new(),
            tool_names: HashMap::new(),
            skip_existing_pointers: true,
        }
    }

    /// Attaches the status of one call id.
    #[must_use]
    pub fn with_status(mut self, call_id: impl Into<String>, status: ToolResultStatus) -> Self {
        self.statuses.insert(call_id.into(), status);
        self
    }

    /// Attaches the tool name of one call id.
    #[must_use]
    pub fn with_tool_name(
        mut self,
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
    ) -> Self {
        self.tool_names.insert(call_id.into(), tool_name.into());
        self
    }

    /// Adds a tool name that is never cleared.
    #[must_use]
    pub fn exclude_tool(mut self, tool_name: impl Into<String>) -> Self {
        self.exclude_tools.push(tool_name.into());
        self
    }

    /// Overrides the input-token trigger (`0` disables it).
    #[must_use]
    pub fn with_trigger_tokens(mut self, tokens: u64) -> Self {
        self.trigger_tokens = tokens;
        self
    }

    /// Overrides the worthiness floor.
    #[must_use]
    pub fn with_clear_at_least(mut self, tokens: u64) -> Self {
        self.clear_at_least_tokens = tokens;
        self
    }

    /// Overrides the number of recent pairs kept verbatim.
    #[must_use]
    pub fn with_keep_tool_pairs(mut self, pairs: usize) -> Self {
        self.keep_tool_pairs = pairs;
        self
    }
}

impl Default for L1Config {
    fn default() -> Self {
        Self::from_policy(&ContextPolicy::default())
    }
}

/// Result of one L1 pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct L1Outcome {
    /// Projected messages (unchanged messages are cloned verbatim).
    pub messages: Vec<ModelMessage>,
    /// True when at least one tool result was replaced.
    pub applied: bool,
    /// Estimated input tokens before the pass.
    pub tokens_before: u64,
    /// Estimated input tokens after the pass.
    pub tokens_after: u64,
    /// `tokens_before - tokens_after`.
    pub tokens_saved: u64,
    /// Worthiness floor used by this pass.
    pub clear_at_least_tokens: u64,
    /// Estimated recoverable tokens found in eligible pairs.
    pub estimated_recoverable_tokens: u64,
    /// Cleared call ids, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared_calls: Vec<String>,
    /// Complete pairs retained verbatim, in message order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_calls: Vec<String>,
    /// Artifacts persisted by this pass, in cleared order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    /// Cache break estimate when `applied`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_break: Option<CacheBreakEstimate>,
    /// Why the pass was skipped when `!applied`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<CompactionSkipReason>,
}

#[derive(Debug, Clone)]
struct ToolPair {
    call_id: String,
    tool_name: String,
    result_index: usize,
    status: ToolResultStatus,
}

/// Clears the oldest eligible paired tool results from `messages`.
///
/// `session_id` selects the artifact directory. An invalid id is rejected even
/// when the pass would otherwise be a no-op.
pub fn clear_old_tool_results(
    messages: &[ModelMessage],
    store: &ArtifactStore,
    session_id: &str,
    config: &L1Config,
) -> Result<L1Outcome, ContextError> {
    store.session_dir(session_id)?;
    let tokens_before = estimate_messages_tokens(messages);
    let pairs = collect_pairs(messages, config);

    if pairs.is_empty() {
        return Ok(skipped(
            messages,
            tokens_before,
            config,
            0,
            CompactionSkipReason::NoCandidates,
        ));
    }

    // Trigger: input tokens over the threshold, or more complete pairs than the
    // retention window. Below both there is nothing worth evaluating.
    if tokens_before < config.trigger_tokens && pairs.len() <= config.keep_tool_pairs {
        return Ok(skipped(
            messages,
            tokens_before,
            config,
            0,
            CompactionSkipReason::BelowThreshold,
        ));
    }

    let keep_start = pairs.len().saturating_sub(config.keep_tool_pairs);
    let mut candidates = Vec::new();
    let mut estimated_recoverable = 0_u64;
    for pair in pairs.iter().take(keep_start) {
        let content = &messages[pair.result_index].content;
        if is_protected(pair, content, config) {
            continue;
        }
        let content_tokens = estimate_text_tokens(content);
        let pointer_tokens = estimate_pointer_tokens(session_id, pair, content);
        let recoverable = content_tokens.saturating_sub(pointer_tokens);
        if recoverable == 0 {
            continue;
        }
        estimated_recoverable = estimated_recoverable.saturating_add(recoverable);
        candidates.push(pair);
    }

    if candidates.is_empty() {
        let reason = if pairs.len() <= config.keep_tool_pairs {
            CompactionSkipReason::NoCandidates
        } else {
            CompactionSkipReason::NoEligibleCandidates
        };
        return Ok(skipped(
            messages,
            tokens_before,
            config,
            estimated_recoverable,
            reason,
        ));
    }

    if estimated_recoverable < config.clear_at_least_tokens {
        return Ok(skipped(
            messages,
            tokens_before,
            config,
            estimated_recoverable,
            CompactionSkipReason::NotWorthwhile,
        ));
    }

    // Persist every candidate before touching the projection. A failure here
    // returns early, so the caller keeps the original messages.
    let mut artifacts = Vec::with_capacity(candidates.len());
    let mut replacements = Vec::with_capacity(candidates.len());
    for pair in &candidates {
        let content = &messages[pair.result_index].content;
        let artifact = store.put(session_id, content.as_bytes(), TOOL_RESULT_MEDIA_TYPE)?;
        let pointer = render_pointer(&artifact, content, pair);
        replacements.push((pair.result_index, pointer));
        artifacts.push(artifact);
    }

    let mut projected = messages.to_vec();
    for (index, pointer) in &replacements {
        projected[*index].content = pointer.clone();
    }
    let tokens_after = estimate_messages_tokens(&projected);

    let cleared_calls: Vec<String> = candidates.iter().map(|pair| pair.call_id.clone()).collect();
    let cleared: HashSet<&str> = cleared_calls.iter().map(String::as_str).collect();
    let kept_calls: Vec<String> = pairs
        .iter()
        .filter(|pair| !cleared.contains(pair.call_id.as_str()))
        .map(|pair| pair.call_id.clone())
        .collect();

    let first_changed = replacements
        .iter()
        .map(|(index, _)| *index)
        .min()
        .unwrap_or(0);
    let prefix_tokens = estimate_messages_tokens(&messages[..first_changed]);
    let cache_break = CacheBreakEstimate {
        layer: Layer::L1,
        before_tokens: tokens_before,
        after_tokens: tokens_after,
        estimated_invalidated_tokens: tokens_before.saturating_sub(prefix_tokens),
    };

    Ok(L1Outcome {
        messages: projected,
        applied: true,
        tokens_before,
        tokens_after,
        tokens_saved: tokens_before.saturating_sub(tokens_after),
        clear_at_least_tokens: config.clear_at_least_tokens,
        estimated_recoverable_tokens: estimated_recoverable,
        cleared_calls,
        kept_calls,
        artifacts,
        cache_break: Some(cache_break),
        skipped_reason: None,
    })
}

fn skipped(
    messages: &[ModelMessage],
    tokens_before: u64,
    config: &L1Config,
    estimated_recoverable: u64,
    reason: CompactionSkipReason,
) -> L1Outcome {
    L1Outcome {
        messages: messages.to_vec(),
        applied: false,
        tokens_before,
        tokens_after: tokens_before,
        tokens_saved: 0,
        clear_at_least_tokens: config.clear_at_least_tokens,
        estimated_recoverable_tokens: estimated_recoverable,
        cleared_calls: Vec::new(),
        kept_calls: collect_pairs(messages, config)
            .iter()
            .map(|pair| pair.call_id.clone())
            .collect(),
        artifacts: Vec::new(),
        cache_break: None,
        skipped_reason: Some(reason),
    }
}

fn collect_pairs(messages: &[ModelMessage], config: &L1Config) -> Vec<ToolPair> {
    let mut calls: HashMap<&str, (usize, &str)> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != "assistant" {
            continue;
        }
        for call in &message.tool_calls {
            calls
                .entry(call.call_id.as_str())
                .or_insert((index, call.name.as_str()));
        }
    }

    let mut seen = HashSet::new();
    let mut pairs = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != "tool" {
            continue;
        }
        let Some(call_id) = message.tool_call_id.as_deref() else {
            continue;
        };
        let Some((assistant_index, call_name)) = calls.get(call_id) else {
            continue;
        };
        // A result before its call is not a valid pair, and duplicate results
        // for one call are not candidates either.
        if *assistant_index >= index || !seen.insert(call_id) {
            continue;
        }
        let status = config
            .statuses
            .get(call_id)
            .copied()
            .unwrap_or_else(|| infer_status(&message.content));
        let tool_name = config
            .tool_names
            .get(call_id)
            .cloned()
            .unwrap_or_else(|| (*call_name).to_owned());
        pairs.push(ToolPair {
            call_id: call_id.to_owned(),
            tool_name,
            result_index: index,
            status,
        });
    }
    pairs
}

fn is_protected(pair: &ToolPair, content: &str, config: &L1Config) -> bool {
    if pair.status.is_failure() || content.trim().is_empty() {
        return true;
    }
    if config.skip_existing_pointers
        && (content.trim_start().starts_with(PERSISTED_OUTPUT_TAG)
            || content.contains("artifact://"))
    {
        return true;
    }
    if config
        .exclude_tools
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&pair.tool_name))
    {
        return true;
    }
    // Same closed exclusion list as L0: approval summaries, user instructions,
    // partner conclusions and stack traces are never auto-cleared.
    let view = ToolOutputContent {
        session_id: String::new(),
        tool_name: pair.tool_name.clone(),
        status: pair.status,
        text: content.to_owned(),
        target: None,
        exit_code: None,
    };
    protection_reason(&view).is_some() || looks_like_failure_text(content)
}

fn looks_like_failure_text(content: &str) -> bool {
    let lower = content.to_ascii_lowercase();
    if lower.contains("traceback (most recent call last)")
        || lower.contains("stack backtrace:")
        || lower.contains("panicked at")
        || lower.contains("thread 'main' panicked")
    {
        return true;
    }
    let first = lower.trim_start();
    first.starts_with("error:")
        || first.starts_with("error ")
        || first.starts_with("fatal:")
        || first.starts_with("failed:")
        || first.starts_with("panic:")
}

fn infer_status(content: &str) -> ToolResultStatus {
    if content.trim().is_empty() {
        ToolResultStatus::Empty
    } else if looks_like_failure_text(content) {
        ToolResultStatus::Error
    } else {
        ToolResultStatus::Ok
    }
}

fn estimate_pointer_tokens(session_id: &str, pair: &ToolPair, content: &str) -> u64 {
    let sample = format!(
        "<persisted-output ref=\"artifact://{session_id}/{id}\" bytes=\"{bytes}\" lines=\"{lines}\" tool=\"{tool}\" call_id=\"{call}\"/>",
        id = "0".repeat(64),
        bytes = content.len(),
        lines = content.lines().count(),
        tool = escape_attr(&pair.tool_name),
        call = escape_attr(&pair.call_id),
    );
    estimate_text_tokens(&sample)
}

fn render_pointer(artifact: &ArtifactRef, content: &str, pair: &ToolPair) -> String {
    format!(
        "{tag} ref=\"{uri}\" bytes=\"{bytes}\" lines=\"{lines}\" tool=\"{tool}\" call_id=\"{call}\"/>",
        tag = PERSISTED_OUTPUT_TAG,
        uri = artifact.uri(),
        bytes = content.len(),
        lines = content.lines().count(),
        tool = escape_attr(&pair.tool_name),
        call = escape_attr(&pair.call_id),
    )
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::derive::ToolCall;
    use serde_json::json;

    const SESSION: &str = "0199c0f0-0000-7000-8000-00000000e12c";

    fn store() -> (tempfile::TempDir, ArtifactStore) {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = ArtifactStore::new(temp.path());
        (temp, store)
    }

    fn user(content: &str) -> ModelMessage {
        ModelMessage {
            role: "user".to_owned(),
            content: content.to_owned(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    fn assistant(calls: &[(&str, &str)]) -> ModelMessage {
        ModelMessage {
            role: "assistant".to_owned(),
            content: String::new(),
            tool_calls: calls
                .iter()
                .map(|(call_id, name)| ToolCall {
                    call_id: (*call_id).to_owned(),
                    name: (*name).to_owned(),
                    args: json!({}),
                })
                .collect(),
            tool_call_id: None,
        }
    }

    fn tool(call_id: &str, content: &str) -> ModelMessage {
        ModelMessage {
            role: "tool".to_owned(),
            content: content.to_owned(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.to_owned()),
        }
    }

    fn payload(pair: usize) -> String {
        (1..=40)
            .map(|line| {
                format!("pair-{pair}-line-{line}: the quick brown fox jumps over the lazy dog\n")
            })
            .collect()
    }

    fn build_pairs(count: usize) -> (Vec<ModelMessage>, Vec<String>) {
        let mut messages = Vec::new();
        let mut contents = Vec::new();
        for pair in 1..=count {
            let content = payload(pair);
            messages.push(user(&format!("question {pair}")));
            messages.push(assistant(&[(&format!("call-{pair}"), "read_file")]));
            messages.push(tool(&format!("call-{pair}"), &content));
            contents.push(content);
        }
        (messages, contents)
    }

    fn config(keep: usize) -> L1Config {
        L1Config {
            keep_tool_pairs: keep,
            clear_at_least_tokens: 1,
            trigger_tokens: 0,
            exclude_tools: Vec::new(),
            statuses: HashMap::new(),
            tool_names: HashMap::new(),
            skip_existing_pointers: true,
        }
    }

    #[test]
    fn clears_oldest_pairs_and_keeps_recent_n() {
        let (_temp, store) = store();
        let (messages, contents) = build_pairs(6);
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config(2)).expect("l1");
        assert!(outcome.applied);
        assert_eq!(
            outcome.cleared_calls,
            ["call-1", "call-2", "call-3", "call-4"]
        );
        assert_eq!(outcome.kept_calls, ["call-5", "call-6"]);
        assert_eq!(outcome.artifacts.len(), 4);
        assert!(outcome.tokens_saved > 0);
        assert!(outcome.tokens_after < outcome.tokens_before);

        assert!(outcome.messages[2]
            .content
            .starts_with("<persisted-output ref=\"artifact://"));
        assert_eq!(outcome.messages[14].content, contents[4]);
        assert_eq!(outcome.messages[17].content, contents[5]);

        // The assistant call stays intact next to the pointer.
        assert_eq!(outcome.messages[1].tool_calls.len(), 1);
        assert_eq!(outcome.messages[1].tool_calls[0].call_id, "call-1");
        assert_eq!(
            store
                .recall(&outcome.artifacts[0])
                .expect("recall full bytes"),
            contents[0].as_bytes()
        );
    }

    #[test]
    fn canonical_input_messages_are_read_only() {
        let (_temp, store) = store();
        let (messages, contents) = build_pairs(5);
        let before_json = serde_json::to_vec(&messages).expect("serialize before");
        let before_contents: Vec<String> = messages
            .iter()
            .map(|message| message.content.clone())
            .collect();

        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config(1)).expect("l1");

        assert!(outcome.applied);
        // The canonical transcript slice is byte-for-byte unchanged; only the
        // returned projection carries pointers.
        assert_eq!(
            serde_json::to_vec(&messages).expect("serialize after"),
            before_json
        );
        assert_eq!(
            messages
                .iter()
                .map(|message| message.content.clone())
                .collect::<Vec<_>>(),
            before_contents
        );
        assert_ne!(outcome.messages[2].content, contents[0]);
    }

    #[test]
    fn failed_and_truncated_results_are_never_cleared() {
        let (_temp, store) = store();
        let (messages, contents) = build_pairs(4);
        let config = config(1)
            .with_status("call-1", ToolResultStatus::Error)
            .with_status("call-2", ToolResultStatus::Truncated);
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("l1");

        assert!(outcome.applied);
        assert_eq!(outcome.cleared_calls, ["call-3"]);
        assert_eq!(outcome.artifacts.len(), 1);
        assert_eq!(outcome.messages[2].content, contents[0]);
        assert_eq!(outcome.messages[5].content, contents[1]);
        assert!(outcome.messages[8].content.starts_with("<persisted-output"));
        assert_eq!(outcome.messages[11].content, contents[3]);
    }

    #[test]
    fn inferred_failure_prefix_is_protected_without_a_status_map() {
        let (_temp, store) = store();
        let mut messages = Vec::new();
        messages.push(user("run it"));
        messages.push(assistant(&[("call-1", "shell")]));
        messages.push(tool("call-1", "error: link step failed\n"));
        for pair in 2..=3 {
            messages.push(user("again"));
            messages.push(assistant(&[(&format!("call-{pair}"), "read_file")]));
            messages.push(tool(&format!("call-{pair}"), &payload(pair)));
        }
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config(1)).expect("l1");
        assert_eq!(outcome.cleared_calls, ["call-2"]);
        assert!(outcome.messages[2].content.starts_with("error:"));
    }

    #[test]
    fn worthiness_floor_skips_a_small_recovery() {
        let (_temp, store) = store();
        let (messages, contents) = build_pairs(3);
        let config = config(0).with_clear_at_least(1_000_000);
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("l1");
        assert!(!outcome.applied);
        assert_eq!(
            outcome.skipped_reason,
            Some(CompactionSkipReason::NotWorthwhile)
        );
        assert!(outcome.artifacts.is_empty());
        assert_eq!(outcome.messages, messages);
        assert_eq!(outcome.tokens_saved, 0);
        assert_eq!(outcome.messages[2].content, contents[0]);
    }

    #[test]
    fn pair_count_overflow_triggers_even_below_the_token_trigger() {
        let (_temp, store) = store();
        let (messages, _) = build_pairs(3);
        let config = config(1).with_trigger_tokens(u64::MAX);
        assert!(estimate_messages_tokens(&messages) < u64::MAX);
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("l1");
        assert!(outcome.applied);
        assert_eq!(outcome.cleared_calls, ["call-1", "call-2"]);
    }

    #[test]
    fn below_trigger_and_within_retention_is_a_noop() {
        let (_temp, store) = store();
        let (messages, _) = build_pairs(2);
        let config = config(5).with_trigger_tokens(1_000_000_000);
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("l1");
        assert!(!outcome.applied);
        assert_eq!(
            outcome.skipped_reason,
            Some(CompactionSkipReason::BelowThreshold)
        );
        assert_eq!(outcome.messages, messages);
        assert!(outcome.artifacts.is_empty());
    }

    #[test]
    fn calls_without_results_and_orphan_results_are_never_split() {
        let (_temp, store) = store();
        let orphan = payload(99);
        let messages = vec![
            user("go"),
            assistant(&[("call-a", "read_file"), ("call-b", "read_file")]),
            tool("call-a", &payload(1)),
            tool("ghost", &orphan),
            assistant(&[("call-c", "read_file")]),
        ];
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config(0)).expect("l1");

        assert_eq!(outcome.cleared_calls, ["call-a"]);
        assert!(outcome.messages[2].content.starts_with("<persisted-output"));
        // Orphan result untouched, call-b result still missing, call-c untouched.
        assert_eq!(outcome.messages[3].content, orphan);
        assert_eq!(outcome.messages[4].tool_calls.len(), 1);
        assert_eq!(outcome.messages[4].tool_calls[0].call_id, "call-c");
        assert_eq!(outcome.artifacts.len(), 1);
    }

    #[test]
    fn approval_and_user_instruction_tools_are_protected() {
        let (_temp, store) = store();
        let mut messages = Vec::new();
        for (index, name) in ["approval_gate", "user_instruction", "read_file"]
            .iter()
            .enumerate()
        {
            let call_id = format!("call-{}", index + 1);
            messages.push(user("go"));
            messages.push(assistant(&[(&call_id, name)]));
            messages.push(tool(&call_id, &payload(index + 1)));
        }
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config(0)).expect("l1");
        assert_eq!(outcome.cleared_calls, ["call-3"]);
        assert!(outcome.messages[2].content.starts_with("pair-1-"));
        assert!(outcome.messages[5].content.starts_with("pair-2-"));
        assert!(outcome.messages[8].content.starts_with("<persisted-output"));
    }

    #[test]
    fn custom_exclude_list_and_existing_pointers_are_skipped() {
        let (_temp, store) = store();
        let pointer = format!(
            "<persisted-output ref=\"artifact://{SESSION}/{id}\" bytes=\"1\" lines=\"1\"/>",
            id = "0".repeat(64)
        );
        let messages = vec![
            user("go"),
            assistant(&[("call-1", "custom_tool")]),
            tool("call-1", &payload(1)),
            user("again"),
            assistant(&[("call-2", "read_file")]),
            tool("call-2", &pointer),
            user("again"),
            assistant(&[("call-3", "read_file")]),
            tool("call-3", &payload(3)),
        ];
        let config = config(0).exclude_tool("custom_tool");
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config).expect("l1");
        assert_eq!(outcome.cleared_calls, ["call-3"]);
        assert!(outcome.messages[2].content.starts_with("pair-1-"));
        assert_eq!(outcome.messages[5].content, pointer);
        assert!(outcome.messages[8].content.starts_with("<persisted-output"));
    }

    #[test]
    fn applied_pass_reports_cache_break_and_pointer_metadata() {
        let (_temp, store) = store();
        let (messages, _) = build_pairs(3);
        let outcome = clear_old_tool_results(&messages, &store, SESSION, &config(1)).expect("l1");
        let cache_break = outcome.cache_break.expect("cache break");
        assert_eq!(cache_break.layer, Layer::L1);
        assert_eq!(cache_break.before_tokens, outcome.tokens_before);
        assert_eq!(cache_break.after_tokens, outcome.tokens_after);
        assert!(cache_break.estimated_invalidated_tokens > 0);
        assert!(outcome.messages[2].content.contains("call_id=\"call-1\""));
        assert!(outcome.messages[2].content.contains("tool=\"read_file\""));
        assert!(outcome.estimated_recoverable_tokens >= outcome.tokens_saved);
    }
}

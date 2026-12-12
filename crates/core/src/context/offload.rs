//! L0 write-time offload of oversized tool results (P12).
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §2 and
//! `data/SPEC-v2.md` §10.3.
//!
//! L0 runs while the projection is built, before a model call. The canonical
//! tool result in the event log is never modified; only the request projection
//! is replaced by a preview plus an `artifact://` pointer.
//!
//! The fidelity projection itself (head/tail previews, per-kind compact
//! summaries, failure excerpts and the exclusion list) lives in
//! [`super::output_safety`]. This module adds the pieces L0 needs on top of it:
//!
//! - token-based inline thresholds from [`ContextPolicy`] instead of raw chars;
//! - tool-name classification ([`ToolCategory`], [`classify_tool`]);
//! - one ingestion entry point ([`ingest_tool_result`]) that reports token
//!   before/after accounting for events and tests.
//!
//! Fidelity rules remain fail-closed:
//!
//! - `exact` never rewrites the full output; it is persisted and recallable
//!   byte-for-byte, with only head/tail preview inline;
//! - `compact` may summarise by tool kind but still persists the full output;
//! - `passthrough` is returned untouched and never stored;
//! - failed/truncated output is never reduced to a pure pointer and its error
//!   segments stay inline;
//! - approval summaries, raw user instructions and partner conclusions are
//!   returned untouched even when oversized.

use super::output_safety::{
    self, OutputSafetyLimits, OutputSafetyMode, PreparedToolOutput, ToolOutputContent,
};
use super::policy::{CharTokenEstimator, TokenEstimator, DEFAULT_INLINE_TOOL_RESULT_TOKENS};
use super::{ContextError, ContextPolicy, ToolResultStatus};
use crate::recall::{ArtifactRef, ArtifactStore};

pub use super::output_safety::ToolKind as ToolCategory;

/// Token threshold used by [`prepare_tool_output`] and [`ToolResultInput::new`]
/// when the caller does not provide a policy.
pub const DEFAULT_L0_INLINE_TOKENS: u64 = DEFAULT_INLINE_TOOL_RESULT_TOKENS;

/// One tool observation entering L0.
///
/// `inline_threshold_tokens` is the per-result budget from
/// [`ContextPolicy::inline_tool_result_tokens`]. `mode` is the tool's declared
/// `output_safety`; unknown declarations must already have been mapped to
/// [`OutputSafetyMode::Exact`] by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResultInput<'a> {
    /// Session that owns the artifact and the event log.
    pub session_id: &'a str,
    /// Model-facing tool name.
    pub tool_name: &'a str,
    /// Observation status as seen by compaction.
    pub status: ToolResultStatus,
    /// Declared fidelity requirement.
    pub mode: OutputSafetyMode,
    /// Full textual observation.
    pub content: &'a str,
    /// Command, path, query or URL the tool acted on (compact previews use it).
    pub target: Option<&'a str>,
    /// Process exit code for shell-like tools.
    pub exit_code: Option<i32>,
    /// Inline budget in tokens.
    pub inline_threshold_tokens: u64,
}

impl<'a> ToolResultInput<'a> {
    /// Builds an input with the default L0 threshold.
    pub fn new(
        session_id: &'a str,
        tool_name: &'a str,
        status: ToolResultStatus,
        mode: OutputSafetyMode,
        content: &'a str,
    ) -> Self {
        Self {
            session_id,
            tool_name,
            status,
            mode,
            content,
            target: None,
            exit_code: None,
            inline_threshold_tokens: DEFAULT_L0_INLINE_TOKENS,
        }
    }

    /// Builds a successful, exact-fidelity observation.
    pub fn ok(session_id: &'a str, tool_name: &'a str, content: &'a str) -> Self {
        Self::new(
            session_id,
            tool_name,
            ToolResultStatus::Ok,
            OutputSafetyMode::Exact,
            content,
        )
    }

    /// Builds a failed, exact-fidelity observation.
    pub fn error(session_id: &'a str, tool_name: &'a str, content: &'a str) -> Self {
        Self::new(
            session_id,
            tool_name,
            ToolResultStatus::Error,
            OutputSafetyMode::Exact,
            content,
        )
    }

    /// Overrides the declared fidelity mode.
    #[must_use]
    pub fn with_mode(mut self, mode: OutputSafetyMode) -> Self {
        self.mode = mode;
        self
    }

    /// Overrides the observation status.
    #[must_use]
    pub fn with_status(mut self, status: ToolResultStatus) -> Self {
        self.status = status;
        self
    }

    /// Attaches the command/path/query/URL.
    #[must_use]
    pub fn with_target(mut self, target: &'a str) -> Self {
        self.target = Some(target);
        self
    }

    /// Attaches a process exit code.
    #[must_use]
    pub fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = Some(exit_code);
        self
    }

    /// Overrides the token threshold.
    #[must_use]
    pub fn with_threshold(mut self, tokens: u64) -> Self {
        self.inline_threshold_tokens = tokens;
        self
    }
}

/// Result of applying L0 to one observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestOutcome {
    /// Fidelity projection ready to replace the tool message content.
    pub output: PreparedToolOutput,
    /// Coarse tool category used for compact previews.
    pub category: ToolCategory,
    /// Observation status.
    pub status: ToolResultStatus,
    /// Declared fidelity mode.
    pub mode: OutputSafetyMode,
    /// Estimated tokens before L0.
    pub tokens_before: u64,
    /// Estimated tokens of the projected text.
    pub tokens_after: u64,
    /// True when the output was persisted and replaced by a preview + pointer.
    pub offloaded: bool,
}

impl IngestOutcome {
    /// Projected text for the tool message.
    pub fn text(&self) -> &str {
        &self.output.text
    }

    /// Artifacts referenced by the projection.
    pub fn artifacts(&self) -> &[ArtifactRef] {
        &self.output.artifact_refs
    }

    /// Tokens reclaimed by L0 (`before - after`, saturating).
    pub fn tokens_saved(&self) -> u64 {
        self.tokens_before.saturating_sub(self.tokens_after)
    }
}

/// Classifies a tool name into the coarse categories used by compact previews.
///
/// Unknown names map to [`ToolCategory::Generic`], never to a lossy specialised
/// shape. `mcp_*` / `mcp.*` names are always [`ToolCategory::Mcp`].
pub fn classify_tool(tool_name: &str) -> ToolCategory {
    let lower = tool_name.trim().to_ascii_lowercase();
    if lower.starts_with("mcp_") || lower.starts_with("mcp.") || lower.starts_with("mcp/") {
        return ToolCategory::Mcp;
    }
    let normalized = lower.replace(['-', '.', '/'], "_");
    match normalized.as_str() {
        "read_file"
        | "view_file"
        | "read"
        | "cat"
        | "open_file"
        | "read_text_file"
        | "read_multiple_files"
        | "head"
        | "tail" => ToolCategory::ReadFile,
        "shell" | "shell_exec" | "exec" | "execute" | "bash" | "run_command" | "terminal"
        | "powershell" | "cmd" | "pty" => ToolCategory::Shell,
        "grep" | "search" | "ripgrep" | "rg" | "glob" | "find" | "list_files" | "file_search" => {
            ToolCategory::Search
        }
        "web_fetch" | "web_search" | "browser" | "fetch" | "http_get" | "curl" => ToolCategory::Web,
        _ if normalized.starts_with("read_") => ToolCategory::ReadFile,
        _ if normalized.starts_with("shell_") || normalized.starts_with("exec_") => {
            ToolCategory::Shell
        }
        _ if normalized.starts_with("grep_") || normalized.starts_with("search_") => {
            ToolCategory::Search
        }
        _ if normalized.starts_with("web_") || normalized.starts_with("browser_") => {
            ToolCategory::Web
        }
        _ => ToolCategory::Generic,
    }
}

/// Applies L0 to one observation using the default token estimator.
///
/// `input.inline_threshold_tokens` decides whether the projection is touched.
/// When the output is over budget, the full text is persisted first and an
/// error from the store aborts the ingestion (fail closed).
pub fn ingest_tool_result(
    input: &ToolResultInput<'_>,
    store: &ArtifactStore,
) -> Result<IngestOutcome, ContextError> {
    ingest_with_estimator(input, store, &CharTokenEstimator::new())
}

/// [`ingest_tool_result`] with an explicit estimator.
pub fn ingest_tool_result_with_estimator(
    input: &ToolResultInput<'_>,
    store: &ArtifactStore,
    estimator: &dyn TokenEstimator,
) -> Result<IngestOutcome, ContextError> {
    ingest_with_estimator(input, store, estimator)
}

/// [`ingest_tool_result`] using a policy's inline threshold.
pub fn ingest_tool_result_with_policy(
    input: &ToolResultInput<'_>,
    store: &ArtifactStore,
    policy: &ContextPolicy,
) -> Result<IngestOutcome, ContextError> {
    let mut input = input.clone();
    input.inline_threshold_tokens = policy.inline_tool_result_tokens;
    ingest_tool_result(&input, store)
}

fn ingest_with_estimator(
    input: &ToolResultInput<'_>,
    store: &ArtifactStore,
    estimator: &dyn TokenEstimator,
) -> Result<IngestOutcome, ContextError> {
    let category = classify_tool(input.tool_name);
    let tokens_before = estimator.estimate_text(input.content);

    // Passthrough and under-budget outputs are projection-identical to the raw
    // result. This also avoids writing an artifact for a tiny result when the
    // estimator disagrees with the renderer's character budget.
    let output = if input.mode == OutputSafetyMode::Passthrough
        || tokens_before <= input.inline_threshold_tokens
        || input.content.is_empty()
    {
        PreparedToolOutput::untouched(input.content)
    } else {
        let content = ToolOutputContent {
            session_id: input.session_id.to_owned(),
            tool_name: input.tool_name.to_owned(),
            status: input.status,
            text: input.content.to_owned(),
            target: input.target.map(str::to_owned),
            exit_code: input.exit_code,
        };
        // The token budget was already checked above; force the renderer past
        // its character budget so it always persists and previews the output.
        let limits = OutputSafetyLimits {
            inline_chars: 0,
            ..OutputSafetyLimits::default()
        };
        output_safety::prepare_tool_output_with_limits(
            input.mode, category, &content, store, limits,
        )?
    };

    let tokens_after = estimator.estimate_text(&output.text);
    Ok(IngestOutcome {
        offloaded: !output.artifact_refs.is_empty(),
        output,
        category,
        status: input.status,
        mode: input.mode,
        tokens_before,
        tokens_after,
    })
}

/// Direct L0 projection for one tool kind.
///
/// This is the low-level entry point; it uses the renderer's default inline
/// character budget. Use [`ingest_tool_result`] when a policy token threshold is
/// available. `session_id` is required because an overflowing result is
/// persisted under that session.
pub fn prepare_tool_output(
    mode: OutputSafetyMode,
    tool_kind: ToolCategory,
    status: ToolResultStatus,
    content: &str,
    store: &ArtifactStore,
    session_id: &str,
) -> Result<PreparedToolOutput, ContextError> {
    let output = ToolOutputContent {
        session_id: session_id.to_owned(),
        tool_name: tool_kind.as_str().to_owned(),
        status,
        text: content.to_owned(),
        target: None,
        exit_code: None,
    };
    output_safety::prepare_tool_output(mode, tool_kind, &output, store)
}

/// [`prepare_tool_output`] with an explicit renderer budget.
pub fn prepare_tool_output_with_limits(
    mode: OutputSafetyMode,
    tool_kind: ToolCategory,
    status: ToolResultStatus,
    content: &str,
    store: &ArtifactStore,
    session_id: &str,
    limits: OutputSafetyLimits,
) -> Result<PreparedToolOutput, ContextError> {
    let output = ToolOutputContent {
        session_id: session_id.to_owned(),
        tool_name: tool_kind.as_str().to_owned(),
        status,
        text: content.to_owned(),
        target: None,
        exit_code: None,
    };
    output_safety::prepare_tool_output_with_limits(mode, tool_kind, &output, store, limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::parse_ref;

    const SESSION: &str = "0199c0f0-0000-7000-8000-00000000e12b";

    fn store() -> (tempfile::TempDir, ArtifactStore) {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = ArtifactStore::new(temp.path());
        (temp, store)
    }

    fn numbered_lines(prefix: &str, count: usize) -> String {
        (1..=count)
            .map(|index| format!("{prefix}-{index}: the quick brown fox jumps over the lazy dog\n"))
            .collect()
    }

    #[test]
    fn classify_tool_covers_read_shell_grep_web_mcp() {
        for (name, expected) in [
            ("read_file", ToolCategory::ReadFile),
            ("read_text_file", ToolCategory::ReadFile),
            ("view-file", ToolCategory::ReadFile),
            ("shell_exec", ToolCategory::Shell),
            ("exec", ToolCategory::Shell),
            ("run_command", ToolCategory::Shell),
            ("grep", ToolCategory::Search),
            ("search_code", ToolCategory::Search),
            ("web_fetch", ToolCategory::Web),
            ("browser_navigate", ToolCategory::Web),
            ("mcp__server__tool", ToolCategory::Mcp),
            ("mcp.github.list_issues", ToolCategory::Mcp),
            ("hello_echo", ToolCategory::Generic),
        ] {
            assert_eq!(classify_tool(name), expected, "{name}");
        }
    }

    #[test]
    fn exact_overflow_is_persisted_and_recalled_byte_for_byte() {
        let (_temp, store) = store();
        let content = numbered_lines("line", 600);
        let input = ToolResultInput::ok(SESSION, "read_file", &content)
            .with_mode(OutputSafetyMode::Exact)
            .with_threshold(100);
        let outcome = ingest_tool_result(&input, &store).expect("ingest");

        assert!(outcome.offloaded);
        assert!(outcome.tokens_before > 100);
        assert_eq!(outcome.artifacts().len(), 1);
        assert!(outcome.text().len() < content.len());
        assert!(outcome.text().contains("line-1:"));
        assert!(outcome.text().contains("line-600:"));
        assert!(outcome.text().contains("artifact://"));

        let reference = &outcome.artifacts()[0];
        assert_eq!(store.recall(reference).expect("recall"), content.as_bytes());
        let parsed = parse_ref(&reference.uri()).expect("pointer parses");
        assert_eq!(parsed, *reference);
    }

    #[test]
    fn compact_and_passthrough_choose_different_projections() {
        let (_temp, store) = store();
        let content = numbered_lines("row", 400);

        let compact = ingest_tool_result(
            &ToolResultInput::ok(SESSION, "read_file", &content)
                .with_mode(OutputSafetyMode::Compact)
                .with_target("src/lib.rs")
                .with_threshold(10),
            &store,
        )
        .expect("compact");
        assert!(compact.offloaded);
        assert!(compact.text().contains("read_file summary"));
        assert!(compact.text().contains("path: src/lib.rs"));
        assert_eq!(
            store.recall(&compact.artifacts()[0]).expect("recall"),
            content.as_bytes()
        );

        let passthrough = ingest_tool_result(
            &ToolResultInput::ok(SESSION, "screenshot", &content)
                .with_mode(OutputSafetyMode::Passthrough)
                .with_threshold(0),
            &store,
        )
        .expect("passthrough");
        assert!(!passthrough.offloaded);
        assert_eq!(passthrough.text(), content);
        assert!(passthrough.artifacts().is_empty());
    }

    #[test]
    fn compact_shell_keeps_command_exit_code_and_tail() {
        let (_temp, store) = store();
        let content = numbered_lines("stdout", 200);
        let input = ToolResultInput::ok(SESSION, "shell_exec", &content)
            .with_mode(OutputSafetyMode::Compact)
            .with_target("cargo test -p witcode-core")
            .with_exit_code(2)
            .with_threshold(10);
        let outcome = ingest_tool_result(&input, &store).expect("ingest");

        assert!(outcome.offloaded);
        assert!(outcome.text().contains("exit_code=2"));
        assert!(outcome
            .text()
            .contains("command: cargo test -p witcode-core"));
        assert!(outcome.text().contains("stdout-200:"));
        assert_eq!(
            store.recall(&outcome.artifacts()[0]).expect("recall"),
            content.as_bytes()
        );
    }

    #[test]
    fn failed_output_keeps_error_segments_instead_of_a_pure_pointer() {
        let (_temp, store) = store();
        let mut content = numbered_lines("noise", 300);
        content.push_str("error: could not compile `witcode-core`\n");
        content.push_str("  --> crates/core/src/lib.rs:10:5\n");
        content.push_str("error: aborting due to 1 previous error\n");

        for mode in [OutputSafetyMode::Exact, OutputSafetyMode::Compact] {
            let outcome = ingest_tool_result(
                &ToolResultInput::error(SESSION, "shell_exec", &content)
                    .with_mode(mode)
                    .with_threshold(10),
                &store,
            )
            .expect("ingest");
            assert!(outcome.offloaded, "{mode}");
            assert!(
                outcome.text().contains("error: could not compile"),
                "{mode}"
            );
            assert!(
                outcome.text().contains("--> crates/core/src/lib.rs:10:5"),
                "{mode}"
            );
            assert_eq!(
                store.recall(&outcome.artifacts()[0]).expect("recall"),
                content.as_bytes(),
                "{mode}"
            );
        }
    }

    #[test]
    fn threshold_is_inclusive_and_passthrough_never_stores() {
        let (_temp, store) = store();
        let content = "abc";
        let at_budget = ingest_tool_result(
            &ToolResultInput::ok(SESSION, "read_file", content).with_threshold(1),
            &store,
        )
        .expect("ingest");
        assert!(!at_budget.offloaded);
        assert_eq!(at_budget.text(), content);

        // Passthrough ignores the threshold entirely.
        let passthrough = ingest_tool_result(
            &ToolResultInput::ok(SESSION, "read_file", content)
                .with_mode(OutputSafetyMode::Passthrough)
                .with_threshold(0),
            &store,
        )
        .expect("ingest");
        assert!(!passthrough.offloaded);
        assert_eq!(passthrough.text(), content);
        assert!(std::fs::read_dir(store.root())
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true));
    }

    #[test]
    fn direct_prepare_tool_output_matches_ingest_projection() {
        let (_temp, store) = store();
        let content = numbered_lines("line", 1_200);
        let direct = prepare_tool_output(
            OutputSafetyMode::Exact,
            ToolCategory::ReadFile,
            ToolResultStatus::Ok,
            &content,
            &store,
            SESSION,
        )
        .expect("prepare");
        assert!(direct.truncated);
        assert_eq!(direct.artifact_refs.len(), 1);
        assert_eq!(
            store.recall(&direct.artifact_refs[0]).expect("recall"),
            content.as_bytes()
        );
    }

    #[test]
    fn ingest_with_policy_uses_the_policy_inline_budget() {
        let (_temp, store) = store();
        let content = numbered_lines("line", 100);
        let policy = ContextPolicy::new(128_000, 8_192);
        let input = ToolResultInput::ok(SESSION, "read_file", &content);
        let outcome = ingest_tool_result_with_policy(&input, &store, &policy).expect("ingest");
        // 100 lines are below the 8k-token inline budget.
        assert!(!outcome.offloaded);
        assert_eq!(outcome.text(), content);
    }
}

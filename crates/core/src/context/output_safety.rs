//! Tool-output fidelity policies (P12, SPEC §10.3, decision 0012 §2).
//!
//! Every tool declares one of three fidelity modes:
//!
//! - [`OutputSafetyMode::Exact`]: lossless. If the output exceeds the inline
//!   budget it is persisted as a content-addressed artifact and only a
//!   head/tail preview plus an `artifact://` pointer stays inline. The full
//!   bytes are always recallable with [`crate::recall::ArtifactStore`].
//! - [`OutputSafetyMode::Compact`]: structured compression by tool kind
//!   (`read_file`, `shell`, search, web, MCP, generic). The full output is
//!   still persisted and pointer-referenced.
//! - [`OutputSafetyMode::Passthrough`]: untouchable (binary, image, base64).
//!   The text is returned byte-for-byte and never stored or shortened.
//!
//! Fail-closed rules:
//!
//! - Unknown declarations map to `Exact`, never to `Compact`.
//! - Failed output (`error`/`truncated`) is never reduced to a pure pointer;
//!   the preview keeps error/stack segments even in compact mode.
//! - Approval summaries, raw user instructions and partner conclusions are
//!   excluded from automatic clearing/compaction and are returned untouched.
//! - Persisting an artifact is atomic in the store; a store failure aborts the
//!   projection instead of silently dropping output.

use serde::{Deserialize, Serialize};

use crate::context::{ContextError, ToolResultStatus};
use crate::recall::{sha256_hex, ArtifactRef, ArtifactStore};

/// Default inline character budget for one tool result.
///
/// `CharTokenEstimator` uses four characters per token, so this corresponds to
/// the 8k-token default from decision 0012 §1.
pub const DEFAULT_INLINE_OUTPUT_CHARS: usize = 32 * 1024;

/// Lines kept from the beginning in an exact preview.
pub const EXACT_HEAD_LINES: usize = 40;

/// Lines kept from the end in an exact preview.
pub const EXACT_TAIL_LINES: usize = 20;

/// Lines kept from the beginning in a compact preview.
pub const COMPACT_HEAD_LINES: usize = 12;

/// Lines kept from the end in a compact preview.
pub const COMPACT_TAIL_LINES: usize = 12;

/// Maximum characters retained from a single previewed line.
pub const MAX_PREVIEW_LINE_CHARS: usize = 400;

/// Maximum number of lines retained for a failed output excerpt.
pub const MAX_FAILURE_EXCERPT_LINES: usize = 400;

/// Maximum characters kept for a single-line failure excerpt.
pub const MAX_FAILURE_SINGLE_LINE_CHARS: usize = 4_000;

/// Fidelity requirement for a tool observation (SPEC §10.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputSafetyMode {
    /// No lossy compression; overflow is persisted and pointer-referenced.
    #[default]
    Exact,
    /// Structured compression/offload by tool kind.
    Compact,
    /// Return untouched (binary/image/base64).
    Passthrough,
}

impl OutputSafetyMode {
    /// Stable lowercase name used in manifests and event payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Compact => "compact",
            Self::Passthrough => "passthrough",
        }
    }

    /// Maps a manifest/plugin declaration to a mode.
    ///
    /// Unknown values are treated as `exact` (fail closed): losing bytes is
    /// worse than keeping a large result.
    pub fn from_declaration(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "compact" => Self::Compact,
            "passthrough" => Self::Passthrough,
            _ => Self::Exact,
        }
    }
}

impl std::fmt::Display for OutputSafetyMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<crate::profile::OutputSafety> for OutputSafetyMode {
    fn from(value: crate::profile::OutputSafety) -> Self {
        match value {
            crate::profile::OutputSafety::Exact => Self::Exact,
            crate::profile::OutputSafety::Compact => Self::Compact,
            crate::profile::OutputSafety::Passthrough => Self::Passthrough,
        }
    }
}

/// Coarse tool categories used to pick a compact preview shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// `read_file`, `view_file`, ... (line-oriented file content).
    ReadFile,
    /// `shell`, `exec`, `bash`, ... (command output).
    Shell,
    /// `grep`, `search`, `glob`, ... (hit list).
    Search,
    /// `web_fetch`, `web_search`, `browser`, ... (URL-backed content).
    Web,
    /// `mcp_*` and other JSON-shaped tool results.
    Mcp,
    /// Any tool without a specialized compact shape.
    Generic,
}

impl ToolKind {
    /// Classifies a tool name using stable prefix matching.
    pub fn from_tool_name(name: &str) -> Self {
        let lower = name.trim().to_ascii_lowercase();
        if lower.starts_with("mcp_") || lower.starts_with("mcp.") || lower.starts_with("mcp/") {
            return Self::Mcp;
        }
        match lower.as_str() {
            "read_file" | "view_file" | "read" | "cat" | "open_file" => Self::ReadFile,
            "shell" | "exec" | "bash" | "run_command" | "terminal" | "powershell" => Self::Shell,
            "grep" | "search" | "glob" | "find" | "rg" => Self::Search,
            "web_fetch" | "web_search" | "browser" | "fetch" | "http_get" => Self::Web,
            _ => Self::Generic,
        }
    }

    /// Stable snake_case name for payloads and tests.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadFile => "read_file",
            Self::Shell => "shell",
            Self::Search => "search",
            Self::Web => "web",
            Self::Mcp => "mcp",
            Self::Generic => "generic",
        }
    }
}

/// One tool observation entering the projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutputContent {
    /// Session that owns the artifact if the output is persisted.
    pub session_id: String,
    /// Model-facing tool name (used for protection checks).
    pub tool_name: String,
    /// Observation status.
    pub status: ToolResultStatus,
    /// Full textual output.
    pub text: String,
    /// Optional command, path, query or URL the tool acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Optional process exit code for shell-like tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

impl ToolOutputContent {
    /// Builds a successful textual observation.
    pub fn ok(
        session_id: impl Into<String>,
        tool_name: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            tool_name: tool_name.into(),
            status: ToolResultStatus::Ok,
            text: text.into(),
            target: None,
            exit_code: None,
        }
    }

    /// Builds a failed textual observation.
    pub fn error(
        session_id: impl Into<String>,
        tool_name: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            tool_name: tool_name.into(),
            status: ToolResultStatus::Error,
            text: text.into(),
            target: None,
            exit_code: None,
        }
    }

    /// Attaches the command/path/query/URL.
    #[must_use]
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    /// Attaches a process exit code.
    #[must_use]
    pub fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = Some(exit_code);
        self
    }

    /// Returns `true` when this observation must not be auto-cleared.
    pub fn protection(&self) -> Option<ProtectionReason> {
        protection_reason(self)
    }
}

/// Why a tool observation is exempt from automatic clearing/compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionReason {
    /// Failure output or a stack trace.
    ErrorOrStack,
    /// Approval credential/summary text.
    ApprovalSummary,
    /// Raw user instruction echoed through a tool.
    UserInstruction,
    /// Partner/subagent conclusion.
    PartnerConclusion,
}

impl ProtectionReason {
    /// Stable snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ErrorOrStack => "error_or_stack",
            Self::ApprovalSummary => "approval_summary",
            Self::UserInstruction => "user_instruction",
            Self::PartnerConclusion => "partner_conclusion",
        }
    }
}

/// Returns the exclusion reason for an observation, if any.
///
/// This is the single source of truth used by L0/L1 protection checks. The
/// list is closed: errors/stacks, approval summaries, raw user instructions and
/// partner conclusions. Everything else may be compacted according to its
/// declared fidelity mode.
pub fn protection_reason(content: &ToolOutputContent) -> Option<ProtectionReason> {
    let tool = content.tool_name.to_ascii_lowercase();
    let text = content.text.to_ascii_lowercase();

    if tool.contains("approval")
        || text.contains("<approval-summary>")
        || text.contains("approval_id")
    {
        return Some(ProtectionReason::ApprovalSummary);
    }
    if tool.contains("user_instruction")
        || tool.contains("user_message")
        || text.contains("<user-instruction>")
        || text.contains("[user-instruction]")
    {
        return Some(ProtectionReason::UserInstruction);
    }
    if tool.contains("partner")
        || tool.contains("subagent_conclusion")
        || tool.contains("sub_agent_conclusion")
        || text.contains("<partner-conclusion>")
        || text.contains("<subagent-conclusion>")
    {
        return Some(ProtectionReason::PartnerConclusion);
    }
    if content.status.is_failure() || looks_like_stack(&tool, &text) {
        return Some(ProtectionReason::ErrorOrStack);
    }
    None
}

fn looks_like_stack(tool: &str, lower_text: &str) -> bool {
    if matches!(tool, "shell" | "exec" | "bash" | "terminal" | "powershell") {
        // Shell failures are classified by status; a successful command that
        // merely prints the word "error" must not be protected forever.
        return false;
    }
    const MARKERS: &[&str] = &[
        "panicked at",
        "stack backtrace",
        "traceback (most recent call last)",
        "thread 'main' panicked",
        "caused by:",
        "exception in thread",
        "fatal error:",
    ];
    MARKERS.iter().any(|marker| lower_text.contains(marker))
}

/// Projection of a tool observation for the model request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedToolOutput {
    /// Text that replaces the raw tool result in this request only.
    pub text: String,
    /// Full-output artifacts referenced by the projected text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_refs: Vec<ArtifactRef>,
    /// True when `text` is a preview/summary of a larger artifact.
    pub truncated: bool,
}

impl PreparedToolOutput {
    /// Returns the projection for a result that fits inline untouched.
    pub fn untouched(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            artifact_refs: Vec::new(),
            truncated: false,
        }
    }
}

/// Inline budget and preview shape for [`prepare_tool_output_with_limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputSafetyLimits {
    /// Outputs at or below this many characters stay inline untouched.
    pub inline_chars: usize,
    /// Head lines kept by an exact preview.
    pub exact_head_lines: usize,
    /// Tail lines kept by an exact preview.
    pub exact_tail_lines: usize,
    /// Head lines kept by a compact preview.
    pub compact_head_lines: usize,
    /// Tail lines kept by a compact preview.
    pub compact_tail_lines: usize,
}

impl Default for OutputSafetyLimits {
    fn default() -> Self {
        Self {
            inline_chars: DEFAULT_INLINE_OUTPUT_CHARS,
            exact_head_lines: EXACT_HEAD_LINES,
            exact_tail_lines: EXACT_TAIL_LINES,
            compact_head_lines: COMPACT_HEAD_LINES,
            compact_tail_lines: COMPACT_TAIL_LINES,
        }
    }
}

/// Applies the declared fidelity mode to one tool observation.
///
/// `content.text` is never mutated. When the output must be persisted, the
/// full text is written to `artifact_store` first and every returned reference
/// is recallable. Errors are explicit; the caller must fail closed.
pub fn prepare_tool_output(
    mode: OutputSafetyMode,
    tool_kind: ToolKind,
    content: &ToolOutputContent,
    artifact_store: &ArtifactStore,
) -> Result<PreparedToolOutput, ContextError> {
    prepare_tool_output_with_limits(
        mode,
        tool_kind,
        content,
        artifact_store,
        OutputSafetyLimits::default(),
    )
}

/// [`prepare_tool_output`] with an explicit inline budget/preview shape.
pub fn prepare_tool_output_with_limits(
    mode: OutputSafetyMode,
    tool_kind: ToolKind,
    content: &ToolOutputContent,
    artifact_store: &ArtifactStore,
    limits: OutputSafetyLimits,
) -> Result<PreparedToolOutput, ContextError> {
    validate_content(content)?;

    if mode == OutputSafetyMode::Passthrough || content.text.len() <= limits.inline_chars {
        return Ok(PreparedToolOutput::untouched(content.text.clone()));
    }

    let protection = protection_reason(content);
    // These classes are never auto-compacted: return them verbatim even when
    // they exceed the inline budget. The budget is a projection hint, not a
    // licence to rewrite user/approval/partner text.
    if matches!(
        protection,
        Some(
            ProtectionReason::ApprovalSummary
                | ProtectionReason::UserInstruction
                | ProtectionReason::PartnerConclusion
        )
    ) {
        return Ok(PreparedToolOutput::untouched(content.text.clone()));
    }

    let artifact = artifact_store.put(
        &content.session_id,
        content.text.as_bytes(),
        "text/plain; charset=utf-8",
    )?;
    let pointer = pointer_line(&artifact, content.text.len());

    let preview = match mode {
        OutputSafetyMode::Exact => exact_preview(content, limits, &pointer),
        OutputSafetyMode::Compact => {
            if protection == Some(ProtectionReason::ErrorOrStack) {
                failure_preview(content, &pointer)
            } else {
                compact_preview(tool_kind, content, limits, &pointer)
            }
        }
        OutputSafetyMode::Passthrough => unreachable!("handled above"),
    };

    Ok(PreparedToolOutput {
        text: preview,
        artifact_refs: vec![artifact],
        truncated: true,
    })
}

fn validate_content(content: &ToolOutputContent) -> Result<(), ContextError> {
    if content.session_id.trim().is_empty() {
        return Err(ContextError::InvalidToolResult(
            "session id must not be empty".to_owned(),
        ));
    }
    if content.tool_name.trim().is_empty() {
        return Err(ContextError::InvalidToolResult(
            "tool name must not be empty".to_owned(),
        ));
    }
    Ok(())
}

fn pointer_line(artifact: &ArtifactRef, byte_len: usize) -> String {
    format!(
        "[artifact: {} ({byte_len} bytes, sha256 {}; recall the full output)]",
        artifact.uri(),
        artifact.id
    )
}

fn exact_preview(content: &ToolOutputContent, limits: OutputSafetyLimits, pointer: &str) -> String {
    let mut out = String::new();
    if content.status.is_failure() {
        // A failed observation keeps its error/stack segments even in exact
        // mode; the only lossy part is that the middle of the output is behind
        // the recallable pointer.
        out.push_str("[failed output; error/stack segments retained, full text persisted]\n");
        out.push_str(&failure_excerpt(&content.text));
    } else {
        out.push_str("[full output persisted; head/tail preview]\n");
        append_line_preview(
            &mut out,
            &content.text,
            limits.exact_head_lines,
            limits.exact_tail_lines,
            "exact output",
        );
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(pointer);
    out
}

fn failure_preview(content: &ToolOutputContent, pointer: &str) -> String {
    let mut out = String::new();
    out.push_str("[failed output; error/stack segments retained, full text persisted]\n");
    out.push_str(&failure_excerpt(&content.text));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(pointer);
    out
}

fn compact_preview(
    kind: ToolKind,
    content: &ToolOutputContent,
    limits: OutputSafetyLimits,
    pointer: &str,
) -> String {
    let mut out = String::new();
    let text = &content.text;
    let total_lines = count_lines(text);
    match kind {
        ToolKind::ReadFile => {
            out.push_str(&format!(
                "[read_file summary: {} lines, sha256 {}]\n",
                total_lines,
                sha256_hex(text.as_bytes())
            ));
            if let Some(target) = &content.target {
                out.push_str(&format!("path: {target}\n"));
            }
            append_line_preview(
                &mut out,
                text,
                limits.compact_head_lines,
                limits.compact_tail_lines,
                "file",
            );
        }
        ToolKind::Shell => {
            out.push_str("[shell summary: ");
            if let Some(exit_code) = content.exit_code {
                out.push_str(&format!("exit_code={exit_code}, "));
            }
            out.push_str(&format!(
                "{} lines, sha256 {}]\n",
                total_lines,
                sha256_hex(text.as_bytes())
            ));
            if let Some(target) = &content.target {
                out.push_str(&format!("command: {target}\n"));
            }
            append_line_preview(&mut out, text, 0, limits.compact_tail_lines, "stdout tail");
        }
        ToolKind::Search => {
            let hits = count_matching_lines(text);
            out.push_str(&format!(
                "[search summary: {} hit lines of {} lines, sha256 {}]\n",
                hits,
                total_lines,
                sha256_hex(text.as_bytes())
            ));
            if let Some(target) = &content.target {
                out.push_str(&format!("query: {target}\n"));
            }
            append_line_preview(&mut out, text, limits.compact_head_lines, 0, "top hits");
        }
        ToolKind::Web => {
            out.push_str(&format!(
                "[web summary: {} lines, sha256 {}]\n",
                total_lines,
                sha256_hex(text.as_bytes())
            ));
            if let Some(target) = &content.target {
                out.push_str(&format!("url: {target}\n"));
            }
            append_line_preview(&mut out, text, limits.compact_head_lines, 0, "content head");
        }
        ToolKind::Mcp => {
            out.push_str(&format!(
                "[mcp summary: {} bytes, {} lines, sha256 {}; raw JSON persisted]\n",
                text.len(),
                total_lines,
                sha256_hex(text.as_bytes())
            ));
            if let Some(target) = &content.target {
                out.push_str(&format!("tool: {target}\n"));
            }
        }
        ToolKind::Generic => {
            out.push_str(&format!(
                "[tool summary: {} lines, sha256 {}]\n",
                total_lines,
                sha256_hex(text.as_bytes())
            ));
            append_line_preview(
                &mut out,
                text,
                limits.compact_head_lines,
                limits.compact_tail_lines,
                "output",
            );
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(pointer);
    out
}

/// Appends up to `head + tail` lines, with an omission marker and per-line cap.
fn append_line_preview(out: &mut String, text: &str, head: usize, tail: usize, label: &str) {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        out.push_str(&format!("({label}: empty)\n"));
        return;
    }
    if head == 0 && tail == 0 {
        out.push_str(&format!("({label}: {} lines omitted)\n", lines.len()));
        return;
    }
    let head = head.min(lines.len());
    let tail = tail.min(lines.len().saturating_sub(head));
    for line in &lines[..head] {
        push_capped_line(out, line);
    }
    let omitted = lines.len().saturating_sub(head + tail);
    if omitted > 0 {
        out.push_str(&format!("... ({omitted} {label} lines omitted) ...\n"));
    }
    for line in &lines[lines.len() - tail..] {
        push_capped_line(out, line);
    }
}

fn push_capped_line(out: &mut String, line: &str) {
    if line.chars().count() <= MAX_PREVIEW_LINE_CHARS {
        out.push_str(line);
        out.push('\n');
        return;
    }
    let head: String = line.chars().take(MAX_PREVIEW_LINE_CHARS).collect();
    out.push_str(&head);
    out.push_str(" ... [line truncated]\n");
}

/// Keeps error/stack-bearing lines plus head/tail context, ordered and deduped.
fn failure_excerpt(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return "(failed output was empty)\n".to_owned();
    }
    if lines.len() == 1 {
        let line = lines[0];
        if line.chars().count() <= MAX_FAILURE_SINGLE_LINE_CHARS {
            return format!("{line}\n");
        }
        let head: String = line
            .chars()
            .take(MAX_FAILURE_SINGLE_LINE_CHARS / 2)
            .collect();
        let total = line.chars().count();
        let tail: String = line
            .chars()
            .skip(total.saturating_sub(MAX_FAILURE_SINGLE_LINE_CHARS / 2))
            .collect();
        return format!(
            "{head}\n... [{} chars omitted] ...\n{tail}\n",
            total.saturating_sub(MAX_FAILURE_SINGLE_LINE_CHARS)
        );
    }

    let mut keep = vec![false; lines.len()];
    let head = EXACT_HEAD_LINES.min(lines.len());
    let tail = EXACT_TAIL_LINES.min(lines.len());
    for flag in keep.iter_mut().take(head) {
        *flag = true;
    }
    for flag in keep.iter_mut().skip(lines.len() - tail) {
        *flag = true;
    }
    for (index, line) in lines.iter().enumerate() {
        if line_is_error_segment(line) {
            keep[index] = true;
        }
    }

    let mut out = String::new();
    let mut kept = 0_usize;
    let mut omitted_run = 0_usize;
    for (index, line) in lines.iter().enumerate() {
        if kept >= MAX_FAILURE_EXCERPT_LINES {
            let remaining = lines.len() - index;
            out.push_str(&format!("... ({remaining} lines omitted) ...\n"));
            break;
        }
        if keep[index] {
            if omitted_run > 0 {
                out.push_str(&format!("... ({omitted_run} lines omitted) ...\n"));
                omitted_run = 0;
            }
            push_capped_line(&mut out, line);
            kept += 1;
        } else {
            omitted_run += 1;
        }
    }
    if omitted_run > 0 {
        out.push_str(&format!("... ({omitted_run} lines omitted) ...\n"));
    }
    out
}

fn line_is_error_segment(line: &str) -> bool {
    const MARKERS: &[&str] = &[
        "error",
        "panic",
        "exception",
        "traceback",
        "stack backtrace",
        "caused by",
        "failed",
        "failure",
        "fatal",
        "assert",
        "errno",
        "exit code",
        " at ",
        "thread '",
    ];
    let lower = line.to_ascii_lowercase();
    MARKERS.iter().any(|marker| lower.contains(marker))
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

fn count_matching_lines(text: &str) -> usize {
    text.lines().filter(|line| !line.trim().is_empty()).count()
}

/// Returns `true` when a text blob is a pure artifact pointer and therefore
/// must never be cleared again (it already has no inline payload).
pub fn is_pointer_only(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("[artifact: artifact://") && !trimmed.contains("lines omitted")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "0199c0f0-0000-7000-8000-00000000e12c";

    fn store() -> (tempfile::TempDir, ArtifactStore) {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = ArtifactStore::new(temp.path());
        (temp, store)
    }

    #[test]
    fn unknown_declaration_fails_closed_to_exact() {
        assert_eq!(
            OutputSafetyMode::from_declaration("whatever"),
            OutputSafetyMode::Exact
        );
        assert_eq!(
            OutputSafetyMode::from_declaration("COMPACT"),
            OutputSafetyMode::Compact
        );
        assert_eq!(
            OutputSafetyMode::from_declaration(" passthrough "),
            OutputSafetyMode::Passthrough
        );
    }

    #[test]
    fn passthrough_is_byte_identical_and_never_stores() {
        let (_temp, store) = store();
        let text = "base64\n".repeat(100);
        let content = ToolOutputContent::ok(SESSION, "screenshot", text.clone());
        let prepared = prepare_tool_output(
            OutputSafetyMode::Passthrough,
            ToolKind::Generic,
            &content,
            &store,
        )
        .expect("prepare");
        assert_eq!(prepared.text, text);
        assert!(!prepared.truncated);
        assert!(prepared.artifact_refs.is_empty());
        assert!(std::fs::read_dir(store.root())
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true));
    }

    #[test]
    fn exact_preview_is_recallable_byte_for_byte() {
        let (_temp, store) = store();
        let text: String = (1..=500).map(|index| format!("line-{index}\n")).collect();
        let content = ToolOutputContent::ok(SESSION, "read_file", text.clone());
        let limits = OutputSafetyLimits {
            inline_chars: 1024,
            ..OutputSafetyLimits::default()
        };
        let prepared = prepare_tool_output_with_limits(
            OutputSafetyMode::Exact,
            ToolKind::ReadFile,
            &content,
            &store,
            limits,
        )
        .expect("prepare");
        assert!(prepared.truncated);
        assert_eq!(prepared.artifact_refs.len(), 1);
        assert!(prepared.text.contains("line-1"));
        assert!(prepared.text.contains("line-500"));
        assert!(prepared.text.contains("lines omitted"));
        let recalled = store
            .recall(&prepared.artifact_refs[0])
            .expect("recall full");
        assert_eq!(recalled, text.as_bytes());
    }

    #[test]
    fn compact_shell_keeps_exit_code_and_tail() {
        let (_temp, store) = store();
        let text: String = (1..=200).map(|index| format!("row-{index}\n")).collect();
        let content = ToolOutputContent::ok(SESSION, "shell", text)
            .with_target("cargo test")
            .with_exit_code(2);
        let limits = OutputSafetyLimits {
            inline_chars: 256,
            compact_head_lines: 2,
            compact_tail_lines: 3,
            ..OutputSafetyLimits::default()
        };
        let prepared = prepare_tool_output_with_limits(
            OutputSafetyMode::Compact,
            ToolKind::Shell,
            &content,
            &store,
            limits,
        )
        .expect("prepare");
        assert!(prepared.truncated);
        assert!(prepared.text.contains("exit_code=2"));
        assert!(prepared.text.contains("command: cargo test"));
        assert!(prepared.text.contains("row-200"));
        assert!(!prepared.text.starts_with("[artifact:"));
    }

    #[test]
    fn failed_compact_output_keeps_error_segments() {
        let (_temp, store) = store();
        let mut text = String::new();
        for index in 1..=400 {
            text.push_str(&format!("noise-{index}\n"));
        }
        text.push_str("error: could not compile `witcode-core`\n");
        text.push_str("   --> crates/core/src/lib.rs:10:5\n");
        let content = ToolOutputContent::error(SESSION, "shell", text);
        let limits = OutputSafetyLimits {
            inline_chars: 128,
            ..OutputSafetyLimits::default()
        };
        let prepared = prepare_tool_output_with_limits(
            OutputSafetyMode::Compact,
            ToolKind::Shell,
            &content,
            &store,
            limits,
        )
        .expect("prepare");
        assert!(prepared.text.contains("error: could not compile"));
        assert!(prepared.text.contains("--> crates/core/src/lib.rs:10:5"));
        assert!(
            !prepared.text.contains("artifact: artifact://") || prepared.text.contains("error:")
        );
    }

    #[test]
    fn approval_and_user_text_are_never_compacted() {
        let (_temp, store) = store();
        let text = "approval secret\n".repeat(100);
        for tool in ["approval_gate", "user_instruction", "partner_conclusion"] {
            let content = ToolOutputContent::ok(SESSION, tool, text.clone());
            let prepared = prepare_tool_output(
                OutputSafetyMode::Compact,
                ToolKind::Generic,
                &content,
                &store,
            )
            .expect("prepare");
            assert_eq!(prepared.text, text, "{tool}");
            assert!(prepared.artifact_refs.is_empty(), "{tool}");
        }
    }
}

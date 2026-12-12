//! `edit` tool: layered search/replace with read-before-write enforcement.

use serde_json::{json, Value};

use crate::fs::normalize::{closest_line, find_matches, MatchLayer};
use crate::fs::write::stale_result;
use crate::fs::{
    arg_str, fs_error, opt_bool, resolve_write_target, target_display, with_diff_body,
};
use crate::types::{RiskLevel, Tool, ToolContext, ToolResult, ToolSpec, WriteRequest};

/// Successful in-memory edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEdit {
    /// Resulting text.
    pub text: String,
    /// Number of replacements performed (`0` for a no-op).
    pub replacements: usize,
    /// True when matching required typography/whitespace normalisation.
    pub corrected: bool,
    /// Matching layer that produced the hit.
    pub layer: MatchLayer,
}

/// Why an edit could not be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditFailureKind {
    /// `old_string` was empty.
    EmptyOldString,
    /// No matching layer found `old_string`.
    NotFound,
    /// More than one occurrence and `replace_all` was false.
    Ambiguous,
}

/// Detailed miss information used to build actionable hints.
#[derive(Debug, Clone, PartialEq)]
pub struct EditFailure {
    /// Failure category.
    pub kind: EditFailureKind,
    /// Number of occurrences found (0 for not found, >1 for ambiguous).
    pub match_count: usize,
    /// Closest line for a not-found failure.
    pub closest_line: Option<crate::fs::normalize::ClosestLine>,
    /// True when `new_string` already exists in the file.
    pub new_string_already_exists: bool,
    /// Model-facing recovery hint.
    pub hint: String,
}

/// Applies an edit in memory using the three matching layers.
///
/// This is the pure core reused by [`EditTool`] and the P8 V4A patch parser.
/// It never touches the filesystem.
pub fn apply_edit(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<AppliedEdit, EditFailure> {
    if old_string.is_empty() {
        return Err(EditFailure {
            kind: EditFailureKind::EmptyOldString,
            match_count: 0,
            closest_line: None,
            new_string_already_exists: false,
            hint: "old_string must not be empty; include a unique snippet of the file.".to_owned(),
        });
    }

    if old_string == new_string {
        return Ok(AppliedEdit {
            text: content.to_owned(),
            replacements: 0,
            corrected: false,
            layer: MatchLayer::Exact,
        });
    }

    let Some(found) = find_matches(content, old_string) else {
        let new_string_already_exists = !new_string.is_empty() && content.contains(new_string);
        let closest = closest_line(content, old_string);
        let mut hint =
            "old_string was not found. Re-read the file and pass an exact, unique snippet including surrounding context; do not rewrite the whole file."
                .to_owned();
        if let Some(line) = closest.as_ref() {
            hint.push_str(&format!(
                " Closest line {}: `{}`.",
                line.line_number,
                truncate_for_hint(&line.text)
            ));
        }
        if new_string_already_exists {
            hint.push_str(" new_string already appears in the file; verify you are not re-applying this edit.");
        }
        return Err(EditFailure {
            kind: EditFailureKind::NotFound,
            match_count: 0,
            closest_line: closest,
            new_string_already_exists,
            hint,
        });
    };

    if found.spans.len() > 1 && !replace_all {
        return Err(EditFailure {
            kind: EditFailureKind::Ambiguous,
            match_count: found.spans.len(),
            closest_line: None,
            new_string_already_exists: !new_string.is_empty() && content.contains(new_string),
            hint: format!(
                "old_string occurs {} times. Include more surrounding context to make it unique, or set replace_all=true to replace every occurrence.",
                found.spans.len()
            ),
        });
    }

    let selected: Vec<_> = if replace_all {
        found.spans.clone()
    } else {
        found.spans[..1].to_vec()
    };
    let text = replace_spans(content, &selected, new_string);

    Ok(AppliedEdit {
        text,
        replacements: selected.len(),
        corrected: found.layer.is_corrected(),
        layer: found.layer,
    })
}

fn replace_spans(
    content: &str,
    spans: &[crate::fs::normalize::MatchSpan],
    replacement: &str,
) -> String {
    let mut out = String::with_capacity(content.len());
    let mut cursor = 0;
    for span in spans {
        if span.start < cursor || span.end > content.len() || span.start > span.end {
            continue;
        }
        out.push_str(&content[cursor..span.start]);
        out.push_str(replacement);
        cursor = span.end;
    }
    out.push_str(&content[cursor..]);
    out
}

fn truncate_for_hint(text: &str) -> String {
    let (clipped, truncated) = crate::fs::clip_text(text, 160);
    if truncated {
        format!("{clipped}…")
    } else {
        clipped
    }
}

/// Edits a workspace file using layered search/replace.
pub struct EditTool {
    spec: ToolSpec,
}

impl EditTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "edit",
                "Replace a unique string in a workspace file. Matching layers: exact, then typography/whitespace normalisation, then trailing-whitespace normalisation. A corrected match is reported in the summary and must be reviewed. The file must be read first in this session; multiple matches require replace_all=true.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File path relative to the workspace root."
                    },
                    "old_string": {
                        "type": "string",
                        "description": "Exact text to replace; must be unique unless replace_all is true."
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Replacement text."
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace every occurrence instead of requiring uniqueness. Defaults to false."
                    }
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }))
            .workspace_writer(RiskLevel::Medium),
        }
    }
}

impl Default for EditTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for EditTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        execute_edit(ctx, &args)
    }
}

fn execute_edit(ctx: &mut ToolContext, args: &Value) -> ToolResult {
    let raw_path = match arg_str(args, "path") {
        Ok(path) => path,
        Err(error) => return error,
    };
    let old_string = match arg_str(args, "old_string") {
        Ok(text) => text.to_owned(),
        Err(error) => return error,
    };
    let new_string = match arg_str(args, "new_string") {
        Ok(text) => text.to_owned(),
        Err(error) => return error,
    };
    let replace_all = match opt_bool(args, "replace_all", false) {
        Ok(value) => value,
        Err(error) => return error,
    };

    let target = match resolve_write_target(ctx, raw_path) {
        Ok(target) => target,
        Err(error) => return error,
    };
    let resolved = target.path.clone();
    let display = target_display(ctx, &target);

    let snapshot = match ctx.pipeline.read_for_write(&target) {
        Ok(snapshot) => snapshot,
        Err(error) => return fs_error(error),
    };
    if let Err(stale) = ctx.file_state().check(&resolved, &snapshot.version) {
        return stale_result(&display, &stale);
    }

    let applied = match apply_edit(&snapshot.text, &old_string, &new_string, replace_all) {
        Ok(applied) => applied,
        Err(failure) => return edit_failure_result(&display, &failure),
    };

    if applied.replacements == 0 {
        return ToolResult::ok(format!(
            "No change: old_string and new_string are identical in `{display}`."
        ));
    }

    let call_id = ctx.write_call_id();
    let outcome = match ctx.pipeline.write_with_intent(
        WriteRequest {
            path: resolved.clone(),
            new_text: applied.text,
            expected: Some(snapshot.version),
            create: false,
            preserve_bom: true,
            preserve_eol: true,
        },
        &call_id,
        ctx.external_write_gate.as_deref(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => return fs_error(error),
    };

    ctx.file_state()
        .record_read(resolved.clone(), outcome.version.clone());

    let mut summary = format!(
        "Edited {display}: {} replacement{} (layer: {})",
        applied.replacements,
        if applied.replacements == 1 { "" } else { "s" },
        applied.layer.as_str()
    );
    if applied.corrected {
        summary.push_str(
            "; corrected=true: matched after normalization (smart quotes/dashes/whitespace); review the result before relying on it",
        );
    }
    if !outcome.warnings.is_empty() {
        summary.push_str(&format!("; warnings: {}", outcome.warnings.join("; ")));
    }
    with_diff_body(ctx, summary, outcome.diff, "edit")
}

fn edit_failure_result(display: &str, failure: &EditFailure) -> ToolResult {
    match failure.kind {
        EditFailureKind::EmptyOldString => ToolResult::error(
            "invalid_args",
            "old_string must not be empty; include a unique snippet of the file.",
        ),
        EditFailureKind::NotFound => {
            let body = json!({
                "match_count": failure.match_count,
                "new_string_already_exists": failure.new_string_already_exists,
                "closest_line": failure.closest_line.as_ref().map(|line| json!({
                    "line": line.line_number,
                    "text": line.text,
                })),
                "hint": failure.hint,
            })
            .to_string();
            ToolResult::error_with_body(
                "edit_not_found",
                format!(
                    "edit failed for `{display}`: old_string not found. {}",
                    failure.hint
                ),
                body,
            )
        }
        EditFailureKind::Ambiguous => ToolResult::error_with_body(
            "edit_ambiguous",
            format!(
                "edit failed for `{display}`: old_string occurs {} times. {}",
                failure.match_count, failure.hint
            ),
            json!({
                "match_count": failure.match_count,
                "new_string_already_exists": failure.new_string_already_exists,
                "hint": failure.hint,
            })
            .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::fs::read::ReadFileTool;
    use crate::types::ToolStatus;

    fn context(root: &std::path::Path) -> ToolContext {
        let pipeline = Arc::new(crate::types::FilePipeline::new(root).unwrap());
        ToolContext::new("sess", pipeline, root.join("artifacts"))
    }

    #[test]
    fn exact_edit_is_uncorrected() {
        let applied = apply_edit("alpha\nbeta\n", "beta", "gamma", false).unwrap();
        assert_eq!(applied.text, "alpha\ngamma\n");
        assert_eq!(applied.replacements, 1);
        assert!(!applied.corrected);
        assert_eq!(applied.layer, MatchLayer::Exact);
    }

    #[test]
    fn smart_quote_edit_is_corrected() {
        let applied = apply_edit(
            "He said \u{201C}hello\u{201D} loudly.\n",
            "He said \"hello\" loudly.\n",
            "She left.\n",
            false,
        )
        .unwrap();
        assert_eq!(applied.text, "She left.\n");
        assert!(applied.corrected);
        assert_eq!(applied.layer, MatchLayer::Typography);
    }

    #[test]
    fn trailing_whitespace_edit_is_corrected() {
        let applied = apply_edit(
            "line one   \nline two\n",
            "line one\nline two\n",
            "line A\nline B\n",
            false,
        )
        .unwrap();
        assert_eq!(applied.text, "line A\nline B\n");
        assert!(applied.corrected);
    }

    #[test]
    fn ambiguous_edit_fails_without_replace_all() {
        let failure = apply_edit("a\na\n", "a", "b", false).unwrap_err();
        assert_eq!(failure.kind, EditFailureKind::Ambiguous);
        assert_eq!(failure.match_count, 2);

        let applied = apply_edit("a\na\n", "a", "b", true).unwrap();
        assert_eq!(applied.text, "b\nb\n");
        assert_eq!(applied.replacements, 2);
    }

    #[test]
    fn not_found_reports_closest_line_and_existing_new_string() {
        let failure = apply_edit(
            "let total = compute_total(config);\n",
            "let total = compute_totals(config);",
            "let total = compute_total(config);",
            false,
        )
        .unwrap_err();
        assert_eq!(failure.kind, EditFailureKind::NotFound);
        assert!(failure.new_string_already_exists);
        assert!(failure.closest_line.is_some());
        assert!(failure.hint.contains("Closest line"));
    }

    #[test]
    fn edit_requires_read_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        let mut ctx = context(dir.path());
        let result = EditTool::new().execute(
            &mut ctx,
            json!({"path": "a.txt", "old_string": "one", "new_string": "1"}),
        );
        assert_eq!(result.code.as_deref(), Some("not_read"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "one\ntwo\n"
        );
    }

    #[test]
    fn edit_succeeds_after_read_and_preserves_encoding() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"\xEF\xBB\xBFone\r\ntwo\r\n").unwrap();
        let mut ctx = context(dir.path());
        let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "a.txt"}));
        assert!(!read.is_error());
        let result = EditTool::new().execute(
            &mut ctx,
            json!({"path": "a.txt", "old_string": "one\r\ntwo\r\n", "new_string": "three\nfour\n"}),
        );
        assert!(!result.is_error(), "{:?}", result);
        assert_eq!(result.status, ToolStatus::Ok);
        let bytes = std::fs::read(dir.path().join("a.txt")).unwrap();
        assert_eq!(bytes, b"\xEF\xBB\xBFthree\r\nfour\r\n");
    }

    #[test]
    fn external_edit_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("a.txt"), "one\n").unwrap();
        let mut ctx = context(dir.path());
        let result = EditTool::new().execute(
            &mut ctx,
            json!({
                "path": other.path().join("a.txt").to_string_lossy(),
                "old_string": "one",
                "new_string": "two"
            }),
        );
        assert_eq!(result.code.as_deref(), Some("external_path"));
    }

    struct AllowAll;

    impl crate::types::ExternalWriteGate for AllowAll {
        fn authorize(
            &self,
            _intent: &crate::types::WriteIntent,
        ) -> Result<(), crate::types::FsError> {
            Ok(())
        }
    }

    #[test]
    fn external_edit_with_gate_reads_then_writes() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let target = other.path().join("outside.txt");
        std::fs::write(&target, "one two\n").unwrap();
        let pipeline = Arc::new(crate::types::FilePipeline::new(dir.path()).unwrap());
        let mut ctx = ToolContext::new("sess", pipeline, dir.path().join("artifacts"))
            .with_external_write_gate(Arc::new(AllowAll));

        let read = ReadFileTool::new().execute(&mut ctx, json!({"path": target.to_string_lossy()}));
        assert_eq!(read.status, ToolStatus::Ok, "{read:?}");

        let result = EditTool::new().execute(
            &mut ctx,
            json!({
                "path": target.to_string_lossy(),
                "old_string": "two",
                "new_string": "three"
            }),
        );
        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "one three\n");
    }
}

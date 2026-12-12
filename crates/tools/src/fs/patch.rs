//! `patch` tool: validate every edit, then write affected files in path order.

use serde_json::{json, Value};
use std::collections::BTreeMap;

use crate::fs::edit::{apply_edit, EditFailure, EditFailureKind};
use crate::fs::write::stale_result;
use crate::fs::{
    arg_str, fs_error, opt_bool, resolve_write_target, target_display, with_diff_body,
};
use crate::types::{RiskLevel, Tool, ToolContext, ToolResult, ToolSpec, WriteRequest, WriteTarget};

/// Maximum edits accepted in one patch call.
pub const MAX_PATCH_EDITS: usize = 100;

/// Creates or updates multiple files with all-or-nothing validation.
pub struct PatchTool {
    spec: ToolSpec,
}

impl PatchTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "patch",
                "Apply multiple search/replace edits. All edits are validated first (file exists, read this session, version fresh, unique match); if any edit fails, nothing is written. Files are written in sorted path order. Edits to the same file are applied in input order.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": {
                    "edits": {
                        "type": "array",
                        "maxItems": MAX_PATCH_EDITS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {"type": "string"},
                                "old_string": {"type": "string"},
                                "new_string": {"type": "string"},
                                "replace_all": {"type": "boolean"},
                            },
                            "required": ["path", "old_string", "new_string"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["edits"],
                "additionalProperties": false
            }))
            .workspace_writer(RiskLevel::Medium),
        }
    }
}

impl Default for PatchTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for PatchTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        execute_patch(ctx, &args)
    }
}

#[derive(Debug)]
struct PatchEdit {
    index: usize,
    display: String,
    old_string: String,
    new_string: String,
    replace_all: bool,
}

#[derive(Debug)]
struct PlannedFile {
    target: WriteTarget,
    display: String,
    new_text: String,
    expected: crate::types::FileVersion,
    edit_count: usize,
}

fn execute_patch(ctx: &mut ToolContext, args: &Value) -> ToolResult {
    let Some(Value::Array(raw_edits)) = args.get("edits") else {
        return crate::fs::invalid_args("`edits` must be an array");
    };
    if raw_edits.is_empty() {
        return crate::fs::invalid_args("`edits` must not be empty");
    }
    if raw_edits.len() > MAX_PATCH_EDITS {
        return crate::fs::invalid_args(format!("`edits` accepts at most {MAX_PATCH_EDITS} items"));
    }

    let mut groups: BTreeMap<std::path::PathBuf, (WriteTarget, Vec<PatchEdit>)> = BTreeMap::new();
    for (index, raw) in raw_edits.iter().enumerate() {
        let raw_path = match arg_str(raw, "path") {
            Ok(path) => path,
            Err(error) => return error,
        };
        let old_string = match arg_str(raw, "old_string") {
            Ok(text) => text.to_owned(),
            Err(error) => return error,
        };
        let new_string = match arg_str(raw, "new_string") {
            Ok(text) => text.to_owned(),
            Err(error) => return error,
        };
        let replace_all = match opt_bool(raw, "replace_all", false) {
            Ok(value) => value,
            Err(error) => return error,
        };
        let target = match resolve_write_target(ctx, raw_path) {
            Ok(target) => target,
            Err(error) => return error,
        };
        let display = target_display(ctx, &target);
        groups
            .entry(target.path.clone())
            .or_insert_with(|| (target, Vec::new()))
            .1
            .push(PatchEdit {
                index,
                display,
                old_string,
                new_string,
                replace_all,
            });
    }

    // Phase 1: validate every edit against the current on-disk text.
    let mut planned: Vec<PlannedFile> = Vec::with_capacity(groups.len());
    for (_path, (target, edits)) in groups {
        let display = edits[0].display.clone();
        let snapshot = match ctx.pipeline.read_for_write(&target) {
            Ok(snapshot) => snapshot,
            Err(error) => return fs_error(error),
        };
        if let Err(stale) = ctx.file_state().check(&target.path, &snapshot.version) {
            return stale_result(&display, &stale);
        }

        let mut text = snapshot.text;
        for edit in &edits {
            match apply_edit(&text, &edit.old_string, &edit.new_string, edit.replace_all) {
                Ok(applied) => text = applied.text,
                Err(failure) => {
                    return patch_failure(
                        &[],
                        &DisplayPath {
                            path: &display,
                            index: edit.index,
                        },
                        &failure,
                    );
                }
            }
        }
        planned.push(PlannedFile {
            target,
            display,
            new_text: text,
            expected: snapshot.version,
            edit_count: edits.len(),
        });
    }

    // Phase 2: write in sorted path order. BTreeMap above already sorted paths.
    let mut applied_paths: Vec<String> = Vec::new();
    let mut diff_body = String::new();
    let mut total_edits = 0;
    let mut warnings = Vec::new();

    let call_id = ctx.write_call_id();
    for file in planned {
        let path = file.target.path.clone();
        let outcome = match ctx.pipeline.write_with_intent(
            WriteRequest {
                path: path.clone(),
                new_text: file.new_text,
                expected: Some(file.expected),
                create: false,
                preserve_bom: true,
                preserve_eol: true,
            },
            &call_id,
            ctx.external_write_gate.as_deref(),
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                let mapped = fs_error(error);
                return patch_io_failure(&applied_paths, &file.display, mapped);
            }
        };
        ctx.file_state().record_read(path, outcome.version);
        applied_paths.push(file.display.clone());
        total_edits += file.edit_count;
        warnings.extend(outcome.warnings);
        if !outcome.diff.is_empty() {
            diff_body.push_str(&format!("### {}\n{}", file.display, outcome.diff));
            if !diff_body.ends_with('\n') {
                diff_body.push('\n');
            }
        }
    }

    let mut summary = format!(
        "Patched {} file{} with {total_edits} edit{}",
        applied_paths.len(),
        if applied_paths.len() == 1 { "" } else { "s" },
        if total_edits == 1 { "" } else { "s" }
    );
    if !warnings.is_empty() {
        summary.push_str(&format!("; warnings: {}", warnings.join("; ")));
    }
    with_diff_body(ctx, summary, diff_body, "patch")
}

struct DisplayPath<'a> {
    path: &'a str,
    index: usize,
}

fn patch_failure(
    applied_paths: &[String],
    failed: &DisplayPath<'_>,
    failure: &EditFailure,
) -> ToolResult {
    let kind = match failure.kind {
        EditFailureKind::EmptyOldString => "empty_old_string",
        EditFailureKind::NotFound => "not_found",
        EditFailureKind::Ambiguous => "ambiguous",
    };
    let body = json!({
        "applied_paths": applied_paths,
        "failed_path": failed.path,
        "failed_edit": failed.index,
        "reason": {
            "kind": kind,
            "match_count": failure.match_count,
            "new_string_already_exists": failure.new_string_already_exists,
            "closest_line": failure.closest_line.as_ref().map(|line| json!({
                "line": line.line_number,
                "text": line.text,
            })),
            "hint": failure.hint,
        }
    })
    .to_string();
    ToolResult::error_with_body(
        "patch_failed",
        format!(
            "Patch rejected; no files were written. Edit #{} on `{}` failed: {}",
            failed.index, failed.path, failure.hint
        ),
        body,
    )
}

fn patch_io_failure(applied_paths: &[String], failed_path: &str, mapped: ToolResult) -> ToolResult {
    let body = json!({
        "applied_paths": applied_paths,
        "failed_path": failed_path,
        "reason": {
            "kind": "write_error",
            "code": mapped.code,
            "summary": mapped.summary,
        }
    })
    .to_string();
    ToolResult::error_with_body(
        "patch_failed",
        format!(
            "Patch stopped while writing `{failed_path}`: {}. Files already written: {}.",
            mapped.summary,
            if applied_paths.is_empty() {
                "<none>".to_owned()
            } else {
                applied_paths.join(", ")
            }
        ),
        body,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::fs::read::ReadFileTool;

    fn context(root: &std::path::Path) -> ToolContext {
        let pipeline = Arc::new(crate::types::FilePipeline::new(root).unwrap());
        ToolContext::new("sess", pipeline, root.join("artifacts"))
    }

    #[test]
    fn patches_multiple_files_after_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.txt"), "beta\n").unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        let mut ctx = context(dir.path());
        for name in ["a.txt", "b.txt"] {
            assert!(!ReadFileTool::new()
                .execute(&mut ctx, json!({"path": name}))
                .is_error());
        }
        let result = PatchTool::new().execute(
            &mut ctx,
            json!({"edits": [
                {"path": "b.txt", "old_string": "beta", "new_string": "BETA"},
                {"path": "a.txt", "old_string": "alpha", "new_string": "ALPHA"}
            ]}),
        );
        assert!(!result.is_error(), "{:?}", result);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "ALPHA\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "BETA\n"
        );
        assert!(result.summary.contains("2 files"));
    }

    #[test]
    fn failed_validation_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "beta\n").unwrap();
        let mut ctx = context(dir.path());
        for name in ["a.txt", "b.txt"] {
            assert!(!ReadFileTool::new()
                .execute(&mut ctx, json!({"path": name}))
                .is_error());
        }
        let result = PatchTool::new().execute(
            &mut ctx,
            json!({"edits": [
                {"path": "a.txt", "old_string": "alpha", "new_string": "changed"},
                {"path": "b.txt", "old_string": "missing", "new_string": "x"}
            ]}),
        );
        assert_eq!(result.code.as_deref(), Some("patch_failed"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "alpha\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "beta\n"
        );
        let body: Value = serde_json::from_str(result.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["applied_paths"], json!([]));
        assert_eq!(body["failed_path"], "b.txt");
    }

    #[test]
    fn patch_requires_read_before_write() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        let mut ctx = context(dir.path());
        let result = PatchTool::new().execute(
            &mut ctx,
            json!({"edits": [
                {"path": "a.txt", "old_string": "alpha", "new_string": "beta"}
            ]}),
        );
        assert_eq!(result.code.as_deref(), Some("not_read"));
    }

    #[test]
    fn same_file_edits_chain_in_input_order() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        let mut ctx = context(dir.path());
        assert!(!ReadFileTool::new()
            .execute(&mut ctx, json!({"path": "a.txt"}))
            .is_error());
        let result = PatchTool::new().execute(
            &mut ctx,
            json!({"edits": [
                {"path": "a.txt", "old_string": "one", "new_string": "two"},
                {"path": "a.txt", "old_string": "two\ntwo", "new_string": "three"}
            ]}),
        );
        assert!(!result.is_error(), "{:?}", result);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "three\n"
        );
    }
}

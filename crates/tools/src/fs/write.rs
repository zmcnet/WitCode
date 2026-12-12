//! `write_file` tool: whole-file create/overwrite through the file pipeline.

use serde_json::{json, Value};

use crate::fs::{
    arg_str, diff_stats, fs_error, resolve_write_target, target_display, with_diff_body,
};
use crate::types::{RiskLevel, StaleRead, Tool, ToolContext, ToolResult, ToolSpec, WriteRequest};

/// Creates or overwrites a workspace file.
pub struct WriteFileTool {
    spec: ToolSpec,
}

impl WriteFileTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "write_file",
                "Create a file or replace its entire contents. Existing files must be read first with read_file in this session and must not have changed since that read. Writes are atomic and preserve the file's UTF-8 BOM and LF/CRLF style.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File path relative to the workspace root."
                    },
                    "content": {
                        "type": "string",
                        "description": "Complete new file content."
                    }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }))
            .workspace_writer(RiskLevel::Medium),
        }
    }
}

impl Default for WriteFileTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for WriteFileTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        execute_write(ctx, &args)
    }
}

fn execute_write(ctx: &mut ToolContext, args: &Value) -> ToolResult {
    let raw_path = match arg_str(args, "path") {
        Ok(path) => path,
        Err(error) => return error,
    };
    let content = match arg_str(args, "content") {
        Ok(content) => content.to_owned(),
        Err(error) => return error,
    };

    let target = match resolve_write_target(ctx, raw_path) {
        Ok(target) => target,
        Err(error) => return error,
    };
    let resolved = target.path.clone();
    let display = target_display(ctx, &target);

    let exists = match std::fs::symlink_metadata(&resolved) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return ToolResult::error(
                    "symlink_rejected",
                    format!("Path `{display}` is a symlink; refusing to write."),
                );
            }
            if meta.is_dir() {
                return ToolResult::error(
                    "not_a_file",
                    format!("`{display}` is a directory, not a file."),
                );
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return ToolResult::error("io_error", format!("Cannot inspect `{display}`: {error}"));
        }
    };

    let (request, action) = if exists {
        let snapshot = match ctx.pipeline.read_for_write(&target) {
            Ok(snapshot) => snapshot,
            Err(error) => return fs_error(error),
        };
        if let Err(stale) = ctx.file_state().check(&resolved, &snapshot.version) {
            return stale_result(&display, &stale);
        }
        (
            WriteRequest {
                path: resolved.clone(),
                new_text: content.clone(),
                expected: Some(snapshot.version),
                create: false,
                preserve_bom: true,
                preserve_eol: true,
            },
            "Overwrote",
        )
    } else {
        if !target.external {
            if let Some(parent) = resolved.parent() {
                if let Err(error) = std::fs::create_dir_all(parent) {
                    return ToolResult::error(
                        "io_error",
                        format!("Cannot create parent directory for `{display}`: {error}"),
                    );
                }
            }
        }
        (
            WriteRequest {
                path: resolved.clone(),
                new_text: content.clone(),
                expected: None,
                create: true,
                preserve_bom: true,
                preserve_eol: true,
            },
            "Created",
        )
    };

    let call_id = ctx.write_call_id();
    let outcome =
        match ctx
            .pipeline
            .write_with_intent(request, &call_id, ctx.external_write_gate.as_deref())
        {
            Ok(outcome) => outcome,
            Err(error) => return fs_error(error),
        };

    ctx.file_state()
        .record_read(resolved.clone(), outcome.version.clone());

    let (added, removed) = diff_stats(&outcome.diff);
    let mut summary = format!(
        "{action} {display} ({} bytes, +{added}/-{removed})",
        content.len()
    );
    if !outcome.warnings.is_empty() {
        summary.push_str(&format!("; warnings: {}", outcome.warnings.join("; ")));
    }
    with_diff_body(ctx, summary, outcome.diff, "write")
}

pub(crate) fn stale_result(display: &str, stale: &StaleRead) -> ToolResult {
    match stale.reason {
        crate::types::StaleReadKind::NotRead => ToolResult::error(
            "not_read",
            format!(
                "Refusing to overwrite `{display}`: it was not read in this session. Call read_file first, then retry."
            ),
        ),
        crate::types::StaleReadKind::Modified => ToolResult::error_with_body(
            "stale_read",
            format!(
                "Refusing to overwrite `{display}`: the file changed since it was read. Re-read it before writing."
            ),
            json!({
                "path": display,
                "expected": &stale.expected,
                "actual": &stale.actual,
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

    fn context(root: &std::path::Path) -> ToolContext {
        let pipeline = Arc::new(crate::types::FilePipeline::new(root).unwrap());
        ToolContext::new("sess", pipeline, root.join("artifacts"))
    }

    #[test]
    fn creates_new_file_and_records_version() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let result = WriteFileTool::new().execute(
            &mut ctx,
            json!({"path": "nested/new.txt", "content": "hello\n"}),
        );
        assert_eq!(result.status, crate::types::ToolStatus::Ok);
        assert!(result.summary.contains("Created"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("nested/new.txt")).unwrap(),
            "hello\n"
        );
        assert_eq!(ctx.file_state().len(), 1);
    }

    #[test]
    fn overwrite_requires_prior_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old\n").unwrap();
        let mut ctx = context(dir.path());
        let result =
            WriteFileTool::new().execute(&mut ctx, json!({"path": "a.txt", "content": "new\n"}));
        assert_eq!(result.code.as_deref(), Some("not_read"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn overwrite_succeeds_after_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old\n").unwrap();
        let mut ctx = context(dir.path());
        let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "a.txt"}));
        assert!(!read.is_error());
        let result =
            WriteFileTool::new().execute(&mut ctx, json!({"path": "a.txt", "content": "new\n"}));
        assert_eq!(result.status, crate::types::ToolStatus::Ok);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "new\n"
        );
    }

    #[test]
    fn external_change_makes_read_stale() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old\n").unwrap();
        let mut ctx = context(dir.path());
        let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "a.txt"}));
        assert!(!read.is_error());
        std::fs::write(dir.path().join("a.txt"), "externally changed\n").unwrap();
        let result =
            WriteFileTool::new().execute(&mut ctx, json!({"path": "a.txt", "content": "new\n"}));
        assert_eq!(result.code.as_deref(), Some("stale_read"));
    }

    #[test]
    fn preserves_bom_and_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let original = b"\xEF\xBB\xBFone\r\ntwo\r\n";
        std::fs::write(dir.path().join("a.txt"), original).unwrap();
        let mut ctx = context(dir.path());
        let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "a.txt"}));
        assert!(!read.is_error());
        let result = WriteFileTool::new().execute(
            &mut ctx,
            json!({"path": "a.txt", "content": "three\ntwo\n"}),
        );
        assert!(!result.is_error(), "{:?}", result);
        let bytes = std::fs::read(dir.path().join("a.txt")).unwrap();
        assert_eq!(bytes, b"\xEF\xBB\xBFthree\r\ntwo\r\n");
    }

    #[test]
    fn external_path_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let result = WriteFileTool::new().execute(
            &mut ctx,
            json!({
                "path": other.path().join("x.txt").to_string_lossy(),
                "content": "x"
            }),
        );
        assert_eq!(result.code.as_deref(), Some("external_path"));
        assert!(!other.path().join("x.txt").exists());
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
    fn external_create_with_gate_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let pipeline = Arc::new(crate::types::FilePipeline::new(dir.path()).unwrap());
        let mut ctx = ToolContext::new("sess", pipeline, dir.path().join("artifacts"))
            .with_external_write_gate(Arc::new(AllowAll));

        let target = other.path().join("nested/created.txt");
        let result = WriteFileTool::new().execute(
            &mut ctx,
            json!({"path": target.to_string_lossy(), "content": "created\n"}),
        );
        assert_eq!(result.status, crate::types::ToolStatus::Ok, "{result:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "created\n");
    }
}

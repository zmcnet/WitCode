//! `read_file` tool.

use serde_json::{json, Value};
use std::fmt::Write as _;

use crate::fs::{
    arg_str, fs_error, invalid_args, line_vec, opt_usize, resolve_read_target, target_display,
};
use crate::types::{Eol, Tool, ToolContext, ToolResult, ToolSpec};

/// Default number of lines returned by `read_file`.
pub const DEFAULT_READ_LIMIT: usize = 2_000;
/// Hard cap for `read_file` to protect the context window.
pub const MAX_READ_LIMIT: usize = 5_000;

/// Reads a UTF-8 workspace file with 1-based line numbers.
pub struct ReadFileTool {
    spec: ToolSpec,
}

impl ReadFileTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "read_file",
                "Read a UTF-8 text file from the workspace. Returns 1-based line numbers in `N| text` form. Use offset/limit for large files; truncated observations include an artifact pointer to the full text.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File path relative to the workspace root (absolute paths inside the workspace are also accepted)."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-based first line to return. Defaults to 1."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_READ_LIMIT,
                        "description": "Maximum number of lines to return. Defaults to 2000."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            })),
        }
    }

    /// Executes a read without the trait object.
    pub fn run(ctx: &mut ToolContext, args: &Value) -> ToolResult {
        execute_read(ctx, args)
    }
}

impl Default for ReadFileTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for ReadFileTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        execute_read(ctx, &args)
    }
}

fn execute_read(ctx: &mut ToolContext, args: &Value) -> ToolResult {
    let raw_path = match arg_str(args, "path") {
        Ok(path) => path,
        Err(error) => return error,
    };
    let offset = match opt_usize(args, "offset", 1) {
        Ok(0) => return invalid_args("`offset` must be >= 1"),
        Ok(value) => value,
        Err(error) => return error,
    };
    let requested_limit = match opt_usize(args, "limit", DEFAULT_READ_LIMIT) {
        Ok(0) => return invalid_args("`limit` must be >= 1"),
        Ok(value) => value,
        Err(error) => return error,
    };
    let limit = requested_limit.min(MAX_READ_LIMIT);

    let target = match resolve_read_target(ctx, raw_path) {
        Ok(target) => target,
        Err(error) => return error,
    };
    let resolved = target.path.clone();
    let snapshot = match ctx.pipeline.read_for_write(&target) {
        Ok(snapshot) => snapshot,
        Err(error) => return fs_error(error),
    };

    ctx.file_state()
        .record_read(resolved.clone(), snapshot.version.clone());

    let display = target_display(ctx, &target);
    let lines = line_vec(&snapshot.text);
    let total = lines.len();

    if total == 0 {
        return ToolResult::empty(format!("Read {display}: empty file (0 lines)."));
    }
    if offset > total {
        return ToolResult {
            status: crate::types::ToolStatus::Empty,
            code: Some("offset_out_of_range".to_owned()),
            summary: format!(
                "Offset {offset} is beyond the end of {display} ({total} line(s)); use offset 1..={total}."
            ),
            body: None,
            truncated: false,
            artifact_refs: Vec::new(),
        };
    }

    let end = (offset - 1).saturating_add(limit).min(total);
    let mut body = String::new();
    for line_number in offset..=end {
        let _ = writeln!(body, "{line_number:>6}| {}", lines[line_number - 1]);
    }

    let mut encoding = Vec::new();
    if snapshot.bom {
        encoding.push("UTF-8 BOM");
    }
    if snapshot.eol == Eol::Crlf {
        encoding.push("CRLF");
    }
    let encoding_note = if encoding.is_empty() {
        String::new()
    } else {
        format!(", {}", encoding.join(", "))
    };
    let limit_note = if requested_limit > MAX_READ_LIMIT {
        format!("; limit capped at {MAX_READ_LIMIT}")
    } else {
        String::new()
    };

    let truncated = end < total;
    if truncated {
        let mut artifact_refs = Vec::new();
        let artifact = ctx.write_artifact("read", &format!("{display}-full"), &snapshot.text);
        let pointer = match artifact {
            Some(reference) => {
                artifact_refs.push(reference.clone());
                reference
            }
            None => "<artifact unavailable>".to_owned(),
        };
        let _ = write!(
            body,
            "\n[truncated: showing lines {offset}-{end} of {total}; full text: {pointer}]"
        );
        ToolResult::truncated(
            format!("Read {display} (lines {offset}-{end} of {total}{encoding_note}{limit_note})."),
            body,
            artifact_refs,
        )
    } else {
        ToolResult::ok_with_body(
            format!("Read {display} (lines {offset}-{end} of {total}{encoding_note}{limit_note})."),
            body,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::types::{FilePipeline, ToolContext};

    fn context(root: &std::path::Path) -> ToolContext {
        let pipeline = Arc::new(FilePipeline::new(root).unwrap());
        ToolContext::new("sess", pipeline, root.join("artifacts"))
    }

    #[test]
    fn reads_numbered_lines_and_records_version() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let mut ctx = context(dir.path());
        let result = ReadFileTool::new()
            .execute(&mut ctx, json!({"path": "a.txt", "offset": 2, "limit": 2}));
        assert_eq!(result.status, crate::types::ToolStatus::Ok);
        assert!(result.body.unwrap().contains("2| two"));
        assert!(!result.truncated);
        assert_eq!(ctx.file_state().len(), 1);
    }

    #[test]
    fn large_file_is_truncated_and_points_at_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let text = (1..=10)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(dir.path().join("big.txt"), format!("{text}\n")).unwrap();
        let mut ctx = context(dir.path());
        let result = ReadFileTool::new().execute(&mut ctx, json!({"path": "big.txt", "limit": 3}));
        assert_eq!(result.status, crate::types::ToolStatus::Truncated);
        assert!(result.truncated);
        assert_eq!(result.artifact_refs.len(), 1);
        assert!(result.summary.contains("lines 1-3 of 10"));
    }

    #[test]
    fn external_path_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("secret.txt"), "secret\n").unwrap();
        let mut ctx = context(dir.path());
        let result = ReadFileTool::new().execute(
            &mut ctx,
            json!({"path": other.path().join("secret.txt").to_string_lossy()}),
        );
        assert_eq!(result.status, crate::types::ToolStatus::Error);
        assert_eq!(result.code.as_deref(), Some("external_path"));
    }
}

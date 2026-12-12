//! File tools: read, write, edit, patch, glob and grep.
//!
//! All mutations go through `witcode_core::fs_pipeline::FilePipeline`; tools
//! never write files directly. Path containment follows the same fail-closed
//! rules as the pipeline (lexical normalisation, symlink/junction rejection).

pub mod edit;
pub mod glob;
pub mod grep;
pub mod hash;
pub mod normalize;
pub mod patch;
pub mod path;
pub mod read;
pub mod write;

use std::sync::Arc;

use serde_json::Value;

use crate::types::{FsError, Tool, ToolContext, ToolResult, WriteTarget};

/// Maximum characters embedded in a tool body before offloading.
pub(crate) const MAX_INLINE_BODY_CHARS: usize = 16_000;

/// All built-in file tools in registration order.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(read::ReadFileTool::new()),
        Arc::new(write::WriteFileTool::new()),
        Arc::new(edit::EditTool::new()),
        Arc::new(patch::PatchTool::new()),
        Arc::new(glob::GlobTool::new()),
        Arc::new(grep::GrepTool::new()),
    ]
}

/// Extracts a required string argument.
pub(crate) fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolResult> {
    match args.get(key) {
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(invalid_args(format!("`{key}` must be a string"))),
        None => Err(invalid_args(format!("missing required argument `{key}`"))),
    }
}

/// Extracts an optional string argument (null is treated as absent).
pub(crate) fn opt_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, ToolResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(invalid_args(format!("`{key}` must be a string"))),
    }
}

/// Extracts an optional non-negative integer argument.
pub(crate) fn opt_usize(args: &Value, key: &str, default: usize) -> Result<usize, ToolResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| invalid_args(format!("`{key}` must be a non-negative integer")))?;
            usize::try_from(number).map_err(|_| invalid_args(format!("`{key}` is too large")))
        }
    }
}

/// Extracts an optional non-negative integer argument as `u64`.
pub(crate) fn opt_u64(args: &Value, key: &str) -> Result<Option<u64>, ToolResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| invalid_args(format!("`{key}` must be a non-negative integer"))),
    }
}

/// Extracts an optional boolean argument.
pub(crate) fn opt_bool(args: &Value, key: &str, default: bool) -> Result<bool, ToolResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(invalid_args(format!("`{key}` must be a boolean"))),
    }
}

/// Standard invalid-arguments observation.
pub(crate) fn invalid_args(message: impl Into<String>) -> ToolResult {
    ToolResult::error("invalid_args", message)
}

/// Maps a pipeline error to a stable observation code.
pub(crate) fn fs_error(err: FsError) -> ToolResult {
    let (code, summary) = match err {
        FsError::ExternalPath { ref path } => (
            "external_path",
            format!(
                "Path `{}` is outside the workspace. P7 rejects external paths by default.",
                path.display()
            ),
        ),
        FsError::Symlink { ref path } => (
            "symlink_rejected",
            format!(
                "Path `{}` is a symlink/junction. Symlinked workspace paths are rejected.",
                path.display()
            ),
        ),
        FsError::StaleRead {
            ref path,
            ref expected,
            ref actual,
        } => (
            "stale_read",
            format!(
                "File `{}` changed since it was read (expected {:?}, actual {:?}). Re-read it before writing.",
                path.display(),
                expected,
                actual
            ),
        ),
        FsError::NotFound { ref path } => (
            "not_found",
            format!("File `{}` does not exist.", path.display()),
        ),
        FsError::InvalidUtf8 { ref path } => (
            "invalid_utf8",
            format!("File `{}` is not valid UTF-8 text.", path.display()),
        ),
        FsError::NotAFile { ref path } => (
            "not_a_file",
            format!("`{}` is not a regular file.", path.display()),
        ),
        FsError::Locked { ref path } => (
            "locked",
            format!("File `{}` is locked by another writer; retry later.", path.display()),
        ),
        FsError::InvalidRoot { ref path, .. } => (
            "invalid_root",
            format!("Invalid workspace root `{}`.", path.display()),
        ),
        FsError::ExternalWriteDenied { ref path } => (
            "external_write_denied",
            format!(
                "Write to `{}` requires an external-write approval; none is available.",
                path.display()
            ),
        ),
        FsError::ExternalWriteRejected { ref path, ref reason } => (
            "external_write_rejected",
            format!("External write to `{}` was rejected: {reason}", path.display()),
        ),
        FsError::ProtectedPath {
            ref path,
            ref component,
        } => (
            "protected_path",
            format!(
                "`{}` is a protected path (`{component}`); writes are always rejected.",
                path.display()
            ),
        ),
        FsError::Io { ref path, ref source } => (
            "io_error",
            format!("I/O error on `{}`: {source}", path.display()),
        ),
    };
    ToolResult::error(code, summary)
}

/// Maps a local path-resolution error to an observation.
pub(crate) fn path_error(err: path::PathError) -> ToolResult {
    match err {
        path::PathError::Empty => invalid_args("path must not be empty"),
        path::PathError::ExternalPath { path } => ToolResult::error(
            "external_path",
            format!(
                "Path `{}` is outside the workspace. P7 rejects external paths by default.",
                path.display()
            ),
        ),
        path::PathError::Symlink { path } => ToolResult::error(
            "symlink_rejected",
            format!(
                "Path `{}` is a symlink/junction. Symlinked workspace paths are rejected.",
                path.display()
            ),
        ),
        path::PathError::NotFound { path } => ToolResult::error(
            "not_found",
            format!("Path `{}` does not exist.", path.display()),
        ),
        path::PathError::NotDirectory { path } => ToolResult::error(
            "not_a_directory",
            format!("Path `{}` is not a directory.", path.display()),
        ),
        path::PathError::Io { path, message } => ToolResult::error(
            "io_error",
            format!("I/O error on `{}`: {message}", path.display()),
        ),
    }
}

/// Splits LF-normalised text into display lines without a phantom trailing
/// empty line. A lone trailing `\r` is stripped from each line defensively.
pub(crate) fn line_vec(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    for line in &mut lines {
        if let Some(stripped) = line.strip_suffix('\r') {
            *line = stripped;
        }
    }
    lines
}

/// Counts added/removed lines in a unified diff.
pub(crate) fn diff_stats(diff: &str) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

/// Attaches a diff body, offloading oversized diffs to an artifact.
///
/// The operation already succeeded, so the status stays [`ToolStatus::Ok`] but
/// `truncated`/`artifact_refs` describe the clipped observation.
pub(crate) fn with_diff_body(
    ctx: &ToolContext,
    summary: String,
    diff: String,
    artifact_kind: &str,
) -> ToolResult {
    let mut result = ToolResult::ok(summary);
    if diff.is_empty() {
        return result;
    }
    let (body, clipped) = clip_text(&diff, MAX_INLINE_BODY_CHARS);
    if clipped {
        if let Some(reference) = ctx.write_artifact(artifact_kind, "diff", &diff) {
            result.artifact_refs.push(reference.clone());
            result.body = Some(format!(
                "{body}\n[diff truncated at {MAX_INLINE_BODY_CHARS} chars; full diff: {reference}]"
            ));
        } else {
            result.body = Some(format!(
                "{body}\n[diff truncated at {MAX_INLINE_BODY_CHARS} chars]"
            ));
        }
        result.truncated = true;
    } else {
        result.body = Some(body);
    }
    result
}

/// Resolves a write target and enforces the P7 fail-closed default before any
/// read or edit work happens.
///
/// External targets are allowed only when the context or pipeline carries an
/// external write gate. Protected components are rejected immediately, before
/// the intent hook or approval gate can run.
pub(crate) fn resolve_write_target(
    ctx: &ToolContext,
    raw: &str,
) -> Result<WriteTarget, ToolResult> {
    if raw.is_empty() {
        return Err(invalid_args("path must not be empty"));
    }
    if raw.contains('\0') {
        return Err(invalid_args("path must not contain NUL"));
    }

    let target = ctx.pipeline.resolve_write_target(raw).map_err(fs_error)?;
    if let Some(component) = protected_target_component(ctx, &target) {
        return Err(ToolResult::error(
            "protected_path",
            format!(
                "`{}` is a protected path (`{component}`); writes are always rejected.",
                target_display(ctx, &target)
            ),
        ));
    }
    if target.external
        && ctx.external_write_gate.is_none()
        && !ctx.pipeline.has_external_write_gate()
    {
        return Err(ToolResult::error(
            "external_path",
            format!(
                "Path `{}` is outside the workspace. P7 rejects external paths by default.",
                target.path.display()
            ),
        ));
    }
    Ok(target)
}

/// Resolves a read target. External reads are allowed only when the host has
/// enabled external writes (so write/edit can inspect the file they will
/// modify); without a gate the P7 rejection is preserved.
pub(crate) fn resolve_read_target(ctx: &ToolContext, raw: &str) -> Result<WriteTarget, ToolResult> {
    if raw.is_empty() {
        return Err(invalid_args("path must not be empty"));
    }
    if raw.contains('\0') {
        return Err(invalid_args("path must not contain NUL"));
    }
    let target = ctx.pipeline.resolve_write_target(raw).map_err(fs_error)?;
    if target.external
        && ctx.external_write_gate.is_none()
        && !ctx.pipeline.has_external_write_gate()
    {
        return Err(ToolResult::error(
            "external_path",
            format!(
                "Path `{}` is outside the workspace. P7 rejects external paths by default.",
                target.path.display()
            ),
        ));
    }
    Ok(target)
}

/// Display form for a resolved write target (`/` separators; absolute for
/// external targets).
pub(crate) fn target_display(ctx: &ToolContext, target: &WriteTarget) -> String {
    if target.external {
        display_external(&target.path)
    } else {
        path::relative_display(&ctx.workspace_root, &target.path)
    }
}

fn display_external(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.replace('\\', "/")
}

fn protected_target_component(ctx: &ToolContext, target: &WriteTarget) -> Option<String> {
    let relative = target
        .path
        .strip_prefix(&ctx.workspace_root)
        .unwrap_or(&target.path);
    witcode_core::fs_pipeline::protected_path_component(relative)
}

/// Clips a string at a UTF-8 char boundary.
pub(crate) fn clip_text(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_owned(), false);
    }
    let mut end = 0;
    for (count, (index, ch)) in text.char_indices().enumerate() {
        if count == max_chars {
            break;
        }
        end = index + ch.len_utf8();
    }
    (text[..end].to_owned(), true)
}

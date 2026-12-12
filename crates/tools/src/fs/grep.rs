//! `grep` tool: regex line search with deterministic ordering and limits.

use std::path::Path;

use regex::Regex;
use serde_json::{json, Value};

use crate::fs::glob::{
    build_glob, collect_files, glob_filter_matches, normalize_pattern, normalize_slashes,
};
use crate::fs::{arg_str, invalid_args, line_vec, opt_str, opt_usize, path, path_error};
use crate::types::{Tool, ToolContext, ToolResult, ToolSpec, ToolStatus};

/// Default maximum number of matching lines returned by `grep`.
pub const DEFAULT_GREP_RESULTS: usize = 200;
/// Hard maximum number of matching lines returned by `grep`.
pub const MAX_GREP_RESULTS: usize = 1_000;
/// Hard maximum for `context_lines`.
pub const MAX_CONTEXT_LINES: usize = 20;
/// Files larger than this are skipped during search.
pub const MAX_GREP_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Searches workspace text files with a regular expression.
pub struct GrepTool {
    spec: ToolSpec,
}

impl GrepTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "grep",
                "Search file contents with a Rust regex. Output is `path:line:text` for matches and `path-line-text` for context lines. Uses a gitignore-aware walker, skips binary files and returns at most 200 matching lines by default.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Rust regular expression applied to each line."
                    },
                    "path": {
                        "type": "string",
                        "description": "File or directory to search, relative to the workspace root. Defaults to the workspace root."
                    },
                    "glob": {
                        "type": "string",
                        "description": "Optional glob filter, e.g. `**/*.rs`."
                    },
                    "context_lines": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_CONTEXT_LINES,
                        "description": "Context lines before/after each match. Defaults to 0."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_GREP_RESULTS,
                        "description": "Maximum matching lines to return. Defaults to 200; capped at 1000."
                    }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }))
            .compact_output(),
        }
    }
}

impl Default for GrepTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for GrepTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        execute_grep(ctx, &args)
    }
}

fn execute_grep(ctx: &ToolContext, args: &Value) -> ToolResult {
    let pattern = match arg_str(args, "pattern") {
        Ok(pattern) if !pattern.is_empty() => pattern,
        Ok(_) => return invalid_args("`pattern` must not be empty"),
        Err(error) => return error,
    };
    let regex = match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(error) => {
            return ToolResult::error(
                "invalid_regex",
                format!("Invalid regex `{pattern}`: {error}"),
            );
        }
    };

    let max_results = match opt_usize(args, "max_results", DEFAULT_GREP_RESULTS) {
        Ok(0) => return invalid_args("`max_results` must be >= 1"),
        Ok(value) => value.min(MAX_GREP_RESULTS),
        Err(error) => return error,
    };
    let context_lines = match opt_usize(args, "context_lines", 0) {
        Ok(value) => value.min(MAX_CONTEXT_LINES),
        Err(error) => return error,
    };
    let path_arg = match opt_str(args, "path") {
        Ok(Some(path)) => path,
        Ok(None) => ".",
        Err(error) => return error,
    };
    let base = match path::resolve_existing_base(&ctx.workspace_root, path_arg) {
        Ok(base) => base,
        Err(error) => return path_error(error),
    };
    let base_meta = match std::fs::metadata(&base) {
        Ok(meta) => meta,
        Err(error) => {
            return ToolResult::error(
                "io_error",
                format!("Cannot inspect `{}`: {error}", base.display()),
            );
        }
    };

    let glob_filter = match opt_str(args, "glob") {
        Ok(Some(raw)) => {
            let pattern = normalize_pattern(raw);
            if pattern.is_empty() {
                return invalid_args("`glob` must not be empty");
            }
            match build_glob(&pattern) {
                Ok(glob) => Some((glob, pattern.contains('/'))),
                Err(error) => {
                    return invalid_args(format!("invalid glob `{pattern}`: {error}"));
                }
            }
        }
        Ok(None) => None,
        Err(error) => return error,
    };

    let files: Vec<(std::path::PathBuf, String)> = if base_meta.is_file() {
        let display = path::relative_display(&ctx.workspace_root, &base);
        if let Some((glob, has_separator)) = glob_filter.as_ref() {
            let file_name = base
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !glob_filter_matches(
                glob,
                *has_separator,
                &normalize_slashes(Path::new(&display)),
                &file_name,
            ) {
                return ToolResult::empty(format!(
                    "grep `{pattern}` found no matches under `{}`.",
                    display
                ));
            }
        }
        vec![(base.clone(), display)]
    } else {
        collect_files(&ctx.workspace_root, &base)
            .into_iter()
            .filter(|(_, display)| {
                glob_filter.as_ref().is_none_or(|(glob, has_separator)| {
                    let file_name = display.rsplit('/').next().unwrap_or(display);
                    glob_filter_matches(glob, *has_separator, display, file_name)
                })
            })
            .collect()
    };

    let mut total_matches = 0usize;
    let mut shown_matches = 0usize;
    let mut matched_files = 0usize;
    let mut blocks: Vec<String> = Vec::new();

    for (file, display) in files {
        if shown_matches >= max_results {
            // Still count remaining matches for an accurate truncation summary.
        }
        let meta = match std::fs::metadata(&file) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if !meta.is_file() || meta.len() > MAX_GREP_FILE_BYTES {
            continue;
        }
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        if is_binary(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines = line_vec(&text);
        let matching_lines: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| regex.is_match(line).then_some(index))
            .collect();
        if matching_lines.is_empty() {
            continue;
        }

        total_matches += matching_lines.len();
        matched_files += 1;

        if shown_matches >= max_results {
            continue;
        }
        let available = max_results - shown_matches;
        let selected = &matching_lines[..available.min(matching_lines.len())];
        let ranges = context_ranges(selected, lines.len(), context_lines);

        let mut block = String::new();
        for (range_index, (start, end)) in ranges.iter().enumerate() {
            if range_index > 0 {
                block.push_str("--\n");
            }
            for (line_index, line_text) in lines.iter().enumerate().take(*end + 1).skip(*start) {
                let is_match = selected.binary_search(&line_index).is_ok();
                let separator = if is_match { ':' } else { '-' };
                block.push_str(&format!(
                    "{display}{separator}{}{separator}{line_text}\n",
                    line_index + 1
                ));
            }
        }
        shown_matches += selected.len();
        blocks.push(block);
    }

    if total_matches == 0 {
        return ToolResult::empty(format!(
            "grep `{pattern}` found no matches in {}.",
            path::relative_display(&ctx.workspace_root, &base)
        ));
    }

    let body = blocks.concat();
    let summary = format!(
        "grep `{pattern}`: {shown_matches} of {total_matches} matching line(s) in {matched_files} file(s)."
    );
    if total_matches > shown_matches {
        ToolResult {
            status: ToolStatus::Truncated,
            code: Some("truncated".to_owned()),
            summary,
            body: Some(body),
            truncated: true,
            artifact_refs: Vec::new(),
        }
    } else {
        ToolResult::ok_with_body(summary, body)
    }
}

fn context_ranges(matches: &[usize], line_count: usize, context: usize) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &index in matches {
        let start = index.saturating_sub(context);
        let end = index
            .saturating_add(context)
            .min(line_count.saturating_sub(1));
        match ranges.last_mut() {
            Some((_, previous_end)) if start <= previous_end.saturating_add(1) => {
                *previous_end = (*previous_end).max(end);
            }
            _ => ranges.push((start, end)),
        }
    }
    ranges
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8_192).any(|byte| *byte == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn context(root: &Path) -> ToolContext {
        let pipeline = Arc::new(crate::types::FilePipeline::new(root).unwrap());
        ToolContext::new("sess", pipeline, root.join("artifacts"))
    }

    fn write(root: &Path, relative: &str, content: &str) {
        let target = root.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(target, content).unwrap();
    }

    #[test]
    fn grep_returns_sorted_path_line_text() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "b.txt", "needle here\n");
        write(dir.path(), "a.txt", "needle first\nneedle again\n");
        let mut ctx = context(dir.path());
        let result = GrepTool::new().execute(&mut ctx, json!({"pattern": "needle"}));
        assert_eq!(result.status, ToolStatus::Ok);
        let body = result.body.unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(
            lines,
            vec![
                "a.txt:1:needle first",
                "a.txt:2:needle again",
                "b.txt:1:needle here"
            ]
        );
    }

    #[test]
    fn grep_context_uses_dash_separator() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.txt", "before\nmatch\nafter\n");
        let mut ctx = context(dir.path());
        let result =
            GrepTool::new().execute(&mut ctx, json!({"pattern": "^match$", "context_lines": 1}));
        let body = result.body.unwrap();
        assert!(body.contains("a.txt-1-before"));
        assert!(body.contains("a.txt:2:match"));
        assert!(body.contains("a.txt-3-after"));
    }

    #[test]
    fn grep_skips_binary_and_excluded_dirs() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "text.txt", "needle\n");
        std::fs::write(dir.path().join("bin.dat"), b"needle\x00binary").unwrap();
        write(dir.path(), "target/ignored.txt", "needle\n");
        let mut ctx = context(dir.path());
        let result = GrepTool::new().execute(&mut ctx, json!({"pattern": "needle"}));
        let body = result.body.unwrap();
        assert!(body.contains("text.txt"));
        assert!(!body.contains("bin.dat"));
        assert!(!body.contains("target/"));
    }

    #[test]
    fn grep_glob_filter_and_limit() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.rs", "needle\n");
        write(dir.path(), "a.txt", "needle\n");
        let mut ctx = context(dir.path());
        let result =
            GrepTool::new().execute(&mut ctx, json!({"pattern": "needle", "glob": "*.rs"}));
        let body = result.body.unwrap();
        assert!(body.contains("a.rs"));
        assert!(!body.contains("a.txt"));

        let result =
            GrepTool::new().execute(&mut ctx, json!({"pattern": "needle", "max_results": 1}));
        assert_eq!(result.status, ToolStatus::Truncated);
        assert!(result.summary.contains("1 of 2"));
    }

    #[test]
    fn grep_rejects_invalid_regex() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let result = GrepTool::new().execute(&mut ctx, json!({"pattern": "[unclosed"}));
        assert_eq!(result.code.as_deref(), Some("invalid_regex"));
    }
}

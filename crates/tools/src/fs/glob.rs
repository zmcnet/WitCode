//! `glob` tool: gitignore-aware file pattern search.

use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use serde_json::{json, Value};

use crate::fs::{arg_str, invalid_args, opt_str, opt_usize, path, path_error};
use crate::types::{Tool, ToolContext, ToolResult, ToolSpec};

/// Default and hard maximum number of paths returned by `glob`.
pub const MAX_GLOB_RESULTS: usize = 1_000;

/// Finds workspace files matching a glob pattern.
pub struct GlobTool {
    spec: ToolSpec,
}

impl GlobTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                "glob",
                "Find files by glob pattern. Uses a gitignore-aware walker, excludes .git/target/node_modules/dist/tmp by default, sorts paths deterministically and returns at most 1000 results. Patterns without `/` match file names; patterns with `/` match paths relative to base.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Glob pattern such as `**/*.rs` or `src/**/mod.rs`."
                    },
                    "base": {
                        "type": "string",
                        "description": "Directory to search, relative to the workspace root. Defaults to the workspace root."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_GLOB_RESULTS,
                        "description": "Maximum paths to return. Defaults to and is capped at 1000."
                    }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }))
            .compact_output(),
        }
    }
}

impl Default for GlobTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for GlobTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        execute_glob(ctx, &args)
    }
}

fn execute_glob(ctx: &ToolContext, args: &Value) -> ToolResult {
    let raw_pattern = match arg_str(args, "pattern") {
        Ok(pattern) => pattern.trim(),
        Err(error) => return error,
    };
    if raw_pattern.is_empty() {
        return invalid_args("`pattern` must not be empty");
    }
    let pattern = normalize_pattern(raw_pattern);
    if Path::new(&pattern).is_absolute() || pattern.starts_with('/') {
        return invalid_args("`pattern` must be relative to the workspace or base directory");
    }

    let max_results = match opt_usize(args, "max_results", MAX_GLOB_RESULTS) {
        Ok(0) => return invalid_args("`max_results` must be >= 1"),
        Ok(value) => value.min(MAX_GLOB_RESULTS),
        Err(error) => return error,
    };
    let base_arg = match opt_str(args, "base") {
        Ok(Some(base)) => base,
        Ok(None) => ".",
        Err(error) => return error,
    };
    let base = match path::resolve_existing_base(&ctx.workspace_root, base_arg) {
        Ok(base) => base,
        Err(error) => return path_error(error),
    };
    let meta = match std::fs::metadata(&base) {
        Ok(meta) => meta,
        Err(error) => {
            return ToolResult::error(
                "io_error",
                format!("Cannot inspect `{}`: {error}", base.display()),
            );
        }
    };
    if !meta.is_dir() {
        return ToolResult::error(
            "not_a_directory",
            format!("`{}` is not a directory.", base.display()),
        );
    }

    let glob = match build_glob(&pattern) {
        Ok(glob) => glob,
        Err(error) => return invalid_args(format!("invalid glob pattern `{pattern}`: {error}")),
    };
    let pattern_has_separator = pattern.contains('/');

    let mut matches: Vec<String> = Vec::new();
    let mut walker = WalkBuilder::new(&base);
    walker
        .hidden(false)
        .follow_links(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false);
    walker.filter_entry(|entry| {
        entry.depth() == 0 || !path::is_default_excluded(&entry.file_name().to_string_lossy())
    });

    for result in walker.build() {
        let Ok(entry) = result else {
            continue;
        };
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let Ok(relative_to_base) = entry.path().strip_prefix(&base) else {
            continue;
        };
        let display = path::relative_display(&ctx.workspace_root, entry.path());
        let target = if pattern_has_separator {
            normalize_slashes(relative_to_base)
        } else {
            entry.file_name().to_string_lossy().into_owned()
        };
        if glob.is_match(&target) {
            matches.push(display);
        }
    }

    matches.sort();
    matches.dedup();
    let total = matches.len();
    if total == 0 {
        return ToolResult::empty(format!(
            "glob `{pattern}` found no files under `{}`.",
            path::relative_display(&ctx.workspace_root, &base)
        ));
    }

    let shown = total.min(max_results);
    let mut body = String::new();
    for display in matches.iter().take(shown) {
        body.push_str(display);
        body.push('\n');
    }

    if total > shown {
        ToolResult::truncated(
            format!("glob `{pattern}` found {total} files (showing first {shown})."),
            body,
            Vec::new(),
        )
    } else {
        ToolResult::ok_with_body(format!("glob `{pattern}` found {total} file(s)."), body)
    }
}

/// Compiles a glob with `/`-only separators and `*` not crossing `/`.
pub(crate) fn build_glob(pattern: &str) -> Result<GlobMatcher, globset::Error> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(false)
        .case_insensitive(false)
        .build()
        .map(|glob| glob.compile_matcher())
}

/// Normalises user patterns to `/` separators.
pub(crate) fn normalize_pattern(pattern: &str) -> String {
    let trimmed = pattern.trim();
    let trimmed = trimmed.strip_prefix("./").unwrap_or(trimmed);
    trimmed.replace('\\', "/")
}

/// Normalises a path to `/`-separated text for glob matching.
pub(crate) fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// True when `filter` (if any) accepts `workspace_relative` / `file_name`.
pub(crate) fn glob_filter_matches(
    glob: &GlobMatcher,
    pattern_has_separator: bool,
    workspace_relative: &str,
    file_name: &str,
) -> bool {
    if pattern_has_separator {
        glob.is_match(workspace_relative)
    } else {
        glob.is_match(file_name)
    }
}

/// Collects files under `base` with the default exclusions and gitignore rules.
///
/// The result is sorted by workspace-relative display path.
pub(crate) fn collect_files(workspace_root: &Path, base: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let mut walker = WalkBuilder::new(base);
    walker
        .hidden(false)
        .follow_links(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false);
    walker.filter_entry(|entry| {
        entry.depth() == 0 || !path::is_default_excluded(&entry.file_name().to_string_lossy())
    });
    for result in walker.build() {
        let Ok(entry) = result else {
            continue;
        };
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let display = path::relative_display(workspace_root, entry.path());
        files.push((entry.path().to_path_buf(), display));
    }
    files.sort_by(|left, right| left.1.cmp(&right.1));
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolStatus;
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
    fn glob_respects_gitignore_and_default_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/a.rs", "fn a() {}\n");
        write(dir.path(), "src/b.txt", "b\n");
        write(dir.path(), "target/c.rs", "fn c() {}\n");
        write(dir.path(), "node_modules/d.rs", "fn d() {}\n");
        write(dir.path(), "ignored.rs", "fn ignored() {}\n");
        write(dir.path(), ".gitignore", "ignored.rs\n");
        let mut ctx = context(dir.path());

        let result = GlobTool::new().execute(&mut ctx, json!({"pattern": "**/*.rs"}));
        assert!(!result.is_error(), "{:?}", result);
        assert_eq!(result.status, ToolStatus::Ok);
        let body = result.body.unwrap();
        assert!(body.contains("src/a.rs"));
        assert!(!body.contains("target/"));
        assert!(!body.contains("node_modules/"));
        assert!(!body.contains("ignored.rs"));
    }

    #[test]
    fn glob_basename_pattern_matches_nested_files() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.rs", "");
        write(dir.path(), "src/b.rs", "");
        write(dir.path(), "src/c.txt", "");
        let mut ctx = context(dir.path());
        let result = GlobTool::new().execute(&mut ctx, json!({"pattern": "*.rs"}));
        let body = result.body.unwrap();
        assert!(body.contains("a.rs"));
        assert!(body.contains("src/b.rs"));
        assert!(!body.contains("src/c.txt"));
    }

    #[test]
    fn glob_is_sorted_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["c.rs", "a.rs", "b.rs"] {
            write(dir.path(), name, "");
        }
        let mut ctx = context(dir.path());
        let result =
            GlobTool::new().execute(&mut ctx, json!({"pattern": "*.rs", "max_results": 2}));
        assert_eq!(result.status, ToolStatus::Truncated);
        let body = result.body.unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines, vec!["a.rs", "b.rs"]);
    }

    #[test]
    fn glob_rejects_external_base() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let result = GlobTool::new().execute(
            &mut ctx,
            json!({"pattern": "*.rs", "base": other.path().to_string_lossy()}),
        );
        assert_eq!(result.code.as_deref(), Some("external_path"));
    }
}

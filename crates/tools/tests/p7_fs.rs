//! P7 file-tool integration tests: golden edit layers, read-before-write,
//! BOM/CRLF preservation, external-path rejection, glob/grep ordering and limits.
//!
//! Fixtures live in `test/fixtures/edits/`; paths are resolved from
//! `CARGO_MANIFEST_DIR`, so the tests never depend on the process cwd.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use tempfile::TempDir;

use witcode_tools::fs::edit::{apply_edit, EditFailureKind, EditTool};
use witcode_tools::fs::glob::GlobTool;
use witcode_tools::fs::grep::GrepTool;
use witcode_tools::fs::read::ReadFileTool;
use witcode_tools::fs::write::WriteFileTool;
use witcode_tools::types::{FilePipeline, Tool, ToolContext, ToolStatus};

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test/fixtures/edits")
}

fn context(root: &Path) -> ToolContext {
    let pipeline = Arc::new(FilePipeline::new(root).expect("workspace pipeline"));
    ToolContext::new("p7-fs", pipeline, root.join("artifacts"))
}

fn write_workspace_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, content).expect("write fixture");
}

fn read_workspace_file(root: &Path, relative: &str) -> String {
    fs::read_to_string(root.join(relative)).expect("read fixture")
}

#[derive(Debug, Deserialize)]
struct GoldenCase {
    mode: String,
    corrected: bool,
    replace_all: bool,
    replacements: Option<usize>,
    match_count: Option<usize>,
    closest_line_contains: Option<String>,
}

#[test]
fn golden_edit_cases_cover_all_matching_layers() {
    let cases_dir = fixture_root().join("cases");
    let mut case_dirs: Vec<PathBuf> = fs::read_dir(&cases_dir)
        .expect("fixtures/cases")
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.is_dir())
        .collect();
    case_dirs.sort();
    assert!(
        case_dirs.len() >= 9,
        "expected at least 9 golden cases, found {}",
        case_dirs.len()
    );

    for dir in case_dirs {
        let name = dir
            .file_name()
            .expect("case name")
            .to_string_lossy()
            .into_owned();
        let case: GoldenCase =
            serde_json::from_str(&fs::read_to_string(dir.join("case.json")).expect("case.json"))
                .expect("valid case.json");
        let input = fs::read_to_string(dir.join("input.txt")).expect("input.txt");
        let old = fs::read_to_string(dir.join("old.txt")).expect("old.txt");
        let new = fs::read_to_string(dir.join("new.txt")).expect("new.txt");

        match case.mode.as_str() {
            "ok" => {
                let applied = apply_edit(&input, &old, &new, case.replace_all)
                    .unwrap_or_else(|failure| panic!("{name}: unexpected failure: {failure:?}"));
                let expected = fs::read_to_string(dir.join("expected.txt")).expect("expected.txt");
                assert_eq!(applied.text, expected, "{name}: edited text");
                assert_eq!(applied.corrected, case.corrected, "{name}: corrected flag");
                assert_eq!(
                    applied.layer.is_corrected(),
                    case.corrected,
                    "{name}: layer/corrected consistency"
                );
                if let Some(replacements) = case.replacements {
                    assert_eq!(applied.replacements, replacements, "{name}: replacements");
                }
            }
            "ambiguous" => {
                let failure = match apply_edit(&input, &old, &new, case.replace_all) {
                    Ok(_) => panic!("{name}: expected ambiguity"),
                    Err(failure) => failure,
                };
                assert_eq!(failure.kind, EditFailureKind::Ambiguous, "{name}: kind");
                assert_eq!(
                    failure.match_count,
                    case.match_count.expect("match_count"),
                    "{name}: match count"
                );
                assert!(failure.hint.contains("replace_all"), "{name}: hint");
            }
            "not_found" => {
                let failure = match apply_edit(&input, &old, &new, case.replace_all) {
                    Ok(_) => panic!("{name}: expected a miss"),
                    Err(failure) => failure,
                };
                assert_eq!(failure.kind, EditFailureKind::NotFound, "{name}: kind");
                assert_eq!(failure.match_count, 0, "{name}: match count");
                let needle = case
                    .closest_line_contains
                    .as_deref()
                    .expect("closest_line_contains");
                let closest = failure.closest_line.as_ref().expect("closest line");
                assert!(
                    closest.text.contains(needle),
                    "{name}: closest line `{}` does not contain `{needle}`",
                    closest.text
                );
                assert!(failure.hint.contains("Closest line"), "{name}: hint");
            }
            "new_string_exists" => {
                let failure = match apply_edit(&input, &old, &new, case.replace_all) {
                    Ok(_) => panic!("{name}: expected a miss"),
                    Err(failure) => failure,
                };
                assert_eq!(failure.kind, EditFailureKind::NotFound, "{name}: kind");
                assert!(
                    failure.new_string_already_exists,
                    "{name}: new_string_already_exists"
                );
                assert!(
                    failure.hint.contains("new_string already appears"),
                    "{name}: hint"
                );
            }
            other => panic!("{name}: unknown fixture mode `{other}`"),
        }
    }
}

#[test]
fn overwrite_requires_prior_read_then_succeeds() {
    let dir = TempDir::new().expect("tempdir");
    write_workspace_file(dir.path(), "notes.txt", "old\n");
    let mut ctx = context(dir.path());

    let blocked =
        WriteFileTool::new().execute(&mut ctx, json!({"path": "notes.txt", "content": "new\n"}));
    assert_eq!(blocked.status, ToolStatus::Error);
    assert_eq!(blocked.code.as_deref(), Some("not_read"));
    assert_eq!(read_workspace_file(dir.path(), "notes.txt"), "old\n");

    let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "notes.txt"}));
    assert_eq!(read.status, ToolStatus::Ok);
    assert!(read.body.as_deref().unwrap_or_default().contains("1| old"));

    let written =
        WriteFileTool::new().execute(&mut ctx, json!({"path": "notes.txt", "content": "new\n"}));
    assert_eq!(written.status, ToolStatus::Ok, "{written:?}");
    assert!(written.summary.contains("Overwrote"));
    assert_eq!(read_workspace_file(dir.path(), "notes.txt"), "new\n");
}

#[test]
fn external_change_is_stale_until_reread() {
    let dir = TempDir::new().expect("tempdir");
    write_workspace_file(dir.path(), "app.txt", "alpha\nbeta\n");
    let mut ctx = context(dir.path());

    let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "app.txt"}));
    assert_eq!(read.status, ToolStatus::Ok);

    fs::write(dir.path().join("app.txt"), "externally changed\n").expect("external write");
    let stale = EditTool::new().execute(
        &mut ctx,
        json!({"path": "app.txt", "old_string": "alpha", "new_string": "gamma"}),
    );
    assert_eq!(stale.status, ToolStatus::Error);
    assert_eq!(stale.code.as_deref(), Some("stale_read"));
    assert_eq!(
        read_workspace_file(dir.path(), "app.txt"),
        "externally changed\n"
    );

    let reread = ReadFileTool::new().execute(&mut ctx, json!({"path": "app.txt"}));
    assert_eq!(reread.status, ToolStatus::Ok);
    let edited = EditTool::new().execute(
        &mut ctx,
        json!({"path": "app.txt", "old_string": "externally changed", "new_string": "edited"}),
    );
    assert_eq!(edited.status, ToolStatus::Ok, "{edited:?}");
    assert_eq!(read_workspace_file(dir.path(), "app.txt"), "edited\n");
}

#[test]
fn edit_preserves_utf8_bom_and_crlf() {
    let dir = TempDir::new().expect("tempdir");
    let original = b"\xEF\xBB\xBFalpha\r\nbeta\r\ngamma\r\n";
    fs::write(dir.path().join("win.txt"), original).expect("write BOM/CRLF fixture");
    let mut ctx = context(dir.path());

    let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "win.txt"}));
    assert_eq!(read.status, ToolStatus::Ok, "{read:?}");
    assert!(read.summary.contains("UTF-8 BOM"));
    assert!(read.summary.contains("CRLF"));

    let edited = EditTool::new().execute(
        &mut ctx,
        json!({
            "path": "win.txt",
            "old_string": "alpha\nbeta\n",
            "new_string": "ALPHA\nBETA\n"
        }),
    );
    assert_eq!(edited.status, ToolStatus::Ok, "{edited:?}");

    let bytes = fs::read(dir.path().join("win.txt")).expect("read result");
    assert_eq!(bytes, b"\xEF\xBB\xBFALPHA\r\nBETA\r\ngamma\r\n");
}

#[test]
fn failed_edit_leaves_file_unchanged() {
    let dir = TempDir::new().expect("tempdir");
    write_workspace_file(dir.path(), "ambiguous.txt", "alpha\nbeta\nalpha\n");
    let mut ctx = context(dir.path());
    let read = ReadFileTool::new().execute(&mut ctx, json!({"path": "ambiguous.txt"}));
    assert_eq!(read.status, ToolStatus::Ok);

    let result = EditTool::new().execute(
        &mut ctx,
        json!({"path": "ambiguous.txt", "old_string": "alpha", "new_string": "omega"}),
    );
    assert_eq!(result.code.as_deref(), Some("edit_ambiguous"));
    assert_eq!(
        read_workspace_file(dir.path(), "ambiguous.txt"),
        "alpha\nbeta\nalpha\n"
    );
}

#[test]
fn external_paths_are_rejected_for_read_write_and_edit() {
    let workspace = TempDir::new().expect("workspace");
    let outside = TempDir::new().expect("outside");
    let outside_file = outside.path().join("secret.txt");
    fs::write(&outside_file, "secret\n").expect("outside fixture");
    let outside_arg = outside_file.to_string_lossy().into_owned();
    let mut ctx = context(workspace.path());

    let read = ReadFileTool::new().execute(&mut ctx, json!({"path": outside_arg}));
    assert_eq!(read.status, ToolStatus::Error);
    assert_eq!(read.code.as_deref(), Some("external_path"));

    let write_target = outside.path().join("created.txt");
    let write = WriteFileTool::new().execute(
        &mut ctx,
        json!({"path": write_target.to_string_lossy(), "content": "x"}),
    );
    assert_eq!(write.code.as_deref(), Some("external_path"));
    assert!(!write_target.exists());

    let edit = EditTool::new().execute(
        &mut ctx,
        json!({
            "path": outside_arg,
            "old_string": "secret",
            "new_string": "public"
        }),
    );
    assert_eq!(edit.code.as_deref(), Some("external_path"));
    assert_eq!(fs::read_to_string(&outside_file).unwrap(), "secret\n");

    let relative_escape =
        WriteFileTool::new().execute(&mut ctx, json!({"path": "../escape.txt", "content": "x"}));
    assert_eq!(relative_escape.code.as_deref(), Some("external_path"));
}

#[test]
fn glob_respects_gitignore_sorting_and_limit() {
    let dir = TempDir::new().expect("tempdir");
    for (relative, content) in [
        ("src/a.rs", "fn a() {}\n"),
        ("src/b.rs", "fn b() {}\n"),
        ("src/nested/c.rs", "fn c() {}\n"),
        ("target/d.rs", "fn d() {}\n"),
        ("node_modules/e.rs", "fn e() {}\n"),
        ("dist/f.rs", "fn f() {}\n"),
        ("tmp/g.rs", "fn g() {}\n"),
        (".git/h.rs", "fn h() {}\n"),
        ("ignored.rs", "fn ignored() {}\n"),
        (".gitignore", "ignored.rs\n"),
    ] {
        write_workspace_file(dir.path(), relative, content);
    }
    let mut ctx = context(dir.path());

    let result = GlobTool::new().execute(&mut ctx, json!({"pattern": "**/*.rs"}));
    assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
    let body = result.body.expect("glob body");
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines, vec!["src/a.rs", "src/b.rs", "src/nested/c.rs"]);

    let limited =
        GlobTool::new().execute(&mut ctx, json!({"pattern": "**/*.rs", "max_results": 1}));
    assert_eq!(limited.status, ToolStatus::Truncated);
    assert_eq!(limited.body.as_deref(), Some("src/a.rs\n"));
    assert!(limited.summary.contains("showing first 1"));
}

#[test]
fn grep_is_sorted_limited_and_skips_binary_and_ignored_files() {
    let dir = TempDir::new().expect("tempdir");
    write_workspace_file(
        dir.path(),
        "src/a.rs",
        "fn main() {\n    let value = 1;\n}\n",
    );
    write_workspace_file(
        dir.path(),
        "src/b.rs",
        "fn helper() {\n    let value = 2;\n}\n",
    );
    write_workspace_file(dir.path(), "ignored.txt", "let value = 3;\n");
    write_workspace_file(dir.path(), ".gitignore", "ignored.txt\n");
    write_workspace_file(dir.path(), "target/c.rs", "let value = 4;\n");
    fs::write(dir.path().join("bin.dat"), b"let value = 5\x00binary").expect("binary fixture");
    let mut ctx = context(dir.path());

    let result = GrepTool::new().execute(&mut ctx, json!({"pattern": "let value", "glob": "*.rs"}));
    assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
    let body = result.body.expect("grep body");
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(
        lines,
        vec![
            "src/a.rs:2:    let value = 1;",
            "src/b.rs:2:    let value = 2;"
        ]
    );

    let limited = GrepTool::new().execute(
        &mut ctx,
        json!({"pattern": "let value", "glob": "*.rs", "max_results": 1}),
    );
    assert_eq!(limited.status, ToolStatus::Truncated);
    assert!(limited.summary.contains("1 of 2"));

    let context = GrepTool::new().execute(
        &mut ctx,
        json!({"pattern": "let value = 2", "context_lines": 1}),
    );
    let context_body = context.body.expect("context body");
    assert!(context_body.contains("src/b.rs-1-fn helper() {"));
    assert!(context_body.contains("src/b.rs:2:    let value = 2;"));
    assert!(context_body.contains("src/b.rs-3-}"));
    assert!(!context_body.contains("ignored.txt"));
    assert!(!context_body.contains("bin.dat"));
}

#[test]
fn read_file_truncation_points_at_a_written_artifact() {
    let dir = TempDir::new().expect("tempdir");
    let text = (1..=20)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    write_workspace_file(dir.path(), "big.txt", &format!("{text}\n"));
    let mut ctx = context(dir.path());

    let result = ReadFileTool::new().execute(
        &mut ctx,
        json!({"path": "big.txt", "offset": 1, "limit": 3}),
    );
    assert_eq!(result.status, ToolStatus::Truncated);
    assert!(result.truncated);
    assert_eq!(result.artifact_refs.len(), 1);
    assert!(result.summary.contains("lines 1-3 of 20"));
    let artifact_dir = dir.path().join("artifacts");
    let artifacts: Vec<_> = fs::read_dir(&artifact_dir)
        .expect("artifacts dir")
        .collect();
    assert_eq!(artifacts.len(), 1);
}

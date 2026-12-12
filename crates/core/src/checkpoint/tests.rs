//! P11 checkpoint/restore/fork tests (module-internal, real `git`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::json;
use tempfile::{tempdir, TempDir};
use uuid::Uuid;

use super::scope::{Classified, WorkspaceScope};
use super::{
    CheckpointError, CheckpointManager, ConflictKind, RestoreOptions, RestoreOutcome, SkipReason,
};
use crate::events::Event;
use crate::session::{SessionMeta, SessionStore};

fn empty_gitconfig() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path =
            std::env::temp_dir().join(format!("witcode-p11-empty-{}.gitconfig", Uuid::now_v7()));
        std::fs::write(&path, b"").expect("write empty git config");
        path
    })
}

fn isolated_command(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(cwd);
    for key in super::git::test_cleared_env_keys() {
        command.env_remove(key);
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", empty_gitconfig())
        .env("GIT_CONFIG_COUNT", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let mut command = isolated_command(cwd);
    command
        .args([
            "-c",
            "user.name=WitCode Test",
            "-c",
            "user.email=test@witcode.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args);
    let output = command
        .output()
        .expect("git must be installed for P11 tests");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn git_bytes(shadow: &Path, work_tree: &Path, args: &[&str]) -> Vec<u8> {
    let mut command = isolated_command(work_tree);
    command
        .arg("--git-dir")
        .arg(shadow)
        .arg("--work-tree")
        .arg(work_tree)
        .args(args);
    let output = command.output().expect("git must be installed");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn init_git_workspace(ws: &Path) {
    run_git(ws, &["init", "-q"]);
    std::fs::write(ws.join("README.md"), b"initial\n").unwrap();
    run_git(ws, &["add", "README.md"]);
    run_git(ws, &["commit", "-q", "-m", "initial"]);
}

struct Fixture {
    data: TempDir,
    ws: TempDir,
    store: SessionStore,
    session_id: String,
}

impl Fixture {
    fn new(git: bool) -> Self {
        let data = tempdir().unwrap();
        let ws = tempdir().unwrap();
        if git {
            init_git_workspace(ws.path());
        }
        let store = SessionStore::open(data.path()).unwrap();
        let session_id = Uuid::now_v7().to_string();
        store
            .create_session(SessionMeta::new(&session_id, "wk", ws.path()))
            .unwrap();
        Self {
            data,
            ws,
            store,
            session_id,
        }
    }

    fn manager(&self) -> CheckpointManager {
        CheckpointManager::new(self.data.path(), self.ws.path())
    }

    fn workspace_head(&self) -> String {
        run_git(self.ws.path(), &["rev-parse", "HEAD"])
    }
}

fn write(ws: &Path, name: &str, bytes: &[u8]) {
    let path = ws.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

fn read(ws: &Path, name: &str) -> Vec<u8> {
    std::fs::read(ws.join(name)).unwrap()
}

fn shadow_commit_count(manager: &CheckpointManager, session_id: &str, ws: &Path) -> u64 {
    let shadow = manager.shadow_dir(session_id).unwrap();
    let output = git_bytes(&shadow, ws, &["rev-list", "--count", "refs/heads/main"]);
    String::from_utf8(output).unwrap().trim().parse().unwrap()
}

#[test]
fn checkpoint_and_restore_roundtrip_keeps_raw_bytes_and_history() {
    let fx = Fixture::new(true);
    fx.store
        .append(
            Event::new_session(
                &fx.session_id,
                "message/user",
                json!({"text": "make the checkpoint"}),
            )
            .unwrap(),
        )
        .unwrap();
    let manager = fx.manager();

    let raw_crlf = b"tool v1\r\nsecond line\r\n";
    write(fx.ws.path(), "a.txt", raw_crlf);
    write(fx.ws.path(), "b.txt", b"new file\n");
    let head_before = fx.workspace_head();

    let checkpoint = manager
        .checkpoint(
            &fx.session_id,
            1,
            &[PathBuf::from("a.txt"), PathBuf::from("b.txt")],
        )
        .unwrap();
    assert_eq!(
        checkpoint.id,
        format!("{}:{}", fx.session_id, checkpoint.commit)
    );
    assert_eq!(checkpoint.session_id, fx.session_id);
    assert_eq!(checkpoint.run_count, 1);
    assert_eq!(checkpoint.base_head.as_deref(), Some(head_before.as_str()));
    assert_eq!(
        checkpoint.manifest,
        vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]
    );
    assert!(checkpoint.skipped.is_empty());
    assert_eq!(
        shadow_commit_count(&manager, &fx.session_id, fx.ws.path()),
        1
    );

    // The shadow blob stores the raw bytes, not Git's text-normalised form.
    let shadow = manager.shadow_dir(&fx.session_id).unwrap();
    let blob = git_bytes(
        &shadow,
        fx.ws.path(),
        &["cat-file", "-p", &format!("{}:a.txt", checkpoint.commit)],
    );
    assert_eq!(blob, raw_crlf);

    write(fx.ws.path(), "a.txt", b"tool v2\n");
    std::fs::remove_file(fx.ws.path().join("b.txt")).unwrap();
    write(fx.ws.path(), "c.txt", b"created after checkpoint\n");

    let outcome = manager.restore_with_options(&checkpoint.id, RestoreOptions { force: true });
    match outcome {
        RestoreOutcome::Restored {
            checkpoint_id,
            files,
        } => {
            assert_eq!(checkpoint_id, checkpoint.id);
            assert_eq!(files, checkpoint.manifest);
        }
        other => panic!("expected restored, got {other:?}"),
    }
    assert_eq!(read(fx.ws.path(), "a.txt"), raw_crlf);
    assert_eq!(read(fx.ws.path(), "b.txt"), b"new file\n");
    assert_eq!(read(fx.ws.path(), "c.txt"), b"created after checkpoint\n");
    assert_eq!(fx.workspace_head(), head_before);

    // Restore never rewrites the shadow history or the session history.
    assert_eq!(
        shadow_commit_count(&manager, &fx.session_id, fx.ws.path()),
        1
    );
    let exists = git_bytes(
        &shadow,
        fx.ws.path(),
        &[
            "cat-file",
            "-e",
            &format!("{}^{{commit}}", checkpoint.commit),
        ],
    );
    assert!(exists.is_empty());

    let events = fx.store.read_all(&fx.session_id).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "message/user");
    assert_eq!(events[1].kind, "checkpoint/restored");
    assert_eq!(events[1].payload["checkpoint_id"], json!(checkpoint.id));
    assert_eq!(events[1].payload["status"], json!("restored"));
    assert_eq!(events[1].payload["files"], json!(["a.txt", "b.txt"]));
    assert_eq!(events[1].payload["forced"], json!(true));
    assert_eq!(events[1].payload["conflicts"], json!([]));
    // Forced restores audit what they overwrote (a.txt edit, b.txt deletion)
    // separately from blocking conflicts.
    assert_eq!(events[1].payload["overridden"].as_array().unwrap().len(), 2);
}

#[test]
fn external_edits_and_missing_files_are_conflicts_without_writes() {
    let fx = Fixture::new(true);
    let manager = fx.manager();
    write(fx.ws.path(), "a.txt", b"checkpoint\n");
    let checkpoint = manager
        .checkpoint(&fx.session_id, 1, &[PathBuf::from("a.txt")])
        .unwrap();

    write(fx.ws.path(), "a.txt", b"external edit\n");
    match manager.restore(&checkpoint.id) {
        RestoreOutcome::Conflict {
            head_moved,
            conflicts,
        } => {
            assert!(!head_moved);
            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].path, PathBuf::from("a.txt"));
            assert_eq!(conflicts[0].kind, ConflictKind::ExternalEdit);
            assert!(conflicts[0].expected_sha256.is_some());
            assert!(conflicts[0].actual_sha256.is_some());
        }
        other => panic!("expected external-edit conflict, got {other:?}"),
    }
    assert_eq!(read(fx.ws.path(), "a.txt"), b"external edit\n");

    let events = fx.store.read_all(&fx.session_id).unwrap();
    assert_eq!(events.last().unwrap().payload["status"], json!("conflict"));
    assert_eq!(
        events.last().unwrap().payload["conflicts"][0]["kind"],
        json!("external_edit")
    );

    std::fs::remove_file(fx.ws.path().join("a.txt")).unwrap();
    match manager.restore(&checkpoint.id) {
        RestoreOutcome::Conflict {
            head_moved,
            conflicts,
        } => {
            assert!(!head_moved);
            assert_eq!(conflicts[0].kind, ConflictKind::Missing);
        }
        other => panic!("expected missing-file conflict, got {other:?}"),
    }
    assert!(!fx.ws.path().join("a.txt").exists());
}

#[test]
fn moved_workspace_head_is_a_cas_conflict() {
    let fx = Fixture::new(true);
    let manager = fx.manager();
    write(fx.ws.path(), "a.txt", b"before\n");
    let checkpoint = manager
        .checkpoint(&fx.session_id, 1, &[PathBuf::from("a.txt")])
        .unwrap();

    write(fx.ws.path(), "a.txt", b"after\n");
    run_git(fx.ws.path(), &["add", "a.txt"]);
    run_git(fx.ws.path(), &["commit", "-q", "-m", "user commit"]);
    let moved_head = fx.workspace_head();
    assert_ne!(checkpoint.base_head.as_deref(), Some(moved_head.as_str()));

    match manager.restore(&checkpoint.id) {
        RestoreOutcome::Conflict {
            head_moved,
            conflicts,
        } => {
            assert!(head_moved);
            assert!(conflicts.is_empty());
        }
        other => panic!("expected HEAD-move conflict, got {other:?}"),
    }
    assert_eq!(read(fx.ws.path(), "a.txt"), b"after\n");
    assert_eq!(fx.workspace_head(), moved_head);
    assert_eq!(
        shadow_commit_count(&manager, &fx.session_id, fx.ws.path()),
        1
    );

    // A forced restore still refuses to discard a user commit.
    match manager.restore_with_force(&checkpoint.id, true) {
        RestoreOutcome::Conflict {
            head_moved,
            conflicts,
        } => {
            assert!(head_moved);
            assert!(conflicts.is_empty());
        }
        other => panic!("expected forced HEAD-move conflict, got {other:?}"),
    }
    assert_eq!(read(fx.ws.path(), "a.txt"), b"after\n");
}

#[test]
fn fork_copies_the_event_prefix_and_leaves_files_alone() {
    let fx = Fixture::new(true);
    let manager = fx.manager();
    write(fx.ws.path(), "a.txt", b"fork stays put\n");
    for index in 1..=5 {
        fx.store
            .append(
                Event::new_session(
                    &fx.session_id,
                    "message/user",
                    json!({"text": format!("event-{index}")}),
                )
                .unwrap(),
            )
            .unwrap();
    }
    let original: Vec<_> = fx
        .store
        .read_all(&fx.session_id)
        .unwrap()
        .into_iter()
        .map(|event| (event.seq, event.kind, event.payload, event.id))
        .collect();

    let forked_id = manager.fork(&fx.session_id, 4).unwrap();
    assert_ne!(forked_id, fx.session_id);
    assert_eq!(read(fx.ws.path(), "a.txt"), b"fork stays put\n");

    let original_after = fx.store.read_all(&fx.session_id).unwrap();
    assert_eq!(original_after.len(), 5);
    for (index, event) in original_after.iter().enumerate() {
        assert_eq!(event.seq, index as u64 + 1);
        assert_eq!(event.payload, original[index].2);
    }

    let forked = fx.store.read_all(&forked_id).unwrap();
    assert_eq!(forked.len(), 3);
    for (index, event) in forked.iter().enumerate() {
        assert_eq!(event.seq, index as u64 + 1);
        assert_eq!(event.session_id, forked_id);
        assert_eq!(event.kind, original[index].1);
        assert_eq!(event.payload, original[index].2);
        assert_ne!(event.id, original[index].3);
    }

    let forked_meta = SessionMeta::load(&crate::session::SessionPaths::new(
        fx.data.path(),
        &forked_id,
    ))
    .unwrap();
    assert_eq!(forked_meta.workspace_key, "wk");
    assert_eq!(forked_meta.workspace_path, fx.ws.path());
    assert_eq!(forked_meta.session_epoch, 0);
    assert!(forked_meta.resume_token_hash.is_none());
}

#[test]
fn nested_git_repositories_and_git_metadata_are_skipped() {
    let fx = Fixture::new(false);
    let manager = fx.manager();
    std::fs::create_dir_all(fx.ws.path().join("sub").join(".git")).unwrap();
    write(fx.ws.path(), "sub/nested.txt", b"nested\n");
    std::fs::create_dir_all(fx.ws.path().join(".git")).unwrap();
    write(fx.ws.path(), ".git/config", b"git metadata\n");
    write(fx.ws.path(), "normal.txt", b"normal\n");

    let checkpoint = manager
        .checkpoint(
            &fx.session_id,
            2,
            &[
                PathBuf::from("sub/nested.txt"),
                PathBuf::from(".git/config"),
                PathBuf::from("normal.txt"),
            ],
        )
        .unwrap();
    assert_eq!(checkpoint.manifest, vec![PathBuf::from("normal.txt")]);
    assert_eq!(checkpoint.skipped.len(), 2);
    let reasons: Vec<SkipReason> = checkpoint
        .skipped
        .iter()
        .map(|skipped| skipped.reason)
        .collect();
    assert!(reasons.contains(&SkipReason::NestedGitRepository));
    assert!(reasons.contains(&SkipReason::GitInternalPath));
}

#[test]
fn workspace_without_git_has_no_base_head_and_later_head_is_a_conflict() {
    let fx = Fixture::new(false);
    let manager = fx.manager();
    write(fx.ws.path(), "a.txt", b"v1\n");
    let checkpoint = manager
        .checkpoint(&fx.session_id, 1, &[PathBuf::from("a.txt")])
        .unwrap();
    assert!(checkpoint.base_head.is_none());

    write(fx.ws.path(), "a.txt", b"v2\n");
    assert!(matches!(
        manager.restore_with_force(&checkpoint.id, true),
        RestoreOutcome::Restored { .. }
    ));
    assert_eq!(read(fx.ws.path(), "a.txt"), b"v1\n");

    init_git_workspace(fx.ws.path());
    assert!(checkpoint.base_head.is_none());
    match manager.restore_with_force(&checkpoint.id, true) {
        RestoreOutcome::Conflict {
            head_moved,
            conflicts,
        } => {
            assert!(head_moved);
            assert!(conflicts.is_empty());
        }
        other => panic!("expected HEAD-move conflict after git init, got {other:?}"),
    }
}

#[test]
fn escaping_and_missing_paths_are_reported_not_captured() {
    let fx = Fixture::new(false);
    let other = tempdir().unwrap();
    let outside = other.path().join("outside.txt");
    std::fs::write(&outside, b"outside\n").unwrap();
    write(fx.ws.path(), "inside.txt", b"inside\n");
    let manager = fx.manager();

    let checkpoint = manager
        .checkpoint(
            &fx.session_id,
            1,
            &[
                PathBuf::from("inside.txt"),
                PathBuf::from("../outside.txt"),
                outside.clone(),
                PathBuf::from("missing.txt"),
            ],
        )
        .unwrap();
    assert_eq!(checkpoint.manifest, vec![PathBuf::from("inside.txt")]);
    assert_eq!(checkpoint.skipped.len(), 3);
    assert_eq!(
        checkpoint
            .skipped
            .iter()
            .filter(|skipped| skipped.reason == SkipReason::OutsideWorkspace)
            .count(),
        2
    );
    assert_eq!(
        checkpoint
            .skipped
            .iter()
            .filter(|skipped| skipped.reason == SkipReason::Missing)
            .count(),
        1
    );
    assert_eq!(std::fs::read(&outside).unwrap(), b"outside\n");

    match manager.restore(&checkpoint.id) {
        RestoreOutcome::Restored { files, .. } => {
            assert_eq!(files, vec![PathBuf::from("inside.txt")]);
        }
        other => panic!("expected empty restore to succeed, got {other:?}"),
    }
    assert_eq!(std::fs::read(&outside).unwrap(), b"outside\n");
}

#[test]
fn empty_manifest_still_creates_a_checkpoint_and_restores_it() {
    let fx = Fixture::new(false);
    let manager = fx.manager();
    let checkpoint = manager.checkpoint(&fx.session_id, 7, &[]).unwrap();
    assert!(checkpoint.manifest.is_empty());
    assert!(checkpoint.skipped.is_empty());
    assert_eq!(
        shadow_commit_count(&manager, &fx.session_id, fx.ws.path()),
        1
    );

    match manager.restore(&checkpoint.id) {
        RestoreOutcome::Restored { files, .. } => assert!(files.is_empty()),
        other => panic!("expected empty restore, got {other:?}"),
    }
}

#[test]
fn restore_rejects_bad_ids_and_missing_checkpoints() {
    let fx = Fixture::new(false);
    let manager = fx.manager();
    assert!(matches!(
        manager.restore("not-a-checkpoint"),
        RestoreOutcome::Rejected { .. }
    ));
    let missing = format!("{}:{}", fx.session_id, "0".repeat(40));
    assert!(matches!(
        manager.restore(&missing),
        RestoreOutcome::Rejected { .. }
    ));
    assert!(matches!(
        manager.checkpoint("../escape", 1, &[]),
        Err(CheckpointError::InvalidSessionId(_))
    ));
    assert!(matches!(
        manager.fork("../escape", 1),
        Err(CheckpointError::InvalidSessionId(_))
    ));
}

#[test]
fn git_environment_is_isolated_from_the_caller() {
    let fx = Fixture::new(false);
    let shadow = fx.manager().shadow_dir(&fx.session_id).unwrap();
    let command = super::git::test_isolation_command(&shadow, fx.ws.path());
    let envs: HashMap<String, Option<String>> = super::git::isolated_environment(&command)
        .into_iter()
        .collect();

    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        assert_eq!(
            envs.get(key).cloned().flatten(),
            None,
            "{key} must be removed"
        );
    }
    assert_eq!(
        envs.get("GIT_LITERAL_PATHSPECS")
            .cloned()
            .flatten()
            .as_deref(),
        Some("1")
    );
    assert!(envs
        .get("GIT_CONFIG_GLOBAL")
        .cloned()
        .flatten()
        .is_some_and(|path| path.ends_with("empty-gitconfig")));
}

#[test]
fn nested_home_directory_paths_are_skipped() {
    let fx = Fixture::new(false);
    write(fx.ws.path(), "home/user/private.txt", b"home\n");
    write(fx.ws.path(), "top.txt", b"top\n");
    let scope =
        WorkspaceScope::with_home(fx.ws.path(), Some(fx.ws.path().join("home").join("user")))
            .unwrap();

    match scope.classify(Path::new("home/user/private.txt")).unwrap() {
        Classified::Skipped(skipped) => assert_eq!(skipped.reason, SkipReason::HomeDirectory),
        Classified::Accepted(_) => panic!("home path must be skipped"),
    }
    match scope.classify(Path::new("top.txt")).unwrap() {
        Classified::Accepted(info) => assert_eq!(info.relative, PathBuf::from("top.txt")),
        Classified::Skipped(skipped) => panic!("top-level file skipped: {skipped:?}"),
    }

    let home_scope =
        WorkspaceScope::with_home(fx.ws.path(), Some(fx.ws.path().to_path_buf())).unwrap();
    assert!(home_scope.is_home_workspace());
}

#[test]
fn duplicate_manifest_paths_are_captured_once() {
    let fx = Fixture::new(false);
    write(fx.ws.path(), "a.txt", b"once\n");
    let manager = fx.manager();
    let checkpoint = manager
        .checkpoint(
            &fx.session_id,
            1,
            &[
                PathBuf::from("a.txt"),
                PathBuf::from("./a.txt"),
                fx.ws.path().join("a.txt"),
            ],
        )
        .unwrap();
    assert_eq!(checkpoint.manifest, vec![PathBuf::from("a.txt")]);
}

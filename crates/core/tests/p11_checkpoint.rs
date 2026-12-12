//! P11-C: shadow-Git checkpoint / restore / fork integration tests.
//!
//! Contract: `data/decisions/0011-p11-recovery-contract.md` §3–§4 and
//! `data/SPEC-v2.md` §9. The tests use a real temporary Git workspace and only
//! the public `witcode_core::checkpoint` API plus the session log surface.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use tempfile::TempDir;
use witcode_core::checkpoint::{CheckpointManager, ConflictKind, RestoreOutcome};
use witcode_core::events::Event;
use witcode_core::session::{SessionMeta, SessionPaths, SessionStore};

const SESSION_ID: &str = "0199c0f0-0000-7000-8000-00000000c11a";
const WORKSPACE_KEY: &str = "p11-checkpoint-workspace";
const RUN_COUNT: u64 = 3;

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDir,
    data_root: PathBuf,
    workspace: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let data_root = dir.path().join("data");
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&data_root).expect("create data root");
        fs::create_dir_all(&workspace).expect("create workspace");
        Self {
            _dir: dir,
            data_root,
            workspace,
        }
    }

    fn manager(&self) -> CheckpointManager {
        CheckpointManager::new(&self.data_root, &self.workspace)
    }

    fn store(&self) -> SessionStore {
        SessionStore::open(&self.data_root).expect("open session store")
    }

    fn create_session(&self) {
        let store = self.store();
        let meta = SessionMeta::new(SESSION_ID, WORKSPACE_KEY, self.workspace.clone());
        store.create_session(meta).expect("create session");
    }

    fn append(&self, kind: &str, payload: Value) -> Event {
        let store = self.store();
        store
            .append(event(SESSION_ID, kind, payload))
            .expect("append session event")
    }

    fn append_turn(&self, turn_id: &str, step_id: Option<&str>) {
        let mut event = event(SESSION_ID, "turn/started", json!({"run_count": RUN_COUNT}))
            .with_turn_id(turn_id);
        if let Some(step_id) = step_id {
            event = event.with_step_id(step_id);
        }
        self.store().append(event).expect("append turn/started");
    }

    fn events(&self) -> Vec<Event> {
        self.store().read_all(SESSION_ID).expect("read session log")
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.workspace, args)
    }

    fn init_git(&self) -> String {
        self.git(&["init", "--quiet", "--initial-branch=main"]);
        self.git(&["config", "core.autocrlf", "false"]);
        self.git(&["config", "core.safecrlf", "false"]);
        self.git(&["config", "user.name", "P11 Test"]);
        self.git(&["config", "user.email", "p11@example.invalid"]);
        self.git(&["config", "commit.gpgsign", "false"]);
        fs::write(self.workspace.join("a.txt"), b"one\n").expect("write a.txt");
        fs::write(self.workspace.join("b.txt"), b"b1\n").expect("write b.txt");
        self.git(&["add", "a.txt", "b.txt"]);
        self.git(&["commit", "--quiet", "-m", "initial"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.workspace.join(name)).expect("read workspace file")
    }
}

fn event(session_id: &str, kind: &str, payload: Value) -> Event {
    Event::new_session(session_id, kind, payload).expect("construct session event")
}

fn git(workspace: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(workspace)
        .output()
        .unwrap_or_else(|err| panic!("spawn git {args:?}: {err}"));
    if !output.status.success() {
        panic!(
            "git {args:?} failed ({}): {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn manifest() -> Vec<PathBuf> {
    vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]
}

// ---------------------------------------------------------------------------
// scenario 1: checkpoint -> edit -> restore
// ---------------------------------------------------------------------------

#[test]
fn checkpoint_then_restore_rolls_back_files_and_appends_audit_event() {
    let fixture = Fixture::new();
    fixture.create_session();
    fixture.append(
        "session/created",
        json!({"workspace_key": WORKSPACE_KEY, "workspace_path": fixture.workspace}),
    );
    fixture.append("message/user", json!({"text": "edit the files"}));
    let head = fixture.init_git();
    let before_restore = fixture.events();

    let manager = fixture.manager();
    let checkpoint = manager
        .checkpoint(SESSION_ID, RUN_COUNT, &manifest())
        .expect("create checkpoint");
    assert_eq!(checkpoint.session_id, SESSION_ID);
    assert_eq!(checkpoint.run_count, RUN_COUNT);
    assert_eq!(checkpoint.manifest, manifest());
    assert_eq!(checkpoint.base_head.as_deref(), Some(head.as_str()));
    assert!(
        checkpoint.skipped.is_empty(),
        "both manifest files are capture-safe: {:?}",
        checkpoint.skipped
    );
    assert_eq!(checkpoint.id, format!("{SESSION_ID}:{}", checkpoint.commit));
    assert!(!checkpoint.created_at.is_empty());
    // Checkpointing observes the workspace; it must not change the files.
    assert_eq!(fixture.read("a.txt"), "one\n");
    assert_eq!(fixture.read("b.txt"), "b1\n");

    fs::write(fixture.workspace.join("a.txt"), b"two\n").expect("modify a.txt");
    // The host knows this change came from a tool write, so it explicitly
    // requests the forcing policy. The default `restore` remains fail-closed
    // for external edits (covered by `external_edit_is_reported...`).
    let outcome = manager.restore_with_force(&checkpoint.id, true);
    match &outcome {
        RestoreOutcome::Restored {
            checkpoint_id,
            files,
        } => {
            assert_eq!(checkpoint_id, &checkpoint.id);
            assert_eq!(files, &manifest());
        }
        other => panic!("expected Restored, got {other:?}"),
    }
    assert_eq!(fixture.read("a.txt"), "one\n");
    assert_eq!(fixture.read("b.txt"), "b1\n");

    let after_restore = fixture.events();
    assert_eq!(
        after_restore.len(),
        before_restore.len() + 1,
        "restore appends exactly one audit event"
    );
    assert_eq!(
        &after_restore[..before_restore.len()],
        &before_restore[..],
        "restore must not rewrite or delete existing history"
    );
    let audit = after_restore.last().expect("audit event");
    assert_eq!(audit.kind, "checkpoint/restored");
    assert_eq!(audit.payload["checkpoint_id"], json!(checkpoint.id));
    assert_eq!(audit.payload["status"], json!("restored"));
    assert_eq!(audit.payload["head_moved"], json!(false));
    assert_eq!(audit.payload["conflicts"], json!([]));
    let logged_files: Vec<&str> = audit.payload["files"]
        .as_array()
        .expect("files array")
        .iter()
        .map(|value| value.as_str().expect("file string"))
        .collect();
    assert_eq!(logged_files, vec!["a.txt", "b.txt"]);

    // A second checkpoint sees the restored content and becomes a new tip.
    let second = manager
        .checkpoint(SESSION_ID, RUN_COUNT, &manifest())
        .expect("second checkpoint");
    assert_ne!(second.commit, checkpoint.commit);
    assert_eq!(
        second.base_head.as_deref(),
        Some(head.as_str()),
        "the workspace HEAD did not move"
    );
}

// ---------------------------------------------------------------------------
// scenario 2: external edit conflicts
// ---------------------------------------------------------------------------

#[test]
fn external_edit_is_reported_and_files_are_not_changed() {
    let fixture = Fixture::new();
    fixture.create_session();
    fixture.append(
        "session/created",
        json!({"workspace_key": WORKSPACE_KEY, "workspace_path": fixture.workspace}),
    );
    fixture.init_git();
    let before_restore = fixture.events();

    let manager = fixture.manager();
    let checkpoint = manager
        .checkpoint(SESSION_ID, RUN_COUNT, &manifest())
        .expect("create checkpoint");

    fs::write(fixture.workspace.join("a.txt"), b"external\n").expect("external edit");
    fs::write(fixture.workspace.join("b.txt"), b"external-b\n").expect("external edit b");

    let outcome = manager.restore(&checkpoint.id);
    match &outcome {
        RestoreOutcome::Conflict {
            head_moved,
            conflicts,
        } => {
            assert!(!head_moved, "HEAD did not move in this scenario");
            assert_eq!(conflicts.len(), 2);
            for conflict in conflicts {
                assert_eq!(conflict.kind, ConflictKind::ExternalEdit);
                assert!(conflict.expected_sha256.is_some());
                assert!(conflict.actual_sha256.is_some());
                assert_ne!(
                    conflict.expected_sha256, conflict.actual_sha256,
                    "conflicting hashes must differ"
                );
            }
            let paths: Vec<&Path> = conflicts
                .iter()
                .map(|conflict| conflict.path.as_path())
                .collect();
            assert!(paths.contains(&Path::new("a.txt")));
            assert!(paths.contains(&Path::new("b.txt")));
        }
        other => panic!("expected Conflict, got {other:?}"),
    }

    assert_eq!(
        fixture.read("a.txt"),
        "external\n",
        "conflict must not overwrite the external edit"
    );
    assert_eq!(fixture.read("b.txt"), "external-b\n");

    let after = fixture.events();
    assert_eq!(after.len(), before_restore.len() + 1);
    let audit = after.last().expect("conflict audit event");
    assert_eq!(audit.kind, "checkpoint/restored");
    assert_eq!(audit.payload["status"], json!("conflict"));
    assert_eq!(audit.payload["head_moved"], json!(false));
    let conflicts = audit.payload["conflicts"].as_array().expect("conflicts");
    assert_eq!(conflicts.len(), 2);
    for conflict in conflicts {
        assert_eq!(conflict["kind"], json!("external_edit"));
    }
}

// ---------------------------------------------------------------------------
// scenario 3: HEAD moved -> conflict
// ---------------------------------------------------------------------------

#[test]
fn moved_workspace_head_is_a_conflict_and_does_not_touch_files() {
    let fixture = Fixture::new();
    fixture.create_session();
    fixture.append(
        "session/created",
        json!({"workspace_key": WORKSPACE_KEY, "workspace_path": fixture.workspace}),
    );
    fixture.init_git();
    let before_restore = fixture.events();

    let manager = fixture.manager();
    let checkpoint = manager
        .checkpoint(SESSION_ID, RUN_COUNT, &manifest())
        .expect("create checkpoint");
    let base_head = checkpoint
        .base_head
        .clone()
        .expect("git workspace has HEAD");

    fs::write(fixture.workspace.join("a.txt"), b"committed-later\n").expect("edit a.txt");
    fixture.git(&["add", "a.txt"]);
    fixture.git(&["commit", "--quiet", "-m", "user commit"]);
    let moved_head = fixture.git(&["rev-parse", "HEAD"]);
    assert_ne!(moved_head, base_head);

    let outcome = manager.restore(&checkpoint.id);
    match &outcome {
        RestoreOutcome::Conflict {
            head_moved,
            conflicts,
        } => {
            assert!(head_moved, "a moved HEAD must be reported explicitly");
            assert!(conflicts.is_empty(), "HEAD conflicts carry no file list");
        }
        other => panic!("expected head-moved Conflict, got {other:?}"),
    }

    assert_eq!(
        fixture.read("a.txt"),
        "committed-later\n",
        "restore must not overwrite a user commit"
    );
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), moved_head);

    let after = fixture.events();
    assert_eq!(after.len(), before_restore.len() + 1);
    let audit = after.last().expect("conflict audit event");
    assert_eq!(audit.kind, "checkpoint/restored");
    assert_eq!(audit.payload["status"], json!("conflict"));
    assert_eq!(audit.payload["head_moved"], json!(true));
    assert_eq!(audit.payload["files"], json!([]));
}

// ---------------------------------------------------------------------------
// scenario 4: fork copies the event prefix and leaves originals alone
// ---------------------------------------------------------------------------

#[test]
fn fork_copies_event_prefix_and_leaves_original_session_and_files_unchanged() {
    let fixture = Fixture::new();
    fixture.create_session();
    fixture.append("session/created", json!({"workspace_key": WORKSPACE_KEY}));
    fixture.append_turn("turn-1", Some("step-1"));
    fixture.append("message/user", json!({"text": "hello"}));
    fixture.append("message/assistant", json!({"text": "world"}));
    fixture.append_turn("turn-1", None); // extra event, not a turn close
    let workspace_file = fixture.init_git();
    let _ = workspace_file;
    let original_events = fixture.events();
    let file_before = fixture.read("a.txt");

    let manager = fixture.manager();
    // Events with seq < 4: session/created, turn/started, message/user.
    let forked_id = manager.fork(SESSION_ID, 4).expect("fork session");
    assert_ne!(forked_id, SESSION_ID);
    assert_eq!(forked_id.len(), 36, "fork returns a canonical UUID");

    let forked_events = SessionStore::open(&fixture.data_root)
        .expect("open store")
        .read_all(&forked_id)
        .expect("read forked log");
    let expected_prefix: Vec<&Event> = original_events
        .iter()
        .filter(|event| event.seq < 4)
        .collect();
    assert_eq!(forked_events.len(), expected_prefix.len());
    for (index, (forked, original)) in forked_events.iter().zip(expected_prefix).enumerate() {
        assert_eq!(forked.session_id, forked_id);
        assert_ne!(forked.id, original.id, "forked events get fresh ids");
        assert_eq!(forked.seq, index as u64 + 1, "forked seq is renumbered");
        assert_eq!(forked.version, original.version);
        assert_eq!(forked.ts, original.ts, "timestamps are preserved");
        assert_eq!(forked.domain, original.domain);
        assert_eq!(forked.kind, original.kind);
        assert_eq!(forked.agent_id, original.agent_id);
        assert_eq!(forked.turn_id, original.turn_id);
        assert_eq!(forked.step_id, original.step_id);
        assert_eq!(forked.payload, original.payload);
    }

    assert_eq!(
        fixture.events(),
        original_events,
        "fork must not modify the original session"
    );
    assert_eq!(
        fixture.read("a.txt"),
        file_before,
        "fork does not touch workspace files"
    );

    let forked_meta =
        SessionMeta::load(&SessionPaths::new(&fixture.data_root, &forked_id)).expect("forked meta");
    assert_eq!(forked_meta.session_id, forked_id);
    assert_eq!(forked_meta.workspace_key, WORKSPACE_KEY);
    assert_eq!(forked_meta.workspace_path, fixture.workspace);
}

//! Cross-platform tests for the PTY shell manager.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use super::{ShellChunk, ShellError, ShellFlavor, ShellManager, DEFAULT_MAX_OUTPUT_BYTES};

#[cfg(windows)]
const STDIN_ENTER: &str = "\r";
#[cfg(not(windows))]
const STDIN_ENTER: &str = "\n";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

/// PTY tests spawn real shells; running them one at a time keeps ConPTY
/// output from being starved when the rest of the workspace test suite is
/// already loading the machine.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "witcode-shell-{tag}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temp workspace");
        Self { root }
    }

    fn manager(&self) -> ShellManager {
        ShellManager::new(&self.root, self.root.join("artifacts"))
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn assert_contains(chunk: &ShellChunk, needle: &str) {
    assert!(
        chunk.text.contains(needle),
        "expected `{needle}` in output (total={} truncated={} timed_out={}): {:?}",
        chunk.total_bytes,
        chunk.truncated,
        chunk.timed_out,
        chunk.text
    );
}

#[cfg(windows)]
fn long_output_command(path: &Path) -> String {
    format!("cmd /c type \"{}\"", path.display())
}

#[cfg(not(windows))]
fn long_output_command(path: &Path) -> String {
    format!("cat '{}'", path.display())
}

fn continuous_output_command(flavor: ShellFlavor) -> String {
    match flavor {
        ShellFlavor::Pwsh => {
            "while ($true) { [Console]::Out.WriteLine('tick'); Start-Sleep -Milliseconds 50 }"
                .to_string()
        }
        ShellFlavor::Cmd => "for /L %i in (1,1,1000000) do @echo tick".to_string(),
        ShellFlavor::Unix => "while :; do echo tick; sleep 0.1; done".to_string(),
    }
}

#[test]
fn manager_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ShellManager>();
    assert_send_sync::<ShellChunk>();
}

#[test]
fn echo_round_trip_and_kill() {
    let _serial = serial();
    let workspace = TempWorkspace::new("echo");
    let shell = workspace.manager();

    let chunk = shell
        .shell_exec("echo witcode_shell_marker", None, Some(20_000), None)
        .expect("exec echo");
    assert_contains(&chunk, "witcode_shell_marker");
    assert!(!chunk.timed_out);
    assert!(chunk.exit_code.is_none());
    assert!(chunk.total_bytes > 0);

    let artifact = chunk.artifact_ref.clone().expect("artifact ref");
    let log = fs::read_to_string(&artifact).expect("read artifact");
    assert!(log.contains("witcode_shell_marker"));

    shell.shell_kill(&chunk.session_id).expect("kill");
    match shell.shell_exec("echo after", Some(&chunk.session_id), Some(5_000), None) {
        Err(ShellError::SessionExited { session_id }) => {
            assert_eq!(session_id, chunk.session_id);
        }
        other => panic!("expected SessionExited, got {other:?}"),
    }
}

#[test]
fn long_output_is_truncated_and_recallable() {
    let _serial = serial();
    let workspace = TempWorkspace::new("long");

    let mut fixture = String::new();
    for i in 0..300 {
        fixture.push_str(&format!("line-{i:05}-"));
        fixture.push_str(&"A".repeat(80));
        fixture.push('\n');
    }
    assert!(fixture.len() > DEFAULT_MAX_OUTPUT_BYTES);
    let fixture_path = workspace.root.join("long-output.txt");
    fs::write(&fixture_path, fixture).expect("write fixture");

    let shell = workspace.manager();
    let chunk = shell
        .shell_exec(
            &long_output_command(&fixture_path),
            None,
            Some(30_000),
            None,
        )
        .expect("exec long output");

    assert!(chunk.truncated, "expected truncation: {chunk:?}");
    assert!((chunk.total_bytes as usize) > DEFAULT_MAX_OUTPUT_BYTES);
    assert_contains(&chunk, "line-00000-");
    assert_contains(&chunk, "line-00299-");
    assert_contains(&chunk, "bytes omitted");

    let artifact = chunk.artifact_ref.clone().expect("artifact ref");
    let artifact_len = fs::metadata(&artifact).expect("artifact metadata").len();
    assert!(artifact_len >= chunk.total_bytes);

    let recall = shell
        .shell_recall(&chunk.session_id, 0, 1024 * 1024)
        .expect("recall artifact");
    assert_contains(&recall, "line-00000-");
    assert_contains(&recall, "line-00299-");
    assert!(!recall.truncated);
    assert!(recall.total_bytes >= chunk.total_bytes);
    assert_eq!(recall.artifact_ref.as_deref(), Some(artifact.as_str()));

    shell.shell_kill(&chunk.session_id).expect("kill");
}

#[test]
fn session_keeps_working_directory() {
    let _serial = serial();
    let workspace = TempWorkspace::new("cwd");
    let nested = workspace.root.join("nested");
    fs::create_dir_all(&nested).expect("create nested dir");

    let shell = workspace.manager();
    let first = shell
        .shell_exec(
            &format!("cd \"{}\"", nested.display()),
            None,
            Some(20_000),
            None,
        )
        .expect("cd");
    let second = shell
        .shell_exec(
            "echo persisted > marker.txt",
            Some(&first.session_id),
            Some(20_000),
            None,
        )
        .expect("write marker");

    // PTY output can surface before the shell has flushed the redirected file,
    // especially when the workspace test suite is under load.
    let marker = nested.join("marker.txt");
    let mut marker_seen = false;
    for _ in 0..40 {
        if marker.is_file() {
            marker_seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        marker_seen,
        "working directory did not persist; cd output={:?} echo output={:?}",
        first.text, second.text
    );

    shell.shell_kill(&first.session_id).expect("kill");
}

#[test]
fn write_stdin_reaches_the_shell() {
    let _serial = serial();
    let workspace = TempWorkspace::new("stdin");
    let shell = workspace.manager();

    let first = shell
        .shell_exec("echo first_marker", None, Some(20_000), None)
        .expect("exec first");
    let input = format!("echo second_marker{STDIN_ENTER}");
    let second = shell
        .write_stdin(&first.session_id, &input)
        .expect("write stdin");

    assert_contains(&second, "second_marker");
    assert!(!second.timed_out);
    assert!(second.artifact_ref.is_some());

    shell.shell_kill(&first.session_id).expect("kill");
}

#[test]
fn timeout_keeps_session_alive_until_killed() {
    let _serial = serial();
    let workspace = TempWorkspace::new("timeout");
    let shell = workspace.manager();

    let command = continuous_output_command(shell.default_shell_flavor());
    let ready = shell
        .shell_exec("echo ready", None, Some(20_000), None)
        .expect("warm up session");
    let chunk = shell
        .shell_exec(&command, Some(&ready.session_id), Some(1_500), Some(4096))
        .expect("exec continuous output");

    assert!(
        chunk.timed_out,
        "expected timeout (total={} text={:?})",
        chunk.total_bytes, chunk.text
    );
    assert!(chunk.total_bytes > 0);
    assert!(chunk.exit_code.is_none());

    let recall = shell
        .shell_recall(&chunk.session_id, 0, 4096)
        .expect("recall while command still runs");
    assert_contains(&recall, "tick");

    shell.shell_kill(&chunk.session_id).expect("kill");
    match shell.write_stdin(&chunk.session_id, "x") {
        Err(ShellError::SessionExited { .. }) => {}
        other => panic!("expected SessionExited, got {other:?}"),
    }
}

#[test]
fn unknown_and_unstarted_sessions_report_structured_errors() {
    let _serial = serial();
    let workspace = TempWorkspace::new("errors");
    let shell = workspace.manager();

    match shell.write_stdin("missing", "x") {
        Err(ShellError::SessionNotFound { session_id }) => assert_eq!(session_id, "missing"),
        other => panic!("expected SessionNotFound, got {other:?}"),
    }
    match shell.shell_recall("missing", 0, 1) {
        Err(ShellError::SessionNotFound { .. }) => {}
        other => panic!("expected SessionNotFound, got {other:?}"),
    }
    match shell.shell_kill("missing") {
        Err(ShellError::SessionNotFound { .. }) => {}
        other => panic!("expected SessionNotFound, got {other:?}"),
    }

    let id = shell.spawn_session().expect("spawn session");
    match shell.shell_recall(&id, 0, 16) {
        Err(ShellError::NoArtifact { session_id }) => assert_eq!(session_id, id),
        other => panic!("expected NoArtifact, got {other:?}"),
    }

    assert!(shell.shell_exec("", None, None, None).is_err());
    assert!(shell.shell_exec("   ", None, None, None).is_err());
    assert!(shell.write_stdin(&id, "").is_err());

    shell.shell_kill(&id).expect("kill");
}

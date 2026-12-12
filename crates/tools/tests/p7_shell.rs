//! P7 PTY shell integration tests: echo, truncation + recall, session reuse,
//! write_stdin and timeout behavior on Windows (pwsh/cmd) and Unix.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use witcode_tools::shell::{ShellChunk, ShellFlavor, ShellManager};

#[cfg(windows)]
const STDIN_ENTER: &str = "\r";
#[cfg(not(windows))]
const STDIN_ENTER: &str = "\n";

fn manager(root: &Path) -> ShellManager {
    ShellManager::new(root, root.join("artifacts"))
}

fn assert_contains(chunk: &ShellChunk, needle: &str) {
    assert!(
        chunk.text.contains(needle),
        "expected `{needle}` in shell output (total={} truncated={} timed_out={}): {:?}",
        chunk.total_bytes,
        chunk.truncated,
        chunk.timed_out,
        chunk.text
    );
}

fn long_output_command(flavor: ShellFlavor) -> &'static str {
    match flavor {
        ShellFlavor::Pwsh => "1..400 | ForEach-Object { Write-Output ('line-' + $_) }",
        ShellFlavor::Cmd => "for /L %i in (1,1,400) do @echo line-%i",
        ShellFlavor::Unix => "i=1; while [ $i -le 400 ]; do echo line-$i; i=$((i+1)); done",
    }
}

fn continuous_output_command(flavor: ShellFlavor) -> &'static str {
    // Emit the marker synchronously before the loop so a short deadline still
    // sees output even when parallel workspace tests delay shell startup, then
    // keep producing output so the quiet-grace path does not end the call.
    match flavor {
        ShellFlavor::Pwsh => {
            "[Console]::Out.WriteLine('p7-tick'); while ($true) { Start-Sleep -Milliseconds 50; Write-Output 'p7-tick' }"
        }
        ShellFlavor::Cmd => "@echo p7-tick& for /L %i in (1,1,1000000) do @echo p7-tick",
        ShellFlavor::Unix => "printf 'p7-tick\\n'; while :; do sleep 0.1; echo p7-tick; done",
    }
}

#[test]
fn echo_round_trip_returns_artifact() {
    let workspace = TempDir::new().expect("tempdir");
    let shell = manager(workspace.path());

    let chunk = shell
        .shell_exec("echo p7_shell_marker", None, Some(20_000), None)
        .expect("exec echo");
    assert_contains(&chunk, "p7_shell_marker");
    assert!(!chunk.timed_out);
    assert!(chunk.exit_code.is_none());
    assert!(chunk.total_bytes > 0);

    let artifact = chunk.artifact_ref.as_deref().expect("artifact ref");
    let log = fs::read_to_string(artifact).expect("read artifact");
    assert!(log.contains("p7_shell_marker"));

    shell.shell_kill(&chunk.session_id).expect("kill session");
}

#[test]
fn long_output_is_truncated_and_recallable() {
    let workspace = TempDir::new().expect("tempdir");
    let shell = manager(workspace.path());
    let command = long_output_command(shell.default_shell_flavor());

    let chunk = shell
        .shell_exec(command, None, Some(30_000), Some(1024))
        .expect("exec long output");

    assert!(chunk.truncated, "expected truncation: {chunk:?}");
    assert!(chunk.total_bytes > 1024);
    assert_contains(&chunk, "line-400");
    assert_contains(&chunk, "bytes omitted");

    let recall = shell
        .shell_recall(&chunk.session_id, 0, 1024 * 1024)
        .expect("recall artifact");
    assert_contains(&recall, "line-1");
    assert_contains(&recall, "line-400");
    assert!(!recall.truncated);
    assert!(recall.total_bytes >= chunk.total_bytes);

    shell.shell_kill(&chunk.session_id).expect("kill session");
}

#[test]
fn session_reuse_keeps_working_directory() {
    let workspace = TempDir::new().expect("tempdir");
    let nested = workspace.path().join("nested");
    fs::create_dir_all(&nested).expect("create nested dir");
    let shell = manager(workspace.path());

    let first = shell
        .shell_exec(
            &format!("cd \"{}\"", nested.display()),
            None,
            Some(20_000),
            None,
        )
        .expect("cd into nested");
    let second = shell
        .shell_exec(
            "echo persisted > marker.txt",
            Some(&first.session_id),
            Some(20_000),
            None,
        )
        .expect("write marker in reused session");

    assert_eq!(second.session_id, first.session_id);
    assert!(
        nested.join("marker.txt").is_file(),
        "working directory did not persist; cd={:?} echo={:?}",
        first.text,
        second.text
    );

    shell.shell_kill(&first.session_id).expect("kill session");
}

#[test]
fn write_stdin_reaches_the_same_session() {
    let workspace = TempDir::new().expect("tempdir");
    let shell = manager(workspace.path());

    let first = shell
        .shell_exec("echo p7_first_marker", None, Some(20_000), None)
        .expect("exec first");
    let input = format!("echo p7_second_marker{STDIN_ENTER}");
    let second = shell
        .write_stdin(&first.session_id, &input)
        .expect("write stdin");

    assert_eq!(second.session_id, first.session_id);
    assert_contains(&second, "p7_second_marker");
    assert!(!second.timed_out);
    assert!(second.artifact_ref.is_some());

    shell.shell_kill(&first.session_id).expect("kill session");
}

#[test]
fn timeout_returns_without_killing_the_session() {
    let workspace = TempDir::new().expect("tempdir");
    let shell = manager(workspace.path());
    let ready = shell
        .shell_exec("echo ready", None, Some(20_000), None)
        .expect("warm up session");
    let command = continuous_output_command(shell.default_shell_flavor());

    let started = Instant::now();
    let chunk = shell
        .shell_exec(command, Some(&ready.session_id), Some(2_000), Some(4096))
        .expect("exec continuous command");
    let elapsed = started.elapsed();

    assert!(chunk.timed_out, "expected timeout: {chunk:?}");
    assert!(chunk.exit_code.is_none());
    assert!(chunk.total_bytes > 0);
    assert_contains(&chunk, "p7-tick");
    assert!(
        elapsed < Duration::from_secs(4),
        "timeout took too long: {elapsed:?}"
    );

    shell
        .shell_kill(&chunk.session_id)
        .expect("kill after timeout");
}

//! P17 streaming sandbox child tests (Windows only).
//!
//! These tests exercise the real confined spawn path with anonymous pipes:
//! stdout capture, stdin feeding, workspace-file reads, workspace-escape
//! rejection, no-backend fail-closed behavior and process-tree timeout kill.

#![cfg(windows)]

use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::tempdir;
use witcode_sandbox::{
    ExecutionWorld, FakeProvider, SandboxError, SandboxMode, SandboxPolicy, WindowsSandboxProvider,
};

fn env_allowlist() -> Vec<(String, String)> {
    let mut env = Vec::new();
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "SystemDrive",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "CommonProgramFiles",
        "HOMEDRIVE",
        "HOMEPATH",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "OS",
    ] {
        if let Some(value) = std::env::var_os(key) {
            env.push((key.to_owned(), value.to_string_lossy().into_owned()));
        }
    }
    env
}

fn world(data_dir: &Path) -> ExecutionWorld {
    ExecutionWorld::new(Arc::new(WindowsSandboxProvider::with_data_dir(data_dir)))
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

#[test]
fn spawn_streaming_captures_stdout_and_reaps() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let world = world(&temp.path().join("sandbox"));
    let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace);

    let mut child = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/C", "echo", "streamed-hello"]),
            &policy,
            &workspace,
            &env_allowlist(),
        )
        .expect("spawn confined child");
    let mut stdout = String::new();
    child.stdout.read_to_string(&mut stdout).expect("stdout");
    let code = child.wait(Duration::from_secs(10)).expect("wait");

    assert_eq!(code, Some(0));
    assert!(stdout.contains("streamed-hello"), "{stdout:?}");
}

#[test]
fn spawn_streaming_feeds_stdin_and_type_reads_workspace_files() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let world = world(&temp.path().join("sandbox"));
    let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace);

    let mut child = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/V:ON", "/C", "set /P line= & echo !line!"]),
            &policy,
            &workspace,
            &env_allowlist(),
        )
        .expect("spawn stdin child");
    child
        .stdin
        .write_all(b"streamed-line\n")
        .expect("write stdin");
    child.stdin.flush().expect("flush stdin");
    child.stdin.close();
    let mut stdout = String::new();
    child.stdout.read_to_string(&mut stdout).expect("stdout");
    let code = child.wait(Duration::from_secs(10)).expect("wait");
    assert_eq!(code, Some(0));
    assert!(stdout.contains("streamed-line"), "{stdout:?}");

    std::fs::write(workspace.join("input.txt"), b"file-content\n").expect("file");
    let mut child = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/C", "type", "input.txt"]),
            &policy,
            &workspace,
            &env_allowlist(),
        )
        .expect("spawn type child");
    let mut stdout = String::new();
    child.stdout.read_to_string(&mut stdout).expect("stdout");
    let code = child.wait(Duration::from_secs(10)).expect("wait");
    assert_eq!(code, Some(0));
    assert!(stdout.contains("file-content"), "{stdout:?}");
}

#[test]
fn read_only_appcontainer_or_token_runs_cmd() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let world = world(&temp.path().join("sandbox"));
    let policy = SandboxPolicy::new(SandboxMode::ReadOnly, &workspace);

    let mut child = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/C", "echo", "read-only-ok"]),
            &policy,
            &workspace,
            &env_allowlist(),
        )
        .expect("spawn read-only child");
    let mut stdout = String::new();
    child.stdout.read_to_string(&mut stdout).expect("stdout");
    let code = child.wait(Duration::from_secs(10)).expect("wait");
    assert_eq!(code, Some(0));
    assert!(stdout.contains("read-only-ok"), "{stdout:?}");
}

#[test]
fn cwd_outside_workspace_is_rejected_before_spawn() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::create_dir_all(&outside).expect("outside");
    let world = world(&temp.path().join("sandbox"));
    let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace);

    let error = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/C", "echo", "escaped"]),
            &policy,
            &outside,
            &env_allowlist(),
        )
        .expect_err("outside cwd must fail closed");
    assert!(
        matches!(error, SandboxError::PolicyViolation { .. }),
        "{error:?}"
    );
}

#[test]
fn provider_without_streaming_backend_never_spawns() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let marker = workspace.join("spawned-marker");
    let world = ExecutionWorld::new(Arc::new(FakeProvider::workspace_write()));
    let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace);

    let error = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/C", "mkdir", "spawned-marker"]),
            &policy,
            &workspace,
            &env_allowlist(),
        )
        .expect_err("no streaming backend");
    assert!(
        matches!(error, SandboxError::Unavailable { .. }),
        "{error:?}"
    );
    assert!(!marker.exists(), "unavailable provider must not spawn");
}

#[test]
fn danger_full_access_streaming_is_rejected_without_spawn() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let marker = workspace.join("danger-marker");
    let world = world(&temp.path().join("sandbox"));
    let policy = SandboxPolicy::new(SandboxMode::DangerFullAccess, &workspace);

    let error = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/C", "mkdir", "danger-marker"]),
            &policy,
            &workspace,
            &env_allowlist(),
        )
        .expect_err("danger-full-access must not host spawn");
    assert!(
        matches!(error, SandboxError::Unavailable { .. }),
        "{error:?}"
    );
    assert!(!marker.exists(), "danger-full-access must not spawn");
}

#[test]
fn wait_timeout_kills_the_process_tree() {
    let temp = tempdir().expect("tempdir");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let world = world(&temp.path().join("sandbox"));
    let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace);

    let mut child = world
        .spawn_streaming(
            &argv(&["cmd.exe", "/C", "pause"]),
            &policy,
            &workspace,
            &env_allowlist(),
        )
        .expect("spawn sleeping child");
    let started = Instant::now();
    let error = child
        .wait(Duration::from_millis(300))
        .expect_err("must time out");
    assert!(matches!(error, SandboxError::Timeout { .. }), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(
        matches!(child.try_wait(), Ok(Some(_))),
        "timed-out child must be reaped"
    );
}

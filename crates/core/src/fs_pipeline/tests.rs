//! Unit tests for the workspace file pipeline.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs2::FileExt;
use tempfile::TempDir;

use super::*;

fn workspace() -> (TempDir, FilePipeline) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir(&root).unwrap();
    let pipeline = FilePipeline::new(root).unwrap();
    (temp, pipeline)
}

fn write_request(
    path: impl Into<PathBuf>,
    new_text: &str,
    expected: Option<FileVersion>,
) -> WriteRequest {
    WriteRequest {
        path: path.into(),
        new_text: new_text.to_string(),
        expected,
        create: true,
        preserve_bom: true,
        preserve_eol: true,
    }
}

fn assert_no_temp_files(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.contains(".witcode-") || !name.ends_with(".tmp"),
            "temporary file left behind: {name}"
        );
    }
}

#[test]
fn read_write_roundtrip_produces_diff_and_new_version() {
    let (temp, pipeline) = workspace();
    fs::write(temp.path().join("ws/a.txt"), "hello\n").unwrap();

    let snapshot = pipeline.read("a.txt").unwrap();
    assert_eq!(snapshot.text, "hello\n");
    assert!(!snapshot.bom);
    assert_eq!(snapshot.eol, Eol::Lf);
    assert_eq!(pipeline.version("a.txt").unwrap(), snapshot.version);

    let outcome = pipeline
        .write(write_request(
            "a.txt",
            "hello\nworld\n",
            Some(snapshot.version.clone()),
        ))
        .unwrap();

    assert!(outcome.diff.starts_with("--- a/a.txt\n+++ b/a.txt\n"));
    assert!(outcome.diff.contains("@@"));
    assert!(outcome.diff.contains("+world"));
    assert!(outcome.warnings.is_empty());
    assert_ne!(outcome.version, snapshot.version);

    let reread = pipeline.read("a.txt").unwrap();
    assert_eq!(reread.text, "hello\nworld\n");
    assert_eq!(reread.version, outcome.version);
}

#[test]
fn unchanged_write_has_empty_diff() {
    let (temp, pipeline) = workspace();
    fs::write(temp.path().join("ws/a.txt"), "same\n").unwrap();
    let snapshot = pipeline.read("a.txt").unwrap();

    let outcome = pipeline
        .write(write_request(
            "a.txt",
            "same\n",
            Some(snapshot.version.clone()),
        ))
        .unwrap();

    assert!(outcome.diff.is_empty());
    assert!(outcome.warnings.is_empty());
}

#[test]
fn write_without_expected_version_is_rejected_for_existing_file() {
    let (temp, pipeline) = workspace();
    fs::write(temp.path().join("ws/a.txt"), "original\n").unwrap();

    let err = pipeline.write(write_request("a.txt", "changed\n", None));
    match err.unwrap_err() {
        FsError::StaleRead {
            expected: None,
            actual: Some(_),
            ..
        } => {}
        other => panic!("expected StaleRead without expected version, got {other:?}"),
    }

    assert_eq!(
        fs::read_to_string(temp.path().join("ws/a.txt")).unwrap(),
        "original\n"
    );
}

#[test]
fn external_modification_makes_expected_version_stale() {
    let (temp, pipeline) = workspace();
    let path = temp.path().join("ws/a.txt");
    fs::write(&path, "one\n").unwrap();

    let snapshot = pipeline.read("a.txt").unwrap();
    let version_before = snapshot.version.clone();
    fs::write(&path, "one\ntwo\n").unwrap();
    let version_after = pipeline.version("a.txt").unwrap();
    assert_ne!(version_before, version_after);
    assert_ne!(version_before.sha256, version_after.sha256);

    let err = pipeline.write(write_request(
        "a.txt",
        "one\ntwo\nthree\n",
        Some(version_before),
    ));
    match err.unwrap_err() {
        FsError::StaleRead {
            expected: Some(_),
            actual: Some(_),
            ..
        } => {}
        other => panic!("expected StaleRead after external modification, got {other:?}"),
    }

    // Re-reading and retrying succeeds.
    let fresh = pipeline.read("a.txt").unwrap();
    pipeline
        .write(write_request(
            "a.txt",
            "one\ntwo\nthree\n",
            Some(fresh.version),
        ))
        .unwrap();
}

#[test]
fn creates_new_file_without_expected_version() {
    let (temp, pipeline) = workspace();

    let outcome = pipeline
        .write(write_request("new.txt", "a\nb\n", None))
        .unwrap();

    assert!(outcome.diff.starts_with("--- /dev/null\n+++ b/new.txt\n"));
    assert!(outcome.diff.contains("+a"));
    assert!(outcome.diff.contains("+b"));
    assert!(!outcome.version.sha256.is_empty());

    let raw = fs::read(temp.path().join("ws/new.txt")).unwrap();
    assert_eq!(raw, b"a\nb\n");
    let snapshot = pipeline.read("new.txt").unwrap();
    assert!(!snapshot.bom);
    assert_eq!(snapshot.eol, Eol::Lf);
    assert_eq!(snapshot.version, outcome.version);
}

#[test]
fn create_false_rejects_missing_file() {
    let (_temp, pipeline) = workspace();
    let mut request = write_request("missing.txt", "x\n", None);
    request.create = false;

    assert!(matches!(
        pipeline.write(request).unwrap_err(),
        FsError::NotFound { .. }
    ));
}

#[test]
fn preserves_utf8_bom_and_crlf() {
    let (temp, pipeline) = workspace();
    let path = temp.path().join("ws/windows.txt");
    fs::write(&path, b"\xEF\xBB\xBFone\r\ntwo\r\n").unwrap();

    let snapshot = pipeline.read("windows.txt").unwrap();
    assert!(snapshot.bom);
    assert_eq!(snapshot.eol, Eol::Crlf);
    assert_eq!(snapshot.text, "one\ntwo\n");

    let outcome = pipeline
        .write(write_request(
            "windows.txt",
            "one\ntwo\nthree\n",
            Some(snapshot.version),
        ))
        .unwrap();

    let raw = fs::read(&path).unwrap();
    assert!(raw.starts_with(b"\xEF\xBB\xBF"));
    let crlf = raw.windows(2).filter(|pair| *pair == b"\r\n").count();
    let lf = raw.iter().filter(|byte| **byte == b'\n').count();
    assert_eq!(crlf, 3);
    assert_eq!(lf, crlf, "a preserved CRLF file must not contain lone LF");
    assert!(outcome.diff.contains("+three"));

    let reread = pipeline.read("windows.txt").unwrap();
    assert!(reread.bom);
    assert_eq!(reread.eol, Eol::Crlf);
    assert_eq!(reread.text, "one\ntwo\nthree\n");
    assert_eq!(reread.version, outcome.version);
}

#[test]
fn non_preserving_write_strips_bom_and_uses_lf() {
    let (temp, pipeline) = workspace();
    let path = temp.path().join("ws/windows.txt");
    fs::write(&path, b"\xEF\xBB\xBFone\r\ntwo\r\n").unwrap();

    let snapshot = pipeline.read("windows.txt").unwrap();
    let mut request = write_request("windows.txt", "one\ntwo\n", Some(snapshot.version));
    request.preserve_bom = false;
    request.preserve_eol = false;
    pipeline.write(request).unwrap();

    let raw = fs::read(&path).unwrap();
    assert!(!raw.starts_with(b"\xEF\xBB\xBF"));
    assert!(!raw.contains(&b'\r'));

    let reread = pipeline.read("windows.txt").unwrap();
    assert!(!reread.bom);
    assert_eq!(reread.eol, Eol::Lf);
}

#[test]
fn new_files_default_to_no_bom_and_lf() {
    let (temp, pipeline) = workspace();

    // Even with preserve flags enabled, a new file has nothing to preserve;
    // CRLF in the input is normalised to LF.
    pipeline
        .write(write_request("new.txt", "x\r\ny\r\n", None))
        .unwrap();

    let raw = fs::read(temp.path().join("ws/new.txt")).unwrap();
    assert_eq!(raw, b"x\ny\n");
    assert!(!raw.starts_with(b"\xEF\xBB\xBF"));
}

#[test]
fn mixed_eol_produces_a_warning() {
    let (temp, pipeline) = workspace();
    fs::write(temp.path().join("ws/mixed.txt"), b"a\r\nb\n").unwrap();

    let snapshot = pipeline.read("mixed.txt").unwrap();
    assert_eq!(snapshot.text, "a\nb\n");
    let outcome = pipeline
        .write(write_request(
            "mixed.txt",
            "a\nb\nc\n",
            Some(snapshot.version),
        ))
        .unwrap();

    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("mixed line endings")),
        "warnings: {:?}",
        outcome.warnings
    );
}

#[test]
fn external_absolute_path_is_rejected() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "secret\n").unwrap();

    assert!(matches!(
        pipeline.read(&outside).unwrap_err(),
        FsError::ExternalPath { .. }
    ));
    assert!(matches!(
        pipeline.version(&outside).unwrap_err(),
        FsError::ExternalPath { .. }
    ));
    assert!(matches!(
        pipeline
            .write(write_request(outside, "hacked\n", None))
            .unwrap_err(),
        FsError::ExternalPath { .. }
    ));
}

#[test]
fn parent_traversal_is_rejected() {
    let (temp, pipeline) = workspace();
    fs::write(temp.path().join("outside.txt"), "secret\n").unwrap();

    assert!(matches!(
        pipeline.read("../outside.txt").unwrap_err(),
        FsError::ExternalPath { .. }
    ));
    assert!(matches!(
        pipeline
            .write(write_request("../outside.txt", "hacked\n", None))
            .unwrap_err(),
        FsError::ExternalPath { .. }
    ));
    assert!(matches!(
        pipeline
            .write(write_request("../new-outside.txt", "hacked\n", None))
            .unwrap_err(),
        FsError::ExternalPath { .. }
    ));
}

#[test]
fn absolute_path_inside_workspace_is_accepted() {
    let (temp, pipeline) = workspace();
    let path = temp.path().join("ws/a.txt");
    fs::write(&path, "inside\n").unwrap();

    let requested = temp.path().join("ws").join("a.txt");
    let snapshot = pipeline.read(&requested).unwrap();
    assert_eq!(snapshot.text, "inside\n");

    // Canonical paths on Windows carry the verbatim prefix.
    let canonical = fs::canonicalize(&path).unwrap();
    let canonical_snapshot = pipeline.read(&canonical).unwrap();
    assert_eq!(canonical_snapshot.version, snapshot.version);
}

#[cfg(unix)]
#[test]
fn symlink_inside_workspace_is_rejected() {
    use std::os::unix::fs::symlink;

    let (temp, pipeline) = workspace();
    let real = temp.path().join("ws/real.txt");
    fs::write(&real, "real\n").unwrap();
    let link = temp.path().join("ws/link.txt");
    symlink(&real, &link).unwrap();

    assert!(matches!(
        pipeline.read("link.txt").unwrap_err(),
        FsError::Symlink { .. }
    ));
    assert!(matches!(
        pipeline
            .write(write_request("link.txt", "through link\n", None))
            .unwrap_err(),
        FsError::Symlink { .. }
    ));
}

#[cfg(windows)]
#[test]
fn symlink_inside_workspace_is_rejected() {
    use std::os::windows::fs::symlink_file;

    let (temp, pipeline) = workspace();
    let real = temp.path().join("ws/real.txt");
    fs::write(&real, "real\n").unwrap();
    let link = temp.path().join("ws/link.txt");
    if let Err(err) = symlink_file(&real, &link) {
        // Creating symlinks needs Developer Mode or SeCreateSymbolicLink
        // privilege; skip instead of failing the suite.
        eprintln!("skipping Windows symlink test: {err}");
        return;
    }

    assert!(matches!(
        pipeline.read("link.txt").unwrap_err(),
        FsError::Symlink { .. }
    ));
    assert!(matches!(
        pipeline
            .write(write_request("link.txt", "through link\n", None))
            .unwrap_err(),
        FsError::Symlink { .. }
    ));
}

#[cfg(windows)]
#[test]
fn junction_inside_workspace_is_rejected() {
    use std::os::windows::process::CommandExt;

    let (temp, pipeline) = workspace();
    let target = temp.path().join("ws/target");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("file.txt"), "target\n").unwrap();
    let link = temp.path().join("ws/link");
    let command = format!("mklink /J \"{}\" \"{}\"", link.display(), target.display());
    let created = std::process::Command::new("cmd")
        .arg("/C")
        .raw_arg(command)
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !created {
        eprintln!("skipping Windows junction test: mklink /J failed");
        return;
    }

    assert!(matches!(
        pipeline.read("link/file.txt").unwrap_err(),
        FsError::Symlink { .. }
    ));
    assert!(matches!(
        pipeline
            .write(write_request("link/new.txt", "x\n", None))
            .unwrap_err(),
        FsError::Symlink { .. }
    ));
}

#[test]
fn failed_atomic_write_cleans_up_temporary_file() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target-dir");
    fs::create_dir(&target).unwrap();

    // Renaming a file over an existing directory must fail on every platform;
    // the temp file written next to it must be removed.
    let error = super::atomic::atomic_write(&target, b"data");
    assert!(error.is_err());
    assert!(target.is_dir());

    let names: Vec<String> = fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["target-dir".to_string()]);
}

#[cfg(unix)]
#[test]
fn failed_write_leaves_original_intact() {
    use std::os::unix::fs::PermissionsExt;

    let (temp, pipeline) = workspace();
    let root = temp.path().join("ws");
    let path = root.join("a.txt");
    fs::write(&path, "original\n").unwrap();
    let snapshot = pipeline.read("a.txt").unwrap();

    let mut permissions = fs::metadata(&root).unwrap().permissions();
    permissions.set_mode(0o555);
    fs::set_permissions(&root, permissions).unwrap();

    let result = pipeline.write(write_request(
        "a.txt",
        "replacement\n",
        Some(snapshot.version),
    ));

    let mut permissions = fs::metadata(&root).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&root, permissions).unwrap();

    assert!(
        result.is_err(),
        "write into a read-only directory must fail"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "original\n");
    assert_no_temp_files(&root);
}

#[cfg(windows)]
#[test]
fn failed_write_leaves_original_intact() {
    let (temp, pipeline) = workspace();
    let root = temp.path().join("ws");
    let path = root.join("a.txt");
    fs::write(&path, "original\n").unwrap();
    let snapshot = pipeline.read("a.txt").unwrap();

    let original_permissions = fs::metadata(&path).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();

    let result = pipeline.write(write_request(
        "a.txt",
        "replacement\n",
        Some(snapshot.version),
    ));

    fs::set_permissions(&path, original_permissions).unwrap();

    assert!(matches!(result, Err(FsError::Io { .. })));
    assert_eq!(fs::read_to_string(&path).unwrap(), "original\n");
    assert_no_temp_files(&root);
}

#[test]
fn locked_file_rejects_write_until_lock_is_released() {
    let (temp, pipeline) = workspace();
    let path = temp.path().join("ws/a.txt");
    fs::write(&path, "one\n").unwrap();
    let snapshot = pipeline.read("a.txt").unwrap();

    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    lock.try_lock_exclusive().unwrap();

    let result = pipeline.write(write_request(
        "a.txt",
        "two\n",
        Some(snapshot.version.clone()),
    ));
    assert!(matches!(result, Err(FsError::Locked { .. })));

    fs2::FileExt::unlock(&lock).unwrap();
    drop(lock);

    pipeline
        .write(write_request("a.txt", "two\n", Some(snapshot.version)))
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "two\n");
}

#[test]
fn invalid_utf8_is_rejected() {
    let (temp, pipeline) = workspace();
    let path = temp.path().join("ws/binary.bin");
    fs::write(&path, [0xFFu8, 0xFE, 0x00]).unwrap();

    assert!(matches!(
        pipeline.read("binary.bin").unwrap_err(),
        FsError::InvalidUtf8 { .. }
    ));

    // The raw version is still computable, but decoding for a write fails.
    let version = pipeline.version("binary.bin").unwrap();
    assert!(matches!(
        pipeline
            .write(write_request("binary.bin", "text\n", Some(version)))
            .unwrap_err(),
        FsError::InvalidUtf8 { .. }
    ));
}

#[test]
fn directories_are_not_files() {
    let (temp, pipeline) = workspace();
    fs::create_dir(temp.path().join("ws/dir")).unwrap();

    assert!(matches!(
        pipeline.read("dir").unwrap_err(),
        FsError::NotAFile { .. }
    ));
    assert!(matches!(
        pipeline.version("dir").unwrap_err(),
        FsError::NotAFile { .. }
    ));
    assert!(matches!(
        pipeline
            .write(write_request("dir", "x\n", None))
            .unwrap_err(),
        FsError::NotAFile { .. }
    ));
}

#[test]
fn diagnostics_hook_adds_warnings() {
    struct FixedDiagnostics;

    impl Diagnostics for FixedDiagnostics {
        fn diagnose(&self, path: &Path, text: &str, _version: &FileVersion) -> Vec<String> {
            vec![format!(
                "checked {} ({} bytes)",
                path.file_name().unwrap().to_string_lossy(),
                text.len()
            )]
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir(&root).unwrap();
    let pipeline = FilePipeline::with_diagnostics(root, Arc::new(FixedDiagnostics)).unwrap();

    let outcome = pipeline
        .write(write_request("new.txt", "abc\n", None))
        .unwrap();
    assert_eq!(
        outcome.warnings,
        vec!["checked new.txt (4 bytes)".to_string()]
    );
}

struct RecordingGate {
    allow: bool,
    seen: std::sync::Mutex<Vec<WriteIntent>>,
}

impl RecordingGate {
    fn new(allow: bool) -> Self {
        Self {
            allow,
            seen: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn intents(&self) -> Vec<WriteIntent> {
        self.seen.lock().unwrap().clone()
    }
}

impl ExternalWriteGate for RecordingGate {
    fn authorize(&self, intent: &WriteIntent) -> Result<(), FsError> {
        self.seen.lock().unwrap().push(intent.clone());
        if self.allow {
            Ok(())
        } else {
            Err(FsError::ExternalWriteRejected {
                path: intent.paths[0].clone(),
                reason: "test denial".to_owned(),
            })
        }
    }
}

#[test]
fn external_write_without_gate_is_denied_before_any_file_operation() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    let request = write_request(&outside, "secret\n", None);

    let error = pipeline
        .write_with_intent(request, "call-1", None)
        .unwrap_err();
    assert!(matches!(error, FsError::ExternalWriteDenied { .. }));
    assert!(!outside.exists());
    assert_no_temp_files(temp.path());
}

#[test]
fn external_write_gate_receives_intent_and_can_allow() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    let gate = RecordingGate::new(true);
    let request = write_request(&outside, "approved\n", None);

    let outcome = pipeline
        .write_with_intent(request, "call-1", Some(&gate))
        .unwrap();

    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "approved\n");
    assert!(outcome.diff.contains("+approved"));
    let intents = gate.intents();
    assert_eq!(intents.len(), 1);
    assert_eq!(intents[0].call_id, "call-1");
    assert!(intents[0].external);
    assert_eq!(intents[0].new_bytes, "approved\n".len() as u64);
    assert_eq!(intents[0].paths, vec![outside.canonicalize().unwrap()]);
}

#[test]
fn external_write_gate_rejection_leaves_existing_file_untouched() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "original\n").unwrap();
    let meta = std::fs::metadata(&outside).unwrap();
    let gate = RecordingGate::new(false);
    let request = write_request(
        &outside,
        "changed\n",
        Some(FileVersion {
            mtime_ms: 0,
            size: meta.len(),
            sha256: "irrelevant-because-gate-runs-first".to_owned(),
        }),
    );

    let error = pipeline
        .write_with_intent(request, "call-2", Some(&gate))
        .unwrap_err();
    assert!(matches!(error, FsError::ExternalWriteRejected { .. }));
    assert_eq!(fs::read_to_string(&outside).unwrap(), "original\n");
    assert_eq!(gate.intents().len(), 1);
    assert_no_temp_files(temp.path());
}

#[test]
fn protected_external_paths_are_rejected_even_with_an_approving_gate() {
    let (temp, pipeline) = workspace();
    let gate = RecordingGate::new(true);

    for relative in [".git/config", "AGENTS.md", "approval.json"] {
        let target = temp.path().join("outside").join(relative);
        let error = pipeline
            .write_with_intent(
                write_request(&target, "hacked\n", None),
                "call-protected",
                Some(&gate),
            )
            .unwrap_err();
        assert!(
            matches!(error, FsError::ProtectedPath { .. }),
            "{relative}: {error:?}"
        );
        assert!(!target.exists(), "{relative} must not be created");
    }
    assert!(gate.intents().is_empty(), "gate must not be consulted");
}

#[test]
fn protected_workspace_paths_are_rejected_before_hooks_and_gates() {
    struct PanicHook;
    impl WriteIntentHook for PanicHook {
        fn before_write(&self, _intent: &WriteIntent) -> Result<(), FsError> {
            panic!("intent hook must not see protected paths");
        }
    }

    let (temp, pipeline) = workspace();
    let gate = RecordingGate::new(true);
    let pipeline = pipeline.with_intent_hook(Arc::new(PanicHook));

    for relative in [
        ".git/config",
        "AGENTS.md",
        "approval.json",
        ".vscode/settings.json",
    ] {
        let error = pipeline
            .write_with_intent(
                write_request(relative, "hacked\n", None),
                "call-internal-protected",
                Some(&gate),
            )
            .unwrap_err();
        assert!(
            matches!(error, FsError::ProtectedPath { .. }),
            "{relative}: {error:?}"
        );
        assert!(!temp.path().join("ws").join(relative).exists());
    }
    assert!(gate.intents().is_empty());
}

#[test]
fn intent_hook_runs_for_internal_writes_and_can_abort() {
    struct DenyHook;
    impl WriteIntentHook for DenyHook {
        fn before_write(&self, intent: &WriteIntent) -> Result<(), FsError> {
            assert!(!intent.external);
            Err(FsError::ExternalWriteRejected {
                path: intent.paths[0].clone(),
                reason: "hook rejected".to_owned(),
            })
        }
    }

    let (temp, pipeline) = workspace();
    let pipeline = pipeline.with_intent_hook(Arc::new(DenyHook));
    let error = pipeline
        .write_with_intent(write_request("internal.txt", "x\n", None), "call-3", None)
        .unwrap_err();
    assert!(matches!(error, FsError::ExternalWriteRejected { .. }));
    assert!(!temp.path().join("ws/internal.txt").exists());
}

#[test]
fn relative_escape_is_external_and_requires_a_gate() {
    let (temp, pipeline) = workspace();
    let gate = RecordingGate::new(true);

    let error = pipeline
        .write_with_intent(write_request("../escape.txt", "x\n", None), "call-4", None)
        .unwrap_err();
    assert!(matches!(error, FsError::ExternalWriteDenied { .. }));

    pipeline
        .write_with_intent(
            write_request("../escape.txt", "x\n", None),
            "call-4",
            Some(&gate),
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(temp.path().join("escape.txt")).unwrap(),
        "x\n"
    );
}

#[cfg(unix)]
#[test]
fn external_write_through_symlink_is_rejected_before_the_gate() {
    use std::os::unix::fs::symlink;

    let (temp, pipeline) = workspace();
    let real = temp.path().join("real.txt");
    fs::write(&real, "real\n").unwrap();
    let link = temp.path().join("link.txt");
    symlink(&real, &link).unwrap();
    let gate = RecordingGate::new(true);

    let error = pipeline
        .write_with_intent(write_request(&link, "x\n", None), "call-5", Some(&gate))
        .unwrap_err();
    assert!(matches!(error, FsError::Symlink { .. }));
    assert_eq!(fs::read_to_string(&real).unwrap(), "real\n");
    assert!(gate.intents().is_empty());
}

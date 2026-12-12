//! P10 external-write gate / write-intent security tests.
//!
//! Contract: `data/decisions/0010-p10-sandbox-contract.md` §5 and
//! `data/SPEC-v2.md` §7.
//!
//! These tests drive the public write path only:
//! [`FilePipeline::write_with_intent`], [`ExternalWriteGate`],
//! [`ApprovalExternalWriteGate`], [`WriteIntentHook`]. They assert fail-closed
//! behavior: no approval means no write, approval is scoped to one intent, and
//! protected paths are never writable even with an approving gate.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use witcode_core::approval::audit::MemoryAuditSink;
use witcode_core::approval::service::ApprovalService;
use witcode_core::approval::types::{
    AnswererResponse, ApprovalAnswerer, ApprovalDecision, ApprovalPolicy, ApprovalRequest,
};
use witcode_core::fs_pipeline::{
    ApprovalExternalWriteGate, FilePipeline, FsError, WriteIntent, WriteIntentHook, WriteRequest,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn workspace() -> (tempfile::TempDir, FilePipeline) {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir(&root).unwrap();
    let pipeline = FilePipeline::new(&root).unwrap();
    (temp, pipeline)
}

fn request(path: impl Into<PathBuf>, text: &str, create: bool) -> WriteRequest {
    WriteRequest {
        path: path.into(),
        new_text: text.to_owned(),
        expected: None,
        create,
        preserve_bom: true,
        preserve_eol: true,
    }
}

/// Answerer that returns a fixed response and counts consultations.
struct FixedAnswerer {
    id: &'static str,
    response: AnswererResponse,
    calls: Arc<AtomicUsize>,
}

impl FixedAnswerer {
    fn new(response: AnswererResponse) -> (Arc<Self>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Arc::new(Self {
                id: "p10-write-gate-answerer",
                response,
                calls: calls.clone(),
            }),
            calls,
        )
    }
}

impl ApprovalAnswerer for FixedAnswerer {
    fn id(&self) -> &str {
        self.id
    }

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.response.clone()
    }
}

/// Approves only the first request, denies everything after it.
struct ApproveOnceAnswerer {
    calls: Arc<AtomicUsize>,
}

impl ApprovalAnswerer for ApproveOnceAnswerer {
    fn id(&self) -> &str {
        "p10-write-gate-approve-once"
    }

    fn answer(&self, _request: &ApprovalRequest, _deadline_ms: u64) -> AnswererResponse {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            AnswererResponse::Decision(ApprovalDecision::Approved)
        } else {
            AnswererResponse::Decision(ApprovalDecision::Denied {
                rejection: "only the approved path is allowed".to_owned(),
            })
        }
    }
}

fn service_with(
    answerer: Arc<dyn ApprovalAnswerer>,
) -> (Arc<ApprovalService>, Arc<MemoryAuditSink>) {
    let audit = Arc::new(MemoryAuditSink::new());
    let service = Arc::new(ApprovalService::with_answerers(
        ApprovalPolicy::default(),
        vec![answerer],
        audit.clone(),
    ));
    (service, audit)
}

fn approving_service() -> (Arc<ApprovalService>, Arc<MemoryAuditSink>, Arc<AtomicUsize>) {
    let (answerer, calls) =
        FixedAnswerer::new(AnswererResponse::Decision(ApprovalDecision::Approved));
    let (service, audit) = service_with(answerer);
    (service, audit, calls)
}

fn directory_entries(path: &Path) -> Vec<String> {
    let mut entries: Vec<String> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    entries
}

// ---------------------------------------------------------------------------
// Fail-closed defaults
// ---------------------------------------------------------------------------

#[test]
fn external_write_without_gate_is_denied_before_any_file_operation() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");

    let error = pipeline
        .write_with_intent(request(&outside, "escaped\n", true), "call-1", None)
        .unwrap_err();

    assert!(
        matches!(error, FsError::ExternalWriteDenied { .. }),
        "expected ExternalWriteDenied, got {error:?}"
    );
    assert!(!outside.exists());
    assert_eq!(directory_entries(temp.path()), vec!["ws".to_owned()]);
}

#[test]
fn external_write_without_an_answerer_is_rejected() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    let audit = Arc::new(MemoryAuditSink::new());
    let service = Arc::new(ApprovalService::new(ApprovalPolicy::default(), audit));
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");

    let error = pipeline
        .write_with_intent(
            request(&outside, "no answerer\n", true),
            "call-2",
            Some(&gate),
        )
        .unwrap_err();

    assert!(
        matches!(error, FsError::ExternalWriteRejected { .. }),
        "expected ExternalWriteRejected, got {error:?}"
    );
    assert!(!outside.exists());
}

// ---------------------------------------------------------------------------
// Approval scoping
// ---------------------------------------------------------------------------

#[test]
fn approved_external_write_succeeds_and_is_audited() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    let (service, audit, calls) = approving_service();
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");

    let outcome = pipeline
        .write_with_intent(request(&outside, "approved\n", true), "call-3", Some(&gate))
        .unwrap();

    assert_eq!(fs::read_to_string(&outside).unwrap(), "approved\n");
    assert!(outcome.diff.contains("+approved"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let events = audit.events();
    assert_eq!(events.len(), 2, "asked+decided audit pair expected");
}

#[test]
fn approval_is_scoped_to_one_write_not_a_path_wide_grant() {
    let (temp, pipeline) = workspace();
    let first = temp.path().join("first.txt");
    let second = temp.path().join("second.txt");
    let calls = Arc::new(AtomicUsize::new(0));
    let (service, _audit) = service_with(Arc::new(ApproveOnceAnswerer {
        calls: calls.clone(),
    }));
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");

    pipeline
        .write_with_intent(request(&first, "first\n", true), "call-4", Some(&gate))
        .unwrap();
    let error = pipeline
        .write_with_intent(request(&second, "second\n", true), "call-4", Some(&gate))
        .unwrap_err();

    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(fs::read_to_string(&first).unwrap(), "first\n");
    assert!(
        matches!(error, FsError::ExternalWriteRejected { .. }),
        "second write must be rejected, got {error:?}"
    );
    assert!(!second.exists());
}

#[test]
fn rejected_approval_leaves_an_existing_external_file_untouched() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "original\n").unwrap();
    let (answerer, calls) =
        FixedAnswerer::new(AnswererResponse::Decision(ApprovalDecision::Denied {
            rejection: "not this file".to_owned(),
        }));
    let (service, _audit) = service_with(answerer);
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");

    let error = pipeline
        .write_with_intent(request(&outside, "changed\n", false), "call-5", Some(&gate))
        .unwrap_err();

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        matches!(error, FsError::ExternalWriteRejected { .. }),
        "expected ExternalWriteRejected, got {error:?}"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "original\n");
    assert_eq!(directory_entries(temp.path()), vec!["outside.txt", "ws"]);
}

// ---------------------------------------------------------------------------
// Protected paths: approval must never widen access
// ---------------------------------------------------------------------------

#[test]
fn protected_external_paths_are_rejected_before_approval() {
    let (temp, pipeline) = workspace();
    let (service, _audit, calls) = approving_service();
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");
    let outside = temp.path().join("outside");

    for relative in [".git/config", "AGENTS.md", "approval.json"] {
        let target = outside.join(relative);
        let error = pipeline
            .write_with_intent(
                request(&target, "hacked\n", true),
                "call-protected",
                Some(&gate),
            )
            .unwrap_err();
        assert!(
            matches!(error, FsError::ProtectedPath { .. }),
            "{relative}: expected ProtectedPath, got {error:?}"
        );
        assert!(!target.exists(), "{relative} must not be created");
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "approval must not be consulted for protected paths"
    );
}

#[test]
fn protected_workspace_paths_are_rejected_before_approval() {
    let (temp, pipeline) = workspace();
    let (service, _audit, calls) = approving_service();
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");

    for relative in [".git/config", "AGENTS.md"] {
        let target = temp.path().join("ws").join(relative);
        let error = pipeline
            .write_with_intent(
                request(&target, "hacked\n", true),
                "call-internal-protected",
                Some(&gate),
            )
            .unwrap_err();
        assert!(
            matches!(error, FsError::ProtectedPath { .. }),
            "{relative}: expected ProtectedPath, got {error:?}"
        );
        assert!(!target.exists(), "{relative} must not be created");
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "approval must not be consulted for protected paths"
    );
}

// ---------------------------------------------------------------------------
// Write intent recording and atomic failure
// ---------------------------------------------------------------------------

struct RecordingHook {
    seen: Mutex<Vec<WriteIntent>>,
    observed_target_exists: Mutex<Vec<bool>>,
}

impl RecordingHook {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            observed_target_exists: Mutex::new(Vec::new()),
        })
    }

    fn intents(&self) -> Vec<WriteIntent> {
        self.seen.lock().unwrap().clone()
    }

    fn observed_exists(&self) -> Vec<bool> {
        self.observed_target_exists.lock().unwrap().clone()
    }
}

impl WriteIntentHook for RecordingHook {
    fn before_write(&self, intent: &WriteIntent) -> Result<(), FsError> {
        let exists = intent.paths.iter().all(|path| path.exists());
        self.seen.lock().unwrap().push(intent.clone());
        self.observed_target_exists.lock().unwrap().push(exists);
        Ok(())
    }
}

#[test]
fn intent_is_recorded_before_the_external_file_is_created() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    let hook = RecordingHook::new();
    let (service, _audit, _calls) = approving_service();
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");
    let pipeline = pipeline.with_intent_hook(hook.clone());

    pipeline
        .write_with_intent(
            request(&outside, "intent-first\n", true),
            "call-6",
            Some(&gate),
        )
        .unwrap();

    let intents = hook.intents();
    assert_eq!(intents.len(), 1);
    assert_eq!(intents[0].call_id, "call-6");
    assert!(intents[0].external);
    assert_eq!(intents[0].new_bytes, "intent-first\n".len() as u64);
    assert_eq!(
        intents[0].paths,
        vec![outside.canonicalize().unwrap()],
        "intent must carry the canonical target"
    );
    assert_eq!(
        hook.observed_exists(),
        vec![false],
        "intent must run before the target exists"
    );
    assert!(outside.exists());
}

#[test]
fn failed_write_keeps_the_intent_but_leaves_no_partial_file() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "original\n").unwrap();

    let hook = RecordingHook::new();
    let (service, _audit, _calls) = approving_service();
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");
    let pipeline = pipeline.with_intent_hook(hook.clone());

    // The gate approves, but the expected version is absent for an existing
    // file, so the locked write must fail without touching the file.
    let error = pipeline
        .write_with_intent(
            request(&outside, "replacement\n", false),
            "call-7",
            Some(&gate),
        )
        .unwrap_err();

    assert!(
        matches!(error, FsError::StaleRead { .. }),
        "expected StaleRead, got {error:?}"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "original\n");
    assert_eq!(hook.intents().len(), 1, "intent is recorded before failure");
    assert_eq!(
        directory_entries(temp.path()),
        vec!["outside.txt", "ws"],
        "no temporary/partial file may remain"
    );
}

#[test]
fn intent_hook_failure_aborts_before_gate_and_write() {
    struct DenyHook;
    impl WriteIntentHook for DenyHook {
        fn before_write(&self, _intent: &WriteIntent) -> Result<(), FsError> {
            Err(FsError::ExternalWriteRejected {
                path: PathBuf::from("hook-denied"),
                reason: "intent recording failed".to_owned(),
            })
        }
    }

    let (temp, pipeline) = workspace();
    let outside = temp.path().join("outside.txt");
    let (service, _audit, calls) = approving_service();
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");
    let pipeline = pipeline.with_intent_hook(Arc::new(DenyHook));

    let error = pipeline
        .write_with_intent(request(&outside, "x\n", true), "call-8", Some(&gate))
        .unwrap_err();

    assert!(matches!(error, FsError::ExternalWriteRejected { .. }));
    assert_eq!(calls.load(Ordering::SeqCst), 0, "hook runs before approval");
    assert!(!outside.exists());
}

#[test]
fn parent_traversal_and_absolute_paths_are_external_and_gated() {
    let (temp, pipeline) = workspace();
    let outside = temp.path().join("escape.txt");
    let (service, _audit, calls) = approving_service();
    let gate = ApprovalExternalWriteGate::new(service, "agent-1");

    for path in [PathBuf::from("../escape.txt"), outside.clone()] {
        let denied = pipeline
            .write_with_intent(request(&path, "x\n", true), "call-9", None)
            .unwrap_err();
        assert!(
            matches!(denied, FsError::ExternalWriteDenied { .. }),
            "{} must be gated: {denied:?}",
            path.display()
        );
    }

    pipeline
        .write_with_intent(
            request("../escape.txt", "escape-approved\n", true),
            "call-9",
            Some(&gate),
        )
        .unwrap();
    assert_eq!(fs::read_to_string(&outside).unwrap(), "escape-approved\n");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

//! Write intents and the external-directory approval gate (P10).
//!
//! Contract: `data/decisions/0010-p10-sandbox-contract.md` §5.
//!
//! The pipeline remains the only write path. Before a write it builds a
//! [`WriteIntent`] and passes it to an optional [`WriteIntentHook`] (used by the
//! host to record/audit the intent). When the target resolves outside the
//! workspace it additionally requires an [`ExternalWriteGate`]; without one the
//! write is rejected before any file or temporary file is touched.
//!
//! Protected paths (`.git`, `.vscode`, `AGENTS.md`, approval/rule/plugin
//! configuration) are rejected before the gate is consulted, so an approval can
//! never widen access to them.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::error::FsError;
use crate::approval::grants::PROTECTED_PATH_COMPONENTS;
use crate::approval::service::ApprovalService;
use crate::approval::types::{
    ApprovalContext, ApprovalDecision, ApprovalOutcome, ApprovalRequest, ApprovalSubject,
    Capability,
};

/// A write the tool layer is about to perform.
///
/// `new_bytes` is the size of the logical UTF-8 payload that will be written
/// (BOM/EOL expansion is not included). `external` is computed by the pipeline
/// from the resolved target, not trusted from the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteIntent {
    /// Provider/tool call id used for approval correlation.
    pub call_id: String,
    /// Resolved target paths (one per write).
    pub paths: Vec<PathBuf>,
    /// Size of the pending logical payload in bytes.
    pub new_bytes: u64,
    /// True when at least one target lies outside the workspace root.
    pub external: bool,
}

impl WriteIntent {
    /// Builds an intent for one resolved target.
    pub fn new(call_id: impl Into<String>, path: impl Into<PathBuf>, new_bytes: u64) -> Self {
        Self {
            call_id: call_id.into(),
            paths: vec![path.into()],
            new_bytes,
            external: false,
        }
    }

    /// Marks the intent as targeting a path outside the workspace.
    pub fn with_external(mut self, external: bool) -> Self {
        self.external = external;
        self
    }
}

/// Pre-write callback used to record or gate every write (not only external
/// ones). Returning an error aborts the write before locking or creating files.
pub trait WriteIntentHook: Send + Sync {
    /// Inspects the intent. `Ok(())` continues; any error is returned to the
    /// caller and no filesystem mutation occurs.
    fn before_write(&self, intent: &WriteIntent) -> Result<(), FsError>;
}

/// Authorization hook for writes outside the workspace root.
///
/// Hosts inject the approval service here (or a test double). The pipeline
/// never falls back to the host for an external write: no gate means rejection.
pub trait ExternalWriteGate: Send + Sync {
    /// Authorizes exactly the paths/payload in `intent`.
    ///
    /// `Ok(())` authorizes this one write; any error rejects it.
    fn authorize(&self, intent: &WriteIntent) -> Result<(), FsError>;
}

/// [`ExternalWriteGate`] backed by the P9 [`ApprovalService`].
///
/// Each external write becomes an `always_ask` `FsWrite` tool-call approval
/// bound to the intent's call id and path summary. Only `AllowedOnce` permits
/// the write; rejection, cancellation, unavailability and audit failures all
/// fail closed.
pub struct ApprovalExternalWriteGate {
    service: Arc<ApprovalService>,
    agent_id: String,
    tool_name: String,
    context: ApprovalContext,
}

impl ApprovalExternalWriteGate {
    /// Creates a gate for `agent_id` using an interactive desktop context.
    pub fn new(service: Arc<ApprovalService>, agent_id: impl Into<String>) -> Self {
        Self {
            service,
            agent_id: agent_id.into(),
            tool_name: "external_write".to_owned(),
            context: ApprovalContext::interactive(),
        }
    }

    /// Overrides the per-evaluation approval context (for example headless).
    pub fn with_context(mut self, context: ApprovalContext) -> Self {
        self.context = context;
        self
    }

    /// Overrides the tool name shown in the approval subject.
    pub fn with_tool_name(mut self, tool_name: impl Into<String>) -> Self {
        self.tool_name = tool_name.into();
        self
    }

    fn request(&self, intent: &WriteIntent) -> ApprovalRequest {
        let paths: Vec<String> = intent
            .paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let summary = json!({
            "paths": paths,
            "new_bytes": intent.new_bytes,
            "external": true,
        })
        .to_string();
        let subject = ApprovalSubject::ToolCall {
            call_id: intent.call_id.clone(),
            tool_name: self.tool_name.clone(),
            args_summary: summary,
        };
        ApprovalRequest::new(
            self.agent_id.clone(),
            intent.call_id.clone(),
            subject,
            "write outside workspace",
        )
        .with_always_ask()
        .with_capability(Capability::FsWrite)
        .with_read_only(false)
    }
}

impl ExternalWriteGate for ApprovalExternalWriteGate {
    fn authorize(&self, intent: &WriteIntent) -> Result<(), FsError> {
        let request = self.request(intent);
        let result = self.service.evaluate(&request, &self.context, &[]);
        match result.outcome {
            ApprovalOutcome::AllowedOnce => Ok(()),
            ApprovalOutcome::Rejected => {
                let reason = match result.decision {
                    Some(ApprovalDecision::Denied { rejection }) => rejection,
                    _ => "external write was rejected by approval".to_owned(),
                };
                Err(FsError::ExternalWriteRejected {
                    path: primary_path(intent),
                    reason,
                })
            }
            ApprovalOutcome::Cancelled => Err(FsError::ExternalWriteRejected {
                path: primary_path(intent),
                reason: "external write approval was cancelled".to_owned(),
            }),
            ApprovalOutcome::Unavailable => Err(FsError::ExternalWriteRejected {
                path: primary_path(intent),
                reason: "external write approval is unavailable".to_owned(),
            }),
        }
    }
}

/// Host-provided hook that records intents with the P9 audit sink.
///
/// The hook is deliberately log-only: approval decisions remain owned by
/// [`ExternalWriteGate`], so a recording failure can fail closed without
/// accidentally authorizing anything.
pub struct RecordingIntentHook<F> {
    record: F,
}

impl<F> RecordingIntentHook<F>
where
    F: Fn(&WriteIntent) -> Result<(), FsError> + Send + Sync,
{
    /// Creates a recording hook from a closure.
    pub fn new(record: F) -> Self {
        Self { record }
    }
}

impl<F> WriteIntentHook for RecordingIntentHook<F>
where
    F: Fn(&WriteIntent) -> Result<(), FsError> + Send + Sync,
{
    fn before_write(&self, intent: &WriteIntent) -> Result<(), FsError> {
        (self.record)(intent)
    }
}

/// True when any component of `path` is on the protected-path list.
///
/// Matching is ASCII case-insensitive on every platform so a `.GIT` directory
/// cannot slip past the check on case-insensitive filesystems.
pub fn protected_path_component(path: &std::path::Path) -> Option<String> {
    for component in path.components() {
        let std::path::Component::Normal(name) = component else {
            continue;
        };
        let name = name.to_string_lossy();
        let lower = name.to_ascii_lowercase();
        if PROTECTED_PATH_COMPONENTS.contains(&lower.as_str()) {
            return Some(name.into_owned());
        }
    }
    None
}

fn primary_path(intent: &WriteIntent) -> PathBuf {
    intent
        .paths
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("<unknown>"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn protected_components_are_case_insensitive() {
        assert_eq!(
            protected_path_component(Path::new("/tmp/AGENTS.md")).as_deref(),
            Some("AGENTS.md")
        );
        assert_eq!(
            protected_path_component(Path::new("/tmp/.GIT/config")).as_deref(),
            Some(".GIT")
        );
        assert!(protected_path_component(Path::new("/tmp/notes.md")).is_none());
    }

    #[test]
    fn intent_marks_external() {
        let intent = WriteIntent::new("call-1", "/tmp/a.txt", 4).with_external(true);
        assert!(intent.external);
        assert_eq!(intent.paths, vec![PathBuf::from("/tmp/a.txt")]);
        assert_eq!(intent.new_bytes, 4);
    }
}

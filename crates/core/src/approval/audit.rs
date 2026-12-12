//! Approval audit events and sinks (decision 0009 §6).
//!
//! Audit is fail-closed: a sink that rejects or panics on a write makes the
//! requesting call `Rejected`; no tool may execute without an audit record.
//! Events carry only ids, hashes, outcomes and rule references — never command
//! text, file contents, secrets or absolute paths.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

use thiserror::Error;

use serde::{Deserialize, Serialize};

pub use super::types::ApprovalAuditEvent;
use super::types::RuleRef;

/// Diagnostics for an answerer that panicked or returned an invalid value.
///
/// Decision 0009 §1/§4 requires an `approval/invalid-answer` trail. The
/// `ApprovalAuditEvent` contract intentionally carries no free-form text, so
/// this record is a separate, equally log-safe event that only names the
/// answerer and a bounded reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidAnswerRecord {
    /// Request being answered.
    pub correlation_id: String,
    /// Id of the answerer that misbehaved.
    pub answerer_id: String,
    /// Short, non-sensitive reason (for example `panicked`).
    pub reason: String,
}

/// Record for an exec-policy rule accepted through an amendment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleAddedRecord {
    /// Request whose approval added the rule.
    pub correlation_id: String,
    /// Audit-safe reference to the new rule.
    pub rule: RuleRef,
}

/// Audit sink failures.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AuditError {
    /// The sink rejected the event (disk full, closed log, validation failure).
    #[error("audit sink rejected the event: {0}")]
    Rejected(String),
    /// The sink is unavailable or panicked.
    #[error("audit sink is unavailable")]
    Unavailable,
}

/// Destination for `approval/asked` and `approval/decided` events.
///
/// Implementations must be synchronous and should not block on interactive
/// work; the approval service never holds its pending/policy locks while
/// calling a sink.
pub trait AuditSink: Send + Sync {
    /// Appends one audit event. Any error rejects the pending approval.
    fn write(&self, event: &ApprovalAuditEvent) -> Result<(), AuditError>;

    /// Records an invalid answerer response (`approval/invalid-answer`).
    ///
    /// The default is a no-op so existing sinks can adopt the extra trail
    /// later; the invalid answer itself already fails closed to
    /// `Unavailable`.
    fn write_invalid_answer(&self, record: &InvalidAnswerRecord) -> Result<(), AuditError> {
        let _ = record;
        Ok(())
    }

    /// Records an accepted exec-policy amendment (`approval/rule-added`).
    ///
    /// The default is a no-op; stores that replay rules should persist it.
    fn write_rule_added(&self, record: &RuleAddedRecord) -> Result<(), AuditError> {
        let _ = record;
        Ok(())
    }
}

/// In-memory sink used by tests and headless embeddings.
#[derive(Debug, Default)]
pub struct MemoryAuditSink {
    events: Mutex<Vec<ApprovalAuditEvent>>,
    invalid_answers: Mutex<Vec<InvalidAnswerRecord>>,
    rule_added: Mutex<Vec<RuleAddedRecord>>,
}

impl MemoryAuditSink {
    /// Creates an empty sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// Copies the events written so far.
    pub fn events(&self) -> Vec<ApprovalAuditEvent> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Number of written events.
    pub fn len(&self) -> usize {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Whether no event has been written.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drops all recorded events.
    pub fn clear(&self) {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.invalid_answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.rule_added
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    /// Copies the invalid-answer records written so far.
    pub fn invalid_answers(&self) -> Vec<InvalidAnswerRecord> {
        self.invalid_answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Copies the accepted-rule records written so far.
    pub fn rules_added(&self) -> Vec<RuleAddedRecord> {
        self.rule_added
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl AuditSink for MemoryAuditSink {
    fn write(&self, event: &ApprovalAuditEvent) -> Result<(), AuditError> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event.clone());
        Ok(())
    }

    fn write_invalid_answer(&self, record: &InvalidAnswerRecord) -> Result<(), AuditError> {
        self.invalid_answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(record.clone());
        Ok(())
    }

    fn write_rule_added(&self, record: &RuleAddedRecord) -> Result<(), AuditError> {
        self.rule_added
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(record.clone());
        Ok(())
    }
}

/// Calls `sink.write_rule_added` and converts a panic to `Unavailable`.
pub(crate) fn write_rule_added_checked(
    sink: &dyn AuditSink,
    record: &RuleAddedRecord,
) -> Result<(), AuditError> {
    match catch_unwind(AssertUnwindSafe(|| sink.write_rule_added(record))) {
        Ok(result) => result,
        Err(_) => Err(AuditError::Unavailable),
    }
}

/// Calls `sink.write_invalid_answer` and converts a panic to `Unavailable`.
pub(crate) fn write_invalid_checked(
    sink: &dyn AuditSink,
    record: &InvalidAnswerRecord,
) -> Result<(), AuditError> {
    match catch_unwind(AssertUnwindSafe(|| sink.write_invalid_answer(record))) {
        Ok(result) => result,
        Err(_) => Err(AuditError::Unavailable),
    }
}

/// Calls `sink.write` and converts a panic into [`AuditError::Unavailable`].
pub(crate) fn write_checked(
    sink: &dyn AuditSink,
    event: &ApprovalAuditEvent,
) -> Result<(), AuditError> {
    match catch_unwind(AssertUnwindSafe(|| sink.write(event))) {
        Ok(result) => result,
        Err(_) => Err(AuditError::Unavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::{ApprovalRequest, ApprovalSubject};
    use super::*;

    fn event() -> ApprovalAuditEvent {
        let request = ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::Command {
                argv: vec!["echo".to_owned(), "secret".to_owned()],
                cwd: "C:/ws".to_owned(),
                call_id: None,
            },
            "reason",
        );
        ApprovalAuditEvent::asked(&request)
    }

    #[test]
    fn memory_sink_records_events_in_order() {
        let sink = MemoryAuditSink::new();
        assert!(sink.is_empty());
        let event = event();
        sink.write(&event).unwrap();
        sink.write(&event).unwrap();
        assert_eq!(sink.len(), 2);
        assert_eq!(sink.events()[0], event);
        sink.clear();
        assert!(sink.is_empty());
    }

    #[test]
    fn panicking_sink_is_reported_as_unavailable() {
        struct PanicSink;
        impl AuditSink for PanicSink {
            fn write(&self, _event: &ApprovalAuditEvent) -> Result<(), AuditError> {
                panic!("boom");
            }
        }
        assert_eq!(
            write_checked(&PanicSink, &event()),
            Err(AuditError::Unavailable)
        );
    }
}

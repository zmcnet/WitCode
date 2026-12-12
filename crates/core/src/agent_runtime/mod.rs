//! External agent runtimes: declarative descriptors, state arbitration,
//! screen manifests and resumable session metadata (decision 0018 §1–§3).
//!
//! P16-A is pure data and logic. Nothing in this module spawns a process,
//! opens a PTY, writes to a terminal or sends text; the host wires launch,
//! approval and PTY I/O in the next slice.

pub mod descriptor;
pub mod error;
pub mod osc;
pub mod screen;
pub mod session;
pub mod state;

pub use descriptor::{
    detect, validate_descriptor, AgentRuntimeDescriptor, DetectSpec, LaunchSpec, ResumeKind,
    ResumeSpec, RuntimeCapabilities, TranscriptFormat, TranscriptLocate, TranscriptSpec,
    SESSION_REF_PLACEHOLDER,
};
pub use error::{RuntimeDiagnostic, RuntimeValidationError};
pub use osc::{
    parse_osc_signal, strip_osc_sequences, OSC_BEL, OSC_INTRODUCER, OSC_ST, WITCODE_OSC_CODE,
    WITCODE_OSC_PREFIX,
};
pub use screen::{CompiledScreenManifest, ScreenManifest, ScreenRule, MAX_SCREEN_EVIDENCE_CHARS};
pub use session::{
    plan_resume, validate_session_ref, ResumeOutcome, ResumePlan, ResumeUnavailable,
    ResumeUnavailableReason, RuntimeSessionMeta, RuntimeSessionStore, UpsertOutcome,
    RUNTIMES_DIR_NAME, SESSIONS_FILE_NAME, SESSIONS_FILE_VERSION,
};
pub use state::{
    arbitrate, is_valid_rule_id, RuntimeDecision, RuntimeStatus, StateArbiter, StateChange,
    StateSignal, StateSource, StateUpdate, MAX_EXPLAIN_ENTRIES, VISIBLE_APPROVAL_RULE_ID,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn re_exports_are_usable() {
        let signal = StateSignal::new(StateSource::Hook, RuntimeStatus::Working, 1);
        let decision = arbitrate(&[signal], true, false);
        assert_eq!(decision.status, RuntimeStatus::Working);
        assert_eq!(SESSION_REF_PLACEHOLDER, "{session_ref}");
        assert_eq!(VISIBLE_APPROVAL_RULE_ID, "visible-approval");
        assert_eq!(RUNTIMES_DIR_NAME, "runtimes");
        assert_eq!(SESSIONS_FILE_NAME, "sessions.json");
        assert_eq!(SESSIONS_FILE_VERSION, 1);
        assert_eq!(WITCODE_OSC_CODE, "1337");
        assert!(WITCODE_OSC_PREFIX.ends_with("witcode;"));
        assert_eq!(
            RuntimeStatus::from_token("blocked"),
            Some(RuntimeStatus::Blocked)
        );
        assert!(is_valid_rule_id("osc-working"));
    }
}

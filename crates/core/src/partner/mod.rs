//! Partner consult core (P14, SPEC §13 / §10.4, decision 0016 §1).
//!
//! This module owns the pure partner contract:
//!
//! - [`types`]: verdict/evidence/envelope/panel/quorum wire types;
//! - [`profile`]: host-owned profiles and relevance selection;
//! - [`projection`]: deterministic, hard-truncated context projection;
//! - [`validate`]: strict result schema + snapshot-anchored evidence checks;
//! - [`quorum`]: panel aggregation (`any`/`majority`/`all`);
//! - [`broker`]: per-decision-point de-duplication, bounded parallelism,
//!   ordered fallback and budget pre-checks.
//!
//! The module deliberately does **not** depend on `witcode-llm`,
//! `witcode-engine` or `witcode-tools`: the engine implements
//! [`broker::PartnerCaller`] and owns provider I/O, usage accounting and event
//! emission (`partner/consulted`). No function here executes tools or writes the
//! workspace.

pub mod broker;
pub mod error;
pub mod profile;
pub mod projection;
pub mod quorum;
pub mod types;
pub mod validate;

pub use broker::{PartnerBroker, PartnerCaller};
pub use error::PartnerError;
pub use profile::{PartnerProfile, PartnerRegistry};
pub use projection::{
    canonical_json, project, DecisionPoint, Projection, ProjectionArtifact, ProjectionBudget,
    ProjectionDecision, ProjectionEvent, ProjectionFailure, ProjectionVerbosity, SeqRange,
    BYTES_PER_TOKEN, DEFAULT_WINDOW_RADIUS, MIN_PROJECTION_TOKENS, PROJECTION_VERSION,
};
pub use quorum::evaluate_quorum;
pub use types::{
    synthetic_usage, ConsultBudget, ConsultEnvelope, ConsultPanel, ConsultRequest, ConsultScope,
    ConsultStatus, ConsultSynthesis, EvidenceRef, PartnerConsultResult, PartnerRisk,
    PartnerVerdict, Quorum, QuorumKind, RiskSeverity, SnapshotRef, TransportKind,
};
pub use validate::{
    validate_parsed_result, validate_result, validate_result_detailed, validate_risks,
    ValidationOutcome,
};

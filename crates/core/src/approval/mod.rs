//! Approval contract and closed-set evaluation (P9).
//!
//! Contract: `data/decisions/0009-p9-approval-contract.md`.

pub mod audit;
pub mod evaluate;
pub mod grants;
pub mod policy;
pub mod rules;
pub mod service;
pub mod types;

pub use audit::{AuditError, AuditSink, InvalidAnswerRecord, MemoryAuditSink, RuleAddedRecord};
pub use evaluate::{evaluate_pre_answer, PreAnswer};
pub use grants::{GrantError, GrantScope, GrantStore, SessionGrant};
pub use policy::{
    granular_category, granular_category_enabled, validate_policy, GranularCategory, RuleOrder,
    RuleSet, DEFAULT_PRIORITY, DEFAULT_TIER, MAX_TIER, MIN_TIER, TIER_ADMIN, TIER_SESSION,
    TIER_TEAM, TIER_USER, TIER_WORKSPACE,
};
pub use rules::{
    capability_rule_matches, exec_pattern_matches, find_allow, find_ask, find_deny,
    granular_rejection, plan_blocks, protected_target, ProtectedTarget, RuleMatch,
};
pub use service::{
    ApprovalService, PendingApproval, DEFAULT_ANSWER_DEADLINE_MS, EDIT_NOT_MODIFIED,
    REJECTION_PREFIX,
};
pub use types::*;

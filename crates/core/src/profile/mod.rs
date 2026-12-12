//! Engine Profile 契约与校验（P8）。
//!
//! 契约来源：`data/decisions/0008-p8-profile-contract.md`。
//!
//! 模块划分：
//! - [`schema`]：`EngineProfile`/`PromptSegment`/`ToolDeclaration` 等纯数据；
//! - [`validate`]：挂载期 fail-closed 静态校验。
//!
//! P8-B 在 `prompt.rs` 实现组装，P8-C 在 `switch.rs` 实现切换；本文件由
//! 两个子任务各自追加 `pub mod` 与 re-export。

pub mod prompt;
pub mod schema;
pub mod switch;
pub mod validate;

pub use prompt::{
    assemble, AssembledPrompt, OverriddenSegment, PromptContext, RulesSelected, SelectedSegment,
    SkippedSegment,
};
pub use schema::{
    Activation, ApprovalMode, ApprovalPolicy, CacheHint, Capability, CapabilityRule, Channel,
    ConditionExpr, CostClass, EngineProfile, ExecDecision, ExecRule, GranularPermissions,
    GuardianReview, InjectionTarget, LoopGuard, LoopPolicy, LoopRetryPolicy, MaxRounds,
    MemoryAutoExtract, MemoryPolicy, MemoryScope, ModelRef, OnExhausted, OutputSafety,
    PendingInputDelivery, PermissionMode, Persona, PromptSegment, RetryableErrorClasses, RiskLevel,
    RuleEffect, SideEffectScope, Source, ToolArgument, ToolDeclaration, ToolErrorCode,
    ToolRequirements, HOST_PARSE_CONTRACT_VERSION,
};
pub use switch::{
    ProfileEvent, ProfileEventKind, ProfileManager, ProfileSwitchTrace, SwitchOutcome,
    SwitchRequest,
};
pub use validate::{validate_profile, ProfileDiagnostic, ProfileError};

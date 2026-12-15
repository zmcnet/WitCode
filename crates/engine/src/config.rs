//! Engine construction contract (decision 0014 §5.1).

use std::path::PathBuf;
use std::sync::Arc;

use witcode_core::approval::ApprovalService;
use witcode_core::budget::BudgetLimits;
use witcode_core::context::ContextPolicy;
use witcode_llm::ModelAdapter;
use witcode_sandbox::ExecutionWorld;
use witcode_tools::ToolRegistry;

use crate::log::SessionLog;
use crate::stream::StreamSink;

/// Everything the host must provide before a turn can run.
///
/// The host owns adapter construction (tokens, retries, protocol), approval
/// wiring (answerers/audit) and sandbox selection; the engine only consumes
/// already-constructed objects.
pub struct EngineConfig {
    /// Canonical-ish workspace root used by the file pipeline and tools.
    pub workspace_root: PathBuf,
    /// Artifact root (`<data>/artifacts`); L0/L1 write below it per session.
    pub artifacts_root: PathBuf,
    /// Host session log (append + read; projection/broadcast is host-owned).
    pub log: Arc<dyn SessionLog>,
    /// Tool registry, usually `ToolRegistry::with_builtins()`.
    pub registry: Arc<ToolRegistry>,
    /// Model adapter used for every non-streaming completion.
    pub adapter: Arc<dyn ModelAdapter>,
    /// Model name sent in `ChatRequest.model`.
    pub model: String,
    /// System prompt prepended to every derived history.
    pub system_prompt: String,
    /// Approval service used for non-read-only tools.
    pub approval: Arc<ApprovalService>,
    /// Context thresholds and inline tool-result budgets.
    pub context_policy: ContextPolicy,
    /// Layered budget limits applied per session.
    pub budget_limits: BudgetLimits,
    /// Maximum model/tool steps in one turn (`1..=64`).
    pub max_steps: u32,
    /// Optional sandbox execution world attached to every `ToolContext`.
    pub sandbox: Option<Arc<ExecutionWorld>>,
    /// Optional long-term memory runtime (P14). `None` disables recall,
    /// injection and extraction for this engine.
    pub memory: Option<Arc<crate::memory::MemoryRuntime>>,
    /// Optional streaming sink (P20). `None` keeps every turn on
    /// `ModelAdapter::complete`, exactly like before streaming existed.
    pub stream_sink: Option<Arc<dyn StreamSink>>,
}

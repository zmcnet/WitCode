//! Host turn loop (decision 0014 §5.2/§5.3).
//!
//! One `run_turn` call:
//!
//! 1. claims the session slot and writes `turn/started`;
//! 2. derives provider messages from the log and prepends the system prompt;
//! 3. for at most `max_steps`: applies L0/L1 context projection, checks the
//!    budget, calls `complete()`, records assistant output and usage, evaluates
//!    approvals and executes tools;
//! 4. writes exactly one terminal event (`turn/completed` or `turn/aborted`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use witcode_core::approval::{
    args_hash, ApprovalContext, ApprovalDecision, ApprovalOutcome, ApprovalRequest, ApprovalResult,
    ApprovalService, ApprovalSubject, Capability, REJECTION_PREFIX,
};
use witcode_core::budget::{
    AgentKind, BudgetAction, BudgetEstimate, BudgetGuard, BudgetLimits, Cost,
    Operation as BudgetOperation, Usage as BudgetUsage, UsageRecord, UsageSource,
};
use witcode_core::context::l1::{clear_old_tool_results, L1Config, L1Outcome};
use witcode_core::context::offload::{ingest_tool_result, ToolResultInput};
use witcode_core::context::output_safety::OutputSafetyMode;
use witcode_core::context::policy::{
    estimate_messages_tokens, estimate_text_tokens, MESSAGE_OVERHEAD_TOKENS,
};
use witcode_core::context::{
    ArtifactStore, ContextPolicy, ContextState, Layer, PolicyAction, ToolResultStatus,
};
use witcode_core::events::Event;
use witcode_core::session::derive::{derive_messages, ModelMessage};
use witcode_llm::sse::{ToolCallAccumulator, ToolCallDelta};
use witcode_llm::usage::compute_cost;
use witcode_llm::{
    ChatMessage, ChatRequest, ChatResponse, LlmError, LlmErrorKind, ModelAdapter, Role,
    StreamEvent, ToolCall as LlmToolCall, ToolSchema, Usage as LlmUsage,
};
use witcode_sandbox::ExecutionWorld;
use witcode_tools::{
    FilePipeline, FileState, OutputSafety, ShellManager, ToolContext, ToolRegistry, ToolStatus,
};

use crate::config::EngineConfig;
use crate::error::EngineError;
use crate::log::SessionLog;
use crate::memory::{workspace_key, ExtractMode, MemoryRuntime};
use crate::stream::StreamSink;

/// Agent id used for main-agent events, usage records and approval requests.
pub const MAIN_AGENT_ID: &str = "main";

/// Tools that bypass the approval service (decision 0014 §5.2).
pub const READ_ONLY_TOOLS: [&str; 4] = ["read_file", "glob", "grep", "shell_recall"];

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTermination {
    /// The model produced a final assistant message without tool calls.
    Completed,
    /// The step budget was exhausted.
    MaxSteps,
    /// `Engine::cancel` was observed.
    Cancelled,
    /// The budget guard returned `Stop` (or metering failed closed).
    BudgetStop,
    /// The adapter returned an error.
    ModelError,
    /// An explicit approval `Abort` decision stopped the turn.
    ToolAbort,
}

/// Minimum buffered text (in chars) before a streaming delta is flushed.
const STREAM_FLUSH_CHARS: usize = 32;

/// Maximum time between streaming text flushes.
const STREAM_FLUSH_INTERVAL: Duration = Duration::from_millis(25);

/// How often the turn thread polls for cancellation while waiting for a
/// stream event from the provider pump thread.
const STREAM_CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Outcome of one model call: a response or an observed cancellation.
enum ModelCall {
    Response(ChatResponse),
    Cancelled,
}

/// Result of one turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOutcome {
    /// Turn id shared by every event of this turn.
    pub turn_id: String,
    /// Terminal classification.
    pub termination: TurnTermination,
    /// Number of steps attempted (1-based).
    pub steps: u32,
    /// Concatenated assistant text produced in this turn.
    pub text: String,
    /// Number of tool calls observed in this turn.
    pub tool_calls: u32,
    /// Accumulated provider usage for this turn.
    pub usage: LlmUsage,
}

/// Engine state shared by host calls.
pub struct Engine {
    workspace_root: std::path::PathBuf,
    artifacts_root: std::path::PathBuf,
    log: Arc<dyn SessionLog>,
    registry: Arc<ToolRegistry>,
    adapter: Arc<dyn ModelAdapter>,
    model: String,
    system_prompt: String,
    approval: Arc<ApprovalService>,
    context_policy: ContextPolicy,
    budget_limits: BudgetLimits,
    max_steps: u32,
    sandbox: Option<Arc<ExecutionWorld>>,
    pipeline: Arc<FilePipeline>,
    artifact_store: ArtifactStore,
    tool_schemas: Vec<ToolSchema>,
    /// Non-fatal construction-time metering probe: when the adapter cost table
    /// cannot price a call, the first turn stops instead of estimating USD 0.
    metering_error: Option<String>,
    memory: Option<Arc<MemoryRuntime>>,
    /// Non-persistent display channel for `adapter.stream()` deltas (P20).
    stream_sink: Option<Arc<dyn StreamSink>>,
    sessions: Mutex<HashMap<String, Arc<SessionSlot>>>,
}

impl Engine {
    /// Builds an engine after validating the static configuration.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::InvalidConfig`] when `max_steps` is outside
    /// `1..=64`, the model name is empty, the context policy is invalid, or
    /// the workspace root cannot be used by the file pipeline.
    pub fn new(config: EngineConfig) -> Result<Self, EngineError> {
        if !(1..=64).contains(&config.max_steps) {
            return Err(EngineError::InvalidConfig(format!(
                "max_steps must be in 1..=64, got {}",
                config.max_steps
            )));
        }
        if config.model.trim().is_empty() {
            return Err(EngineError::InvalidConfig(
                "model must not be empty".to_owned(),
            ));
        }
        config
            .context_policy
            .validate()
            .map_err(|error| EngineError::InvalidConfig(error.to_string()))?;
        let pipeline = FilePipeline::new(&config.workspace_root).map_err(|error| {
            EngineError::InvalidConfig(format!("workspace root is not usable: {error}"))
        })?;
        let tool_schemas = config
            .registry
            .list()
            .into_iter()
            .map(|spec| ToolSchema::new(spec.name, spec.description, spec.input_schema))
            .collect();
        let artifact_store = ArtifactStore::new(&config.artifacts_root);
        // Preflight the price table with a realistic upper bound so an
        // unusable table fails closed on the first turn instead of silently
        // reporting USD 0 (which would disable every USD budget layer).
        let capabilities = config.adapter.capabilities();
        let probe_usage = LlmUsage {
            input_tokens: 1_000_000,
            output_tokens: u64::from(capabilities.max_output_tokens),
            ..LlmUsage::default()
        };
        let metering_error = compute_cost(&probe_usage, &capabilities.cost_table)
            .err()
            .map(|error| format!("adapter cost table is not usable: {error}"));
        Ok(Self {
            workspace_root: config.workspace_root,
            artifacts_root: config.artifacts_root,
            log: config.log,
            registry: config.registry,
            adapter: config.adapter,
            model: config.model,
            system_prompt: config.system_prompt,
            approval: config.approval,
            context_policy: config.context_policy,
            budget_limits: config.budget_limits,
            max_steps: config.max_steps,
            sandbox: config.sandbox,
            pipeline: Arc::new(pipeline),
            artifact_store,
            tool_schemas,
            metering_error,
            memory: config.memory,
            stream_sink: config.stream_sink,
            sessions: Mutex::new(HashMap::new()),
        })
    }

    /// Runs one turn for `session_id`.
    ///
    /// # Errors
    ///
    /// - [`EngineError::TurnInProgress`] when the same session already has a
    ///   turn in flight;
    /// - [`EngineError::Log`] when the log rejects an append/read;
    /// - [`EngineError::Context`] when context projection/offload fails
    ///   (fail-closed);
    /// - [`EngineError::Internal`] on an invariant failure.
    ///
    /// Model failures are reported as `Ok(TurnOutcome { termination:
    /// ModelError, .. })` after a `turn/aborted` event.
    pub fn run_turn(&self, session_id: &str) -> Result<TurnOutcome, EngineError> {
        let slot = self.slot(session_id);
        if slot
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(EngineError::TurnInProgress);
        }
        slot.cancel.store(false, Ordering::SeqCst);
        let _running = RunningGuard {
            slot: Arc::clone(&slot),
        };
        let mut runtime = lock_mutex(&slot.runtime);
        let turn_id = Uuid::now_v7().to_string();
        let outcome = self.drive_turn(session_id, &turn_id, &slot, &mut runtime);
        if let Ok(outcome) = &outcome {
            // Post-turn extraction is auxiliary: a memory failure must not turn
            // a completed turn into an engine error.
            if let Err(error) = self.extract_turn_memory(session_id, &turn_id, outcome) {
                eprintln!("witcode: memory extraction after turn {turn_id} failed: {error}");
            }
        }
        outcome
    }

    /// Requests cancellation of the running turn for `session_id`.
    ///
    /// Returns `false` when no turn is running. The flag is observed at the
    /// next loop boundary; a model call or approval already in flight is not
    /// interrupted.
    pub fn cancel(&self, session_id: &str) -> bool {
        let Some(slot) = self.existing_slot(session_id) else {
            return false;
        };
        if slot.running.load(Ordering::SeqCst) {
            slot.cancel.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    /// Whether a turn is currently running for `session_id`.
    pub fn is_running(&self, session_id: &str) -> bool {
        self.existing_slot(session_id)
            .is_some_and(|slot| slot.running.load(Ordering::SeqCst))
    }

    fn existing_slot(&self, session_id: &str) -> Option<Arc<SessionSlot>> {
        lock_mutex(&self.sessions).get(session_id).cloned()
    }

    fn slot(&self, session_id: &str) -> Arc<SessionSlot> {
        let mut sessions = lock_mutex(&self.sessions);
        sessions
            .entry(session_id.to_owned())
            .or_insert_with(|| {
                Arc::new(SessionSlot {
                    running: AtomicBool::new(false),
                    cancel: AtomicBool::new(false),
                    runtime: Mutex::new(self.new_runtime()),
                })
            })
            .clone()
    }

    fn new_runtime(&self) -> SessionRuntime {
        SessionRuntime {
            budget: BudgetGuard::new(self.budget_limits.clone()),
            context: ContextState::new(),
            file_state: Arc::new(Mutex::new(FileState::new())),
            shell: Arc::new(ShellManager::new(
                &self.workspace_root,
                self.artifacts_root.join("shell"),
            )),
        }
    }

    fn drive_turn(
        &self,
        session_id: &str,
        turn_id: &str,
        slot: &SessionSlot,
        runtime: &mut SessionRuntime,
    ) -> Result<TurnOutcome, EngineError> {
        runtime.budget.set_current_turn(Some(turn_id.to_owned()));
        let mut state = TurnState::default();
        let mut tool_ctx = self.tool_context(session_id, runtime);

        self.append_event(
            session_id,
            turn_id,
            "turn/started",
            json!({ "turn_id": turn_id }),
        )?;

        let mut events = match self.log.read_all(session_id) {
            Ok(events) => events,
            Err(error) => {
                let message = error.to_string();
                self.append_aborted(session_id, turn_id, "internal_error", Some(&message))?;
                return Err(EngineError::Log(message));
            }
        };

        let memory_injection = self.memory_injection(session_id, turn_id, &events)?;

        for step in 1..=self.max_steps {
            state.steps = step;

            if slot.is_cancelled() {
                return self.finish_aborted(
                    session_id,
                    turn_id,
                    "user",
                    None,
                    &state,
                    TurnTermination::Cancelled,
                );
            }

            runtime.context.tick_round();

            let mut projection = derive_messages(&events).messages;
            let estimated_input = estimate_projection_tokens(&projection, &self.system_prompt);
            let decision = self
                .context_policy
                .evaluate(&runtime.context, estimated_input);
            if !matches!(decision.action, PolicyAction::None) {
                let config = l1_config(&self.context_policy, &events);
                match clear_old_tool_results(&projection, &self.artifact_store, session_id, &config)
                {
                    Ok(outcome) if outcome.applied => {
                        events.push(self.append_event(
                            session_id,
                            turn_id,
                            "context/cleared",
                            l1_cleared_payload(&outcome),
                        )?);
                        if let Some(cache_break) = &outcome.cache_break {
                            events.push(self.append_event(
                                session_id,
                                turn_id,
                                "context/cache_break",
                                cache_break.to_payload(),
                            )?);
                        }
                        runtime.context.record_compaction_with_policy(
                            u64::from(step),
                            outcome.tokens_after,
                            Layer::L1,
                            &self.context_policy,
                        );
                        projection = outcome.messages;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let message = error.to_string();
                        self.append_aborted(session_id, turn_id, "internal_error", Some(&message))?;
                        return Err(EngineError::Context(message));
                    }
                }
            }

            let messages = chat_messages(
                &self.system_prompt,
                memory_injection.as_deref(),
                &projection,
            );
            let token_estimate = estimate_projection_tokens(&projection, &self.system_prompt);
            // Cost-table failures are fail-closed: a zero USD estimate would
            // silently disable every USD budget layer.
            let estimate = match self.budget_estimate(token_estimate) {
                Ok(estimate) => estimate,
                Err(reason) => {
                    runtime.budget.trip_fail_closed(reason.clone());
                    events.push(self.append_event(
                        session_id,
                        turn_id,
                        "budget/action",
                        budget_action_payload(&BudgetAction::Stop {
                            reason: reason.clone(),
                        }),
                    )?);
                    return self.finish_aborted(
                        session_id,
                        turn_id,
                        "budget",
                        Some(&reason),
                        &state,
                        TurnTermination::BudgetStop,
                    );
                }
            };
            let action = runtime
                .budget
                .check(MAIN_AGENT_ID, AgentKind::Main, estimate);
            match &action {
                BudgetAction::Allow => {}
                BudgetAction::Notify { .. } | BudgetAction::Degrade { .. } => {
                    events.push(self.append_event(
                        session_id,
                        turn_id,
                        "budget/action",
                        budget_action_payload(&action),
                    )?);
                }
                BudgetAction::Stop { reason } => {
                    events.push(self.append_event(
                        session_id,
                        turn_id,
                        "budget/action",
                        budget_action_payload(&action),
                    )?);
                    let reason = reason.clone();
                    return self.finish_aborted(
                        session_id,
                        turn_id,
                        "budget",
                        Some(&reason),
                        &state,
                        TurnTermination::BudgetStop,
                    );
                }
            }

            if slot.is_cancelled() {
                return self.finish_aborted(
                    session_id,
                    turn_id,
                    "user",
                    None,
                    &state,
                    TurnTermination::Cancelled,
                );
            }

            let mut request = ChatRequest::new(self.model.clone(), messages)
                .with_tools(self.tool_schemas.clone());
            request.max_tokens = Some(self.adapter.capabilities().max_output_tokens);

            let started = Instant::now();
            let response = match self.model_call(session_id, turn_id, step, slot, &request) {
                Ok(ModelCall::Response(response)) => response,
                Ok(ModelCall::Cancelled) => {
                    return self.finish_aborted(
                        session_id,
                        turn_id,
                        "user",
                        None,
                        &state,
                        TurnTermination::Cancelled,
                    );
                }
                Err(error) => {
                    let message = sanitize_error(&error.to_string());
                    self.append_aborted(session_id, turn_id, "model_error", Some(&message))?;
                    return Ok(state.finish(turn_id, TurnTermination::ModelError));
                }
            };
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

            if slot.is_cancelled() {
                return self.finish_aborted(
                    session_id,
                    turn_id,
                    "user",
                    None,
                    &state,
                    TurnTermination::Cancelled,
                );
            }

            let assistant_calls: Vec<Value> = response
                .tool_calls
                .iter()
                .map(|call| {
                    json!({
                        "call_id": call.id,
                        "name": call.name,
                        "args": parse_tool_args(&call.arguments),
                    })
                })
                .collect();
            state.text.push_str(&response.text);
            events.push(self.append_event(
                session_id,
                turn_id,
                "message/assistant",
                json!({
                    "text": response.text,
                    "tool_calls": assistant_calls,
                }),
            )?);

            // P13 fail-closed metering: when the provider returns no usage,
            // record the pre-call estimate instead of dropping the spend.
            let (recorded_usage, usage_source) = match response.usage {
                Some(usage) => (usage, UsageSource::Provider),
                None => (
                    estimated_usage(
                        token_estimate,
                        u64::from(self.adapter.capabilities().max_output_tokens),
                    ),
                    UsageSource::Estimated,
                ),
            };
            accumulate_usage(&mut state.usage, &recorded_usage);
            let record = match self.build_usage_record(
                session_id,
                turn_id,
                step,
                latency_ms,
                &recorded_usage,
                usage_source,
            ) {
                Ok(record) => record,
                Err(reason) => {
                    runtime.budget.trip_fail_closed(reason.clone());
                    events.push(self.append_event(
                        session_id,
                        turn_id,
                        "budget/action",
                        budget_action_payload(&BudgetAction::Stop {
                            reason: reason.clone(),
                        }),
                    )?);
                    return self.finish_aborted(
                        session_id,
                        turn_id,
                        "budget",
                        Some(&reason),
                        &state,
                        TurnTermination::BudgetStop,
                    );
                }
            };
            let payload = match serde_json::to_value(&record) {
                Ok(payload) => payload,
                Err(error) => {
                    let reason = format!("usage record serialization failed: {error}");
                    runtime.budget.trip_fail_closed(reason.clone());
                    events.push(self.append_event(
                        session_id,
                        turn_id,
                        "budget/action",
                        budget_action_payload(&BudgetAction::Stop {
                            reason: reason.clone(),
                        }),
                    )?);
                    return self.finish_aborted(
                        session_id,
                        turn_id,
                        "budget",
                        Some(&reason),
                        &state,
                        TurnTermination::BudgetStop,
                    );
                }
            };
            events.push(self.append_event(session_id, turn_id, "usage/recorded", payload)?);
            if let Err(error) = runtime.budget.record_usage(record) {
                let reason = format!("budget usage recording failed: {error}");
                runtime.budget.trip_fail_closed(reason.clone());
                events.push(self.append_event(
                    session_id,
                    turn_id,
                    "budget/action",
                    budget_action_payload(&BudgetAction::Stop {
                        reason: reason.clone(),
                    }),
                )?);
                return self.finish_aborted(
                    session_id,
                    turn_id,
                    "budget",
                    Some(&reason),
                    &state,
                    TurnTermination::BudgetStop,
                );
            }

            if response.tool_calls.is_empty() {
                self.append_event(
                    session_id,
                    turn_id,
                    "turn/completed",
                    json!({ "turn_id": turn_id, "stop": "completed" }),
                )?;
                return Ok(state.finish(turn_id, TurnTermination::Completed));
            }

            for call in response.tool_calls {
                state.tool_calls = state.tool_calls.saturating_add(1);

                if slot.is_cancelled() {
                    return self.finish_aborted(
                        session_id,
                        turn_id,
                        "user",
                        None,
                        &state,
                        TurnTermination::Cancelled,
                    );
                }

                let args = parse_tool_args(&call.arguments);
                events.push(self.append_event(
                    session_id,
                    turn_id,
                    "tool/call",
                    json!({
                        "call_id": call.id,
                        "name": call.name,
                        "args": &args,
                    }),
                )?);

                let spec = self
                    .registry
                    .get(&call.name)
                    .map(|tool| tool.spec().clone());
                if !is_read_only_tool(&call.name) {
                    let mut request = ApprovalRequest::new(
                        MAIN_AGENT_ID,
                        Uuid::now_v7().to_string(),
                        ApprovalSubject::ToolCall {
                            call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            args_summary: summarize_args(&args),
                        },
                        format!("工具 `{}` 的调用需要审批", call.name),
                    )
                    .with_args_hash(args_hash(&args))
                    .with_capability(capability_for(&call.name))
                    .with_read_only(false);
                    if spec.as_ref().is_some_and(|spec| spec.always_ask) {
                        request = request.with_always_ask();
                    }

                    let result =
                        self.approval
                            .evaluate(&request, &ApprovalContext::interactive(), &[]);
                    if result.outcome != ApprovalOutcome::AllowedOnce {
                        if matches!(result.decision, Some(ApprovalDecision::Abort)) {
                            return self.finish_aborted(
                                session_id,
                                turn_id,
                                "approval_abort",
                                None,
                                &state,
                                TurnTermination::ToolAbort,
                            );
                        }
                        let body = denial_body(&result);
                        events.push(self.append_event(
                            session_id,
                            turn_id,
                            "message/tool",
                            json!({
                                "call_id": call.id,
                                "name": call.name,
                                "status": "error",
                                "body": body,
                            }),
                        )?);
                        continue;
                    }
                }

                if slot.is_cancelled() {
                    return self.finish_aborted(
                        session_id,
                        turn_id,
                        "user",
                        None,
                        &state,
                        TurnTermination::Cancelled,
                    );
                }

                tool_ctx.call_id = Some(call.id.clone());
                let tool_result = self.registry.execute(&call.name, &mut tool_ctx, args);
                let status = context_status(tool_result.status);
                let content = tool_result
                    .body
                    .clone()
                    .unwrap_or_else(|| tool_result.summary.clone());
                let mode = spec.as_ref().map_or(OutputSafetyMode::Exact, |spec| {
                    output_mode(spec.output_safety)
                });
                let input = ToolResultInput {
                    session_id,
                    tool_name: &call.name,
                    status,
                    mode,
                    content: &content,
                    target: None,
                    exit_code: None,
                    inline_threshold_tokens: self.context_policy.inline_tool_result_tokens,
                };
                let body = match ingest_tool_result(&input, &self.artifact_store) {
                    Ok(outcome) => {
                        if outcome.offloaded {
                            let artifacts: Vec<String> = outcome
                                .artifacts()
                                .iter()
                                .map(|artifact| artifact.uri())
                                .collect();
                            events.push(self.append_event(
                                session_id,
                                turn_id,
                                "context/offloaded",
                                json!({
                                    "layer": "L0",
                                    "call_id": call.id,
                                    "tool": call.name,
                                    "status": status.as_str(),
                                    "tokens_before": outcome.tokens_before,
                                    "tokens_after": outcome.tokens_after,
                                    "artifacts": artifacts,
                                }),
                            )?);
                        }
                        outcome.output.text
                    }
                    Err(error) => {
                        let message = error.to_string();
                        self.append_aborted(session_id, turn_id, "internal_error", Some(&message))?;
                        return Err(EngineError::Context(message));
                    }
                };
                events.push(self.append_event(
                    session_id,
                    turn_id,
                    "message/tool",
                    json!({
                        "call_id": call.id,
                        "name": call.name,
                        "status": status.as_str(),
                        "body": body,
                    }),
                )?);
            }
        }

        self.append_event(
            session_id,
            turn_id,
            "turn/completed",
            json!({ "turn_id": turn_id, "stop": "max_steps" }),
        )?;
        Ok(state.finish(turn_id, TurnTermination::MaxSteps))
    }

    /// One model call for `step`.
    ///
    /// Uses `adapter.stream()` when both the host attached a [`StreamSink`] and
    /// the adapter reports streaming support; otherwise the pre-P20
    /// `complete()` path is used unchanged. Streaming errors are returned as
    /// [`LlmError`] so the caller keeps the existing `model_error` branch.
    fn model_call(
        &self,
        session_id: &str,
        turn_id: &str,
        step: u32,
        slot: &SessionSlot,
        request: &ChatRequest,
    ) -> Result<ModelCall, LlmError> {
        let Some(sink) = self
            .stream_sink
            .as_deref()
            .filter(|_| self.adapter.capabilities().streaming)
        else {
            return self
                .adapter
                .complete(request.clone())
                .map(ModelCall::Response);
        };

        // Keep a non-streaming clone for the defensive `complete()` fallback.
        let fallback_request = request.clone();
        let mut request = request.clone();
        request.stream = true;
        let iterator = match self.adapter.stream(request) {
            Ok(iterator) => iterator,
            // Defensive: an adapter that advertises streaming but only
            // implements `complete()` still works, with no sink traffic at all
            // (nothing was ever streamed, so no `on_stream_end`).
            Err(error) if error.kind == LlmErrorKind::NotImplemented => {
                return self
                    .adapter
                    .complete(fallback_request)
                    .map(ModelCall::Response);
            }
            Err(error) => {
                sink.on_stream_end(session_id, turn_id, "error");
                return Err(error);
            }
        };

        self.consume_stream(session_id, turn_id, step, slot, sink, iterator)
    }

    /// Drains one provider stream into an equivalent [`ChatResponse`].
    ///
    /// The blocking provider iterator is pumped on a dedicated
    /// `witcode-stream` thread over an `mpsc` channel, so the turn thread can
    /// observe cancellation every [`STREAM_CANCEL_POLL_INTERVAL`] even when
    /// the provider has not produced another event. Text is flushed to the
    /// sink when at least [`STREAM_FLUSH_CHARS`] are buffered or
    /// [`STREAM_FLUSH_INTERVAL`] elapsed; tool fragments pass through directly.
    /// Cancellation drops the receiver after reporting
    /// `on_stream_end(..., "cancelled")`; exactly one `on_stream_end` is
    /// emitted on every exit path.
    fn consume_stream(
        &self,
        session_id: &str,
        turn_id: &str,
        step: u32,
        slot: &SessionSlot,
        sink: &dyn StreamSink,
        iterator: Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>,
    ) -> Result<ModelCall, LlmError> {
        let mut text = String::new();
        let mut pending = String::new();
        let mut accumulator = ToolCallAccumulator::new();
        let mut usage: Option<LlmUsage> = None;
        let mut finish_reason: Option<String> = None;
        let mut last_flush = Instant::now();

        let flush = |pending: &mut String, last_flush: &mut Instant| {
            if !pending.is_empty() {
                sink.on_text_delta(session_id, turn_id, step, pending);
                pending.clear();
            }
            *last_flush = Instant::now();
        };

        let (tx, rx) = mpsc::channel::<Result<StreamEvent, LlmError>>();
        let pump = thread::Builder::new()
            .name("witcode-stream".to_owned())
            .spawn(move || {
                for item in iterator {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
            });
        if pump.is_err() {
            sink.on_stream_end(session_id, turn_id, "error");
            return Err(LlmError::new(
                LlmErrorKind::Other,
                "stream reader thread unavailable",
            ));
        }
        // Dropping the join handle detaches the pump on purpose: joining it
        // would reintroduce the stall on cancellation while the provider is
        // blocked in `next()`. Dropping `rx` makes the worker exit at its next
        // `send` or once the provider iterator ends.
        drop(pump);

        loop {
            match rx.recv_timeout(STREAM_CANCEL_POLL_INTERVAL) {
                Ok(item) => {
                    if slot.is_cancelled() {
                        drop(rx);
                        flush(&mut pending, &mut last_flush);
                        sink.on_stream_end(session_id, turn_id, "cancelled");
                        return Ok(ModelCall::Cancelled);
                    }
                    let event = match item {
                        Ok(event) => event,
                        Err(error) => {
                            drop(rx);
                            flush(&mut pending, &mut last_flush);
                            sink.on_stream_end(session_id, turn_id, "error");
                            return Err(error);
                        }
                    };
                    match event {
                        StreamEvent::TextDelta { text: delta } => {
                            text.push_str(&delta);
                            pending.push_str(&delta);
                            if pending.chars().count() >= STREAM_FLUSH_CHARS
                                || last_flush.elapsed() >= STREAM_FLUSH_INTERVAL
                            {
                                flush(&mut pending, &mut last_flush);
                            }
                        }
                        StreamEvent::ToolCallDelta {
                            index,
                            id,
                            name,
                            arguments_delta,
                        } => {
                            // A tool call ends the assistant text block; flush first so
                            // the UI never renders tool arguments before their prose.
                            flush(&mut pending, &mut last_flush);
                            accumulator.apply(&ToolCallDelta {
                                index,
                                id: id.clone(),
                                name: name.clone(),
                                arguments_delta: arguments_delta.clone(),
                            });
                            sink.on_tool_args_delta(
                                session_id,
                                turn_id,
                                step,
                                index,
                                name.as_deref(),
                                &arguments_delta,
                            );
                        }
                        StreamEvent::Usage(event_usage) => {
                            flush(&mut pending, &mut last_flush);
                            usage = Some(event_usage);
                        }
                        StreamEvent::Done {
                            finish_reason: reason,
                        } => {
                            drop(rx);
                            flush(&mut pending, &mut last_flush);
                            if reason.is_some() {
                                finish_reason = reason;
                            }
                            break;
                        }
                        StreamEvent::Error { message, .. } => {
                            drop(rx);
                            flush(&mut pending, &mut last_flush);
                            sink.on_stream_end(session_id, turn_id, "error");
                            return Err(LlmError::parse(message, false));
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if slot.is_cancelled() {
                        drop(rx);
                        flush(&mut pending, &mut last_flush);
                        sink.on_stream_end(session_id, turn_id, "cancelled");
                        return Ok(ModelCall::Cancelled);
                    }
                }
                // The pump finished normally (the provider iterator ended).
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        flush(&mut pending, &mut last_flush);

        // The cancel flag may have been set while the last chunk was in flight;
        // report cancellation instead of a misleading `completed`.
        if slot.is_cancelled() {
            sink.on_stream_end(session_id, turn_id, "cancelled");
            return Ok(ModelCall::Cancelled);
        }

        sink.on_stream_end(session_id, turn_id, "completed");
        Ok(ModelCall::Response(ChatResponse {
            text,
            tool_calls: accumulator.finish(),
            finish_reason,
            usage,
        }))
    }

    fn append_event(
        &self,
        session_id: &str,
        turn_id: &str,
        kind: &str,
        payload: Value,
    ) -> Result<Event, EngineError> {
        let event = Event::new_session(session_id, kind, payload)
            .map_err(|error| EngineError::Log(error.to_string()))?
            .with_turn_id(turn_id);
        self.log.append(session_id, event)
    }

    fn append_aborted(
        &self,
        session_id: &str,
        turn_id: &str,
        reason: &str,
        error: Option<&str>,
    ) -> Result<(), EngineError> {
        let mut payload = json!({ "reason": reason });
        if let Some(error) = error {
            payload["error"] = json!(error);
        }
        self.append_event(session_id, turn_id, "turn/aborted", payload)?;
        Ok(())
    }

    fn finish_aborted(
        &self,
        session_id: &str,
        turn_id: &str,
        reason: &str,
        error: Option<&str>,
        state: &TurnState,
        termination: TurnTermination,
    ) -> Result<TurnOutcome, EngineError> {
        self.append_aborted(session_id, turn_id, reason, error)?;
        Ok(state.finish(turn_id, termination))
    }

    fn budget_estimate(&self, input_tokens: u64) -> Result<BudgetEstimate, String> {
        if let Some(error) = &self.metering_error {
            return Err(error.clone());
        }
        let capabilities = self.adapter.capabilities();
        let output_tokens = u64::from(capabilities.max_output_tokens);
        let usage = LlmUsage {
            input_tokens,
            output_tokens,
            ..LlmUsage::default()
        };
        let cost = compute_cost(&usage, &capabilities.cost_table)
            .map_err(|error| format!("cost estimate failed: {error}"))?;
        Ok(BudgetEstimate::new(
            cost.total,
            input_tokens.saturating_add(output_tokens),
        ))
    }

    fn build_usage_record(
        &self,
        session_id: &str,
        turn_id: &str,
        step: u32,
        latency_ms: u64,
        usage: &LlmUsage,
        source: UsageSource,
    ) -> Result<UsageRecord, String> {
        let capabilities = self.adapter.capabilities();
        let cost = compute_cost(usage, &capabilities.cost_table)
            .map_err(|error| format!("cost computation failed: {error}"))?;
        Ok(UsageRecord {
            id: Uuid::now_v7().to_string(),
            session_id: session_id.to_owned(),
            turn_id: turn_id.to_owned(),
            step_id: Some(format!("step-{step}")),
            agent_id: MAIN_AGENT_ID.to_owned(),
            agent_kind: AgentKind::Main,
            parent_agent_id: None,
            profile_id: "default".to_owned(),
            profile_version: "1".to_owned(),
            provider: self.adapter.id().to_owned(),
            model: self.model.clone(),
            request_id: None,
            operation: BudgetOperation::Chat,
            usage: budget_usage(usage),
            usage_semantics: capabilities.usage_semantics.clone(),
            cost: Cost {
                input: cost.input,
                cached_input: cost.cached_input,
                cache_write: cost.cache_write,
                output: cost.output,
                total: cost.total,
                currency: cost.currency,
            },
            price_table_version: cost.price_table_version,
            source,
            latency_ms: Some(latency_ms),
            ttft_ms: None,
            retry_count: 0,
            failover_from: None,
        })
    }

    fn tool_context(&self, session_id: &str, runtime: &SessionRuntime) -> ToolContext {
        let mut context = ToolContext::new(
            session_id,
            Arc::clone(&self.pipeline),
            self.artifacts_root.join(session_id),
        );
        context.file_state = Arc::clone(&runtime.file_state);
        context.shell = Some(Arc::clone(&runtime.shell));
        context.sandbox = self.sandbox.clone();
        context.external_write_gate = None;
        context
    }

    /// Recalls and injects memory for one turn, writing `memory/retrieved` and
    /// `memory/injected`. Incognito sessions write only `memory/policy`.
    fn memory_injection(
        &self,
        session_id: &str,
        turn_id: &str,
        events: &[Event],
    ) -> Result<Option<String>, EngineError> {
        let Some(memory) = &self.memory else {
            return Ok(None);
        };

        if memory.is_incognito(session_id) {
            self.append_event(
                session_id,
                turn_id,
                "memory/policy",
                json!({
                    "action": "incognito",
                    "incognito": true,
                    "recall": false,
                    "extract": false,
                }),
            )?;
            return Ok(None);
        }

        let Some(query) = latest_user_text(events) else {
            return Ok(None);
        };
        let key = workspace_key(self.pipeline.workspace_root());
        let outcome = memory.recall_for_turn(session_id, Some(&key), &query);
        // A provider embedding failure degrades to hashed vectors; audit the
        // fallback but never fail the turn.
        self.append_embedding_fallback(session_id, turn_id)?;
        if outcome.recalled.is_empty() {
            return Ok(None);
        }

        let ids: Vec<&str> = outcome
            .recalled
            .iter()
            .map(|hit| hit.record.memory_id.as_str())
            .collect();
        let scores: Vec<f64> = outcome.recalled.iter().map(|hit| hit.score).collect();
        self.append_event(
            session_id,
            turn_id,
            "memory/retrieved",
            json!({
                "query": query,
                "memory_ids": ids,
                "scores": scores,
                "top_k": memory.policy().inject_top_k,
            }),
        )?;

        let Some(injection) = outcome.injection else {
            return Ok(None);
        };
        self.append_event(
            session_id,
            turn_id,
            "memory/injected",
            json!({
                "memory_ids": injection.refs,
                "tokens_estimated": injection.tokens_estimated,
                "text": injection.text,
            }),
        )?;
        Ok(Some(injection.text))
    }

    /// Runs post-turn extraction against the turn's own messages.
    fn extract_turn_memory(
        &self,
        session_id: &str,
        turn_id: &str,
        outcome: &TurnOutcome,
    ) -> Result<(), EngineError> {
        let Some(memory) = &self.memory else {
            return Ok(());
        };
        if memory.is_incognito(session_id) || outcome.text.trim().is_empty() {
            return Ok(());
        }
        let mode = memory.extract_mode();
        if mode == ExtractMode::Off {
            return Ok(());
        }
        let events = self.log.read_all(session_id)?;
        let messages = turn_memory_messages(&events, turn_id);
        if messages.is_empty() {
            return Ok(());
        }
        let key = workspace_key(self.pipeline.workspace_root());
        let extracted = memory.extract_after_turn(session_id, Some(&key), &messages);
        for candidate in &extracted.candidates {
            self.append_event(
                session_id,
                turn_id,
                "memory/extracted",
                json!({
                    "candidate_id": candidate.candidate_id,
                    "memory_id": candidate.record.memory_id,
                    "scope": candidate.record.scope,
                    "kind": candidate.record.kind,
                    "confidence": candidate.confidence,
                    "reason": candidate.reason,
                }),
            )?;
        }
        for record in &extracted.confirmed {
            self.append_event(
                session_id,
                turn_id,
                "memory/confirmed",
                json!({
                    "memory_id": record.memory_id,
                    "scope": record.scope,
                    "kind": record.kind,
                    "mode": extracted.mode.as_str(),
                }),
            )?;
        }
        // Auto-writes embed records; surface a fallback that happened there.
        self.append_embedding_fallback(session_id, turn_id)?;
        Ok(())
    }

    /// Writes a `memory/policy` audit row when the embedder degraded to hashes.
    ///
    /// The reason is one-shot: the embedder clears it on read. No memory is
    /// written for incognito sessions because recall/extraction never run.
    fn append_embedding_fallback(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<(), EngineError> {
        let Some(memory) = &self.memory else {
            return Ok(());
        };
        let Some(fallback) = memory.take_embedding_fallback() else {
            return Ok(());
        };
        self.append_event(
            session_id,
            turn_id,
            "memory/policy",
            json!({
                "action": "embedding_fallback",
                "incognito": false,
                "recall": true,
                "extract": false,
                "fallback": fallback,
            }),
        )?;
        Ok(())
    }
}

/// Per-session slot: run/cancel flags plus lazily held runtime state.
struct SessionSlot {
    running: AtomicBool,
    cancel: AtomicBool,
    runtime: Mutex<SessionRuntime>,
}

impl SessionSlot {
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// Budget/context/file state retained across turns of one session.
struct SessionRuntime {
    budget: BudgetGuard,
    context: ContextState,
    file_state: Arc<Mutex<FileState>>,
    shell: Arc<ShellManager>,
}

/// Resets the running flag even when a turn panics.
struct RunningGuard {
    slot: Arc<SessionSlot>,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.slot.running.store(false, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct TurnState {
    steps: u32,
    text: String,
    tool_calls: u32,
    usage: LlmUsage,
}

impl TurnState {
    fn finish(&self, turn_id: &str, termination: TurnTermination) -> TurnOutcome {
        TurnOutcome {
            turn_id: turn_id.to_owned(),
            termination,
            steps: self.steps,
            text: self.text.clone(),
            tool_calls: self.tool_calls,
            usage: self.usage.clone(),
        }
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn accumulate_usage(total: &mut LlmUsage, usage: &LlmUsage) {
    total.input_tokens = total.input_tokens.saturating_add(usage.input_tokens);
    total.cached_input_tokens = total
        .cached_input_tokens
        .saturating_add(usage.cached_input_tokens);
    total.cache_write_input_tokens = total
        .cache_write_input_tokens
        .saturating_add(usage.cache_write_input_tokens);
    total.output_tokens = total.output_tokens.saturating_add(usage.output_tokens);
    total.reasoning_tokens = total
        .reasoning_tokens
        .saturating_add(usage.reasoning_tokens);
    if total.semantics.is_empty() {
        total.semantics = usage.semantics.clone();
    }
}

fn budget_usage(usage: &LlmUsage) -> BudgetUsage {
    BudgetUsage {
        input_tokens: usage.input_tokens,
        cached_input_tokens: usage.cached_input_tokens,
        cache_write_input_tokens: usage.cache_write_input_tokens,
        output_tokens: usage.output_tokens,
        reasoning_tokens: usage.reasoning_tokens,
    }
}

/// Fail-closed usage used when the provider omits its usage block.
fn estimated_usage(input_tokens: u64, output_tokens: u64) -> LlmUsage {
    LlmUsage {
        input_tokens,
        output_tokens,
        semantics: "estimated".to_owned(),
        ..LlmUsage::default()
    }
}

fn budget_action_payload(action: &BudgetAction) -> Value {
    match action {
        BudgetAction::Allow => json!({ "action": "allow" }),
        BudgetAction::Notify { remaining_usd } => {
            json!({ "action": "notify", "remaining_usd": remaining_usd })
        }
        BudgetAction::Degrade { reason } => json!({ "action": "degrade", "reason": reason }),
        BudgetAction::Stop { reason } => json!({ "action": "stop", "reason": reason }),
    }
}

fn estimate_projection_tokens(messages: &[ModelMessage], system_prompt: &str) -> u64 {
    estimate_messages_tokens(messages)
        .saturating_add(estimate_text_tokens(system_prompt))
        .saturating_add(MESSAGE_OVERHEAD_TOKENS)
}

fn chat_messages(
    system_prompt: &str,
    memory_injection: Option<&str>,
    messages: &[ModelMessage],
) -> Vec<ChatMessage> {
    let mut out = Vec::with_capacity(messages.len() + 2);
    out.push(ChatMessage::system(system_prompt));
    // Memory goes after the stable system prefix (decision 0016 §3) and before
    // the conversation history so the prefix stays cacheable.
    if let Some(injection) = memory_injection.filter(|text| !text.trim().is_empty()) {
        out.push(ChatMessage::system(injection));
    }
    for message in messages {
        match message.role.as_str() {
            "assistant" => out.push(assistant_chat_message(message)),
            "tool" => out.push(ChatMessage::tool(
                message.tool_call_id.clone().unwrap_or_default(),
                message.content.clone(),
            )),
            _ => out.push(ChatMessage::user(message.content.clone())),
        }
    }
    out
}

/// Latest `message/user` text (the recall query for the turn).
fn latest_user_text(events: &[Event]) -> Option<String> {
    events.iter().rev().find_map(|event| {
        if event.kind != "message/user" {
            return None;
        }
        event
            .payload
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    })
}

/// Messages of one turn used for extraction: the triggering user message plus
/// assistant text of this turn (tool observations are not memory material).
fn turn_memory_messages(events: &[Event], turn_id: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(user) = latest_user_text(events) {
        out.push(("user".to_owned(), user));
    }
    for event in events {
        if event.kind != "message/assistant" || event.turn_id.as_deref() != Some(turn_id) {
            continue;
        }
        let Some(text) = event.payload.get("text").and_then(Value::as_str) else {
            continue;
        };
        let text = text.trim();
        if !text.is_empty() {
            out.push(("assistant".to_owned(), text.to_owned()));
        }
    }
    // Keep extraction bounded: the tail is what matters and avoid starving the
    // directive heuristic with a long transcript.
    const MAX_MESSAGES: usize = 8;
    if out.len() > MAX_MESSAGES {
        let start = out.len() - MAX_MESSAGES;
        out.drain(..start);
    }
    out
}

fn assistant_chat_message(message: &ModelMessage) -> ChatMessage {
    let content = if message.content.is_empty() && !message.tool_calls.is_empty() {
        None
    } else {
        Some(message.content.clone())
    };
    ChatMessage {
        role: Role::Assistant,
        content,
        tool_calls: message
            .tool_calls
            .iter()
            .map(|call| LlmToolCall {
                id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: match &call.args {
                    Value::String(raw) => raw.clone(),
                    other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_owned()),
                },
            })
            .collect(),
        tool_call_id: None,
    }
}

fn parse_tool_args(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

fn summarize_args(args: &Value) -> String {
    let text = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_owned());
    truncate_chars(&text, 300)
}

fn sanitize_error(message: &str) -> String {
    let flat = message.replace(['\r', '\n'], " ");
    truncate_chars(flat.trim(), 500)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut truncated: String = text.chars().take(max).collect();
    truncated.push('…');
    truncated
}

fn is_read_only_tool(name: &str) -> bool {
    READ_ONLY_TOOLS.contains(&name)
}

fn capability_for(name: &str) -> Capability {
    match name {
        "read_file" | "glob" | "grep" => Capability::FsRead,
        "write_file" | "edit" | "edit_file" | "patch" | "patch_file" | "apply_patch" => {
            Capability::FsWrite
        }
        "shell_exec" | "write_stdin" | "shell_kill" | "shell_recall" | "sandbox_exec" => {
            Capability::Shell
        }
        "memory_write" => Capability::Memory,
        _ if name.starts_with("mcp_") || name.starts_with("mcp.") || name.starts_with("mcp/") => {
            Capability::Mcp
        }
        _ if name.starts_with("web_") || name.starts_with("browser_") => Capability::Web,
        // Unknown tools are treated as workspace writers: capability deny
        // rules must never be dodged by an unclassified name.
        _ => Capability::FsWrite,
    }
}

fn denial_body(result: &ApprovalResult) -> String {
    let body = match &result.decision {
        Some(ApprovalDecision::Denied { rejection }) => rejection.clone(),
        _ => {
            let reason = match result.outcome {
                ApprovalOutcome::Cancelled => "审批已取消",
                ApprovalOutcome::Unavailable => "审批不可用",
                ApprovalOutcome::Rejected => "审批被拒绝",
                ApprovalOutcome::AllowedOnce => "审批未通过",
            };
            format!("{REJECTION_PREFIX}：{reason}")
        }
    };
    ensure_rejection_prefix(&body)
}

/// Defense in depth: the model-facing denial must always carry the P9 prefix,
/// exactly once even when an answerer already supplied it.
pub(crate) fn ensure_rejection_prefix(body: &str) -> String {
    if body.contains(REJECTION_PREFIX) {
        body.to_owned()
    } else {
        format!("{REJECTION_PREFIX}：{body}")
    }
}

fn output_mode(output_safety: OutputSafety) -> OutputSafetyMode {
    match output_safety {
        OutputSafety::Exact => OutputSafetyMode::Exact,
        OutputSafety::Compact => OutputSafetyMode::Compact,
        OutputSafety::Passthrough => OutputSafetyMode::Passthrough,
    }
}

fn context_status(status: ToolStatus) -> ToolResultStatus {
    match status {
        ToolStatus::Ok => ToolResultStatus::Ok,
        ToolStatus::Error => ToolResultStatus::Error,
        ToolStatus::Truncated => ToolResultStatus::Truncated,
        ToolStatus::Empty => ToolResultStatus::Empty,
    }
}

fn parse_tool_status(raw: &str) -> Option<ToolResultStatus> {
    match raw {
        "ok" => Some(ToolResultStatus::Ok),
        "error" => Some(ToolResultStatus::Error),
        "truncated" => Some(ToolResultStatus::Truncated),
        "empty" => Some(ToolResultStatus::Empty),
        _ => None,
    }
}

fn l1_config(policy: &ContextPolicy, events: &[Event]) -> L1Config {
    let mut config = L1Config::from_policy(policy);
    for event in events {
        match event.kind.as_str() {
            "tool/call" => {
                if let (Some(call_id), Some(name)) = (
                    event.payload.get("call_id").and_then(Value::as_str),
                    event.payload.get("name").and_then(Value::as_str),
                ) {
                    config
                        .tool_names
                        .insert(call_id.to_owned(), name.to_owned());
                }
            }
            "message/tool" => {
                if let (Some(call_id), Some(status)) = (
                    event.payload.get("call_id").and_then(Value::as_str),
                    event
                        .payload
                        .get("status")
                        .and_then(Value::as_str)
                        .and_then(parse_tool_status),
                ) {
                    config.statuses.insert(call_id.to_owned(), status);
                }
            }
            _ => {}
        }
    }
    config
}

fn l1_cleared_payload(outcome: &L1Outcome) -> Value {
    let artifacts: Vec<String> = outcome
        .artifacts
        .iter()
        .map(|artifact| artifact.uri())
        .collect();
    json!({
        "layer": "L1",
        "cleared_calls": outcome.cleared_calls,
        "kept_calls": outcome.kept_calls,
        "tokens_before": outcome.tokens_before,
        "tokens_after": outcome.tokens_after,
        "tokens_saved": outcome.tokens_saved,
        "artifacts": artifacts,
    })
}

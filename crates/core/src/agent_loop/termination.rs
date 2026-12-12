//! Termination policy condition tree and evaluation (P5).
//!
//! Contract: `data/decisions/0005-p5-loop-contract.md` sections 4-6 and
//! `data/SPEC-v2.md` section 5.1.
//!
//! Evaluation is pure: the caller supplies clocks, token counters and signals
//! through [`EvalContext`]. Every leaf is evaluated on every call;
//! `any`/`all`/`not` only combine booleans and never short-circuit, so the
//! report always explains every condition. Hard guards are checked on every
//! evaluation independently of the condition tree and take precedence when a
//! [`StopReason`] is produced.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Counter scope used by [`TerminationLeaf::TokenBudget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenScope {
    /// All tokens consumed by the current session.
    Session,
    /// Tokens consumed by the current agent.
    Agent,
    /// Tokens consumed by the current agent subtree.
    Subtree,
}

impl TokenScope {
    /// Stable `snake_case` name used in evidence strings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Agent => "agent",
            Self::Subtree => "subtree",
        }
    }
}

/// Detector family for [`TerminationLeaf::NoProgress`].
///
/// P5 does not run a heuristic here: the caller supplies the number of
/// consecutive no-progress rounds through [`EvalContext::no_progress_rounds`].
/// The detector only selects which observation is reported as evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressDetector {
    /// Compare artifact digests between rounds.
    ArtifactDigest,
    /// Compare repeated steps between rounds.
    StepRepeat,
}

impl ProgressDetector {
    /// Stable `snake_case` name used in evidence strings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ArtifactDigest => "artifact_digest",
            Self::StepRepeat => "step_repeat",
        }
    }
}

/// Point in the loop at which the policy is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvaluatePoint {
    /// After a tool batch finishes, before aggregation.
    AfterToolBatch,
    /// After a complete round (model call plus any tool batch).
    AfterRound,
}

/// Point in the loop at which counters are reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetPoint {
    /// Reset when a run starts.
    RunStart,
    /// Reset when a persisted run is resumed.
    Resume,
}

/// A single condition in a [`TerminationPolicy`] tree.
///
/// Leaves are pure data so a policy can be serialized with the profile and
/// evaluated identically after a restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminationLeaf {
    /// Stop once at least `limit` rounds have completed.
    MaxRounds {
        /// Maximum number of rounds.
        limit: u64,
    },
    /// Stop once the selected token counter reaches `limit`.
    TokenBudget {
        /// Token limit.
        limit: u64,
        /// Counter to compare against the limit.
        scope: TokenScope,
    },
    /// Stop once accumulated cost reaches `limit_usd`.
    CostBudget {
        /// Cost limit in US dollars.
        limit_usd: f64,
    },
    /// Stop once wall-clock time reaches `limit_ms`.
    WallClock {
        /// Elapsed time limit in milliseconds.
        limit_ms: u64,
    },
    /// Stop once a handoff to `target` is requested.
    Handoff {
        /// Agent or destination identifier.
        target: String,
    },
    /// Stop once an external signal with `signal_id` has been observed.
    External {
        /// External signal identifier.
        signal_id: String,
    },
    /// Stop after `rounds` consecutive rounds without progress.
    NoProgress {
        /// Consecutive no-progress rounds required.
        rounds: u64,
        /// Detector family used to report evidence.
        detector: ProgressDetector,
    },
    /// Stop when the last completed round issued no tool calls.
    NoToolCalls,
    /// Stop once a submit signal named `signal` has been observed.
    SubmitSignal {
        /// Submit signal identifier.
        signal: String,
    },
}

impl TerminationLeaf {
    /// Stable `snake_case` leaf kind used in reports and evidence.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::MaxRounds { .. } => "max_rounds",
            Self::TokenBudget { .. } => "token_budget",
            Self::CostBudget { .. } => "cost_budget",
            Self::WallClock { .. } => "wall_clock",
            Self::Handoff { .. } => "handoff",
            Self::External { .. } => "external",
            Self::NoProgress { .. } => "no_progress",
            Self::NoToolCalls => "no_tool_calls",
            Self::SubmitSignal { .. } => "submit_signal",
        }
    }
}

/// Boolean composition of termination leaves.
///
/// `Any` of an empty child list is `false`; `All` of an empty child list is
/// `true` (the standard boolean identities), which also means an empty `All`
/// terminates the run. Profile validation is expected to reject empty `All`
/// nodes in real policies.
///
/// Serialized with an internal `op` tag for `any`/`all`/`not`. A leaf node is
/// the leaf object itself (`{"kind": "..."}`), matching the SPEC §5.1 union.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminationNode {
    /// True when at least one child is true.
    Any {
        /// Child conditions.
        children: Vec<TerminationNode>,
    },
    /// True when every child is true.
    All {
        /// Child conditions.
        children: Vec<TerminationNode>,
    },
    /// Negates its child.
    Not {
        /// Child condition.
        child: Box<TerminationNode>,
    },
    /// Leaf condition.
    Leaf(TerminationLeaf),
}

impl Serialize for TerminationNode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Any { children } => TaggedNodeRef::Any { children }.serialize(serializer),
            Self::All { children } => TaggedNodeRef::All { children }.serialize(serializer),
            Self::Not { child } => TaggedNodeRef::Not { child }.serialize(serializer),
            Self::Leaf(leaf) => leaf.serialize(serializer),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum TaggedNodeRef<'a> {
    Any { children: &'a [TerminationNode] },
    All { children: &'a [TerminationNode] },
    Not { child: &'a TerminationNode },
}

impl<'de> Deserialize<'de> for TerminationNode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Tagged(TaggedNode),
            Leaf(TerminationLeaf),
        }

        #[derive(Deserialize)]
        #[serde(tag = "op", rename_all = "snake_case")]
        enum TaggedNode {
            Any { children: Vec<TerminationNode> },
            All { children: Vec<TerminationNode> },
            Not { child: Box<TerminationNode> },
        }

        match Repr::deserialize(deserializer)? {
            Repr::Tagged(TaggedNode::Any { children }) => Ok(Self::Any { children }),
            Repr::Tagged(TaggedNode::All { children }) => Ok(Self::All { children }),
            Repr::Tagged(TaggedNode::Not { child }) => Ok(Self::Not { child }),
            Repr::Leaf(leaf) => Ok(Self::Leaf(leaf)),
        }
    }
}

/// Complete termination policy for a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminationPolicy {
    /// Root of the condition tree.
    pub root: TerminationNode,
    /// When the loop evaluates the policy.
    pub evaluate_on: EvaluatePoint,
    /// When the loop resets counters/signals.
    pub reset_on: ResetPoint,
    /// Independent safety ceilings checked on every evaluation.
    pub hard_guards: HardGuards,
}

impl TerminationPolicy {
    /// Evaluates this policy against `ctx`.
    pub fn evaluate(&self, ctx: &EvalContext) -> EvaluationReport {
        evaluate(self, ctx)
    }
}

/// Independent ceilings that cannot be disabled through the condition tree.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HardGuards {
    /// Maximum number of rounds.
    pub max_rounds: u64,
    /// Maximum token count across all scopes.
    pub max_tokens: u64,
    /// Maximum accumulated cost in US dollars.
    pub max_cost_usd: f64,
    /// Maximum wall-clock time in milliseconds.
    pub max_wall_clock_ms: u64,
}

impl Default for HardGuards {
    /// Returns guards that do not trigger for any representable context.
    ///
    /// A real profile must supply explicit finite limits; zero-valued guards
    /// from `derive(Default)` would stop every run immediately, so the default
    /// here is the largest representable value for each field.
    fn default() -> Self {
        Self {
            max_rounds: u64::MAX,
            max_tokens: u64::MAX,
            max_cost_usd: f64::MAX,
            max_wall_clock_ms: u64::MAX,
        }
    }
}

/// All observations needed to evaluate a [`TerminationPolicy`].
///
/// The loop owns counting and clock reading; this module never reads the
/// system clock and never mutates the context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EvalContext {
    /// Completed rounds so far.
    pub rounds: u64,
    /// Session-wide token usage.
    pub session_tokens: u64,
    /// Current-agent token usage.
    pub agent_tokens: u64,
    /// Current agent-subtree token usage.
    pub subtree_tokens: u64,
    /// Accumulated cost in US dollars.
    pub cost_usd: f64,
    /// Elapsed wall-clock time in milliseconds.
    pub elapsed_ms: u64,
    /// Requested handoff target, when one has been requested.
    pub handoff_target: Option<String>,
    /// External signals observed during the run.
    pub external_signals: BTreeSet<String>,
    /// Submit signals observed during the run.
    pub submit_signals: BTreeSet<String>,
    /// Number of tool calls issued in the last completed round.
    pub last_round_tool_calls: u64,
    /// Artifact digest for the current round, when available.
    pub progress_digest: Option<String>,
    /// Artifact digest for the previous round, when available.
    pub previous_progress_digest: Option<String>,
    /// Consecutive no-progress rounds reported by the caller.
    pub no_progress_rounds: u64,
}

impl EvalContext {
    /// Creates an empty context.
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts building a context.
    pub fn builder() -> EvalContextBuilder {
        EvalContextBuilder::default()
    }

    /// Returns the token counter selected by `scope`.
    pub fn tokens(&self, scope: TokenScope) -> u64 {
        match scope {
            TokenScope::Session => self.session_tokens,
            TokenScope::Agent => self.agent_tokens,
            TokenScope::Subtree => self.subtree_tokens,
        }
    }
}

/// Builder for [`EvalContext`].
#[derive(Debug, Clone, Default)]
pub struct EvalContextBuilder {
    context: EvalContext,
}

impl EvalContextBuilder {
    /// Sets completed rounds.
    pub fn rounds(mut self, rounds: u64) -> Self {
        self.context.rounds = rounds;
        self
    }

    /// Sets session-wide token usage.
    pub fn session_tokens(mut self, tokens: u64) -> Self {
        self.context.session_tokens = tokens;
        self
    }

    /// Sets current-agent token usage.
    pub fn agent_tokens(mut self, tokens: u64) -> Self {
        self.context.agent_tokens = tokens;
        self
    }

    /// Sets current-subtree token usage.
    pub fn subtree_tokens(mut self, tokens: u64) -> Self {
        self.context.subtree_tokens = tokens;
        self
    }

    /// Sets accumulated cost in US dollars.
    pub fn cost_usd(mut self, cost_usd: f64) -> Self {
        self.context.cost_usd = cost_usd;
        self
    }

    /// Sets elapsed wall-clock time in milliseconds.
    pub fn elapsed_ms(mut self, elapsed_ms: u64) -> Self {
        self.context.elapsed_ms = elapsed_ms;
        self
    }

    /// Sets the requested handoff target.
    pub fn handoff_target(mut self, target: impl Into<String>) -> Self {
        self.context.handoff_target = Some(target.into());
        self
    }

    /// Adds one observed external signal.
    pub fn external_signal(mut self, signal: impl Into<String>) -> Self {
        self.context.external_signals.insert(signal.into());
        self
    }

    /// Adds one observed submit signal.
    pub fn submit_signal(mut self, signal: impl Into<String>) -> Self {
        self.context.submit_signals.insert(signal.into());
        self
    }

    /// Sets tool calls issued in the last completed round.
    pub fn last_round_tool_calls(mut self, calls: u64) -> Self {
        self.context.last_round_tool_calls = calls;
        self
    }

    /// Sets the current-round artifact digest.
    pub fn progress_digest(mut self, digest: impl Into<String>) -> Self {
        self.context.progress_digest = Some(digest.into());
        self
    }

    /// Sets the previous-round artifact digest.
    pub fn previous_progress_digest(mut self, digest: impl Into<String>) -> Self {
        self.context.previous_progress_digest = Some(digest.into());
        self
    }

    /// Sets consecutive no-progress rounds reported by the caller.
    pub fn no_progress_rounds(mut self, rounds: u64) -> Self {
        self.context.no_progress_rounds = rounds;
        self
    }

    /// Finishes the context.
    pub fn build(self) -> EvalContext {
        self.context
    }
}

/// Evaluation result for one leaf.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeafEvaluation {
    /// Stable structural path, for example
    /// `root.any.children[1].leaf`.
    pub path: String,
    /// Leaf kind, for example `max_rounds`.
    pub leaf: String,
    /// Raw leaf result before any enclosing `not` is applied.
    pub triggered: bool,
    /// Human-readable observations collected for this leaf.
    pub evidence: Vec<String>,
    /// Whether the leaf is under an odd number of `not` nodes.
    ///
    /// Evidence is never rewritten; this flag is the only negation marker in
    /// the report. Omitted from JSON when `false`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub negated: bool,
}

/// The condition-tree match selected for a stop, when the tree is true.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopMatched {
    /// Path of the decisive node. Usually a leaf path; for a `not` node it is
    /// the node path and for an empty `all` node it is the node path.
    pub path: String,
    /// Leaf kind for a leaf witness, or `not`/`all` for the node-node cases.
    pub kind: String,
    /// Evidence behind the decisive witness.
    pub evidence: Vec<String>,
}

/// Hard-guard ceiling that was reached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardGuardHit {
    /// Guard field: `max_rounds`, `max_tokens`, `max_cost_usd` or
    /// `max_wall_clock_ms`.
    pub field: String,
    /// Configured ceiling.
    pub limit: f64,
    /// Observed value.
    pub observed: f64,
    /// Human-readable observations, including observed and limit.
    pub evidence: Vec<String>,
}

/// Full, deterministic output of one policy evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationReport {
    /// Every visited leaf in traversal order. Never short-circuited.
    pub leaves: Vec<LeafEvaluation>,
    /// Set when the condition tree is true.
    pub matched: Option<StopMatched>,
    /// Set when an independent hard guard is reached. Takes precedence over
    /// `matched` in [`EvaluationReport::stop_reason`].
    pub hard_guard: Option<HardGuardHit>,
}

/// Broad reason class for a stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    /// A condition-tree leaf matched.
    Condition,
    /// A hard guard was reached.
    HardGuard,
    /// A graceful abort was requested.
    Aborted,
    /// The run completed normally.
    Completed,
    /// The run failed.
    Failed,
}

/// Structured stop output for logs and UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopReason {
    /// Broad reason class.
    pub kind: StopKind,
    /// Condition path or `hard_guards.<field>`.
    pub path: String,
    /// Evidence collected for the decisive condition.
    pub evidence: Vec<String>,
    /// Stable short message suitable for logs and UI. Never contains secrets or
    /// absolute paths.
    pub stop_message: String,
    /// Whether the stop is a graceful wind-down. Hard guards, budgets and
    /// aborts are graceful; failures are not.
    pub graceful: bool,
}

impl EvaluationReport {
    /// Converts this report into the structured stop reason that the loop
    /// should surface.
    ///
    /// Hard guards take precedence over the condition tree. Returns `None`
    /// when neither a guard nor a condition matched.
    pub fn stop_reason(&self) -> Option<StopReason> {
        if let Some(hit) = &self.hard_guard {
            return Some(StopReason {
                kind: StopKind::HardGuard,
                path: format!("hard_guards.{}", hit.field),
                evidence: hit.evidence.clone(),
                stop_message: format!("hard guard exceeded: {}", hit.field),
                graceful: true,
            });
        }

        self.matched.as_ref().map(|matched| StopReason {
            kind: StopKind::Condition,
            path: matched.path.clone(),
            evidence: matched.evidence.clone(),
            stop_message: format!("termination condition matched: {}", matched.path),
            graceful: true,
        })
    }
}

/// Evaluates every leaf of `policy` against `ctx` without short-circuiting.
pub fn evaluate(policy: &TerminationPolicy, ctx: &EvalContext) -> EvaluationReport {
    let mut leaves = Vec::new();
    let outcome = eval_node(&policy.root, "root", false, ctx, &mut leaves);
    let matched = outcome.witness.map(|witness| StopMatched {
        path: witness.path,
        kind: witness.kind,
        evidence: witness.evidence,
    });
    debug_assert_eq!(
        outcome.triggered,
        matched.is_some(),
        "a true condition tree must produce a witness"
    );

    EvaluationReport {
        leaves,
        matched,
        hard_guard: check_hard_guards(&policy.hard_guards, ctx),
    }
}

/// Decisive witness propagated up the condition tree.
#[derive(Clone)]
struct Witness {
    path: String,
    kind: String,
    evidence: Vec<String>,
}

/// Result of evaluating one node, including evidence and an optional witness.
struct NodeOutcome {
    triggered: bool,
    witness: Option<Witness>,
    evidence: Vec<String>,
}

fn eval_node(
    node: &TerminationNode,
    path: &str,
    negated: bool,
    ctx: &EvalContext,
    leaves: &mut Vec<LeafEvaluation>,
) -> NodeOutcome {
    match node {
        TerminationNode::Leaf(leaf) => {
            let leaf_path = format!("{path}.leaf");
            let (triggered, evidence) = eval_leaf(leaf, ctx);
            let evidence = vec![evidence];
            leaves.push(LeafEvaluation {
                path: leaf_path.clone(),
                leaf: leaf.kind().to_string(),
                triggered,
                evidence: evidence.clone(),
                negated,
            });
            let witness = triggered.then(|| Witness {
                path: leaf_path,
                kind: leaf.kind().to_string(),
                evidence: evidence.clone(),
            });
            NodeOutcome {
                triggered,
                witness,
                evidence,
            }
        }
        TerminationNode::Any { children } => {
            let node_path = format!("{path}.any");
            let mut triggered = false;
            let mut witness = None;
            let mut evidence = Vec::new();

            for (index, child) in children.iter().enumerate() {
                let child_path = format!("{node_path}.children[{index}]");
                let outcome = eval_node(child, &child_path, negated, ctx, leaves);
                if outcome.triggered {
                    triggered = true;
                    if witness.is_none() {
                        witness = outcome.witness.clone();
                    }
                }
                evidence.extend(outcome.evidence);
            }

            if triggered && witness.is_none() {
                // Defensive: a triggered child normally carries a witness, but
                // an empty `all` child terminates without a leaf witness.
                witness = Some(Witness {
                    path: node_path.clone(),
                    kind: "any".to_string(),
                    evidence: evidence.clone(),
                });
            }

            NodeOutcome {
                triggered,
                witness,
                evidence,
            }
        }
        TerminationNode::All { children } => {
            let node_path = format!("{path}.all");
            let mut triggered = true;
            let mut witness = None;
            let mut evidence = Vec::new();

            for (index, child) in children.iter().enumerate() {
                let child_path = format!("{node_path}.children[{index}]");
                let outcome = eval_node(child, &child_path, negated, ctx, leaves);
                triggered &= outcome.triggered;
                if outcome.triggered && witness.is_none() {
                    witness = outcome.witness.clone();
                }
                evidence.extend(outcome.evidence);
            }

            if triggered && witness.is_none() {
                // Empty `all` is true by identity.
                witness = Some(Witness {
                    path: node_path.clone(),
                    kind: "all".to_string(),
                    evidence: vec!["empty all node".to_string()],
                });
            }
            if !triggered {
                witness = None;
            }

            NodeOutcome {
                triggered,
                witness,
                evidence,
            }
        }
        TerminationNode::Not { child } => {
            let node_path = format!("{path}.not");
            let child_path = format!("{node_path}.child");
            let outcome = eval_node(child, &child_path, !negated, ctx, leaves);
            let triggered = !outcome.triggered;
            let evidence = outcome.evidence;
            let witness = if triggered {
                let mut witness_evidence = evidence.clone();
                // Evidence text is not flipped; the negation is explicit.
                witness_evidence.push("negated=true".to_string());
                Some(Witness {
                    path: node_path,
                    kind: "not".to_string(),
                    evidence: witness_evidence,
                })
            } else {
                None
            };

            NodeOutcome {
                triggered,
                witness,
                evidence,
            }
        }
    }
}

fn eval_leaf(leaf: &TerminationLeaf, ctx: &EvalContext) -> (bool, String) {
    match leaf {
        TerminationLeaf::MaxRounds { limit } => (
            ctx.rounds >= *limit,
            format!("rounds={} limit={}", ctx.rounds, limit),
        ),
        TerminationLeaf::TokenBudget { limit, scope } => {
            let observed = ctx.tokens(*scope);
            (
                observed >= *limit,
                format!(
                    "scope={} tokens={} limit={}",
                    scope.as_str(),
                    observed,
                    limit
                ),
            )
        }
        TerminationLeaf::CostBudget { limit_usd } => (
            ctx.cost_usd >= *limit_usd,
            format!("cost_usd={} limit_usd={}", ctx.cost_usd, limit_usd),
        ),
        TerminationLeaf::WallClock { limit_ms } => (
            ctx.elapsed_ms >= *limit_ms,
            format!("elapsed_ms={} limit_ms={}", ctx.elapsed_ms, limit_ms),
        ),
        TerminationLeaf::Handoff { target } => {
            let observed = ctx.handoff_target.as_deref().unwrap_or("none");
            (
                ctx.handoff_target.as_deref() == Some(target.as_str()),
                format!("handoff_target={} target={}", observed, target),
            )
        }
        TerminationLeaf::External { signal_id } => {
            let present = ctx.external_signals.contains(signal_id);
            (
                present,
                format!("signal_id={} present={}", signal_id, present),
            )
        }
        TerminationLeaf::NoProgress { rounds, detector } => {
            let evidence = match detector {
                ProgressDetector::ArtifactDigest => {
                    let changed = ctx.progress_digest != ctx.previous_progress_digest;
                    format!(
                        "detector={} no_progress_rounds={} required_rounds={} \
                         progress_digest_changed={}",
                        detector.as_str(),
                        ctx.no_progress_rounds,
                        rounds,
                        changed
                    )
                }
                ProgressDetector::StepRepeat => format!(
                    "detector={} no_progress_rounds={} required_rounds={} \
                     last_round_tool_calls={}",
                    detector.as_str(),
                    ctx.no_progress_rounds,
                    rounds,
                    ctx.last_round_tool_calls
                ),
            };
            (ctx.no_progress_rounds >= *rounds, evidence)
        }
        TerminationLeaf::NoToolCalls => (
            ctx.last_round_tool_calls == 0,
            format!("last_round_tool_calls={}", ctx.last_round_tool_calls),
        ),
        TerminationLeaf::SubmitSignal { signal } => {
            let present = ctx.submit_signals.contains(signal);
            (present, format!("signal={} present={}", signal, present))
        }
    }
}

fn check_hard_guards(guards: &HardGuards, ctx: &EvalContext) -> Option<HardGuardHit> {
    if ctx.rounds >= guards.max_rounds {
        return Some(hard_guard_hit(
            "max_rounds",
            guards.max_rounds as f64,
            ctx.rounds as f64,
            format!("rounds={} limit={}", ctx.rounds, guards.max_rounds),
        ));
    }

    // `max_tokens` has no scope in the profile contract, so it is enforced
    // against the most-consumed counter. Ties prefer session, then agent.
    let (scope, tokens) = most_consumed_scope(ctx);
    if tokens >= guards.max_tokens {
        return Some(hard_guard_hit(
            "max_tokens",
            guards.max_tokens as f64,
            tokens as f64,
            format!(
                "scope={} tokens={} limit={}",
                scope.as_str(),
                tokens,
                guards.max_tokens
            ),
        ));
    }

    if ctx.cost_usd >= guards.max_cost_usd {
        return Some(hard_guard_hit(
            "max_cost_usd",
            guards.max_cost_usd,
            ctx.cost_usd,
            format!(
                "cost_usd={} limit_usd={}",
                ctx.cost_usd, guards.max_cost_usd
            ),
        ));
    }

    if ctx.elapsed_ms >= guards.max_wall_clock_ms {
        return Some(hard_guard_hit(
            "max_wall_clock_ms",
            guards.max_wall_clock_ms as f64,
            ctx.elapsed_ms as f64,
            format!(
                "elapsed_ms={} limit_ms={}",
                ctx.elapsed_ms, guards.max_wall_clock_ms
            ),
        ));
    }

    None
}

fn most_consumed_scope(ctx: &EvalContext) -> (TokenScope, u64) {
    let mut scope = TokenScope::Session;
    let mut tokens = ctx.session_tokens;
    if ctx.agent_tokens > tokens {
        scope = TokenScope::Agent;
        tokens = ctx.agent_tokens;
    }
    if ctx.subtree_tokens > tokens {
        scope = TokenScope::Subtree;
        tokens = ctx.subtree_tokens;
    }
    (scope, tokens)
}

fn hard_guard_hit(field: &str, limit: f64, observed: f64, evidence: String) -> HardGuardHit {
    HardGuardHit {
        field: field.to_string(),
        limit,
        observed,
        evidence: vec![evidence],
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn guards() -> HardGuards {
        HardGuards {
            max_rounds: 1_000,
            max_tokens: 10_000_000,
            max_cost_usd: 1_000.0,
            max_wall_clock_ms: 86_400_000,
        }
    }

    fn policy_with(root: TerminationNode) -> TerminationPolicy {
        TerminationPolicy {
            root,
            evaluate_on: EvaluatePoint::AfterRound,
            reset_on: ResetPoint::RunStart,
            hard_guards: guards(),
        }
    }

    fn leaf_policy(leaf: TerminationLeaf) -> TerminationPolicy {
        policy_with(TerminationNode::Leaf(leaf))
    }

    fn any(children: Vec<TerminationNode>) -> TerminationNode {
        TerminationNode::Any { children }
    }

    fn all(children: Vec<TerminationNode>) -> TerminationNode {
        TerminationNode::All { children }
    }

    fn not(child: TerminationNode) -> TerminationNode {
        TerminationNode::Not {
            child: Box::new(child),
        }
    }

    fn leaf(leaf: TerminationLeaf) -> TerminationNode {
        TerminationNode::Leaf(leaf)
    }

    fn leaf_paths(report: &EvaluationReport) -> Vec<&str> {
        report
            .leaves
            .iter()
            .map(|evaluation| evaluation.path.as_str())
            .collect()
    }

    #[test]
    fn max_rounds_leaf_reports_path_evidence_and_stop_reason() {
        let policy = leaf_policy(TerminationLeaf::MaxRounds { limit: 3 });
        let context = EvalContext::builder().rounds(3).build();

        let report = evaluate(&policy, &context);
        assert_eq!(report.leaves.len(), 1);
        let evaluation = &report.leaves[0];
        assert_eq!(evaluation.path, "root.leaf");
        assert_eq!(evaluation.leaf, "max_rounds");
        assert!(evaluation.triggered);
        assert_eq!(evaluation.evidence, vec!["rounds=3 limit=3"]);
        assert!(!evaluation.negated);

        let matched = report.matched.as_ref().expect("condition should match");
        assert_eq!(matched.path, "root.leaf");
        assert_eq!(matched.kind, "max_rounds");
        assert_eq!(matched.evidence, vec!["rounds=3 limit=3"]);

        let stop = report.stop_reason().expect("stop reason");
        assert_eq!(stop.kind, StopKind::Condition);
        assert_eq!(stop.path, "root.leaf");
        assert_eq!(stop.evidence, vec!["rounds=3 limit=3"]);
        assert_eq!(
            stop.stop_message,
            "termination condition matched: root.leaf"
        );
        assert!(stop.graceful);

        let below = evaluate(&policy, &EvalContext::builder().rounds(2).build());
        assert!(below.matched.is_none());
        assert!(!below.leaves[0].triggered);
        assert!(below.stop_reason().is_none());
    }

    #[test]
    fn any_all_not_nest_and_evaluate_every_leaf() {
        let policy = policy_with(any(vec![
            leaf(TerminationLeaf::NoToolCalls),
            all(vec![
                leaf(TerminationLeaf::SubmitSignal {
                    signal: "done".to_string(),
                }),
                leaf(TerminationLeaf::Handoff {
                    target: "reviewer".to_string(),
                }),
            ]),
            not(leaf(TerminationLeaf::MaxRounds { limit: 10 })),
        ]));
        let context = EvalContext::builder().rounds(1).build();

        let report = evaluate(&policy, &context);
        assert_eq!(
            leaf_paths(&report),
            vec![
                "root.any.children[0].leaf",
                "root.any.children[1].all.children[0].leaf",
                "root.any.children[1].all.children[1].leaf",
                "root.any.children[2].not.child.leaf",
            ]
        );

        let triggered: Vec<bool> = report
            .leaves
            .iter()
            .map(|evaluation| evaluation.triggered)
            .collect();
        assert_eq!(triggered, vec![true, false, false, false]);

        let negated: Vec<bool> = report
            .leaves
            .iter()
            .map(|evaluation| evaluation.negated)
            .collect();
        assert_eq!(negated, vec![false, false, false, true]);

        let matched = report.matched.as_ref().expect("any should match");
        assert_eq!(matched.path, "root.any.children[0].leaf");
        assert_eq!(matched.kind, "no_tool_calls");
    }

    #[test]
    fn all_requires_every_child_and_not_is_the_only_marker() {
        let policy = policy_with(not(all(vec![
            leaf(TerminationLeaf::SubmitSignal {
                signal: "done".to_string(),
            }),
            leaf(TerminationLeaf::MaxRounds { limit: 10 }),
        ])));
        let context = EvalContext::builder()
            .rounds(1)
            .submit_signal("done")
            .build();

        let report = evaluate(&policy, &context);
        assert_eq!(report.leaves.len(), 2);
        assert!(report.leaves[0].triggered);
        assert!(!report.leaves[1].triggered);
        assert!(report.leaves.iter().all(|evaluation| evaluation.negated));
        assert_eq!(report.leaves[1].evidence, vec!["rounds=1 limit=10"]);

        let matched = report.matched.as_ref().expect("not should match");
        assert_eq!(matched.path, "root.not");
        assert_eq!(matched.kind, "not");
        assert_eq!(
            matched.evidence,
            vec![
                "signal=done present=true",
                "rounds=1 limit=10",
                "negated=true"
            ]
        );

        // The `all` is false because max_rounds is false.
        let without_submit = evaluate(
            &policy_with(all(vec![
                leaf(TerminationLeaf::SubmitSignal {
                    signal: "done".to_string(),
                }),
                leaf(TerminationLeaf::MaxRounds { limit: 10 }),
            ])),
            &EvalContext::builder().rounds(1).build(),
        );
        assert!(without_submit.matched.is_none());
    }

    #[test]
    fn any_and_all_do_not_short_circuit() {
        let policy = policy_with(any(vec![
            leaf(TerminationLeaf::NoToolCalls),
            leaf(TerminationLeaf::MaxRounds { limit: 1 }),
            leaf(TerminationLeaf::SubmitSignal {
                signal: "late".to_string(),
            }),
        ]));
        let context = EvalContext::builder()
            .rounds(1)
            .submit_signal("late")
            .build();

        let report = evaluate(&policy, &context);
        assert_eq!(report.leaves.len(), 3);
        assert!(report.leaves.iter().all(|evaluation| evaluation.triggered));
        assert_eq!(
            report
                .leaves
                .iter()
                .filter(|evaluation| evaluation.triggered)
                .count(),
            3
        );
    }

    #[test]
    fn nested_not_uses_effective_negation() {
        let policy = policy_with(not(not(leaf(TerminationLeaf::MaxRounds { limit: 10 }))));

        let below = evaluate(&policy, &EvalContext::builder().rounds(1).build());
        assert!(below.matched.is_none());
        assert!(!below.leaves[0].triggered);
        assert!(!below.leaves[0].negated);

        let matched = evaluate(&policy, &EvalContext::builder().rounds(10).build());
        assert_eq!(matched.leaves[0].path, "root.not.child.not.child.leaf");
        assert!(matched.leaves[0].triggered);
        assert!(!matched.leaves[0].negated);
        assert_eq!(
            matched.matched.as_ref().expect("double not matches").path,
            "root.not"
        );
    }

    #[test]
    fn empty_any_is_false_and_empty_all_is_true() {
        let empty_any = policy_with(any(Vec::new()));
        let report = evaluate(&empty_any, &EvalContext::default());
        assert!(report.leaves.is_empty());
        assert!(report.matched.is_none());

        let empty_all = policy_with(all(Vec::new()));
        let report = evaluate(&empty_all, &EvalContext::default());
        assert!(report.leaves.is_empty());
        let matched = report.matched.as_ref().expect("empty all matches");
        assert_eq!(matched.path, "root.all");
        assert_eq!(matched.kind, "all");
        assert_eq!(matched.evidence, vec!["empty all node"]);
    }

    #[test]
    fn hard_guard_wins_over_a_matching_condition() {
        let policy = TerminationPolicy {
            root: leaf(TerminationLeaf::SubmitSignal {
                signal: "done".to_string(),
            }),
            evaluate_on: EvaluatePoint::AfterRound,
            reset_on: ResetPoint::RunStart,
            hard_guards: HardGuards {
                max_rounds: 5,
                ..guards()
            },
        };
        let context = EvalContext::builder()
            .rounds(5)
            .submit_signal("done")
            .build();

        let report = evaluate(&policy, &context);
        assert!(report.matched.is_some());
        assert_eq!(report.leaves.len(), 1);

        let hit = report.hard_guard.as_ref().expect("hard guard should hit");
        assert_eq!(hit.field, "max_rounds");
        assert_eq!(hit.limit, 5.0);
        assert_eq!(hit.observed, 5.0);
        assert_eq!(hit.evidence, vec!["rounds=5 limit=5"]);

        let stop = report.stop_reason().expect("stop reason");
        assert_eq!(stop.kind, StopKind::HardGuard);
        assert_eq!(stop.path, "hard_guards.max_rounds");
        assert_eq!(stop.evidence, vec!["rounds=5 limit=5"]);
        assert_eq!(stop.stop_message, "hard guard exceeded: max_rounds");
        assert!(stop.graceful);
    }

    #[test]
    fn each_hard_guard_is_checked() {
        let cases = [
            (
                HardGuards {
                    max_tokens: 120,
                    ..guards()
                },
                EvalContext::builder()
                    .session_tokens(100)
                    .agent_tokens(150)
                    .subtree_tokens(20)
                    .build(),
                "max_tokens",
                120.0,
                150.0,
                "scope=agent tokens=150 limit=120",
            ),
            (
                HardGuards {
                    max_cost_usd: 2.0,
                    ..guards()
                },
                EvalContext::builder().cost_usd(2.5).build(),
                "max_cost_usd",
                2.0,
                2.5,
                "cost_usd=2.5 limit_usd=2",
            ),
            (
                HardGuards {
                    max_wall_clock_ms: 1_000,
                    ..guards()
                },
                EvalContext::builder().elapsed_ms(1_000).build(),
                "max_wall_clock_ms",
                1_000.0,
                1_000.0,
                "elapsed_ms=1000 limit_ms=1000",
            ),
        ];

        for (hard_guards, context, field, limit, observed, evidence) in cases {
            let policy = TerminationPolicy {
                root: leaf(TerminationLeaf::NoToolCalls),
                evaluate_on: EvaluatePoint::AfterRound,
                reset_on: ResetPoint::RunStart,
                hard_guards,
            };
            let report = evaluate(&policy, &context);
            let hit = report.hard_guard.as_ref().expect("guard should hit");
            assert_eq!(hit.field, field);
            assert_eq!(hit.limit, limit);
            assert_eq!(hit.observed, observed);
            assert_eq!(hit.evidence, vec![evidence]);
            assert_eq!(
                report.stop_reason().expect("stop reason").kind,
                StopKind::HardGuard
            );
        }

        let below = evaluate(
            &leaf_policy(TerminationLeaf::MaxRounds { limit: 9 }),
            &EvalContext::builder()
                .rounds(1)
                .session_tokens(1)
                .cost_usd(0.1)
                .elapsed_ms(1)
                .build(),
        );
        assert!(below.hard_guard.is_none());
    }

    #[test]
    fn no_tool_calls_leaf_depends_on_last_round() {
        let policy = leaf_policy(TerminationLeaf::NoToolCalls);

        let idle = evaluate(
            &policy,
            &EvalContext::builder().last_round_tool_calls(0).build(),
        );
        assert!(idle.matched.is_some());
        assert_eq!(idle.leaves[0].evidence, vec!["last_round_tool_calls=0"]);

        let busy = evaluate(
            &policy,
            &EvalContext::builder().last_round_tool_calls(2).build(),
        );
        assert!(busy.matched.is_none());
        assert_eq!(busy.leaves[0].evidence, vec!["last_round_tool_calls=2"]);
    }

    #[test]
    fn no_progress_uses_caller_count_and_reports_detector() {
        let artifact = leaf_policy(TerminationLeaf::NoProgress {
            rounds: 3,
            detector: ProgressDetector::ArtifactDigest,
        });
        let context = EvalContext::builder()
            .no_progress_rounds(3)
            .progress_digest("sha256:aaa")
            .previous_progress_digest("sha256:aaa")
            .build();
        let report = evaluate(&artifact, &context);
        assert!(report.matched.is_some());
        assert_eq!(
            report.leaves[0].evidence,
            vec![
                "detector=artifact_digest no_progress_rounds=3 required_rounds=3 \
                 progress_digest_changed=false"
            ]
        );

        // P5 trusts the caller's count; a changed digest is reported but does
        // not override the counter.
        let changed = evaluate(
            &artifact,
            &EvalContext::builder()
                .no_progress_rounds(2)
                .progress_digest("sha256:bbb")
                .previous_progress_digest("sha256:aaa")
                .build(),
        );
        assert!(changed.matched.is_none());
        assert!(changed.leaves[0]
            .evidence
            .iter()
            .any(|line| line.contains("progress_digest_changed=true")));

        let repeat = leaf_policy(TerminationLeaf::NoProgress {
            rounds: 2,
            detector: ProgressDetector::StepRepeat,
        });
        let report = evaluate(
            &repeat,
            &EvalContext::builder()
                .no_progress_rounds(2)
                .last_round_tool_calls(1)
                .build(),
        );
        assert!(report.matched.is_some());
        assert_eq!(
            report.leaves[0].evidence,
            vec![
                "detector=step_repeat no_progress_rounds=2 required_rounds=2 \
                 last_round_tool_calls=1"
            ]
        );
    }

    #[test]
    fn handoff_external_and_submit_signals_trigger_only_on_match() {
        let handoff = leaf_policy(TerminationLeaf::Handoff {
            target: "reviewer".to_string(),
        });
        let hit = evaluate(
            &handoff,
            &EvalContext::builder().handoff_target("reviewer").build(),
        );
        assert!(hit.matched.is_some());
        assert_eq!(
            hit.leaves[0].evidence,
            vec!["handoff_target=reviewer target=reviewer"]
        );
        let miss = evaluate(
            &handoff,
            &EvalContext::builder().handoff_target("planner").build(),
        );
        assert!(miss.matched.is_none());
        assert_eq!(
            miss.leaves[0].evidence,
            vec!["handoff_target=planner target=reviewer"]
        );
        let none = evaluate(&handoff, &EvalContext::default());
        assert!(none.matched.is_none());
        assert_eq!(
            none.leaves[0].evidence,
            vec!["handoff_target=none target=reviewer"]
        );

        let external = leaf_policy(TerminationLeaf::External {
            signal_id: "deploy-approved".to_string(),
        });
        let present = evaluate(
            &external,
            &EvalContext::builder()
                .external_signal("deploy-approved")
                .build(),
        );
        assert!(present.matched.is_some());
        assert_eq!(
            present.leaves[0].evidence,
            vec!["signal_id=deploy-approved present=true"]
        );
        let absent = evaluate(&external, &EvalContext::default());
        assert!(absent.matched.is_none());
        assert_eq!(
            absent.leaves[0].evidence,
            vec!["signal_id=deploy-approved present=false"]
        );

        let submit = leaf_policy(TerminationLeaf::SubmitSignal {
            signal: "done".to_string(),
        });
        let submitted = evaluate(
            &submit,
            &EvalContext::builder().submit_signal("done").build(),
        );
        assert!(submitted.matched.is_some());
        assert_eq!(
            submitted.leaves[0].evidence,
            vec!["signal=done present=true"]
        );
        let not_submitted = evaluate(&submit, &EvalContext::default());
        assert!(not_submitted.matched.is_none());
    }

    #[test]
    fn token_budget_respects_scope() {
        let context = EvalContext::builder()
            .session_tokens(150)
            .agent_tokens(90)
            .subtree_tokens(40)
            .build();

        let session = evaluate(
            &leaf_policy(TerminationLeaf::TokenBudget {
                limit: 100,
                scope: TokenScope::Session,
            }),
            &context,
        );
        assert!(session.matched.is_some());
        assert_eq!(
            session.leaves[0].evidence,
            vec!["scope=session tokens=150 limit=100"]
        );

        let agent = evaluate(
            &leaf_policy(TerminationLeaf::TokenBudget {
                limit: 100,
                scope: TokenScope::Agent,
            }),
            &context,
        );
        assert!(agent.matched.is_none());
        assert_eq!(
            agent.leaves[0].evidence,
            vec!["scope=agent tokens=90 limit=100"]
        );

        let subtree = evaluate(
            &leaf_policy(TerminationLeaf::TokenBudget {
                limit: 40,
                scope: TokenScope::Subtree,
            }),
            &context,
        );
        assert!(subtree.matched.is_some());
        assert_eq!(
            subtree.leaves[0].evidence,
            vec!["scope=subtree tokens=40 limit=40"]
        );
    }

    #[test]
    fn cost_and_wall_clock_leaves_trigger_on_boundary() {
        let cost = leaf_policy(TerminationLeaf::CostBudget { limit_usd: 0.5 });
        let report = evaluate(&cost, &EvalContext::builder().cost_usd(0.5).build());
        assert!(report.matched.is_some());
        assert_eq!(
            report.leaves[0].evidence,
            vec!["cost_usd=0.5 limit_usd=0.5"]
        );

        let clock = leaf_policy(TerminationLeaf::WallClock { limit_ms: 10 });
        let report = evaluate(&clock, &EvalContext::builder().elapsed_ms(9).build());
        assert!(report.matched.is_none());
        assert_eq!(report.leaves[0].evidence, vec!["elapsed_ms=9 limit_ms=10"]);
    }

    #[test]
    fn evaluation_is_deterministic() {
        let policy = policy_with(any(vec![
            leaf(TerminationLeaf::MaxRounds { limit: 2 }),
            not(leaf(TerminationLeaf::NoToolCalls)),
            all(vec![
                leaf(TerminationLeaf::External {
                    signal_id: "deploy".to_string(),
                }),
                leaf(TerminationLeaf::TokenBudget {
                    limit: 50,
                    scope: TokenScope::Agent,
                }),
            ]),
        ]));
        let context = EvalContext::builder()
            .rounds(1)
            .agent_tokens(60)
            .last_round_tool_calls(1)
            .external_signal("deploy")
            .build();

        let first = evaluate(&policy, &context);
        let second = evaluate(&policy, &context);
        assert_eq!(first, second);
        assert_eq!(
            serde_json::to_value(&first).expect("serialize first"),
            serde_json::to_value(&second).expect("serialize second")
        );
        assert!(first.matched.is_some());
    }

    #[test]
    fn policy_and_report_round_trip_through_json() {
        let policy = policy_with(any(vec![
            leaf(TerminationLeaf::MaxRounds { limit: 3 }),
            not(all(vec![
                leaf(TerminationLeaf::TokenBudget {
                    limit: 100,
                    scope: TokenScope::Agent,
                }),
                leaf(TerminationLeaf::NoProgress {
                    rounds: 2,
                    detector: ProgressDetector::StepRepeat,
                }),
            ])),
        ]));
        let value = serde_json::to_value(&policy).expect("serialize policy");
        // SPEC §5.1: combinator nodes carry `op`; a leaf node is the leaf
        // object itself and does not gain an extra `op`.
        assert_eq!(
            serde_json::to_value(&policy.root).expect("serialize root"),
            json!({
                "op": "any",
                "children": [
                    {"kind": "max_rounds", "limit": 3},
                    {
                        "op": "not",
                        "child": {
                            "op": "all",
                            "children": [
                                {"kind": "token_budget", "limit": 100, "scope": "agent"},
                                {
                                    "kind": "no_progress",
                                    "rounds": 2,
                                    "detector": "step_repeat"
                                }
                            ]
                        }
                    }
                ]
            })
        );
        let restored: TerminationPolicy =
            serde_json::from_value(value).expect("deserialize policy");
        assert_eq!(restored, policy);

        let report = evaluate(&policy, &EvalContext::builder().rounds(3).build());
        let value = serde_json::to_value(&report).expect("serialize report");
        let restored: EvaluationReport = serde_json::from_value(value).expect("deserialize report");
        assert_eq!(restored, report);

        // `negated` is omitted when false.
        let leaf_value =
            serde_json::to_value(TerminationLeaf::NoToolCalls).expect("serialize leaf");
        assert_eq!(leaf_value, json!({"kind": "no_tool_calls"}));
    }
}

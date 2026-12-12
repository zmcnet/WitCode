//! L2 structured summarisation: keep recent turns, fold older ones.
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §4 and
//! `data/SPEC-v2.md` §10.1–§10.2.
//!
//! The canonical transcript is never modified. L2 produces a projection made of
//! one summary message plus the most recent `keep_recent_turns` user turns. A
//! summary is only accepted after schema, covered-range and budget validation;
//! every summarizer failure is retried once and then falls back to L3 snapshot
//! rebuild.

use std::collections::HashSet;

use super::l3::{rebuild_from_snapshot, L3Outcome, SnapshotProvider};
use super::summary::{
    estimate_messages_tokens, estimate_text_tokens, ArtifactKind, ArtifactStatus, ContextSummary,
    CoveredRange, Summarizer, SummaryBudget, SummaryError, SummaryMessage, SummaryProvenance,
};
use super::{
    CacheBreakEstimate, CompactionOutcome, ContextError, ContextPolicy, Layer, PreparedContext,
};

/// Number of summarizer attempts before falling back to L3 (initial + retry).
pub const SUMMARY_ATTEMPTS: u8 = 2;

/// Pure L2 plan: which messages are folded and which stay verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct L2Plan {
    /// Older messages folded into the summary.
    pub folded: Vec<SummaryMessage>,
    /// Recent messages kept verbatim.
    pub retained: Vec<SummaryMessage>,
    /// Canonical range covered by `folded`.
    pub covered: CoveredRange,
}

impl L2Plan {
    /// Returns `true` when there is nothing old enough to summarise.
    pub fn is_noop(&self) -> bool {
        self.folded.is_empty()
    }
}

/// Splits a projection at the start of the `keep_recent_turns`-th newest user turn.
///
/// The split always happens at a user message, so assistant/tool call pairs from
/// older turns are folded together and the retained tail always begins a fresh
/// turn. Messages before the first user turn (for example project instructions)
/// are folded and restored through the reload whitelist.
pub fn plan_l2(messages: &[SummaryMessage], keep_recent_turns: usize) -> L2Plan {
    let user_turns: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.is_user_turn())
        .map(|(index, _)| index)
        .collect();

    let cut = if keep_recent_turns == 0 {
        messages.len()
    } else if user_turns.len() > keep_recent_turns {
        user_turns[user_turns.len() - keep_recent_turns]
    } else {
        0
    };

    let folded = messages[..cut].to_vec();
    let retained = messages[cut..].to_vec();
    let covered = if folded.is_empty() {
        CoveredRange::new(0, 0, Vec::new())
    } else {
        CoveredRange::from_messages(&folded)
    };

    L2Plan {
        folded,
        retained,
        covered,
    }
}

/// Field carried by a projection-only L2/L3 result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReloadKind {
    /// Root instruction file (for example `AGENTS.md`).
    Instruction,
    /// Execution plan / spec file.
    Plan,
    /// File recently touched in the covered range.
    RecentFileAnchor,
}

/// One whitelisted post-summary reload.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReloadRequest {
    /// Short audit label.
    pub label: String,
    /// Path to reload.
    pub path: String,
    /// Why the path is reloaded.
    pub kind: ReloadKind,
}

/// Whitelist controlling what is reloaded after a summary.
///
/// Arbitrary old tool output is never reloaded: only root instructions, the
/// plan/spec and file anchors the summary already mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadWhitelist {
    /// Root instruction files, loaded first.
    pub instruction_files: Vec<String>,
    /// Plan/spec files, loaded second.
    pub plan_files: Vec<String>,
    /// Maximum number of recent file anchors extracted from `summary.artifacts`.
    pub max_recent_file_anchors: usize,
    /// Token budget for reloaded content (planning is unbudgeted).
    pub max_reload_tokens: u64,
}

impl Default for ReloadWhitelist {
    fn default() -> Self {
        Self {
            instruction_files: vec!["AGENTS.md".to_owned()],
            plan_files: vec!["data/DEVELOPMENT-PLAN.md".to_owned()],
            max_recent_file_anchors: 3,
            max_reload_tokens: 4_000,
        }
    }
}

/// Builds the ordered, de-duplicated reload plan for `summary`.
///
/// Order is stable: instructions, then plans, then recent file anchors in
/// summary order. Deleted files are never reloaded.
pub fn plan_reloads(whitelist: &ReloadWhitelist, summary: &ContextSummary) -> Vec<ReloadRequest> {
    let mut seen = HashSet::new();
    let mut requests = Vec::new();

    for (index, path) in whitelist.instruction_files.iter().enumerate() {
        let _ = push_reload(
            &mut requests,
            &mut seen,
            path,
            ReloadKind::Instruction,
            format!("instruction[{index}]"),
        );
    }
    for (index, path) in whitelist.plan_files.iter().enumerate() {
        let _ = push_reload(
            &mut requests,
            &mut seen,
            path,
            ReloadKind::Plan,
            format!("plan[{index}]"),
        );
    }

    let mut recent = 0usize;
    for artifact in &summary.artifacts {
        if recent >= whitelist.max_recent_file_anchors {
            break;
        }
        if artifact.kind != ArtifactKind::File || artifact.status == ArtifactStatus::Deleted {
            continue;
        }
        if push_reload(
            &mut requests,
            &mut seen,
            &artifact.r#ref,
            ReloadKind::RecentFileAnchor,
            format!("anchor:{}", recent + 1),
        ) {
            recent += 1;
        }
    }

    requests
}

fn push_reload(
    requests: &mut Vec<ReloadRequest>,
    seen: &mut HashSet<String>,
    path: &str,
    kind: ReloadKind,
    label: String,
) -> bool {
    if path.trim().is_empty() || !seen.insert(path.to_owned()) {
        return false;
    }
    requests.push(ReloadRequest {
        label,
        path: path.to_owned(),
        kind,
    });
    true
}

/// Loaded content of one [`ReloadRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadedAnchor {
    /// Original request.
    pub request: ReloadRequest,
    /// File/instruction content.
    pub content: String,
    /// Estimated content tokens.
    pub tokens: u64,
}

/// Loads whitelisted anchors after a summary was accepted.
///
/// Content loading is injected so P12 stays filesystem-free in unit tests; the
/// session pipeline supplies a workspace-rooted loader. Loader errors propagate
/// (fail closed) rather than silently omitting an instruction file.
pub trait AnchorLoader {
    /// Loads one whitelisted path.
    fn load(&self, request: &ReloadRequest) -> Result<String, ContextError>;
}

/// Loads a reload plan in order until `max_tokens` would be exceeded.
pub fn load_reload_plan(
    requests: &[ReloadRequest],
    loader: &dyn AnchorLoader,
    max_tokens: u64,
) -> Result<Vec<ReloadedAnchor>, ContextError> {
    let mut loaded = Vec::new();
    let mut used = 0u64;
    for request in requests {
        let content = loader.load(request)?;
        let tokens = estimate_text_tokens(&content);
        if used.saturating_add(tokens) > max_tokens {
            break;
        }
        used = used.saturating_add(tokens);
        loaded.push(ReloadedAnchor {
            request: request.clone(),
            content,
            tokens,
        });
    }
    Ok(loaded)
}

/// Successful L2 summarisation.
#[derive(Debug, Clone, PartialEq)]
pub struct L2Applied {
    /// Validated structured summary.
    pub summary: ContextSummary,
    /// Model/prompt/token provenance.
    pub provenance: SummaryProvenance,
    /// Recent messages kept verbatim.
    pub retained: Vec<SummaryMessage>,
    /// Range covered by the summary.
    pub covered: CoveredRange,
    /// Whitelisted anchors to reload after the summary.
    pub reload_plan: Vec<ReloadRequest>,
    /// Cache-break estimate for the summary prefix.
    pub cache_break: CacheBreakEstimate,
    /// Layers applied (always `L2`).
    pub applied_layers: Vec<Layer>,
    /// Summarizer attempts used (1 or 2).
    pub attempts: u8,
}

impl L2Applied {
    /// Provider-ready message that carries the summary in place of folded turns.
    pub fn summary_message(&self) -> SummaryMessage {
        SummaryMessage::new(
            self.covered.from_seq,
            format!(
                "summary:{}..{}@v{}",
                self.covered.from_seq, self.covered.to_seq, self.summary.v
            ),
            "user",
            self.summary.render(),
        )
    }

    /// Builds the shared compaction outcome for event/audit logging.
    pub fn to_compaction_outcome(&self) -> CompactionOutcome {
        CompactionOutcome {
            layer: Layer::L2,
            applied: true,
            tokens_before: self.cache_break.before_tokens,
            tokens_after: self.cache_break.after_tokens,
            tokens_saved: self
                .cache_break
                .before_tokens
                .saturating_sub(self.cache_break.after_tokens),
            items_affected: self.covered.message_ids.len(),
            artifacts: Vec::new(),
            cache_break: Some(self.cache_break),
            skipped_reason: None,
        }
    }
}

/// Result of an L2 pass: either a structured summary or an L3 rebuild.
#[derive(Debug, Clone, PartialEq)]
pub enum L2Outcome {
    /// L2 succeeded and replaced older turns with a structured summary.
    Summarized(Box<L2Applied>),
    /// L2 failed validation twice (or exceeded budget) and L3 rebuilt the segment.
    Snapshot(Box<L3Outcome>),
}

impl L2Outcome {
    /// Layer selection for this outcome.
    pub fn layer(&self) -> Layer {
        match self {
            Self::Summarized(_) => Layer::L2,
            Self::Snapshot(_) => Layer::L3,
        }
    }

    /// Layers applied by this outcome.
    pub fn applied_layers(&self) -> &[Layer] {
        match self {
            Self::Summarized(applied) => &applied.applied_layers,
            Self::Snapshot(rebuilt) => &rebuilt.applied_layers,
        }
    }

    /// Cache-break estimate for this outcome.
    pub fn cache_break(&self) -> &CacheBreakEstimate {
        match self {
            Self::Summarized(applied) => &applied.cache_break,
            Self::Snapshot(rebuilt) => &rebuilt.cache_break,
        }
    }

    /// Builds the shared compaction outcome for event/audit logging.
    pub fn to_compaction_outcome(&self) -> CompactionOutcome {
        match self {
            Self::Summarized(applied) => applied.to_compaction_outcome(),
            Self::Snapshot(rebuilt) => rebuilt.to_compaction_outcome(),
        }
    }

    /// Builds the provider-ready projection for this outcome.
    ///
    /// L3 has no structured summary, so `summary` is `None` in that case.
    pub fn to_prepared_context(&self) -> PreparedContext<ContextSummary> {
        match self {
            Self::Summarized(applied) => {
                let mut messages = Vec::with_capacity(applied.retained.len() + 1);
                messages.push(applied.summary_message().model_message());
                messages.extend(applied.retained.iter().map(SummaryMessage::model_message));
                PreparedContext {
                    messages,
                    artifacts: summary_artifacts(&applied.summary),
                    tokens_estimated: applied.cache_break.after_tokens,
                    cache_break_estimate: applied.cache_break.estimated_invalidated_tokens,
                    summary: Some(applied.summary.clone()),
                    applied_layers: applied.applied_layers.clone(),
                }
            }
            Self::Snapshot(rebuilt) => {
                let prepared = rebuilt.to_prepared_context();
                PreparedContext {
                    messages: prepared.messages,
                    tokens_estimated: prepared.tokens_estimated,
                    cache_break_estimate: prepared.cache_break_estimate,
                    applied_layers: prepared.applied_layers,
                    summary: None,
                    artifacts: prepared.artifacts,
                }
            }
        }
    }
}

/// Settings L2 needs from [`ContextPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct L2Settings {
    /// Number of recent user turns kept verbatim.
    pub keep_recent_turns: usize,
    /// Target window in tokens (context window after `target_pct`).
    pub target_window_tokens: u64,
}

impl L2Settings {
    /// Extracts L2 settings from the shared policy.
    pub fn from_policy(policy: &ContextPolicy) -> Self {
        Self {
            keep_recent_turns: policy.keep_recent_turns,
            target_window_tokens: policy.target_tokens(),
        }
    }

    /// Summary budget (10% of the target window).
    pub fn summary_budget(&self) -> SummaryBudget {
        SummaryBudget::new(self.target_window_tokens)
    }
}

/// Runs the summarizer up to [`SUMMARY_ATTEMPTS`] times.
///
/// An attempt is accepted only when the returned summary validates, covers
/// exactly `plan.covered`, and fits the ten-percent budget. The last error is
/// returned when both attempts fail; callers then fall back to L3.
pub fn summarize_with_retry(
    plan: &L2Plan,
    budget: SummaryBudget,
    summarizer: &dyn Summarizer,
) -> Result<(ContextSummary, u8), SummaryError> {
    let mut last_error = None;
    for attempt in 1..=SUMMARY_ATTEMPTS {
        let result = summarizer
            .summarize(&plan.folded, plan.covered.clone(), budget)
            .and_then(|summary| {
                summary.validate_for(&plan.covered)?;
                budget.check(&summary)?;
                Ok(summary)
            });
        match result {
            Ok(summary) => return Ok((summary, attempt)),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| SummaryError::Backend("no summary attempt ran".to_owned())))
}

/// Applies L2 using the shared [`ContextPolicy`].
pub fn apply_l2(
    messages: &[SummaryMessage],
    policy: &ContextPolicy,
    summarizer: &dyn Summarizer,
    snapshots: &dyn SnapshotProvider,
    whitelist: &ReloadWhitelist,
) -> Result<Option<L2Outcome>, ContextError> {
    apply_l2_with_settings(
        messages,
        L2Settings::from_policy(policy),
        summarizer,
        snapshots,
        whitelist,
    )
}

/// Applies L2 with explicit settings (avoids constructing a full policy in tests).
pub fn apply_l2_with_settings(
    messages: &[SummaryMessage],
    settings: L2Settings,
    summarizer: &dyn Summarizer,
    snapshots: &dyn SnapshotProvider,
    whitelist: &ReloadWhitelist,
) -> Result<Option<L2Outcome>, ContextError> {
    let plan = plan_l2(messages, settings.keep_recent_turns);
    if plan.is_noop() {
        return Ok(None);
    }

    let budget = settings.summary_budget();
    match summarize_with_retry(&plan, budget, summarizer) {
        Ok((summary, attempts)) => {
            let summary_message = SummaryMessage::new(
                plan.covered.from_seq,
                format!(
                    "summary:{}..{}@v{}",
                    plan.covered.from_seq, plan.covered.to_seq, summary.v
                ),
                "user",
                summary.render(),
            );
            let before_tokens = estimate_messages_tokens(messages);
            let after_tokens = estimate_messages_tokens(&plan.retained).saturating_add(
                estimate_messages_tokens(std::slice::from_ref(&summary_message)),
            );
            let reload_plan = plan_reloads(whitelist, &summary);
            let provenance = SummaryProvenance {
                summary_model: summarizer.model_id().to_owned(),
                summary_prompt_version: summarizer.prompt_version().to_owned(),
                tokens: summary.estimated_tokens(),
                covered: plan.covered.clone(),
                attempts,
            };
            Ok(Some(L2Outcome::Summarized(Box::new(L2Applied {
                summary,
                provenance,
                retained: plan.retained,
                covered: plan.covered,
                reload_plan,
                cache_break: CacheBreakEstimate {
                    layer: Layer::L2,
                    before_tokens,
                    after_tokens,
                    estimated_invalidated_tokens: before_tokens,
                },
                applied_layers: vec![Layer::L2],
                attempts,
            }))))
        }
        Err(_) => {
            let up_to_seq = messages.last().map_or(0, |message| message.seq);
            let rebuilt = rebuild_from_snapshot(messages, up_to_seq, snapshots)?;
            Ok(Some(L2Outcome::Snapshot(Box::new(rebuilt))))
        }
    }
}

fn summary_artifacts(summary: &ContextSummary) -> Vec<super::ArtifactRef> {
    let mut seen = HashSet::new();
    summary
        .artifacts
        .iter()
        .filter_map(|artifact| super::parse_ref(&artifact.r#ref).ok())
        .filter(|reference| seen.insert(reference.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::l3::{FakeSnapshotProvider, SessionSnapshot};
    use crate::context::summary::{FakeSummarizer, SummaryError};

    fn message(seq: u64, id: &str, role: &str, content: &str) -> SummaryMessage {
        SummaryMessage::new(seq, id, role, content)
    }

    fn history() -> Vec<SummaryMessage> {
        vec![
            message(1, "m1", "user", "first turn"),
            message(2, "m2", "assistant", "first answer"),
            message(3, "m3", "tool", "first result"),
            message(4, "m4", "user", "second turn"),
            message(5, "m5", "assistant", "second answer"),
            message(6, "m6", "user", "current turn"),
            message(7, "m7", "assistant", "current answer"),
        ]
    }

    fn summary_for(covered: &CoveredRange) -> ContextSummary {
        ContextSummary::new(covered.clone(), "continue the task")
    }

    fn settings(keep_recent_turns: usize) -> L2Settings {
        L2Settings {
            keep_recent_turns,
            target_window_tokens: 100_000,
        }
    }

    fn snapshots_covering(up_to_seq: u64) -> FakeSnapshotProvider {
        FakeSnapshotProvider::single(SessionSnapshot::new("snap-1", up_to_seq, "log:file@10"))
    }

    #[test]
    fn plan_keeps_the_most_recent_turns_verbatim() {
        let messages = history();
        let plan = plan_l2(&messages, 2);

        assert_eq!(
            plan.folded
                .iter()
                .map(|m| m.message_id.as_str())
                .collect::<Vec<_>>(),
            vec!["m1", "m2", "m3"]
        );
        assert_eq!(
            plan.retained
                .iter()
                .map(|m| m.message_id.as_str())
                .collect::<Vec<_>>(),
            vec!["m4", "m5", "m6", "m7"]
        );
        assert_eq!(plan.covered.from_seq, 1);
        assert_eq!(plan.covered.to_seq, 3);
        assert_eq!(plan.covered.message_ids, vec!["m1", "m2", "m3"]);
    }

    #[test]
    fn plan_is_noop_when_all_turns_fit() {
        let messages = history();
        let plan = plan_l2(&messages, 4);
        assert!(plan.is_noop());
        assert!(plan.retained.len() == messages.len());
    }

    #[test]
    fn summary_success_keeps_tail_and_never_mutates_history() {
        let messages = history();
        let original = messages.clone();
        let plan = plan_l2(&messages, 2);
        let fake = FakeSummarizer::succeeding(summary_for(&plan.covered));
        let provider = snapshots_covering(7);
        let whitelist = ReloadWhitelist::default();

        let outcome = apply_l2_with_settings(&messages, settings(2), &fake, &provider, &whitelist)
            .expect("L2 should succeed")
            .expect("there is history to fold");

        assert_eq!(outcome.layer(), Layer::L2);
        assert_eq!(messages, original, "canonical history must not be mutated");
        let L2Outcome::Summarized(applied) = &outcome else {
            panic!("expected L2 summary");
        };
        assert_eq!(applied.retained, plan.retained);
        assert_eq!(applied.attempts, 1);
        assert_eq!(applied.provenance.attempts, 1);
        assert_eq!(applied.cache_break.layer, Layer::L2);
        assert!(applied.cache_break.before_tokens > 0);
        assert!(applied.cache_break.estimated_invalidated_tokens > 0);
        assert_eq!(
            applied.reload_plan[0],
            ReloadRequest {
                label: "instruction[0]".to_owned(),
                path: "AGENTS.md".to_owned(),
                kind: ReloadKind::Instruction,
            }
        );
        assert_eq!(fake.calls().len(), 1);

        let prepared = outcome.to_prepared_context();
        assert_eq!(prepared.applied_layers, vec![Layer::L2]);
        assert!(prepared.summary.is_some());
        assert_eq!(prepared.messages.len(), plan.retained.len() + 1);
        assert!(prepared.messages[0].content.starts_with("[context-summary"));

        let compaction = outcome.to_compaction_outcome();
        assert_eq!(compaction.layer, Layer::L2);
        assert!(compaction.applied);
        assert!(compaction.tokens_saved > 0);
        assert_eq!(compaction.items_affected, 3);
        assert!(compaction.cache_break.is_some());
    }

    #[test]
    fn l2_never_mutates_the_canonical_input_bytes() {
        let messages = history();
        let before = serde_json::to_vec(&messages).expect("serialize before");
        let plan = plan_l2(&messages, 2);
        let fake = FakeSummarizer::succeeding(summary_for(&plan.covered));
        let provider = snapshots_covering(7);

        let _ = apply_l2_with_settings(
            &messages,
            settings(2),
            &fake,
            &provider,
            &ReloadWhitelist::default(),
        )
        .expect("L2 succeeds")
        .expect("history to fold");

        let after = serde_json::to_vec(&messages).expect("serialize after");
        assert_eq!(before, after, "L2 must not mutate canonical messages");
    }

    #[test]
    fn prepared_context_carries_parseable_summary_artifacts() {
        let messages = history();
        let plan = plan_l2(&messages, 2);
        let mut summary = summary_for(&plan.covered);
        summary
            .artifacts
            .push(super::super::summary::ArtifactSummary {
                r#ref: format!("artifact://session-1/{}", "a".repeat(64)),
                kind: ArtifactKind::Output,
                status: ArtifactStatus::Created,
                note: None,
            });
        summary
            .artifacts
            .push(super::super::summary::ArtifactSummary {
                r#ref: "src/lib.rs".to_owned(),
                kind: ArtifactKind::File,
                status: ArtifactStatus::Modified,
                note: None,
            });
        let fake = FakeSummarizer::succeeding(summary);
        let provider = snapshots_covering(7);

        let outcome = apply_l2_with_settings(
            &messages,
            settings(2),
            &fake,
            &provider,
            &ReloadWhitelist::default(),
        )
        .expect("L2 succeeds")
        .expect("history to fold");
        let prepared = outcome.to_prepared_context();
        assert_eq!(prepared.artifacts.len(), 1);
        assert_eq!(prepared.artifacts[0].session, "session-1");
    }

    #[test]
    fn validation_failure_is_retried_once_then_succeeds() {
        let messages = history();
        let plan = plan_l2(&messages, 2);
        let mut invalid = summary_for(&plan.covered);
        invalid.goal = String::new();
        let fake = FakeSummarizer::new([Ok(invalid), Ok(summary_for(&plan.covered))]);
        let provider = snapshots_covering(7);

        let outcome = apply_l2_with_settings(
            &messages,
            settings(2),
            &fake,
            &provider,
            &ReloadWhitelist::default(),
        )
        .expect("retry succeeds")
        .expect("history to fold");

        assert!(matches!(outcome, L2Outcome::Summarized(_)));
        assert_eq!(fake.calls().len(), 2);
        match outcome {
            L2Outcome::Summarized(applied) => assert_eq!(applied.attempts, 2),
            L2Outcome::Snapshot(_) => panic!("expected summary"),
        }
    }

    #[test]
    fn two_invalid_summaries_fall_back_to_snapshot() {
        let messages = history();
        let plan = plan_l2(&messages, 2);
        let mut invalid = summary_for(&plan.covered);
        invalid.covered = CoveredRange::new(1, 2, vec!["m1".to_owned()]);
        let fake = FakeSummarizer::new([Ok(invalid.clone()), Ok(invalid)]);
        let provider = snapshots_covering(3);
        let original = messages.clone();

        let outcome = apply_l2_with_settings(
            &messages,
            settings(2),
            &fake,
            &provider,
            &ReloadWhitelist::default(),
        )
        .expect("snapshot fallback")
        .expect("history to fold");

        assert_eq!(outcome.layer(), Layer::L3);
        let L2Outcome::Snapshot(rebuilt) = &outcome else {
            panic!("expected L3 rebuild");
        };
        assert_eq!(rebuilt.snapshot.snapshot_id, "snap-1");
        assert_eq!(rebuilt.applied_layers, vec![Layer::L3]);
        assert_eq!(rebuilt.cache_break.layer, Layer::L3);
        assert_eq!(messages, original);
        assert_eq!(fake.calls().len(), 2);
    }

    #[test]
    fn over_budget_summaries_fall_back_to_snapshot() {
        let messages = history();
        let plan = plan_l2(&messages, 2);
        let mut huge = summary_for(&plan.covered);
        huge.goal = "x".repeat(50_000);
        let fake = FakeSummarizer::new([Ok(huge.clone()), Ok(huge)]);
        let provider = snapshots_covering(3);
        let settings = L2Settings {
            keep_recent_turns: 2,
            target_window_tokens: 1_000,
        };

        let outcome = apply_l2_with_settings(
            &messages,
            settings,
            &fake,
            &provider,
            &ReloadWhitelist::default(),
        )
        .expect("snapshot fallback")
        .expect("history to fold");

        assert!(matches!(outcome, L2Outcome::Snapshot(_)));
        assert_eq!(fake.calls().len(), 2);
    }

    #[test]
    fn backend_error_is_retried_once() {
        let messages = history();
        let plan = plan_l2(&messages, 2);
        let fake = FakeSummarizer::new([
            Err(SummaryError::Backend("timeout".to_owned())),
            Ok(summary_for(&plan.covered)),
        ]);
        let provider = snapshots_covering(7);

        let outcome = apply_l2_with_settings(
            &messages,
            settings(2),
            &fake,
            &provider,
            &ReloadWhitelist::default(),
        )
        .expect("retry succeeds")
        .expect("history to fold");

        assert!(matches!(outcome, L2Outcome::Summarized(_)));
        assert_eq!(fake.calls().len(), 2);
    }

    #[test]
    fn missing_snapshot_after_summary_failure_is_an_explicit_error() {
        let messages = history();
        let fake = FakeSummarizer::new([
            Err(SummaryError::Backend("boom".to_owned())),
            Err(SummaryError::Backend("boom".to_owned())),
        ]);

        let error = apply_l2_with_settings(
            &messages,
            settings(2),
            &fake,
            &FakeSnapshotProvider::default(),
            &ReloadWhitelist::default(),
        )
        .expect_err("missing snapshot must fail closed");

        assert!(matches!(error, ContextError::Snapshot(_)));
    }

    #[test]
    fn no_foldable_history_returns_none_without_calling_the_summarizer() {
        let messages = history();
        let fake = FakeSummarizer::succeeding(summary_for(&CoveredRange::new(
            1,
            3,
            vec!["m1".to_owned()],
        )));
        let outcome = apply_l2_with_settings(
            &messages,
            settings(10),
            &fake,
            &FakeSnapshotProvider::default(),
            &ReloadWhitelist::default(),
        )
        .expect("no-op");
        assert!(outcome.is_none());
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn reload_plan_is_ordered_and_deduplicated() {
        let mut summary = summary_for(&CoveredRange::new(1, 3, vec!["m1".to_owned()]));
        summary
            .artifacts
            .push(super::super::summary::ArtifactSummary {
                r#ref: "src/lib.rs".to_owned(),
                kind: ArtifactKind::File,
                status: ArtifactStatus::Modified,
                note: None,
            });
        summary
            .artifacts
            .push(super::super::summary::ArtifactSummary {
                r#ref: "AGENTS.md".to_owned(),
                kind: ArtifactKind::File,
                status: ArtifactStatus::Modified,
                note: None,
            });
        summary
            .artifacts
            .push(super::super::summary::ArtifactSummary {
                r#ref: "src/deleted.rs".to_owned(),
                kind: ArtifactKind::File,
                status: ArtifactStatus::Deleted,
                note: None,
            });
        summary
            .artifacts
            .push(super::super::summary::ArtifactSummary {
                r#ref: "https://example.com".to_owned(),
                kind: ArtifactKind::Url,
                status: ArtifactStatus::Created,
                note: None,
            });

        let plan = plan_reloads(&ReloadWhitelist::default(), &summary);
        let paths: Vec<&str> = plan.iter().map(|request| request.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["AGENTS.md", "data/DEVELOPMENT-PLAN.md", "src/lib.rs"]
        );
        assert_eq!(plan[0].kind, ReloadKind::Instruction);
        assert_eq!(plan[1].kind, ReloadKind::Plan);
        assert_eq!(plan[2].kind, ReloadKind::RecentFileAnchor);
    }

    #[test]
    fn settings_from_policy_use_the_input_budget() {
        let policy = ContextPolicy::new(200_000, 20_000);
        let settings = L2Settings::from_policy(&policy);
        assert_eq!(settings.keep_recent_turns, policy.keep_recent_turns);
        assert_eq!(settings.target_window_tokens, 126_000);
        assert_eq!(settings.summary_budget().token_limit(), 12_600);
    }

    #[test]
    fn target_window_uses_policy_percentage() {
        // ContextPolicy has private/extra fields in some builds; this test only
        // exercises the arithmetic through settings.
        let settings = L2Settings {
            keep_recent_turns: 0,
            target_window_tokens: 70_000,
        };
        assert_eq!(settings.summary_budget().token_limit(), 7_000);
    }
}

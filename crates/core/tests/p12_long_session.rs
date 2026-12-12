//! P12-D: 200k-token long-session compaction, exact recall and hysteresis.
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §1–§9 and
//! `data/SPEC-v2.md` §10.1–§10.6.
//!
//! The test builds a real session log (~200k estimated tokens) through the
//! public `SessionStore`/`derive_messages` surface, projects it through L0
//! (output safety), L1 (clear old tool pairs) and L2 (structured summary), and
//! verifies that:
//!
//! - the compacted projection fits inside `context_window - max_output_tokens`;
//! - every critical path/command/error anchor survives verbatim in the summary;
//! - `exact` output is recallable byte-for-byte and L1 pointers are recallable;
//! - `cache_break_estimate` is recorded and positive;
//! - cooldown/hysteresis prevent an immediate recompaction;
//! - the canonical event log and derived transcript are unchanged.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use tempfile::TempDir;
use witcode_core::context::l1::{clear_old_tool_results, L1Config};
use witcode_core::context::l2::{apply_l2, plan_l2, L2Outcome, ReloadWhitelist};
use witcode_core::context::l3::{
    rebuild_from_snapshot, FakeSnapshotProvider, SessionSnapshot, SnapshotProvider,
};
use witcode_core::context::offload::{ingest_tool_result_with_policy, ToolResultInput};
use witcode_core::context::output_safety::OutputSafetyMode;
use witcode_core::context::policy::{ContextPolicy, ContextState, PolicyAction, PolicyReason};
use witcode_core::context::summary::{
    estimate_messages_tokens, ContextSummary, CoveredRange, Summarizer, SummaryBudget,
    SummaryError, SummaryMessage, ToolOutcomeStatus, ToolOutcomeSummary, VerbatimItem,
};
use witcode_core::context::{
    estimate_messages_tokens as estimate_model_messages_tokens, Layer, PreparedContext,
    ToolResultStatus,
};
use witcode_core::events::Event;
use witcode_core::recall::{parse_ref, ArtifactRef, ArtifactStore};
use witcode_core::session::derive::{derive_messages, ModelMessage, ToolCall};
use witcode_core::session::{SessionMeta, SessionStore};

const SESSION_ID: &str = "0199c0f0-0000-7000-8000-00000000d12d";
const WORKSPACE_KEY: &str = "p12-long-session";
const ROUND: u64 = 12;
const TARGET_TOKENS: u64 = 200_000;

// ---------------------------------------------------------------------------
// deterministic fixture generation
// ---------------------------------------------------------------------------

/// Small deterministic PRNG (LCG) so the fixture is reproducible.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn range(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

const WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
    "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango",
    "uniform", "victor", "whiskey", "xray", "yankee", "zulu",
];

/// Deterministic filler text of at least `chars` bytes (ASCII).
fn filler(rng: &mut Lcg, chars: usize, tag: &str) -> String {
    let mut out = String::with_capacity(chars + 64);
    let mut line = 0usize;
    while out.len() < chars {
        out.push_str(&format!("[{tag}-{line:05}] "));
        for _ in 0..10 {
            out.push_str(WORDS[rng.range(WORDS.len())]);
            out.push(' ');
        }
        out.push('\n');
        line += 1;
    }
    out
}

fn body_with_anchor(rng: &mut Lcg, chars: usize, tag: &str, anchor: &str) -> String {
    let mut out = String::with_capacity(chars + 160);
    out.push_str(&format!("ANCHOR {anchor}\n"));
    out.push_str(&filler(rng, chars / 3, tag));
    out.push_str(&format!("ANCHOR {anchor}\n"));
    out.push_str(&filler(rng, chars / 3, tag));
    out.push_str("error: E0433 failed to resolve: use of undeclared crate or module\n");
    out.push_str(&filler(rng, chars / 4, tag));
    out.push_str(&format!("ANCHOR {anchor}\n"));
    out
}

struct TurnSpec {
    tool: &'static str,
    mode: OutputSafetyMode,
    body_chars: usize,
    failed: bool,
    target: String,
}

fn turn_specs() -> Vec<TurnSpec> {
    let mut specs = Vec::new();
    for index in 0..30usize {
        let target = format!("src/p12/module_{index:02}.rs");
        let spec = match index % 6 {
            0 => TurnSpec {
                tool: "read_file",
                mode: OutputSafetyMode::Exact,
                body_chars: 60_000,
                failed: false,
                target,
            },
            1 => TurnSpec {
                tool: "grep",
                mode: OutputSafetyMode::Compact,
                body_chars: 30_000,
                failed: false,
                target: format!("query-p12-{index:02}"),
            },
            2 => TurnSpec {
                tool: "shell",
                mode: OutputSafetyMode::Compact,
                body_chars: 10_000,
                failed: true,
                target: format!(
                    "cargo test -p witcode-core --test p12_long_session -- turn {index}"
                ),
            },
            3 => TurnSpec {
                tool: "shell",
                mode: OutputSafetyMode::Compact,
                body_chars: 24_000,
                failed: false,
                target: format!("cargo check -p witcode-core --turn {index}"),
            },
            4 => TurnSpec {
                tool: "read_file",
                mode: OutputSafetyMode::Exact,
                body_chars: 24_000,
                failed: false,
                target,
            },
            _ => TurnSpec {
                tool: "mcp_lookup",
                mode: OutputSafetyMode::Exact,
                body_chars: 8_000,
                failed: false,
                target,
            },
        };
        specs.push(spec);
    }
    specs
}

#[derive(Clone)]
struct CallMeta {
    tool: String,
    target: String,
    failed: bool,
    mode: OutputSafetyMode,
}

struct Fixture {
    _dir: TempDir,
    store: SessionStore,
    artifacts: ArtifactStore,
    messages: Vec<SummaryMessage>,
    calls: BTreeMap<String, CallMeta>,
    originals: BTreeMap<String, String>,
    exact_calls: Vec<String>,
    failed_calls: Vec<String>,
}

impl Fixture {
    fn build() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let data_root = dir.path().join("data");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&data_root).expect("create data root");
        std::fs::create_dir_all(&workspace).expect("create workspace");

        let store = SessionStore::open(&data_root).expect("open session store");
        store
            .create_session(SessionMeta::new(
                SESSION_ID,
                WORKSPACE_KEY,
                workspace.clone(),
            ))
            .expect("create session");
        let artifacts = ArtifactStore::new(data_root.join("artifacts"));

        let mut fixture = Self {
            _dir: dir,
            store,
            artifacts,
            messages: Vec::new(),
            calls: BTreeMap::new(),
            originals: BTreeMap::new(),
            exact_calls: Vec::new(),
            failed_calls: Vec::new(),
        };
        fixture.generate();
        fixture
    }

    fn generate(&mut self) {
        let mut rng = Lcg::new(0x5eed_0012);

        for (index, spec) in turn_specs().into_iter().enumerate() {
            let turn_id = format!("turn-{index:02}");
            let call_id = format!("call-{index:02}");

            let user_anchor = format!("path: {}", spec.target);
            let user_text = format!(
                "ANCHOR {user_anchor}\ncontinue P12 long-session work item {index}\n{}",
                filler(&mut rng, 2_000, &format!("user-{index:02}"))
            );
            let event = self
                .store
                .append(
                    Event::new_session(SESSION_ID, "message/user", json!({"text": user_text}))
                        .expect("construct user event")
                        .with_turn_id(&turn_id),
                )
                .expect("append user event");
            self.messages.push(SummaryMessage::new(
                event.seq,
                event.id.to_string(),
                "user",
                user_text,
            ));

            let assistant_text = format!(
                "ANCHOR command: cargo test -p witcode-core --test p12_long_session\n\
                 I will inspect {} with {}.\n{}",
                spec.target,
                spec.tool,
                filler(&mut rng, 800, &format!("assistant-{index:02}"))
            );
            let tools = vec![ToolCall {
                call_id: call_id.clone(),
                name: spec.tool.to_owned(),
                args: json!({"path": spec.target, "query": spec.target}),
            }];
            let assistant_event = self
                .store
                .append(
                    Event::new_session(
                        SESSION_ID,
                        "message/assistant",
                        json!({
                            "text": assistant_text,
                            "tool_calls": [{
                                "call_id": call_id,
                                "name": spec.tool,
                                "args": {"path": spec.target, "query": spec.target},
                            }],
                        }),
                    )
                    .expect("construct assistant event")
                    .with_turn_id(&turn_id),
                )
                .expect("append assistant event");
            let mut assistant_message = SummaryMessage::new(
                assistant_event.seq,
                assistant_event.id.to_string(),
                "assistant",
                assistant_text,
            );
            assistant_message.tool_calls = tools;
            self.messages.push(assistant_message);

            let body = body_with_anchor(
                &mut rng,
                spec.body_chars,
                &format!("tool-{index:02}"),
                &format!("path: {}", spec.target),
            );
            let status = if spec.failed { "error" } else { "ok" };
            let tool_event = self
                .store
                .append(
                    Event::new_session(
                        SESSION_ID,
                        "message/tool",
                        json!({
                            "call_id": call_id,
                            "body": body,
                            "status": status,
                            "tool": spec.tool,
                            "target": spec.target,
                        }),
                    )
                    .expect("construct tool event")
                    .with_turn_id(&turn_id),
                )
                .expect("append tool event");
            let mut tool_message = SummaryMessage::new(
                tool_event.seq,
                tool_event.id.to_string(),
                "tool",
                body.clone(),
            );
            tool_message.tool_call_id = Some(call_id.clone());
            self.messages.push(tool_message);

            self.calls.insert(
                call_id.clone(),
                CallMeta {
                    tool: spec.tool.to_owned(),
                    target: spec.target.clone(),
                    failed: spec.failed,
                    mode: spec.mode,
                },
            );
            self.originals.insert(call_id.clone(), body);
            if spec.mode == OutputSafetyMode::Exact && !spec.failed {
                self.exact_calls.push(call_id.clone());
            }
            if spec.failed {
                self.failed_calls.push(call_id.clone());
            }
        }

        let final_text = format!(
            "ANCHOR path: data/decisions/0012-p12-context-contract.md\n\
             ANCHOR command: cargo test -p witcode-core --test p12_long_session\n\
             continue after compaction; keep the anchors verbatim\n{}",
            filler(&mut rng, 4_000, "final-user")
        );
        let event = self
            .store
            .append(
                Event::new_session(SESSION_ID, "message/user", json!({"text": final_text}))
                    .expect("construct final event")
                    .with_turn_id("turn-final"),
            )
            .expect("append final event");
        self.messages.push(SummaryMessage::new(
            event.seq,
            event.id.to_string(),
            "user",
            final_text,
        ));

        let total = estimate_messages_tokens(&self.messages);
        assert!(
            total >= TARGET_TOKENS,
            "fixture must reach ~200k estimated tokens, got {total}"
        );
    }

    fn log(&self) -> Vec<Event> {
        self.store.read_all(SESSION_ID).expect("read session log")
    }

    fn model_messages(&self) -> Vec<ModelMessage> {
        self.messages
            .iter()
            .map(SummaryMessage::model_message)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// L0: write-time offload with output_safety
// ---------------------------------------------------------------------------

struct Projection {
    messages: Vec<ModelMessage>,
    artifacts_by_call: BTreeMap<String, Vec<ArtifactRef>>,
}

fn project_l0(fixture: &Fixture, policy: &ContextPolicy) -> Projection {
    let mut messages = fixture.model_messages();
    let mut artifacts_by_call = BTreeMap::new();

    for message in &mut messages {
        if message.role != "tool" {
            continue;
        }
        let Some(call_id) = message.tool_call_id.clone() else {
            continue;
        };
        let Some(meta) = fixture.calls.get(&call_id) else {
            continue;
        };
        let status = if meta.failed {
            ToolResultStatus::Error
        } else {
            ToolResultStatus::Ok
        };
        let mut input =
            ToolResultInput::new(SESSION_ID, &meta.tool, status, meta.mode, &message.content)
                .with_target(&meta.target);
        if meta.failed {
            input = input.with_exit_code(1);
        }
        let outcome = ingest_tool_result_with_policy(&input, &fixture.artifacts, policy)
            .expect("L0 projection must not fail");
        message.content = outcome.text().to_owned();
        if !outcome.artifacts().is_empty() {
            artifacts_by_call.insert(call_id, outcome.artifacts().to_vec());
        }
    }

    Projection {
        messages,
        artifacts_by_call,
    }
}

fn index_of_call_model(messages: &[ModelMessage], call_id: &str) -> Option<usize> {
    messages
        .iter()
        .position(|message| message.tool_call_id.as_deref() == Some(call_id))
}

/// Extracts and parses the first `artifact://` pointer in projected text.
fn pointer_ref(text: &str) -> ArtifactRef {
    let start = text.find("artifact://").expect("pointer present");
    let tail = &text[start..];
    let end = tail
        .find(|ch: char| ch.is_whitespace() || matches!(ch, ')' | ']' | '"' | '\''))
        .unwrap_or(tail.len());
    parse_ref(&tail[..end]).expect("pointer parses")
}

// ---------------------------------------------------------------------------
// L2: anchor-preserving fake summarizer
// ---------------------------------------------------------------------------

/// Fake summarizer that preserves every `ANCHOR label: text` line verbatim.
struct AnchorSummarizer {
    calls: AtomicUsize,
}

impl AnchorSummarizer {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Summarizer for AnchorSummarizer {
    fn summarize(
        &self,
        input: &[SummaryMessage],
        covered: CoveredRange,
        budget: SummaryBudget,
    ) -> Result<ContextSummary, SummaryError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut summary = ContextSummary::new(covered, "continue P12 long-session task");
        let mut seen = std::collections::BTreeSet::new();

        for message in input {
            if message.role == "tool" {
                summary.tool_outcomes.push(ToolOutcomeSummary {
                    tool: "tool".to_owned(),
                    target: None,
                    status: if message.content.contains("error: E0433") {
                        ToolOutcomeStatus::Failed
                    } else {
                        ToolOutcomeStatus::Ok
                    },
                    evidence_ref: format!("seq:{}", message.seq),
                });
            }
            for line in message.content.lines() {
                if let Some(rest) = line.strip_prefix("ANCHOR ") {
                    if let Some((label, text)) = rest.split_once(": ") {
                        let text = text.trim().to_owned();
                        if !text.is_empty() && seen.insert(text.clone()) {
                            summary.verbatim.push(VerbatimItem {
                                label: label.trim().to_owned(),
                                text,
                            });
                        }
                    }
                }
            }
        }
        budget.check(&summary)?;
        Ok(summary)
    }

    fn model_id(&self) -> &str {
        "p12-anchor-fake"
    }

    fn prompt_version(&self) -> &str {
        "p12-d-v1"
    }
}

// ---------------------------------------------------------------------------
// long-session test
// ---------------------------------------------------------------------------

#[test]
fn two_hundred_k_long_session_compacts_recalls_and_does_not_recompact() {
    let fixture = Fixture::build();
    let policy = ContextPolicy {
        context_window: 128_000,
        max_output_tokens: 8_192,
        inline_tool_result_tokens: 4_096,
        keep_tool_pairs: 3,
        keep_recent_turns: 4,
        ..ContextPolicy::default()
    };
    policy.validate().expect("policy valid");

    let log_before = fixture.log();
    let derived_before = derive_messages(&log_before);
    assert_eq!(derived_before.messages.len(), fixture.messages.len());
    for (derived, expected) in derived_before.messages.iter().zip(&fixture.messages) {
        assert_eq!(derived.role, expected.role);
        assert_eq!(derived.content, expected.content);
    }

    let raw_tokens = estimate_messages_tokens(&fixture.messages);
    assert!(raw_tokens >= TARGET_TOKENS, "raw tokens: {raw_tokens}");
    assert!(
        raw_tokens > policy.input_budget(),
        "long session must exceed the usable window: {raw_tokens}"
    );

    // L0: oversized exact/compact output is persisted with a preview + pointer.
    let l0 = project_l0(&fixture, &policy);
    assert!(
        !l0.artifacts_by_call.is_empty(),
        "L0 must persist oversized output"
    );
    let l0_tokens = estimate_model_messages_tokens(&l0.messages);
    assert!(l0_tokens < raw_tokens, "L0 must reduce tokens");

    let exact_call = fixture.exact_calls.first().expect("exact call").clone();
    let exact_original = fixture.originals.get(&exact_call).expect("exact original");
    let exact_message_index = index_of_call_model(&l0.messages, &exact_call).expect("exact msg");
    assert!(l0.messages[exact_message_index]
        .content
        .contains("head/tail preview"));
    assert!(l0.messages[exact_message_index]
        .content
        .contains("artifact://"));
    let exact_ref = l0.artifacts_by_call[&exact_call]
        .first()
        .expect("exact artifact");
    // The inline pointer must round-trip through parse_ref to the same artifact.
    let pointer = pointer_ref(&l0.messages[exact_message_index].content);
    assert_eq!(
        &pointer, exact_ref,
        "exact preview pointer must match artifact"
    );
    let recalled = fixture
        .artifacts
        .recall(&pointer.full())
        .expect("recall exact output through pointer");
    assert_eq!(
        recalled,
        exact_original.as_bytes(),
        "exact output must be recalled byte-for-byte"
    );

    // L1: clear the oldest paired tool results, keeping the newest pairs.
    let mut l1_config = L1Config::from_policy(&policy);
    for (call_id, meta) in &fixture.calls {
        l1_config.statuses.insert(
            call_id.clone(),
            if meta.failed {
                ToolResultStatus::Error
            } else {
                ToolResultStatus::Ok
            },
        );
        l1_config
            .tool_names
            .insert(call_id.clone(), meta.tool.clone());
    }
    let l1 = clear_old_tool_results(&l0.messages, &fixture.artifacts, SESSION_ID, &l1_config)
        .expect("L1 clear");
    assert!(l1.applied, "L1 must apply on a 200k session");
    assert!(!l1.cleared_calls.is_empty());
    assert!(l1.tokens_after < l1.tokens_before);
    let l1_cache_break = l1.cache_break.expect("L1 cache break");
    assert!(l1_cache_break.estimated_invalidated_tokens > 0);

    // every cleared pointer resolves to the exact original bytes.
    assert_eq!(l1.cleared_calls.len(), l1.artifacts.len());
    for (call_id, artifact) in l1.cleared_calls.iter().zip(&l1.artifacts) {
        let index = index_of_call_model(&l1.messages, call_id).expect("cleared message");
        assert!(l1.messages[index].content.contains("<persisted-output"));
        assert!(l1.messages[index].content.contains("artifact://"));
        let pointer = pointer_ref(&l1.messages[index].content);
        assert_eq!(&pointer, artifact, "L1 pointer must match its artifact");
        let original = fixture.originals.get(call_id).expect("cleared original");
        let recalled = fixture
            .artifacts
            .recall(&pointer.full())
            .expect("recall cleared output through pointer");
        assert_eq!(recalled, original.as_bytes(), "L1 pointer must be lossless");
    }

    // failed output is never cleared.
    let failed_call = fixture.failed_calls.first().expect("failed call").clone();
    let failed_original = fixture
        .originals
        .get(&failed_call)
        .expect("failed original");
    let failed_index = index_of_call_model(&l1.messages, &failed_call).expect("failed message");
    assert_eq!(
        &l1.messages[failed_index].content, failed_original,
        "failed output must stay verbatim through L1"
    );

    // Align the L1 projection with canonical seq/message ids for L2.
    let l1_messages: Vec<SummaryMessage> = fixture
        .messages
        .iter()
        .zip(&l1.messages)
        .map(|(canonical, projected)| {
            SummaryMessage::from_model_message(
                canonical.seq,
                canonical.message_id.clone(),
                projected,
            )
        })
        .collect();

    // L2: fold old turns into a validated structured summary.
    let summarizer = AnchorSummarizer::new();
    let snapshots = FakeSnapshotProvider::default();
    let whitelist = ReloadWhitelist::default();
    let plan = plan_l2(&l1_messages, policy.keep_recent_turns);
    assert!(!plan.folded.is_empty(), "older turns must be foldable");

    let outcome = apply_l2(&l1_messages, &policy, &summarizer, &snapshots, &whitelist)
        .expect("L2 must apply")
        .expect("L2 has history to fold");
    assert_eq!(outcome.layer(), Layer::L2);
    let L2Outcome::Summarized(applied) = &outcome else {
        panic!("expected L2 summary, got {:?}", outcome.layer());
    };
    assert_eq!(
        applied.summary.covered, plan.covered,
        "summary.covered must match the folded range"
    );
    assert_eq!(
        applied.covered.from_seq,
        plan.folded.first().expect("folded head").seq
    );
    assert_eq!(
        applied.covered.to_seq,
        plan.folded.last().expect("folded tail").seq
    );
    assert_eq!(
        applied.covered.message_ids,
        plan.folded
            .iter()
            .map(|message| message.message_id.clone())
            .collect::<Vec<_>>()
    );

    let prepared = outcome.to_prepared_context();
    let window_limit = policy.context_window - policy.max_output_tokens;
    assert!(
        prepared.tokens_estimated < window_limit,
        "compacted projection {} must fit usable window {}",
        prepared.tokens_estimated,
        window_limit
    );
    assert!(
        prepared.cache_break_estimate > 0,
        "cache_break estimate must be positive"
    );
    assert_eq!(prepared.applied_layers, vec![Layer::L2]);
    assert!(prepared.summary.is_some());
    assert_eq!(summarizer.calls(), applied.attempts as usize);

    // every folded anchor survives verbatim and is rendered into the request.
    let folded_anchors = anchors_in(&plan.folded);
    assert!(
        !folded_anchors.is_empty(),
        "folded turns must carry anchors"
    );
    for anchor in &folded_anchors {
        assert!(
            applied
                .summary
                .verbatim
                .iter()
                .any(|item| item.text == *anchor),
            "missing verbatim anchor in summary: {anchor}"
        );
        assert!(
            prepared.messages[0].content.contains(anchor),
            "summary message must render the anchor verbatim: {anchor}"
        );
    }

    // retained turns stay verbatim after the summary message.
    assert_eq!(prepared.messages.len(), plan.retained.len() + 1);
    for (index, retained) in plan.retained.iter().enumerate() {
        assert_eq!(prepared.messages[index + 1].content, retained.content);
    }

    // the canonical event log and derived transcript are untouched.
    let log_after = fixture.log();
    assert_eq!(log_before, log_after, "canonical event log must not change");
    let derived_after = derive_messages(&log_after);
    assert_eq!(derived_before.messages, derived_after.messages);

    // post-compaction cooldown suppresses an immediate second prepare.
    let mut state = ContextState::new();
    state.record_compaction_with_policy(ROUND, prepared.tokens_estimated, Layer::L2, &policy);
    assert_eq!(
        policy.evaluate(&state, prepared.tokens_estimated).reason,
        PolicyReason::Cooldown
    );
    let calls_before_second = summarizer.calls();
    let mut appended = l1_messages.clone();
    appended.push(SummaryMessage::new(
        fixture.messages.last().expect("last seq").seq + 1,
        "msg-after-compaction",
        "user",
        "continue with the next task",
    ));
    let second = prepare_again(
        &appended,
        &policy,
        &mut state,
        &summarizer,
        &snapshots,
        &whitelist,
        ROUND + 1,
    );
    assert!(
        second.applied_layers.is_empty(),
        "cooldown must suppress recompaction"
    );
    assert_eq!(
        summarizer.calls(),
        calls_before_second,
        "summarizer must not run during cooldown"
    );

    // hysteresis: after cooldown, growth inside the band does not retrigger.
    state.tick_round();
    state.tick_round();
    assert!(!state.in_cooldown());
    assert_eq!(
        policy
            .evaluate(&state, prepared.tokens_estimated + 1_000)
            .reason,
        PolicyReason::Hysteresis
    );
    assert_eq!(
        policy
            .evaluate(
                &state,
                policy.summary_trigger_tokens() + policy.hysteresis_threshold()
            )
            .action,
        PolicyAction::Summarize
    );

    // L3 remains available as a fail-closed fallback for L2 failures.
    let rebuilt = rebuild_from_snapshot(
        &fixture.messages,
        fixture.messages[10].seq,
        &FakeSnapshotProvider::single(SessionSnapshot::new(
            "snap-p12",
            fixture.messages[10].seq,
            "log:file@10",
        )),
    )
    .expect("fake snapshot rebuild");
    assert_eq!(rebuilt.applied_layers, vec![Layer::L3]);
    assert!(rebuilt.cache_break.estimated_invalidated_tokens > 0);
}

fn anchors_in(messages: &[SummaryMessage]) -> Vec<String> {
    let mut anchors = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for message in messages {
        for line in message.content.lines() {
            if let Some(rest) = line.strip_prefix("ANCHOR ") {
                if let Some((_label, text)) = rest.split_once(": ") {
                    let text = text.trim().to_owned();
                    if seen.insert(text.clone()) {
                        anchors.push(text);
                    }
                }
            }
        }
    }
    anchors
}

/// A minimal "prepare before a model call" loop: policy gates L2 and records
/// the compaction, mirroring the production trigger point.
fn prepare_again(
    messages: &[SummaryMessage],
    policy: &ContextPolicy,
    state: &mut ContextState,
    summarizer: &dyn Summarizer,
    snapshots: &dyn SnapshotProvider,
    whitelist: &ReloadWhitelist,
    round: u64,
) -> PreparedContext<ContextSummary> {
    let tokens = estimate_messages_tokens(messages);
    if state.in_cooldown() || state.hysteresis_blocks(tokens, policy) {
        return PreparedContext::default();
    }
    if policy.evaluate(state, tokens).action == PolicyAction::Summarize {
        if let Some(outcome) =
            apply_l2(messages, policy, summarizer, snapshots, whitelist).expect("L2 pass")
        {
            let prepared = outcome.to_prepared_context();
            state.record_compaction_with_policy(
                round,
                prepared.tokens_estimated,
                outcome.layer(),
                policy,
            );
            return prepared;
        }
    }
    PreparedContext::default()
}

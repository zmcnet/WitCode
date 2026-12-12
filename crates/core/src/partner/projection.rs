//! Partner context projection (SPEC §10.4, decision 0016 §1).
//!
//! `project` is a pure function over the canonical event stream. It never
//! mutates events or reads the workspace. Section order is fixed:
//!
//! `goal → constraints → recent decisions / failed attempts → decision-point
//! window (±K) → artifact metadata (excerpts only in `deep`) → open questions`.
//!
//! Failed attempts are mandatory: the truncation allocator reserves room for
//! them before spending the remaining budget on the window/artifacts. The
//! rendered text is hard-truncated to the selected verbosity budget, and the
//! whole projection is content-addressed with a SHA-256 over canonical JSON.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::context::summary::{ArtifactKind, ArtifactStatus};
use crate::events::Event;

/// Current projection schema version.
pub const PROJECTION_VERSION: u32 = 1;
/// Default ±K event window around the decision point.
pub const DEFAULT_WINDOW_RADIUS: usize = 6;
/// Approximate bytes per token used for deterministic budgeting.
pub const BYTES_PER_TOKEN: u64 = 4;
/// Minimum accepted budget (tokens); smaller values are raised to this floor.
pub const MIN_PROJECTION_TOKENS: u64 = 64;

/// Projection verbosity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionVerbosity {
    /// ≈ 2k tokens.
    Min,
    /// ≈ 6k tokens (default).
    #[default]
    Std,
    /// ≈ 16k tokens.
    Deep,
}

impl ProjectionVerbosity {
    /// Stable snake_case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Min => "min",
            Self::Std => "std",
            Self::Deep => "deep",
        }
    }
}

/// Budget by verbosity (tokens).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionBudget {
    /// Budget for [`ProjectionVerbosity::Min`].
    pub min_tokens: u64,
    /// Budget for [`ProjectionVerbosity::Std`].
    pub std_tokens: u64,
    /// Budget for [`ProjectionVerbosity::Deep`].
    pub deep_tokens: u64,
}

impl Default for ProjectionBudget {
    fn default() -> Self {
        Self {
            min_tokens: 2_000,
            std_tokens: 6_000,
            deep_tokens: 16_000,
        }
    }
}

impl ProjectionBudget {
    /// Budget for one verbosity.
    #[must_use]
    pub const fn tokens_for(self, verbosity: ProjectionVerbosity) -> u64 {
        match verbosity {
            ProjectionVerbosity::Min => self.min_tokens,
            ProjectionVerbosity::Std => self.std_tokens,
            ProjectionVerbosity::Deep => self.deep_tokens,
        }
    }
}

/// A decision point supplied by the host.
///
/// The contract names `DecisionPoint` but does not fix its fields; P14 keeps the
/// host-supplied goal/constraints/open questions plus an optional event anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionPoint {
    /// Stable decision point id (also the broker de-duplication key).
    pub id: String,
    /// Goal statement; can be empty to derive from a `goal/set` event.
    #[serde(default)]
    pub goal: String,
    /// Constraints.
    #[serde(default)]
    pub constraints: Vec<String>,
    /// Question asked of the partner.
    #[serde(default)]
    pub question: String,
    /// Event seq the decision is anchored at; `None` means the last event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_seq: Option<u64>,
    /// ±K window around the anchor.
    #[serde(default = "default_window_radius")]
    pub window_radius: usize,
    /// Open questions to carry into the projection.
    #[serde(default)]
    pub open_questions: Vec<String>,
}

fn default_window_radius() -> usize {
    DEFAULT_WINDOW_RADIUS
}

impl Default for DecisionPoint {
    fn default() -> Self {
        Self {
            id: String::new(),
            goal: String::new(),
            constraints: Vec::new(),
            question: String::new(),
            anchor_seq: None,
            window_radius: DEFAULT_WINDOW_RADIUS,
            open_questions: Vec::new(),
        }
    }
}

impl DecisionPoint {
    /// Minimal decision point with id, goal and question.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        goal: impl Into<String>,
        question: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            goal: goal.into(),
            question: question.into(),
            ..Self::default()
        }
    }

    /// Sets constraints.
    #[must_use]
    pub fn with_constraints(mut self, constraints: Vec<String>) -> Self {
        self.constraints = constraints;
        self
    }

    /// Sets the event anchor.
    #[must_use]
    pub fn with_anchor_seq(mut self, anchor_seq: u64) -> Self {
        self.anchor_seq = Some(anchor_seq);
        self
    }

    /// Sets the ±K radius.
    #[must_use]
    pub fn with_window_radius(mut self, window_radius: usize) -> Self {
        self.window_radius = window_radius;
        self
    }

    /// Sets open questions.
    #[must_use]
    pub fn with_open_questions(mut self, open_questions: Vec<String>) -> Self {
        self.open_questions = open_questions;
        self
    }
}

/// Inclusive event sequence range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeqRange {
    /// First source seq (0 when there are no events).
    pub start: u64,
    /// Last source seq (0 when there are no events).
    pub end: u64,
}

/// One verbatim event in the ±K window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionEvent {
    /// Source seq.
    pub seq: u64,
    /// Event kind.
    pub kind: String,
    /// Rendered text (payload compacted to one line).
    pub text: String,
}

/// One recent decision retained by the projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionDecision {
    /// Source seq.
    pub seq: u64,
    /// What was decided.
    pub what: String,
    /// Why (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// One failed attempt retained by the projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionFailure {
    /// Source seq.
    pub seq: u64,
    /// Tool name when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Short failure summary.
    pub summary: String,
    /// Error/output excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Artifact/evidence reference when one was attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
}

/// Artifact metadata included in the projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionArtifact {
    /// Artifact URI or workspace path.
    pub reference: String,
    /// Kind.
    pub kind: ArtifactKind,
    /// Lifecycle status.
    pub status: ArtifactStatus,
    /// Optional note (tool name, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Excerpt; only populated in `deep` verbosity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

/// Frozen, content-addressed partner context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Projection {
    /// Projection schema version (1).
    pub projection_version: u32,
    /// Verbosity used.
    pub verbosity: ProjectionVerbosity,
    /// Decision point id.
    pub decision_point_id: String,
    /// Goal.
    pub goal: String,
    /// Constraints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<String>,
    /// Recent decisions before the anchor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<ProjectionDecision>,
    /// Failed attempts before the anchor (must always be present when any
    /// failure exists in the source stream).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_attempts: Vec<ProjectionFailure>,
    /// Verbatim ±K window around the anchor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub window: Vec<ProjectionEvent>,
    /// Artifact metadata.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ProjectionArtifact>,
    /// Open questions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_questions: Vec<String>,
    /// Rendered prompt text; hard-truncated to the budget.
    pub text: String,
    /// Estimated tokens of `text` (`ceil(bytes / 4)`).
    pub tokens_estimated: u64,
    /// True when any section/entry was cut to satisfy the budget.
    pub truncated: bool,
    /// Source seq range.
    pub source_seq_range: SeqRange,
    /// SHA-256 over canonical JSON with this field set to the empty string.
    pub projection_hash: String,
}

impl Projection {
    /// Recomputes the content hash from the current fields.
    #[must_use]
    pub fn recompute_hash(&self) -> String {
        let mut clone = self.clone();
        clone.projection_hash.clear();
        let value = serde_json::to_value(&clone).unwrap_or(Value::Null);
        sha256_hex(canonical_json(&value).as_bytes())
    }

    /// True when `projection_hash` matches the current content.
    #[must_use]
    pub fn verify_hash(&self) -> bool {
        self.projection_hash == self.recompute_hash()
    }
}

/// Renders canonical JSON (recursively sorted object keys, stable escaping).
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&json_string(key));
                out.push(':');
                if let Some(value) = map.get(key) {
                    write_canonical(value, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        _ => out.push_str(&serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())),
    }
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Projects events into a frozen partner context.
///
/// The function is pure: it only clones/renders data. Callers must pass the
/// canonical session log slice; `decision_point.anchor_seq` bounds the
/// "recent" decisions/failures (the ±K window may still include later events
/// when a fixture contains them).
#[must_use]
pub fn project(
    events: &[Event],
    decision_point: &DecisionPoint,
    verbosity: ProjectionVerbosity,
    budget: ProjectionBudget,
) -> Projection {
    let mut sorted: Vec<&Event> = events.iter().collect();
    sorted.sort_by_key(|event| event.seq);

    let anchor_index = anchor_index(&sorted, decision_point);
    let anchor_seq = sorted.get(anchor_index).map(|event| event.seq);

    let goal = derive_goal(decision_point, &sorted);
    let constraints = derive_constraints(decision_point, &sorted);
    let (decisions, decisions_truncated) = derive_decisions(&sorted, anchor_seq, verbosity);
    let (failed_attempts, failures_truncated) = derive_failures(&sorted, anchor_seq, verbosity);
    let (artifacts, artifacts_truncated) = derive_artifacts(&sorted, verbosity);
    let open_questions = derive_open_questions(decision_point, &sorted);

    let radius = decision_point.window_radius.max(1);
    let window_start = anchor_index.saturating_sub(radius);
    let window_end = (anchor_index.saturating_add(radius).saturating_add(1)).min(sorted.len());
    let mut window = Vec::new();
    let mut window_truncated = false;
    if !sorted.is_empty() {
        for event in &sorted[window_start..window_end] {
            let (text, cut) = render_event(event, verbosity);
            window_truncated |= cut;
            window.push(ProjectionEvent {
                seq: event.seq,
                kind: event.kind.clone(),
                text,
            });
        }
    }

    let source_seq_range = match (sorted.first(), sorted.last()) {
        (Some(first), Some(last)) => SeqRange {
            start: first.seq,
            end: last.seq,
        },
        _ => SeqRange::default(),
    };

    let goal_block = block_goal(&goal);
    let constraints_block = block_constraints(&constraints);
    let decisions_block = block_decisions(&decisions);
    let failures_block = block_failures(&failed_attempts);
    let window_block = block_window(&window);
    let artifacts_block = block_artifacts(&artifacts);
    let questions_block = block_questions(&open_questions);

    let max_bytes = budget
        .tokens_for(verbosity)
        .max(MIN_PROJECTION_TOKENS)
        .saturating_mul(BYTES_PER_TOKEN) as usize;
    let rendered = render_budgeted(
        max_bytes,
        &[
            &goal_block,
            &constraints_block,
            &decisions_block,
            &failures_block,
            &window_block,
            &artifacts_block,
            &questions_block,
        ],
    );

    let mut text_truncated = rendered.truncated;
    text_truncated |=
        decisions_truncated || failures_truncated || artifacts_truncated || window_truncated;

    let mut projection = Projection {
        projection_version: PROJECTION_VERSION,
        verbosity,
        decision_point_id: decision_point.id.clone(),
        goal,
        constraints,
        decisions,
        failed_attempts,
        window,
        artifacts,
        open_questions,
        tokens_estimated: estimate_tokens(&rendered.text),
        text: rendered.text,
        truncated: text_truncated,
        source_seq_range,
        projection_hash: String::new(),
    };
    projection.projection_hash = projection.recompute_hash();
    projection
}

fn estimate_tokens(text: &str) -> u64 {
    let bytes = text.len() as u64;
    bytes.saturating_add(BYTES_PER_TOKEN - 1) / BYTES_PER_TOKEN
}

fn anchor_index(sorted: &[&Event], decision_point: &DecisionPoint) -> usize {
    if sorted.is_empty() {
        return 0;
    }
    match decision_point.anchor_seq {
        Some(anchor) => sorted
            .iter()
            .rposition(|event| event.seq <= anchor)
            .unwrap_or(0),
        None => sorted.len() - 1,
    }
}

fn derive_goal(decision_point: &DecisionPoint, events: &[&Event]) -> String {
    let explicit = decision_point.goal.trim();
    if !explicit.is_empty() {
        return explicit.to_owned();
    }
    let mut goal = String::new();
    for event in events {
        match event.kind.as_str() {
            "goal/set" => {
                if let Some(text) = payload_text(&event.payload, &["goal", "text"]) {
                    goal = text;
                }
            }
            "session/created" if goal.is_empty() => {
                if let Some(text) = payload_text(&event.payload, &["goal"]) {
                    goal = text;
                }
            }
            _ => {}
        }
    }
    goal
}

fn derive_constraints(decision_point: &DecisionPoint, events: &[&Event]) -> Vec<String> {
    let mut constraints = Vec::new();
    let mut seen = HashSet::new();
    for constraint in &decision_point.constraints {
        push_unique(&mut constraints, &mut seen, constraint);
    }
    for event in events {
        if event.kind == "constraint/added" {
            if let Some(text) = payload_text(&event.payload, &["constraint", "text"]) {
                push_unique(&mut constraints, &mut seen, &text);
            }
        }
    }
    constraints
}

fn derive_decisions(
    events: &[&Event],
    anchor_seq: Option<u64>,
    verbosity: ProjectionVerbosity,
) -> (Vec<ProjectionDecision>, bool) {
    let limit = match verbosity {
        ProjectionVerbosity::Min => 3,
        ProjectionVerbosity::Std => 6,
        ProjectionVerbosity::Deep => 10,
    };
    let mut decisions = Vec::new();
    for event in events {
        if !before_anchor(event, anchor_seq) {
            continue;
        }
        let decision = match event.kind.as_str() {
            "decision/recorded" => {
                let what = payload_text(&event.payload, &["what", "summary"])
                    .unwrap_or_else(|| "decision recorded".to_owned());
                Some(ProjectionDecision {
                    seq: event.seq,
                    what,
                    why: payload_text(&event.payload, &["why", "reason"]),
                })
            }
            "approval/decided" => {
                let outcome = payload_text(&event.payload, &["outcome"]).unwrap_or_default();
                if matches!(
                    outcome.as_str(),
                    "allowed-once" | "allowed_once" | "allowed-for-session" | "allowed_for_session"
                ) {
                    Some(ProjectionDecision {
                        seq: event.seq,
                        what: format!(
                            "approval granted ({outcome}) for {}",
                            payload_text(&event.payload, &["correlation_id"])
                                .unwrap_or_else(|| "request".to_owned())
                        ),
                        why: None,
                    })
                } else {
                    None
                }
            }
            "profile/switched" => {
                let to = payload_text(&event.payload, &["to", "profile_id"])
                    .unwrap_or_else(|| "unknown".to_owned());
                Some(ProjectionDecision {
                    seq: event.seq,
                    what: format!("profile switched to {to}"),
                    why: None,
                })
            }
            _ => None,
        };
        if let Some(decision) = decision {
            decisions.push(decision);
        }
    }
    let truncated = decisions.len() > limit;
    if truncated {
        decisions = decisions.split_off(decisions.len() - limit);
    }
    (decisions, truncated)
}

fn derive_failures(
    events: &[&Event],
    anchor_seq: Option<u64>,
    verbosity: ProjectionVerbosity,
) -> (Vec<ProjectionFailure>, bool) {
    let limit = match verbosity {
        ProjectionVerbosity::Min => 4,
        ProjectionVerbosity::Std => 8,
        ProjectionVerbosity::Deep => 12,
    };
    let mut failures = Vec::new();
    for event in events {
        if !before_anchor(event, anchor_seq) {
            continue;
        }
        if let Some(failure) = failure_from_event(event) {
            failures.push(failure);
        }
    }
    let truncated = failures.len() > limit;
    if truncated {
        failures = failures.split_off(failures.len() - limit);
    }
    (failures, truncated)
}

fn before_anchor(event: &Event, anchor_seq: Option<u64>) -> bool {
    anchor_seq.is_none_or(|anchor| event.seq <= anchor)
}

fn failure_from_event(event: &Event) -> Option<ProjectionFailure> {
    match event.kind.as_str() {
        "failure/recorded" => Some(ProjectionFailure {
            seq: event.seq,
            tool: payload_text(&event.payload, &["tool", "name"]),
            summary: payload_text(&event.payload, &["summary", "what"])
                .unwrap_or_else(|| "recorded failure".to_owned()),
            error: payload_text(&event.payload, &["error", "reason", "body"]),
            evidence_ref: first_artifact_ref(&event.payload),
        }),
        "message/tool" | "tool/result" => {
            let status = payload_text(&event.payload, &["status"])
                .unwrap_or_default()
                .to_lowercase();
            let is_error = event
                .payload
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let failed = is_error
                || matches!(
                    status.as_str(),
                    "error"
                        | "failed"
                        | "denied"
                        | "cancelled"
                        | "canceled"
                        | "refused"
                        | "truncated"
                        | "abandoned"
                        | "interrupted"
                        | "unavailable"
                );
            if !failed {
                return None;
            }
            let tool = payload_text(&event.payload, &["name", "tool"]);
            let body = payload_text(&event.payload, &["body", "error", "reason"]);
            Some(ProjectionFailure {
                seq: event.seq,
                tool: tool.clone(),
                summary: format!(
                    "{} failed ({status})",
                    tool.unwrap_or_else(|| "tool".to_owned())
                ),
                error: body,
                evidence_ref: first_artifact_ref(&event.payload),
            })
        }
        "approval/decided" => {
            let outcome = payload_text(&event.payload, &["outcome"]).unwrap_or_default();
            if matches!(
                outcome.as_str(),
                "rejected" | "cancelled" | "canceled" | "unavailable"
            ) {
                Some(ProjectionFailure {
                    seq: event.seq,
                    tool: None,
                    summary: format!("approval {outcome}"),
                    error: None,
                    evidence_ref: None,
                })
            } else {
                None
            }
        }
        "step/interrupted" => Some(ProjectionFailure {
            seq: event.seq,
            tool: None,
            summary: "step interrupted".to_owned(),
            error: payload_text(&event.payload, &["reason", "message"]),
            evidence_ref: None,
        }),
        "turn/aborted" => Some(ProjectionFailure {
            seq: event.seq,
            tool: None,
            summary: "turn aborted".to_owned(),
            error: payload_text(&event.payload, &["reason", "code", "message"]),
            evidence_ref: None,
        }),
        _ => None,
    }
}

fn derive_artifacts(
    events: &[&Event],
    verbosity: ProjectionVerbosity,
) -> (Vec<ProjectionArtifact>, bool) {
    const LIMIT: usize = 24;
    let mut artifacts = Vec::new();
    let mut seen = HashSet::new();
    let mut truncated = false;

    for event in events {
        let mut references = Vec::new();
        collect_artifact_refs(&event.payload, &mut references);
        collect_target_paths(&event.payload, &mut references);

        for reference in references {
            if reference.trim().is_empty() || !seen.insert(reference.clone()) {
                continue;
            }
            if artifacts.len() >= LIMIT {
                truncated = true;
                continue;
            }
            let is_uri = reference.starts_with("artifact://");
            let kind = if is_uri || event.kind == "context/offloaded" {
                ArtifactKind::Output
            } else {
                ArtifactKind::File
            };
            let status = if event
                .payload
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| status.eq_ignore_ascii_case("deleted"))
            {
                ArtifactStatus::Deleted
            } else if event.kind == "context/offloaded" || is_uri {
                ArtifactStatus::Created
            } else {
                ArtifactStatus::Modified
            };
            let excerpt = if verbosity == ProjectionVerbosity::Deep {
                Some(artifact_excerpt(event))
            } else {
                None
            };
            artifacts.push(ProjectionArtifact {
                reference,
                kind,
                status,
                note: payload_text(&event.payload, &["tool", "name"]),
                excerpt,
            });
        }
    }
    (artifacts, truncated)
}

fn collect_artifact_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => extract_artifact_tokens(text, out),
        Value::Array(items) => {
            for item in items {
                collect_artifact_refs(item, out);
            }
        }
        Value::Object(map) => {
            for key in ["ref", "reference", "path"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    if text.starts_with("artifact://") {
                        out.push(text.to_owned());
                    }
                }
            }
            for value in map.values() {
                collect_artifact_refs(value, out);
            }
        }
        _ => {}
    }
}

fn extract_artifact_tokens(text: &str, out: &mut Vec<String>) {
    let mut rest = text;
    while let Some(index) = rest.find("artifact://") {
        let candidate = &rest[index..];
        let end = candidate
            .find(|character: char| {
                character.is_whitespace()
                    || matches!(character, '"' | '\'' | '>' | ')' | ']' | ',' | ';')
            })
            .unwrap_or(candidate.len());
        if end > "artifact://".len() {
            out.push(candidate[..end].to_owned());
        }
        rest = &candidate[end..];
        if rest.is_empty() {
            break;
        }
    }
}

fn collect_target_paths(value: &Value, out: &mut Vec<String>) {
    if let Some(targets) = value.get("target_paths").and_then(Value::as_array) {
        for target in targets {
            if let Some(target) = target.as_str() {
                out.push(target.to_owned());
            }
        }
    }
    for args_key in ["args", "arguments"] {
        let Some(args) = value.get(args_key) else {
            continue;
        };
        for path_key in ["path", "file_path", "target"] {
            if let Some(path) = args.get(path_key).and_then(Value::as_str) {
                out.push(path.to_owned());
            }
        }
    }
}

fn first_artifact_ref(value: &Value) -> Option<String> {
    let mut references = Vec::new();
    collect_artifact_refs(value, &mut references);
    references.into_iter().next()
}

fn artifact_excerpt(event: &Event) -> String {
    let text = payload_text(&event.payload, &["body", "text", "summary", "note"])
        .unwrap_or_else(|| canonical_json(&event.payload));
    truncate_owned(&single_line(&text), 240).0
}

fn derive_open_questions(decision_point: &DecisionPoint, events: &[&Event]) -> Vec<String> {
    let mut questions = Vec::new();
    let mut seen = HashSet::new();
    for question in &decision_point.open_questions {
        push_unique(&mut questions, &mut seen, question);
    }
    for event in events {
        match event.kind.as_str() {
            "open_question/added" => {
                if let Some(text) = payload_text(&event.payload, &["question", "text"]) {
                    push_unique(&mut questions, &mut seen, &text);
                }
            }
            "turn/completed" => {
                if let Some(items) = event
                    .payload
                    .get("open_questions")
                    .and_then(Value::as_array)
                {
                    for item in items {
                        if let Some(text) = item.as_str() {
                            push_unique(&mut questions, &mut seen, text);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    questions
}

fn push_unique(out: &mut Vec<String>, seen: &mut HashSet<String>, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
        out.push(trimmed.to_owned());
    }
}

fn payload_text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    })
}

fn render_event(event: &Event, verbosity: ProjectionVerbosity) -> (String, bool) {
    let cap = match verbosity {
        ProjectionVerbosity::Min => 320,
        ProjectionVerbosity::Std => 800,
        ProjectionVerbosity::Deep => 1_600,
    };
    let body = match event.kind.as_str() {
        "message/user" => format!(
            "user: {}",
            payload_text(&event.payload, &["text"]).unwrap_or_default()
        ),
        "message/assistant" => {
            let text = payload_text(&event.payload, &["text"]).unwrap_or_default();
            let tools: Vec<String> = event
                .payload
                .get("tool_calls")
                .and_then(Value::as_array)
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|call| {
                            call.get("name").and_then(Value::as_str).map(str::to_owned)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if tools.is_empty() {
                format!("assistant: {text}")
            } else {
                format!("assistant: {text} (tool calls: {})", tools.join(", "))
            }
        }
        "message/tool" | "tool/result" => format!(
            "tool {} [{}]: {}",
            payload_text(&event.payload, &["name", "tool"]).unwrap_or_else(|| "?".to_owned()),
            payload_text(&event.payload, &["status"]).unwrap_or_else(|| "?".to_owned()),
            payload_text(&event.payload, &["body", "error", "reason"]).unwrap_or_default()
        ),
        "approval/asked" => format!(
            "approval asked ({})",
            payload_text(&event.payload, &["correlation_id"]).unwrap_or_default()
        ),
        "approval/decided" => format!(
            "approval decided: {}",
            payload_text(&event.payload, &["outcome"]).unwrap_or_default()
        ),
        "context/offloaded" => {
            let count = event
                .payload
                .get("artifacts")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            format!(
                "context offloaded ({}): {count} artifact(s)",
                payload_text(&event.payload, &["layer"]).unwrap_or_default()
            )
        }
        _ => format!("{}: {}", event.kind, canonical_json(&event.payload)),
    };
    let line = single_line(&format!("[seq {}] {body}", event.seq));
    let (text, cut) = truncate_owned(&line, cap);
    (format!("{text}\n"), cut)
}

fn single_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
}

fn truncate_owned(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let limit = max_bytes.saturating_sub(3);
    let cut = char_boundary(text, limit);
    let mut out = text[..cut].to_owned();
    out.push('…');
    (out, true)
}

fn char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn block_goal(goal: &str) -> String {
    if goal.is_empty() {
        String::new()
    } else {
        format!("## Goal\n{goal}\n\n")
    }
}

fn block_constraints(constraints: &[String]) -> String {
    if constraints.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Constraints\n");
    for constraint in constraints {
        out.push_str("- ");
        out.push_str(constraint);
        out.push('\n');
    }
    out.push('\n');
    out
}

fn block_decisions(decisions: &[ProjectionDecision]) -> String {
    if decisions.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Recent decisions\n");
    for decision in decisions {
        out.push_str(&format!("- [seq {}] {}", decision.seq, decision.what));
        if let Some(why) = &decision.why {
            out.push_str(&format!(" (why: {why})"));
        }
        out.push('\n');
    }
    out.push('\n');
    out
}

fn block_failures(failures: &[ProjectionFailure]) -> String {
    if failures.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Failed attempts\n");
    for failure in failures {
        out.push_str(&format!("- [seq {}] {}", failure.seq, failure.summary));
        if let Some(error) = &failure.error {
            out.push_str(&format!(": {error}"));
        }
        if let Some(reference) = &failure.evidence_ref {
            out.push_str(&format!(" [{reference}]"));
        }
        out.push('\n');
    }
    out.push('\n');
    out
}

fn block_window(window: &[ProjectionEvent]) -> String {
    if window.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Context window\n");
    for event in window {
        out.push_str(&event.text);
    }
    out.push('\n');
    out
}

fn block_artifacts(artifacts: &[ProjectionArtifact]) -> String {
    if artifacts.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Artifacts\n");
    for artifact in artifacts {
        out.push_str(&format!(
            "- {} ({}/{})",
            artifact.reference,
            artifact_kind_label(artifact.kind),
            artifact_status_label(artifact.status)
        ));
        if let Some(note) = &artifact.note {
            out.push_str(&format!(" — {note}"));
        }
        out.push('\n');
        if let Some(excerpt) = &artifact.excerpt {
            out.push_str(&format!("  excerpt: {excerpt}\n"));
        }
    }
    out.push('\n');
    out
}

fn block_questions(questions: &[String]) -> String {
    if questions.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Open questions\n");
    for question in questions {
        out.push_str("- ");
        out.push_str(question);
        out.push('\n');
    }
    out.push('\n');
    out
}

fn artifact_kind_label(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::File => "file",
        ArtifactKind::Url => "url",
        ArtifactKind::Commit => "commit",
        ArtifactKind::Output => "output",
    }
}

fn artifact_status_label(status: ArtifactStatus) -> &'static str {
    match status {
        ArtifactStatus::Created => "created",
        ArtifactStatus::Modified => "modified",
        ArtifactStatus::Deleted => "deleted",
    }
}

struct Rendered {
    text: String,
    truncated: bool,
}

/// Fixed-order allocator with a reserved block for failed attempts.
///
/// Blocks are provided in projection order. The failure block is guaranteed a
/// reserve before earlier sections are allowed to spend budget; artifacts and
/// open questions get smaller reserves so `deep` still carries excerpts.
fn render_budgeted(max_bytes: usize, blocks: &[&String; 7]) -> Rendered {
    let [goal, constraints, decisions, failures, window, artifacts, questions] = blocks;

    let failure_reserve = if failures.is_empty() {
        0
    } else {
        failures.len().min(max_bytes / 3)
    };
    let artifact_reserve = if artifacts.is_empty() {
        0
    } else {
        artifacts.len().min(max_bytes / 8)
    };
    let question_reserve = if questions.is_empty() {
        0
    } else {
        questions.len().min(max_bytes / 16)
    };
    let reserved = failure_reserve
        .saturating_add(artifact_reserve)
        .saturating_add(question_reserve);
    let prefix_available = max_bytes.saturating_sub(reserved);

    let mut writer = BudgetWriter {
        text: String::new(),
        max_bytes,
        truncated: false,
    };

    let goal_cap = block_cap(goal, prefix_available / 2);
    writer.push(goal, goal_cap);
    let constraints_cap = block_cap(constraints, prefix_available.saturating_sub(goal_cap) / 2);
    writer.push(constraints, constraints_cap);
    let decisions_cap = prefix_available
        .saturating_sub(goal_cap)
        .saturating_sub(constraints_cap);
    writer.push(decisions, decisions_cap);

    let remaining = max_bytes.saturating_sub(writer.text.len());
    let failure_cap = remaining.saturating_sub(artifact_reserve + question_reserve);
    writer.push(failures, failure_cap);

    let remaining = max_bytes.saturating_sub(writer.text.len());
    let window_cap = remaining.saturating_sub(artifact_reserve + question_reserve);
    writer.push(window, window_cap);

    let remaining = max_bytes.saturating_sub(writer.text.len());
    let artifact_cap = remaining.saturating_sub(question_reserve);
    writer.push(artifacts, artifact_cap);

    let remaining = max_bytes.saturating_sub(writer.text.len());
    writer.push(questions, remaining);

    Rendered {
        text: writer.text,
        truncated: writer.truncated,
    }
}

fn block_cap(block: &str, available: usize) -> usize {
    if block.is_empty() {
        0
    } else {
        available.min(block.len())
    }
}

struct BudgetWriter {
    text: String,
    max_bytes: usize,
    truncated: bool,
}

impl BudgetWriter {
    fn push(&mut self, block: &str, cap: usize) {
        if block.is_empty() {
            return;
        }
        let available = cap.min(self.max_bytes.saturating_sub(self.text.len()));
        if block.len() <= available {
            self.text.push_str(block);
        } else if available > 0 {
            let limit = available.saturating_sub(3);
            let cut = char_boundary(block, limit);
            self.text.push_str(&block[..cut]);
            self.text.push('…');
            self.truncated = true;
        } else {
            self.truncated = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn event(seq: u64, kind: &str, payload: Value) -> Event {
        Event::new_session("session-1", kind, payload)
            .expect("valid payload")
            .with_seq(seq)
    }

    #[test]
    fn canonical_json_sorts_nested_keys() {
        let value = json!({"b": 1, "a": {"d": [3, {"z": 2, "y": 1}], "c": true}});
        assert_eq!(
            canonical_json(&value),
            r#"{"a":{"c":true,"d":[3,{"y":1,"z":2}]},"b":1}"#
        );
    }

    #[test]
    fn projection_is_deterministic_and_hash_verifies() {
        let events = vec![event(1, "message/user", json!({"text": "please review"}))];
        let decision = DecisionPoint::new("dp-1", "ship", "is it safe?");
        let first = project(
            &events,
            &decision,
            ProjectionVerbosity::Std,
            ProjectionBudget::default(),
        );
        let second = project(
            &events,
            &decision,
            ProjectionVerbosity::Std,
            ProjectionBudget::default(),
        );
        assert_eq!(first, second);
        assert!(first.verify_hash());
        assert_eq!(first.projection_version, PROJECTION_VERSION);
    }
}

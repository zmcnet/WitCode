//! Runtime status vocabulary, signal arbitration and `explain()` (decision
//! 0018 §2).
//!
//! Hard rules:
//!
//! - `hook`/`osc` > `screen` > `process`; within one priority the newest
//!   signal wins (equal timestamps keep declaration order).
//! - A visible approval prompt promotes any non-`Blocked` decision to
//!   `Blocked` with `source = Screen` and `rule_id = "visible-approval"`.
//! - With no signals, known runtimes fall back to `Idle` (`fallback = true`);
//!   unknown runtimes report `Unknown`.
//! - No status ever authorizes writing to the pane. Sending text always needs
//!   a separate approval, so `permits_auto_send` is `false` for every status.

use std::cmp::Reverse;
use std::collections::VecDeque;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Rule id used when a visible approval prompt forces `Blocked`.
pub const VISIBLE_APPROVAL_RULE_ID: &str = "visible-approval";

/// Maximum number of decisions retained for [`StateArbiter::explain`].
pub const MAX_EXPLAIN_ENTRIES: usize = 64;

const MAX_EVIDENCE_CHARS: usize = 160;

/// Structured runtime status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStatus {
    /// No work and no prompt; safe to observe, not to write into.
    Idle,
    /// The agent is producing output or running tools.
    Working,
    /// The agent is waiting for a human decision.
    Blocked,
    /// No reliable state information is available.
    Unknown,
}

impl RuntimeStatus {
    /// Stable lowercase name used in events and `explain()` output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }

    /// Returns `true` for every status except [`RuntimeStatus::Unknown`].
    pub fn is_known(self) -> bool {
        !matches!(self, Self::Unknown)
    }

    /// Whether this status alone authorizes writing text to the pane.
    ///
    /// Always `false`. Decision 0018 §2: `idle`/`unknown` never equal
    /// sendable, and `working`/`blocked` are not authorization either. The
    /// host must run an explicit approval for every send.
    pub fn permits_auto_send(self) -> bool {
        false
    }

    /// Parses the frozen token vocabulary (`idle|working|blocked|unknown`).
    ///
    /// Used by the hook/OSC producer path (decision 0020 §4); anything else is
    /// rejected so external signals stay fail-closed.
    pub fn from_token(value: &str) -> Option<Self> {
        match value {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "blocked" => Some(Self::Blocked),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Validates a rule id token.
///
/// Shared by screen-manifest rules and hook/OSC signals: ASCII alphanumeric
/// first character, then alphanumeric/`-`/`_`/`.`, at most 128 bytes.
pub fn is_valid_rule_id(value: &str) -> bool {
    let mut characters = value.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    value.len() <= 128
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
}

/// Where a state signal came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateSource {
    /// Agent hook callback (strongest).
    Hook,
    /// Terminal escape-sequence report (same priority as hooks).
    Osc,
    /// Screen manifest rule match.
    Screen,
    /// Process-level heuristic (weakest).
    Process,
}

impl StateSource {
    /// Stable lowercase name used in events and `explain()` output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hook => "hook",
            Self::Osc => "osc",
            Self::Screen => "screen",
            Self::Process => "process",
        }
    }

    /// Arbitration priority; lower wins. `Hook` and `Osc` share priority 0.
    pub fn priority(self) -> u8 {
        match self {
            Self::Hook | Self::Osc => 0,
            Self::Screen => 1,
            Self::Process => 2,
        }
    }
}

/// One observation fed into arbitration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateSignal {
    /// Originating source.
    pub source: StateSource,
    /// Status reported by that source.
    pub status: RuntimeStatus,
    /// Matching screen rule id, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// Short evidence snippet (already bounded by the producer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// Observation time in milliseconds (monotonic in the host).
    #[serde(default)]
    pub observed_at_ms: u64,
}

impl StateSignal {
    /// Builds a signal without rule id or evidence.
    pub fn new(source: StateSource, status: RuntimeStatus, observed_at_ms: u64) -> Self {
        Self {
            source,
            status,
            rule_id: None,
            evidence: None,
            observed_at_ms,
        }
    }

    /// Attaches a rule id.
    #[must_use]
    pub fn with_rule_id(mut self, rule_id: impl Into<String>) -> Self {
        self.rule_id = Some(rule_id.into());
        self
    }

    /// Attaches an evidence snippet.
    #[must_use]
    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence = Some(evidence.into());
        self
    }
}

/// Result of arbitrating all currently known signals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeDecision {
    /// Effective status.
    pub status: RuntimeStatus,
    /// Source that produced the decision.
    pub source: StateSource,
    /// Rule that produced the decision, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// Short human-readable evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// `true` only when no signal existed and the known-runtime idle default
    /// was applied.
    pub fallback: bool,
}

impl RuntimeDecision {
    /// Whether this decision alone authorizes writing text to the pane.
    ///
    /// Always `false`; sending requires an explicit approval.
    pub fn permits_auto_send(&self) -> bool {
        false
    }
}

/// Arbitrates one set of signals into a decision.
///
/// `known_agent` selects the no-signal default (`Idle` + `fallback` when
/// known, `Unknown` otherwise). `visible_approval` promotes any non-blocked
/// outcome to `Blocked`, attributed to the screen source.
pub fn arbitrate(
    signals: &[StateSignal],
    known_agent: bool,
    visible_approval: bool,
) -> RuntimeDecision {
    // Lower priority wins; within the same priority the newest timestamp wins.
    // `min_by_key` returns the first minimum on ties, keeping input order.
    let best = signals
        .iter()
        .min_by_key(|signal| (signal.source.priority(), Reverse(signal.observed_at_ms)));

    if visible_approval {
        let needs_promotion = match best {
            Some(signal) => signal.status != RuntimeStatus::Blocked,
            None => true,
        };
        if needs_promotion {
            return RuntimeDecision {
                status: RuntimeStatus::Blocked,
                source: StateSource::Screen,
                rule_id: Some(VISIBLE_APPROVAL_RULE_ID.to_owned()),
                evidence: Some("visible approval prompt".to_owned()),
                fallback: false,
            };
        }
    }

    if let Some(signal) = best {
        return RuntimeDecision {
            status: signal.status,
            source: signal.source,
            rule_id: signal.rule_id.clone(),
            evidence: signal.evidence.clone(),
            fallback: false,
        };
    }

    if known_agent {
        RuntimeDecision {
            status: RuntimeStatus::Idle,
            // No source was observed; report the weakest source so the
            // decision machine stays total while `fallback` marks the default.
            source: StateSource::Process,
            rule_id: None,
            evidence: Some("no state signals".to_owned()),
            fallback: true,
        }
    } else {
        RuntimeDecision {
            status: RuntimeStatus::Unknown,
            source: StateSource::Process,
            rule_id: None,
            evidence: Some("unknown runtime".to_owned()),
            fallback: false,
        }
    }
}

/// A status transition produced by [`StateArbiter::observe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateChange {
    /// Previous status; `None` on the first observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<RuntimeStatus>,
    /// New status.
    pub to: RuntimeStatus,
}

/// Decision plus the transition it caused, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateUpdate {
    /// Effective decision after arbitration.
    pub decision: RuntimeDecision,
    /// Present only when the effective status changed.
    pub change: Option<StateChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HistoryEntry {
    at_ms: u64,
    decision: RuntimeDecision,
}

/// Stateful arbitration helper: keeps the current status and a bounded
/// decision history for `explain()`.
#[derive(Debug, Clone, Default)]
pub struct StateArbiter {
    current: Option<RuntimeDecision>,
    history: VecDeque<HistoryEntry>,
}

impl StateArbiter {
    /// Creates an arbiter with no observations.
    pub fn new() -> Self {
        Self::default()
    }

    /// Arbitrates `signals`, records the result and reports the transition.
    pub fn observe(
        &mut self,
        signals: &[StateSignal],
        known_agent: bool,
        visible_approval: bool,
        at_ms: u64,
    ) -> StateUpdate {
        let decision = arbitrate(signals, known_agent, visible_approval);
        let previous = self.current.as_ref().map(|decision| decision.status);
        let change = match previous {
            Some(previous) if previous == decision.status => None,
            _ => Some(StateChange {
                from: previous,
                to: decision.status,
            }),
        };

        self.current = Some(decision.clone());
        self.history.push_back(HistoryEntry {
            at_ms,
            decision: decision.clone(),
        });
        while self.history.len() > MAX_EXPLAIN_ENTRIES {
            self.history.pop_front();
        }

        StateUpdate { decision, change }
    }

    /// Latest decision, if any.
    pub fn current(&self) -> Option<&RuntimeDecision> {
        self.current.as_ref()
    }

    /// Renders the retained decision chain, one line per observation.
    ///
    /// Each line carries source, rule id, bounded evidence, fallback flag and
    /// the resulting status. Returns an empty string before the first
    /// observation.
    pub fn explain(&self) -> String {
        let mut output = String::new();
        for entry in &self.history {
            let decision = &entry.decision;
            let _ = writeln!(
                output,
                "[{}] source={} rule={} evidence=\"{}\" fallback={} -> {}",
                entry.at_ms,
                decision.source.as_str(),
                decision.rule_id.as_deref().unwrap_or("-"),
                sanitize_evidence(decision.evidence.as_deref().unwrap_or("-")),
                decision.fallback,
                decision.status.as_str(),
            );
        }
        output
    }
}

fn sanitize_evidence(text: &str) -> String {
    let mut output = String::new();
    let mut truncated = false;
    for (count, character) in text.chars().enumerate() {
        if count >= MAX_EVIDENCE_CHARS {
            truncated = true;
            break;
        }
        if character.is_control() {
            output.push(' ');
        } else {
            output.push(character);
        }
    }
    if truncated {
        output.push('…');
    }
    output
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn higher_priority_beats_newer_lower_priority() {
        let signals = [
            StateSignal::new(StateSource::Process, RuntimeStatus::Working, 9_999),
            StateSignal::new(StateSource::Hook, RuntimeStatus::Idle, 1),
        ];
        let decision = arbitrate(&signals, true, false);
        assert_eq!(decision.status, RuntimeStatus::Idle);
        assert_eq!(decision.source, StateSource::Hook);
        assert!(!decision.fallback);
    }

    #[test]
    fn same_priority_uses_latest_and_ties_keep_order() {
        let signals = [
            StateSignal::new(StateSource::Hook, RuntimeStatus::Working, 10),
            StateSignal::new(StateSource::Osc, RuntimeStatus::Idle, 20),
        ];
        assert_eq!(arbitrate(&signals, true, false).status, RuntimeStatus::Idle);

        let tied = [
            StateSignal::new(StateSource::Hook, RuntimeStatus::Working, 10),
            StateSignal::new(StateSource::Osc, RuntimeStatus::Idle, 10),
        ];
        let decision = arbitrate(&tied, true, false);
        assert_eq!(decision.status, RuntimeStatus::Working);
        assert_eq!(decision.source, StateSource::Hook);
    }

    #[test]
    fn visible_approval_promotes_and_does_not_override_blocked_attribution() {
        let working = [StateSignal::new(
            StateSource::Hook,
            RuntimeStatus::Working,
            1,
        )];
        let promoted = arbitrate(&working, true, true);
        assert_eq!(promoted.status, RuntimeStatus::Blocked);
        assert_eq!(promoted.source, StateSource::Screen);
        assert_eq!(promoted.rule_id.as_deref(), Some(VISIBLE_APPROVAL_RULE_ID));

        let blocked = [
            StateSignal::new(StateSource::Hook, RuntimeStatus::Blocked, 1)
                .with_rule_id("hook-blocked"),
        ];
        let kept = arbitrate(&blocked, true, true);
        assert_eq!(kept.status, RuntimeStatus::Blocked);
        assert_eq!(kept.source, StateSource::Hook);
        assert_eq!(kept.rule_id.as_deref(), Some("hook-blocked"));
    }

    #[test]
    fn no_signals_falls_back_only_for_known_agents() {
        let known = arbitrate(&[], true, false);
        assert_eq!(known.status, RuntimeStatus::Idle);
        assert!(known.fallback);
        assert_eq!(known.source, StateSource::Process);

        let unknown = arbitrate(&[], false, false);
        assert_eq!(unknown.status, RuntimeStatus::Unknown);
        assert!(!unknown.fallback);
    }

    #[test]
    fn no_status_permits_auto_send() {
        for status in [
            RuntimeStatus::Idle,
            RuntimeStatus::Working,
            RuntimeStatus::Blocked,
            RuntimeStatus::Unknown,
        ] {
            assert!(!status.permits_auto_send(), "status {status:?}");
            let decision = RuntimeDecision {
                status,
                source: StateSource::Process,
                rule_id: None,
                evidence: None,
                fallback: false,
            };
            assert!(!decision.permits_auto_send());
        }
    }

    #[test]
    fn arbiter_tracks_transitions_and_explain_chain() {
        let mut arbiter = StateArbiter::new();
        let first = arbiter.observe(&[], true, false, 1);
        assert_eq!(
            first.change,
            Some(StateChange {
                from: None,
                to: RuntimeStatus::Idle
            })
        );

        let second = arbiter.observe(
            &[
                StateSignal::new(StateSource::Screen, RuntimeStatus::Working, 2)
                    .with_rule_id("working"),
            ],
            true,
            false,
            2,
        );
        assert_eq!(
            second.change,
            Some(StateChange {
                from: Some(RuntimeStatus::Idle),
                to: RuntimeStatus::Working
            })
        );

        let third = arbiter.observe(
            &[StateSignal::new(
                StateSource::Screen,
                RuntimeStatus::Working,
                3,
            )],
            true,
            false,
            3,
        );
        assert_eq!(third.change, None);

        let explanation = arbiter.explain();
        assert!(explanation.contains("[1] source=process"));
        assert!(explanation.contains("[2] source=screen rule=working"));
        assert!(explanation.contains("fallback=true -> idle"));
        assert!(explanation.contains("fallback=false -> working"));
    }

    #[test]
    fn evidence_is_bounded_and_sanitized() {
        let mut arbiter = StateArbiter::new();
        let long = format!("line one\n{}", "x".repeat(500));
        arbiter.observe(
            &[
                StateSignal::new(StateSource::Screen, RuntimeStatus::Blocked, 1)
                    .with_evidence(long),
            ],
            true,
            false,
            1,
        );
        let explanation = arbiter.explain();
        assert_eq!(explanation.lines().count(), 1);
        assert!(explanation.contains('…'));
    }
}

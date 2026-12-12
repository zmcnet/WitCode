//! L3 snapshot rebuild: reopen a projection segment from a `SessionSnapshot`.
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §5 and
//! `data/SPEC-v2.md` §10.1.
//!
//! L3 is the fail-closed fallback for L2. It never deletes or rewrites the
//! canonical transcript: only the request projection is rebuilt, starting from
//! a snapshot anchor and retaining the messages appended after the snapshot.
//! P12 ships a fake [`SnapshotProvider`]; the P11 checkpoint/snapshot
//! implementation can plug into the same trait later.

use serde::{Deserialize, Serialize};

use super::summary::{estimate_messages_tokens, CoveredRange, SummaryMessage};
use super::{CacheBreakEstimate, CompactionOutcome, ContextError, Layer, PreparedContext};

/// One file digest carried by a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDigest {
    /// Workspace-relative path.
    pub path: String,
    /// Content hash at snapshot time.
    pub sha256: String,
    /// Optional note (for example "generated").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Minimal snapshot used by L3 rebuild.
///
/// A snapshot is a cursor into the canonical history plus file digests. It is
/// not a copy of the transcript: replaying up to `history_ref`/`up_to_seq` is
/// still the responsibility of the event log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// Snapshot identity.
    pub snapshot_id: String,
    /// Last session sequence number covered by the snapshot (inclusive).
    pub up_to_seq: u64,
    /// Cursor/reference into the canonical history at `up_to_seq`.
    pub history_ref: String,
    /// File digests at snapshot time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub digests: Vec<SnapshotDigest>,
}

impl SessionSnapshot {
    /// Builds a snapshot without digests.
    pub fn new(
        snapshot_id: impl Into<String>,
        up_to_seq: u64,
        history_ref: impl Into<String>,
    ) -> Self {
        Self {
            snapshot_id: snapshot_id.into(),
            up_to_seq,
            history_ref: history_ref.into(),
            digests: Vec::new(),
        }
    }

    /// Builds a snapshot with file digests.
    pub fn with_digests(mut self, digests: Vec<SnapshotDigest>) -> Self {
        self.digests = digests;
        self
    }

    /// Deterministic anchor text used to reopen the projection.
    pub fn render_anchor(&self) -> String {
        let mut text = format!(
            "[session-snapshot id={} up_to_seq={} history_ref={}]",
            self.snapshot_id, self.up_to_seq, self.history_ref
        );
        for digest in &self.digests {
            text.push_str("\ndigest ");
            text.push_str(&digest.path);
            text.push(' ');
            text.push_str(&digest.sha256);
            if let Some(note) = &digest.note {
                text.push_str(" (");
                text.push_str(note);
                text.push(')');
            }
        }
        text
    }

    /// Builds the synthetic projection message that anchors the rebuilt segment.
    pub fn anchor_message(&self) -> SummaryMessage {
        SummaryMessage::new(
            self.up_to_seq,
            format!("snapshot:{}", self.snapshot_id),
            "system",
            self.render_anchor(),
        )
    }
}

/// Provider of snapshots at or before a sequence cursor.
pub trait SnapshotProvider: Send + Sync {
    /// Returns the newest snapshot whose `up_to_seq` is at or before `up_to_seq`.
    fn snapshot(&self, up_to_seq: u64) -> Option<SessionSnapshot>;
}

/// In-memory [`SnapshotProvider`] for tests and P12 fallback wiring.
#[derive(Debug, Clone, Default)]
pub struct FakeSnapshotProvider {
    snapshots: Vec<SessionSnapshot>,
}

impl FakeSnapshotProvider {
    /// Builds a provider from snapshots in any order.
    pub fn new(snapshots: impl IntoIterator<Item = SessionSnapshot>) -> Self {
        Self {
            snapshots: snapshots.into_iter().collect(),
        }
    }

    /// Builds a provider with a single snapshot.
    pub fn single(snapshot: SessionSnapshot) -> Self {
        Self::new([snapshot])
    }

    /// Adds a snapshot.
    pub fn push(&mut self, snapshot: SessionSnapshot) {
        self.snapshots.push(snapshot);
    }
}

impl SnapshotProvider for FakeSnapshotProvider {
    fn snapshot(&self, up_to_seq: u64) -> Option<SessionSnapshot> {
        self.snapshots
            .iter()
            .filter(|snapshot| snapshot.up_to_seq <= up_to_seq)
            .max_by_key(|snapshot| snapshot.up_to_seq)
            .cloned()
    }
}

/// Result of an L3 rebuild.
#[derive(Debug, Clone, PartialEq)]
pub struct L3Outcome {
    /// Snapshot used to reopen the projection.
    pub snapshot: SessionSnapshot,
    /// Rebuilt projection: snapshot anchor first, then the post-snapshot tail.
    pub projection: Vec<SummaryMessage>,
    /// Canonical range folded into the snapshot anchor.
    pub covered: CoveredRange,
    /// Layers applied by this rebuild (always contains [`Layer::L3`]).
    pub applied_layers: Vec<Layer>,
    /// Cache-break estimate for the rebuild.
    pub cache_break: CacheBreakEstimate,
}

impl L3Outcome {
    /// Snapshot id used by this rebuild.
    pub fn snapshot_id(&self) -> &str {
        &self.snapshot.snapshot_id
    }

    /// Builds the provider-ready projection for the rebuilt segment.
    ///
    /// L3 has no structured summary, so the payload type is `()`.
    pub fn to_prepared_context(&self) -> PreparedContext<()> {
        PreparedContext {
            messages: self
                .projection
                .iter()
                .map(SummaryMessage::model_message)
                .collect(),
            tokens_estimated: self.cache_break.after_tokens,
            cache_break_estimate: self.cache_break.estimated_invalidated_tokens,
            applied_layers: self.applied_layers.clone(),
            ..PreparedContext::default()
        }
    }

    /// Builds the shared compaction outcome for event/audit logging.
    pub fn to_compaction_outcome(&self) -> CompactionOutcome {
        CompactionOutcome {
            layer: Layer::L3,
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

/// Rebuilds a projection segment from the newest snapshot at or before `up_to_seq`.
///
/// The input `messages` slice is never modified. Messages after
/// `snapshot.up_to_seq` are retained verbatim after the snapshot anchor; older
/// messages are represented only by the snapshot and remain available in the
/// canonical log.
///
/// L3 is a fail-closed fallback: it is applied even when the covered segment is
/// so small that the snapshot anchor makes `after_tokens` larger than
/// `before_tokens`. Production callers only reach L3 after L2 failed on a
/// genuinely large projection, so compression is normally positive.
pub fn rebuild_from_snapshot(
    messages: &[SummaryMessage],
    up_to_seq: u64,
    snapshots: &dyn SnapshotProvider,
) -> Result<L3Outcome, ContextError> {
    let snapshot = snapshots
        .snapshot(up_to_seq)
        .ok_or_else(|| snapshot_unavailable(up_to_seq))?;

    let covered_messages: Vec<SummaryMessage> = messages
        .iter()
        .filter(|message| message.seq <= snapshot.up_to_seq)
        .cloned()
        .collect();
    let covered = CoveredRange::from_messages(&covered_messages);

    let mut projection = Vec::with_capacity(messages.len() + 1);
    projection.push(snapshot.anchor_message());
    projection.extend(
        messages
            .iter()
            .filter(|message| message.seq > snapshot.up_to_seq)
            .cloned(),
    );

    let before_tokens = estimate_messages_tokens(messages);
    let after_tokens = estimate_messages_tokens(&projection);
    Ok(L3Outcome {
        snapshot,
        projection,
        covered,
        applied_layers: vec![Layer::L3],
        cache_break: CacheBreakEstimate {
            layer: Layer::L3,
            before_tokens,
            after_tokens,
            estimated_invalidated_tokens: before_tokens,
        },
    })
}

/// The single error construction point for a missing snapshot.
///
/// Keeping this in one function makes the contract explicit and leaves exactly
/// one place to adapt if the shared `ContextError` vocabulary changes.
fn snapshot_unavailable(up_to_seq: u64) -> ContextError {
    ContextError::Snapshot(format!(
        "no snapshot at or before sequence {up_to_seq} for L3 rebuild"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(seq: u64, id: &str, role: &str, content: &str) -> SummaryMessage {
        SummaryMessage::new(seq, id, role, content)
    }

    fn snapshot(up_to_seq: u64) -> SessionSnapshot {
        SessionSnapshot::new("snap-1", up_to_seq, "log:file@100").with_digests(vec![
            SnapshotDigest {
                path: "src/lib.rs".to_owned(),
                sha256: "abc123".to_owned(),
                note: None,
            },
        ])
    }

    #[test]
    fn rebuilds_from_newest_snapshot_and_retains_the_tail() {
        let provider = FakeSnapshotProvider::new([
            snapshot(2),
            SessionSnapshot::new("snap-0", 1, "log:file@10"),
        ]);
        let messages = [
            message(1, "m1", "user", "old"),
            message(2, "m2", "assistant", "older"),
            message(3, "m3", "user", "current"),
            message(4, "m4", "tool", "result"),
        ];
        let original = messages.clone();
        let original_bytes = serde_json::to_vec(&messages).expect("serialize before");

        let outcome = rebuild_from_snapshot(&messages, 4, &provider).expect("snapshot exists");

        assert_eq!(outcome.snapshot.snapshot_id, "snap-1");
        assert_eq!(outcome.projection.len(), 3);
        assert_eq!(outcome.projection[0].message_id, "snapshot:snap-1");
        assert_eq!(outcome.projection[0].role, "system");
        assert!(outcome.projection[0]
            .content
            .contains("history_ref=log:file@100"));
        assert_eq!(outcome.projection[1].message_id, "m3");
        assert_eq!(outcome.projection[2].message_id, "m4");
        assert_eq!(outcome.covered.from_seq, 1);
        assert_eq!(outcome.covered.to_seq, 2);
        assert_eq!(outcome.covered.message_ids, vec!["m1", "m2"]);
        assert_eq!(outcome.applied_layers, vec![Layer::L3]);
        assert_eq!(outcome.cache_break.layer, Layer::L3);
        assert_eq!(outcome.cache_break.before_tokens, 29);
        assert_eq!(outcome.cache_break.estimated_invalidated_tokens, 29);
        assert!(outcome.cache_break.after_tokens > 0);
        assert_eq!(messages, original, "input history must not be deleted");
        assert_eq!(
            serde_json::to_vec(&messages).expect("serialize after"),
            original_bytes,
            "L3 must not mutate canonical input bytes"
        );
    }

    #[test]
    fn missing_snapshot_is_an_explicit_error() {
        let provider = FakeSnapshotProvider::default();
        let messages = [message(1, "m1", "user", "hi")];
        let error = rebuild_from_snapshot(&messages, 1, &provider)
            .expect_err("missing snapshot must fail closed");
        assert!(matches!(error, ContextError::Snapshot(_)));
    }

    #[test]
    fn snapshot_after_the_cursor_is_ignored() {
        let provider =
            FakeSnapshotProvider::single(SessionSnapshot::new("future", 50, "log:file@500"));
        let messages = [message(1, "m1", "user", "hi")];
        assert!(rebuild_from_snapshot(&messages, 10, &provider).is_err());
    }

    #[test]
    fn later_snapshots_win() {
        let provider = FakeSnapshotProvider::new([
            SessionSnapshot::new("old", 1, "log:file@10"),
            SessionSnapshot::new("new", 7, "log:file@70"),
        ]);
        let found = provider.snapshot(9).expect("snapshot at 9");
        assert_eq!(found.snapshot_id, "new");
    }
}

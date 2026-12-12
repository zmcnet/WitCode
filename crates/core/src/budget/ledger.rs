//! Append-only usage ledger and query-time aggregation (decision 0013 §1)。
//!
//! [`UsageLedger`] is deliberately small: implementations only need append and
//! list. Aggregation is computed from the immutable record list, so a future
//! SQLite ledger can override [`UsageLedger::aggregate`] with materialized
//! views without changing callers. The P13 implementation is
//! [`MemoryUsageLedger`] for tests and MVP acceptance.
//!
//! Append is the only mutation: records are never updated or deleted, and a
//! duplicate record id is rejected instead of silently overwriting.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::usage::{AgentKind, Operation, UsageRecord, UsageTotals};

/// Ledger write failures.
///
/// Any append failure must be treated as fail-closed by the budget guard: the
/// call that produced the usage must not be allowed to continue unchecked.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LedgerError {
    /// A record with the same id was already appended.
    #[error("duplicate usage record id: {0}")]
    DuplicateId(String),
    /// The record is unusable for accounting (empty id, invalid cost).
    #[error("invalid usage record: {0}")]
    InvalidRecord(String),
    /// The backing store is unavailable (reserved for SQLite/remote ledgers).
    #[error("usage ledger unavailable: {0}")]
    Unavailable(String),
}

/// A query filter over the immutable ledger.
///
/// All set fields must match (`AND`); unset fields match everything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerScope {
    /// 会话 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// turn id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// agent id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// 代理类型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<AgentKind>,
    /// 操作类型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Operation>,
}

impl LedgerScope {
    /// 全量 scope（无过滤）。
    #[must_use]
    pub fn all() -> Self {
        Self::default()
    }

    /// 限定会话。
    #[must_use]
    pub fn session(session_id: impl Into<String>) -> Self {
        Self::default().with_session(session_id)
    }

    /// 限定 agent。
    #[must_use]
    pub fn agent(agent_id: impl Into<String>) -> Self {
        Self::default().with_agent(agent_id)
    }

    /// 限定代理类型。
    #[must_use]
    pub fn agent_kind(kind: AgentKind) -> Self {
        Self::default().with_kind(kind)
    }

    /// 限定操作。
    #[must_use]
    pub fn operation(operation: Operation) -> Self {
        Self::default().with_operation(operation)
    }

    /// 追加会话过滤条件。
    #[must_use]
    pub fn with_session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// 追加 turn 过滤条件。
    #[must_use]
    pub fn with_turn(mut self, turn_id: impl Into<String>) -> Self {
        self.turn_id = Some(turn_id.into());
        self
    }

    /// 追加 agent 过滤条件。
    #[must_use]
    pub fn with_agent(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = Some(agent_id.into());
        self
    }

    /// 追加代理类型过滤条件。
    #[must_use]
    pub fn with_kind(mut self, kind: AgentKind) -> Self {
        self.agent_kind = Some(kind);
        self
    }

    /// 追加操作过滤条件。
    #[must_use]
    pub fn with_operation(mut self, operation: Operation) -> Self {
        self.operation = Some(operation);
        self
    }

    /// 记录是否命中本 scope。
    #[must_use]
    pub fn matches(&self, record: &UsageRecord) -> bool {
        if let Some(session_id) = &self.session_id {
            if &record.session_id != session_id {
                return false;
            }
        }
        if let Some(turn_id) = &self.turn_id {
            if &record.turn_id != turn_id {
                return false;
            }
        }
        if let Some(agent_id) = &self.agent_id {
            if &record.agent_id != agent_id {
                return false;
            }
        }
        if let Some(kind) = self.agent_kind {
            if record.agent_kind != kind {
                return false;
            }
        }
        if let Some(operation) = self.operation {
            if record.operation != operation {
                return false;
            }
        }
        true
    }
}

/// 账本聚合结果：总量 + 按 agent/kind/operation 的分组。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageBreakdown {
    /// 命中 scope 的总量。
    pub totals: UsageTotals,
    /// 按 agent id 分组。
    pub by_agent: BTreeMap<String, UsageTotals>,
    /// 按代理类型分组。
    pub by_kind: BTreeMap<AgentKind, UsageTotals>,
    /// 按操作分组。
    pub by_operation: BTreeMap<Operation, UsageTotals>,
}

/// Append-only usage ledger.
///
/// `aggregate`/`breakdown` have default implementations over [`Self::list`];
/// a persistent ledger may override them with indexed queries. `append` must
/// reject duplicate ids and invalid records, and must never mutate an existing
/// record.
pub trait UsageLedger: Send {
    /// Append one record. Implementations must be append-only.
    fn append(&mut self, record: UsageRecord) -> Result<(), LedgerError>;

    /// All records in append order.
    fn list(&self) -> &[UsageRecord];

    /// Sum records matching `scope`.
    fn aggregate(&self, scope: &LedgerScope) -> UsageTotals {
        aggregate_records(self.list(), scope)
    }

    /// Group records matching `scope` by agent, kind and operation.
    fn breakdown(&self, scope: &LedgerScope) -> UsageBreakdown {
        breakdown_records(self.list(), scope)
    }
}

/// 聚合某个 scope 的 token/cost 总量。
#[must_use]
pub fn aggregate_records(records: &[UsageRecord], scope: &LedgerScope) -> UsageTotals {
    let mut totals = UsageTotals::default();
    for record in records {
        if scope.matches(record) {
            totals.accumulate(record);
        }
    }
    totals
}

/// 按 agent/kind/operation 分组聚合。
#[must_use]
pub fn breakdown_records(records: &[UsageRecord], scope: &LedgerScope) -> UsageBreakdown {
    let mut breakdown = UsageBreakdown::default();
    for record in records {
        if !scope.matches(record) {
            continue;
        }
        breakdown.totals.accumulate(record);
        breakdown
            .by_agent
            .entry(record.agent_id.clone())
            .or_default()
            .accumulate(record);
        breakdown
            .by_kind
            .entry(record.agent_kind)
            .or_default()
            .accumulate(record);
        breakdown
            .by_operation
            .entry(record.operation)
            .or_default()
            .accumulate(record);
    }
    breakdown
}

/// In-memory append-only ledger (tests/MVP acceptance).
#[derive(Debug, Clone, Default)]
pub struct MemoryUsageLedger {
    records: Vec<UsageRecord>,
    ids: BTreeSet<String>,
}

impl MemoryUsageLedger {
    /// 空账本。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 已落账记录数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// 是否没有记录。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

impl UsageLedger for MemoryUsageLedger {
    fn append(&mut self, record: UsageRecord) -> Result<(), LedgerError> {
        if !record.is_valid() {
            return Err(LedgerError::InvalidRecord(format!(
                "record {} has invalid id or cost",
                record.id
            )));
        }
        if self.ids.contains(record.id.as_str()) {
            return Err(LedgerError::DuplicateId(record.id));
        }
        self.ids.insert(record.id.clone());
        self.records.push(record);
        Ok(())
    }

    fn list(&self) -> &[UsageRecord] {
        &self.records
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::budget::usage::{Cost, Usage, UsageSource};

    #[allow(clippy::too_many_arguments)]
    fn record(
        id: &str,
        session: &str,
        turn: &str,
        agent: &str,
        kind: AgentKind,
        operation: Operation,
        usd: f64,
        tokens: u64,
    ) -> UsageRecord {
        UsageRecord {
            id: id.to_owned(),
            session_id: session.to_owned(),
            turn_id: turn.to_owned(),
            step_id: None,
            agent_id: agent.to_owned(),
            agent_kind: kind,
            parent_agent_id: None,
            profile_id: "profile".to_owned(),
            profile_version: "1".to_owned(),
            provider: "mock".to_owned(),
            model: "mock".to_owned(),
            request_id: None,
            operation,
            usage: Usage {
                input_tokens: tokens,
                ..Usage::default()
            },
            usage_semantics: "mock.v1".to_owned(),
            cost: Cost {
                total: usd,
                currency: "USD".to_owned(),
                ..Cost::default()
            },
            price_table_version: "v1".to_owned(),
            source: UsageSource::Provider,
            latency_ms: None,
            ttft_ms: None,
            retry_count: 0,
            failover_from: None,
        }
    }

    fn seeded() -> MemoryUsageLedger {
        let mut ledger = MemoryUsageLedger::new();
        ledger
            .append(record(
                "r1",
                "s1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                1.0,
                10,
            ))
            .expect("append r1");
        ledger
            .append(record(
                "r2",
                "s1",
                "t1",
                "sub-a",
                AgentKind::Sub,
                Operation::Chat,
                2.0,
                20,
            ))
            .expect("append r2");
        ledger
            .append(record(
                "r3",
                "s1",
                "t2",
                "main",
                AgentKind::Main,
                Operation::Compact,
                3.0,
                30,
            ))
            .expect("append r3");
        ledger
            .append(record(
                "r4",
                "s2",
                "t3",
                "partner-a",
                AgentKind::Partner,
                Operation::PartnerConsult,
                4.0,
                40,
            ))
            .expect("append r4");
        ledger
    }

    #[test]
    fn append_is_append_only_and_rejects_duplicates() {
        let mut ledger = MemoryUsageLedger::new();
        assert!(ledger.is_empty());
        ledger
            .append(record(
                "r1",
                "s1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                1.0,
                10,
            ))
            .expect("append");
        assert_eq!(ledger.len(), 1);
        assert!(!ledger.is_empty());

        let error = ledger
            .append(record(
                "r1",
                "s1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                99.0,
                99,
            ))
            .expect_err("duplicate id rejected");
        assert_eq!(error, LedgerError::DuplicateId("r1".to_owned()));
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger.list()[0].cost.total, 1.0);
    }

    #[test]
    fn invalid_records_are_rejected_without_reserving_the_id() {
        let mut ledger = MemoryUsageLedger::new();
        let mut invalid = record(
            "r1",
            "s1",
            "t1",
            "main",
            AgentKind::Main,
            Operation::Chat,
            f64::NAN,
            10,
        );
        let error = ledger.append(invalid.clone()).expect_err("invalid cost");
        assert!(matches!(error, LedgerError::InvalidRecord(_)));
        assert!(ledger.is_empty());

        invalid.cost.total = 1.0;
        ledger.append(invalid).expect("id is reusable after reject");
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn aggregates_by_session_agent_kind_and_operation() {
        let ledger = seeded();

        let session = ledger.aggregate(&LedgerScope::session("s1"));
        assert_eq!(session.calls, 3);
        assert_eq!(session.usd, 6.0);
        assert_eq!(session.total_tokens, 60);

        let agent = ledger.aggregate(&LedgerScope::agent("main"));
        assert_eq!(agent.calls, 2);
        assert_eq!(agent.usd, 4.0);

        let kind = ledger.aggregate(&LedgerScope::agent_kind(AgentKind::Partner));
        assert_eq!(kind.calls, 1);
        assert_eq!(kind.usd, 4.0);

        let operation = ledger.aggregate(&LedgerScope::operation(Operation::Chat));
        assert_eq!(operation.calls, 2);
        assert_eq!(operation.usd, 3.0);

        let combined = ledger.aggregate(
            &LedgerScope::session("s2")
                .with_agent("main")
                .with_kind(AgentKind::Main),
        );
        assert_eq!(combined, UsageTotals::default());
    }

    #[test]
    fn breakdown_groups_every_dimension() {
        let ledger = seeded();
        let breakdown = ledger.breakdown(&LedgerScope::all());

        assert_eq!(breakdown.totals.calls, 4);
        assert_eq!(breakdown.totals.usd, 10.0);
        assert_eq!(breakdown.by_agent.len(), 3);
        assert_eq!(breakdown.by_agent["main"].calls, 2);
        assert_eq!(breakdown.by_agent["main"].usd, 4.0);
        assert_eq!(breakdown.by_kind[&AgentKind::Sub].calls, 1);
        assert_eq!(breakdown.by_operation[&Operation::Chat].calls, 2);
        assert_eq!(breakdown.by_operation[&Operation::Compact].usd, 3.0);
    }

    #[test]
    fn list_preserves_append_order() {
        let ledger = seeded();
        let ids: Vec<&str> = ledger.list().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["r1", "r2", "r3", "r4"]);
    }

    #[test]
    fn totals_follow_billable_input_and_budget_token_rules() {
        let mut ledger = MemoryUsageLedger::new();
        let mut record = record(
            "r1",
            "s1",
            "t1",
            "main",
            AgentKind::Main,
            Operation::Chat,
            1.0,
            0,
        );
        record.usage = Usage {
            input_tokens: 1_000,
            cached_input_tokens: 400,
            cache_write_input_tokens: 50,
            output_tokens: 200,
            reasoning_tokens: 80,
        };
        ledger.append(record).expect("append");

        let totals = ledger.aggregate(&LedgerScope::all());
        assert_eq!(totals.billable_input_tokens, 600);
        assert_eq!(totals.total_tokens, 1_200);
        assert_eq!(totals.reasoning_tokens, 80);
        assert_eq!(totals.cache_write_input_tokens, 50);
    }
}

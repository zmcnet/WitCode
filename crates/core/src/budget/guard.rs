//! Budget guard: layered limits, reserve/settle and the 50/70/100 action
//! ladder (SPEC §11.2、decision 0013 §2).
//!
//! Layers (all active at once, strictest wins):
//!
//! 1. session USD / tokens;
//! 2. agent-kind USD / tokens;
//! 3. per-subagent USD (kind `Sub`);
//! 4. per-partner USD (kind `Partner`);
//! 5. per-turn USD (the guard tracks the current turn, or the caller passes
//!    one via [`BudgetGuard::check_with_turn`] / [`BudgetGuard::reserve_with_turn`]).
//!
//! Utilization is computed **after** adding the caller's estimate and every
//! active reservation. Actions:
//!
//! - `< 50%` → [`BudgetAction::Allow`];
//! - `50%..70%` → [`BudgetAction::Notify`] with the tightest remaining USD;
//! - `70%..100%` → [`BudgetAction::Degrade`];
//! - `>= 100%` → [`BudgetAction::Stop`].
//!
//! `reserve` rejects a spawn/consult call at the Stop tier (or when the
//! estimate is invalid). `settle` replaces the reservation with actual usage;
//! `release` returns the estimate. Reservations always expire (no permanent
//! holds), and a ledger append failure trips a sticky fail-closed state: every
//! later `check` stops and every later `reserve` fails.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::ledger::{LedgerError, LedgerScope, MemoryUsageLedger, UsageLedger};
use super::reservation::{Reservation, ReservationStatus, DEFAULT_RESERVATION_TTL_MS};
use super::usage::{AgentKind, UsageRecord};

/// 预算层级上限（decision 0013 §2）。
///
/// 所有字段可选；未配置的层级不参与判断。金额单位 USD，token 为预算 token
/// 口径（见 [`super::usage::Usage::budget_tokens`]）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetLimits {
    /// 会话总金额上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_usd: Option<f64>,
    /// 会话总 token 上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_tokens: Option<u64>,
    /// 按代理类型的金额上限。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_kind_usd: BTreeMap<AgentKind, f64>,
    /// 按代理类型的 token 上限。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_kind_tokens: BTreeMap<AgentKind, u64>,
    /// 单个子代理金额上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_subagent_usd: Option<f64>,
    /// 单次伙伴咨询/伙伴代理金额上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_partner_usd: Option<f64>,
    /// 单 turn 金额上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_turn_usd: Option<f64>,
}

impl BudgetLimits {
    /// 设置会话金额上限。
    #[must_use]
    pub fn with_session_usd(mut self, usd: f64) -> Self {
        self.session_usd = Some(usd);
        self
    }

    /// 设置会话 token 上限。
    #[must_use]
    pub fn with_session_tokens(mut self, tokens: u64) -> Self {
        self.session_tokens = Some(tokens);
        self
    }

    /// 设置某代理类型的金额上限。
    #[must_use]
    pub fn with_kind_usd(mut self, kind: AgentKind, usd: f64) -> Self {
        self.per_kind_usd.insert(kind, usd);
        self
    }

    /// 设置某代理类型的 token 上限。
    #[must_use]
    pub fn with_kind_tokens(mut self, kind: AgentKind, tokens: u64) -> Self {
        self.per_kind_tokens.insert(kind, tokens);
        self
    }

    /// 设置单子代理金额上限。
    #[must_use]
    pub fn with_subagent_usd(mut self, usd: f64) -> Self {
        self.per_subagent_usd = Some(usd);
        self
    }

    /// 设置单伙伴金额上限。
    #[must_use]
    pub fn with_partner_usd(mut self, usd: f64) -> Self {
        self.per_partner_usd = Some(usd);
        self
    }

    /// 设置单 turn 金额上限。
    #[must_use]
    pub fn with_turn_usd(mut self, usd: f64) -> Self {
        self.per_turn_usd = Some(usd);
        self
    }
}

/// 调用前估算（reserve 通常为“模型上限 × 预估轮次”）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetEstimate {
    /// 预估金额（USD）。
    pub usd: f64,
    /// 预估 token。
    pub tokens: u64,
}

impl BudgetEstimate {
    /// 金额 + token 估算。
    #[must_use]
    pub const fn new(usd: f64, tokens: u64) -> Self {
        Self { usd, tokens }
    }

    /// 仅金额估算。
    #[must_use]
    pub const fn from_usd(usd: f64) -> Self {
        Self { usd, tokens: 0 }
    }

    /// 仅 token 估算。
    #[must_use]
    pub const fn from_tokens(tokens: u64) -> Self {
        Self { usd: 0.0, tokens }
    }
}

/// 预算动作阶梯（decision 0013 §2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BudgetAction {
    /// 低于 50%，正常放行。
    Allow,
    /// 50%–70%，提示并注入剩余预算。
    Notify {
        /// 最严层级的剩余金额（USD，非负）。
        remaining_usd: f64,
    },
    /// 70%–100%，主动降级（economy 模型/限制 spawn 等）。
    Degrade {
        /// 触发原因（含层级与利用率）。
        reason: String,
    },
    /// >= 100%，在安全边界终止。
    Stop {
        /// 触发原因（含层级与利用率）。
        reason: String,
    },
}

impl BudgetAction {
    /// 是否为硬停止。
    #[must_use]
    pub fn is_stop(&self) -> bool {
        matches!(self, Self::Stop { .. })
    }

    /// 是否为降级。
    #[must_use]
    pub fn is_degrade(&self) -> bool {
        matches!(self, Self::Degrade { .. })
    }
}

/// 预算护栏错误。
#[derive(Debug, Clone, PartialEq, Error)]
pub enum BudgetError {
    /// 预留会越过 100%，spawn/咨询被拒绝。
    #[error("budget exhausted: {0}")]
    Exhausted(String),
    /// 估算非法（NaN/无穷/负数）。
    #[error("invalid budget estimate: {0}")]
    InvalidEstimate(String),
    /// usage 记录不可记账（空 id/非法成本）。
    #[error("invalid usage record: {0}")]
    InvalidUsage(String),
    /// 预留 id 不存在。
    #[error("unknown reservation: {0}")]
    UnknownReservation(String),
    /// 同一预留被结算两次。
    #[error("reservation already settled: {0}")]
    ReservationAlreadySettled(String),
    /// 实际 usage 的 agent 与预留不一致。
    #[error("reservation agent mismatch: stored={stored}, actual={actual}")]
    AgentMismatch {
        /// 预留记录的 agent。
        stored: String,
        /// usage 记录中的 agent。
        actual: String,
    },
    /// 账本写入失败。
    #[error("usage ledger error: {0}")]
    Ledger(#[from] LedgerError),
    /// 护栏已进入 fail-closed（账本/计量异常）。
    #[error("budget guard is fail-closed: {0}")]
    FailClosed(String),
}

/// 活跃预留的内部记录。
#[derive(Debug, Clone)]
struct TrackedReservation {
    reservation: Reservation,
    agent_kind: AgentKind,
    turn_id: Option<String>,
    status: ReservationStatus,
}

/// 预算护栏：limits + ledger + 预留状态。
pub struct BudgetGuard {
    limits: BudgetLimits,
    ledger: Box<dyn UsageLedger>,
    reservations: BTreeMap<String, TrackedReservation>,
    ttl_ms: u64,
    current_turn_id: Option<String>,
    fail_closed: Option<String>,
}

impl BudgetGuard {
    /// 用内存账本构造护栏。
    #[must_use]
    pub fn new(limits: BudgetLimits) -> Self {
        Self::with_ledger(limits, Box::new(MemoryUsageLedger::new()))
    }

    /// 用调用方提供的账本构造护栏（SQLite 账本预留接口）。
    #[must_use]
    pub fn with_ledger(limits: BudgetLimits, ledger: Box<dyn UsageLedger>) -> Self {
        Self {
            limits,
            ledger,
            reservations: BTreeMap::new(),
            ttl_ms: DEFAULT_RESERVATION_TTL_MS,
            current_turn_id: None,
            fail_closed: None,
        }
    }

    /// 设置预留有效期（毫秒）；最小 1ms，防止永久预留。
    #[must_use]
    pub fn with_ttl_ms(mut self, ttl_ms: u64) -> Self {
        self.ttl_ms = ttl_ms;
        self
    }

    /// 配置的预算层级。
    #[must_use]
    pub fn limits(&self) -> &BudgetLimits {
        &self.limits
    }

    /// 账本只读视图。
    #[must_use]
    pub fn ledger(&self) -> &dyn UsageLedger {
        self.ledger.as_ref()
    }

    /// 全部账本记录（append 顺序）。
    #[must_use]
    pub fn records(&self) -> &[UsageRecord] {
        self.ledger.list()
    }

    /// 设置当前 turn（`None` 表示当前不在 turn 内）。
    pub fn set_current_turn(&mut self, turn_id: Option<String>) {
        self.current_turn_id = turn_id;
    }

    /// 当前 turn。
    #[must_use]
    pub fn current_turn_id(&self) -> Option<&str> {
        self.current_turn_id.as_deref()
    }

    /// fail-closed 原因（触发后不可自动恢复）。
    #[must_use]
    pub fn fail_closed_reason(&self) -> Option<&str> {
        self.fail_closed.as_deref()
    }

    /// 主动进入 fail-closed（计量失败时由调用方触发）。
    pub fn trip_fail_closed(&mut self, reason: impl Into<String>) {
        if self.fail_closed.is_none() {
            self.fail_closed = Some(reason.into());
        }
    }

    /// 已落账成本（USD）。
    #[must_use]
    pub fn spent_usd(&self) -> f64 {
        self.ledger.aggregate(&LedgerScope::all()).usd
    }

    /// 已落账 token。
    #[must_use]
    pub fn spent_tokens(&self) -> u64 {
        self.ledger.aggregate(&LedgerScope::all()).total_tokens
    }

    /// 活跃预留金额（USD）。
    #[must_use]
    pub fn reserved_usd(&self) -> f64 {
        self.active_reserved(now_ms(), None, None, None).0
    }

    /// 活跃预留 token。
    #[must_use]
    pub fn reserved_tokens(&self) -> u64 {
        self.active_reserved(now_ms(), None, None, None).1
    }

    /// 最严的会话/按类型剩余金额（不含按 agent/turn 层级）。
    ///
    /// 需要 agent/turn 上下文时用 [`Self::remaining_usd_for`]。
    #[must_use]
    pub fn remaining_usd(&self) -> Option<f64> {
        let now = now_ms();
        let mut remaining = None;

        let session = self.ledger.aggregate(&LedgerScope::all());
        let (reserved_usd, _) = self.active_reserved(now, None, None, None);
        remember_usd(
            &mut remaining,
            self.limits.session_usd,
            session.usd + reserved_usd,
        );

        for (kind, limit) in &self.limits.per_kind_usd {
            let totals = self.ledger.aggregate(&LedgerScope::agent_kind(*kind));
            let (reserved_usd, _) = self.active_reserved(now, None, Some(*kind), None);
            remember_usd(&mut remaining, Some(*limit), totals.usd + reserved_usd);
        }

        remaining
    }

    /// 最严的会话/按类型剩余 token（不含按 agent/turn 层级）。
    #[must_use]
    pub fn remaining_tokens(&self) -> Option<u64> {
        let now = now_ms();
        let mut remaining = None;

        let session = self.ledger.aggregate(&LedgerScope::all());
        let (_, reserved_tokens) = self.active_reserved(now, None, None, None);
        remember_tokens(
            &mut remaining,
            self.limits.session_tokens,
            session.total_tokens.saturating_add(reserved_tokens),
        );

        for (kind, limit) in &self.limits.per_kind_tokens {
            let totals = self.ledger.aggregate(&LedgerScope::agent_kind(*kind));
            let (_, reserved_tokens) = self.active_reserved(now, None, Some(*kind), None);
            remember_tokens(
                &mut remaining,
                Some(*limit),
                totals.total_tokens.saturating_add(reserved_tokens),
            );
        }

        remaining
    }

    /// 指定 agent/当前 turn 上下文下最严的剩余金额。
    #[must_use]
    pub fn remaining_usd_for(&self, agent_id: &str, kind: AgentKind) -> Option<f64> {
        self.remaining_for(agent_id, kind, self.current_turn_id.as_deref())
            .0
    }

    /// 指定 agent/当前 turn 上下文下最严的剩余 token。
    #[must_use]
    pub fn remaining_tokens_for(&self, agent_id: &str, kind: AgentKind) -> Option<u64> {
        self.remaining_for(agent_id, kind, self.current_turn_id.as_deref())
            .1
    }

    /// 检查调用是否可继续；严格应用 50/70/100 阶梯。
    #[must_use]
    pub fn check(&self, agent_id: &str, kind: AgentKind, estimate: BudgetEstimate) -> BudgetAction {
        self.check_with_turn(agent_id, kind, self.current_turn_id.as_deref(), estimate)
    }

    /// 带显式 turn 的检查（per-turn 层级）。
    #[must_use]
    pub fn check_with_turn(
        &self,
        agent_id: &str,
        kind: AgentKind,
        turn_id: Option<&str>,
        estimate: BudgetEstimate,
    ) -> BudgetAction {
        if let Some(reason) = &self.fail_closed {
            return BudgetAction::Stop {
                reason: format!("budget guard is fail-closed: {reason}"),
            };
        }
        if !estimate.usd.is_finite() || estimate.usd < 0.0 {
            return BudgetAction::Stop {
                reason: format!("invalid budget estimate: usd={}", estimate.usd),
            };
        }

        let pressure = self.pressure(agent_id, kind, turn_id, estimate);
        if pressure.ratio >= 1.0 {
            BudgetAction::Stop {
                reason: format!(
                    "{} budget at {} (hard stop at 100%)",
                    pressure.layer,
                    format_ratio(pressure.ratio)
                ),
            }
        } else if pressure.ratio >= 0.70 {
            BudgetAction::Degrade {
                reason: format!(
                    "{} budget at {} (degrade at 70%)",
                    pressure.layer,
                    format_ratio(pressure.ratio)
                ),
            }
        } else if pressure.ratio >= 0.50 {
            let (remaining_usd, _) = self.remaining_for(agent_id, kind, turn_id);
            BudgetAction::Notify {
                remaining_usd: remaining_usd.unwrap_or(0.0),
            }
        } else {
            BudgetAction::Allow
        }
    }

    /// spawn/咨询前预留；会越过 100% 时拒绝。
    pub fn reserve(
        &mut self,
        agent_id: &str,
        kind: AgentKind,
        estimate: BudgetEstimate,
    ) -> Result<Reservation, BudgetError> {
        let turn_id = self.current_turn_id.clone();
        self.reserve_with_turn(agent_id, kind, turn_id.as_deref(), estimate)
    }

    /// 带显式 turn 的预留。
    pub fn reserve_with_turn(
        &mut self,
        agent_id: &str,
        kind: AgentKind,
        turn_id: Option<&str>,
        estimate: BudgetEstimate,
    ) -> Result<Reservation, BudgetError> {
        if let Some(reason) = &self.fail_closed {
            return Err(BudgetError::FailClosed(reason.clone()));
        }
        validate_estimate(estimate)?;
        self.expire_reservations_at(now_ms());

        if let BudgetAction::Stop { reason } =
            self.check_with_turn(agent_id, kind, turn_id, estimate)
        {
            return Err(BudgetError::Exhausted(reason));
        }

        let expires_at_ms = now_ms().saturating_add(self.ttl_ms.max(1));
        let reservation = Reservation::new(agent_id, estimate.usd, estimate.tokens, expires_at_ms);
        self.reservations.insert(
            reservation.id.clone(),
            TrackedReservation {
                reservation: reservation.clone(),
                agent_kind: kind,
                turn_id: turn_id.map(str::to_owned),
                status: ReservationStatus::Active,
            },
        );
        Ok(reservation)
    }

    /// 用实际 usage 替换预留。
    ///
    /// 允许结算已过期/已释放的预留（迟到伙伴/孤儿代理）；同一预留只能结算
    /// 一次。账本写入失败会保留原预留计数并进入 fail-closed。
    pub fn settle(
        &mut self,
        reservation: &Reservation,
        actual: UsageRecord,
    ) -> Result<(), BudgetError> {
        let (stored_agent, status) = {
            let tracked = self
                .reservations
                .get(reservation.id.as_str())
                .ok_or_else(|| BudgetError::UnknownReservation(reservation.id.clone()))?;
            (tracked.reservation.agent_id.clone(), tracked.status)
        };
        if status == ReservationStatus::Settled {
            return Err(BudgetError::ReservationAlreadySettled(
                reservation.id.clone(),
            ));
        }
        if !actual.is_valid() {
            let reason = format!("usage record {} has invalid id or cost", actual.id);
            self.trip_fail_closed(reason.clone());
            return Err(BudgetError::InvalidUsage(reason));
        }
        if actual.agent_id != stored_agent {
            return Err(BudgetError::AgentMismatch {
                stored: stored_agent,
                actual: actual.agent_id,
            });
        }
        if let Err(error) = self.ledger.append(actual) {
            self.trip_fail_closed(format!("usage ledger append failed: {error}"));
            return Err(BudgetError::Ledger(error));
        }
        if let Some(tracked) = self.reservations.get_mut(reservation.id.as_str()) {
            tracked.status = ReservationStatus::Settled;
        }
        Ok(())
    }

    /// 主动释放预留（幂等）；已过期按 Expired 记录。
    pub fn release(&mut self, reservation: &Reservation) -> Result<(), BudgetError> {
        let now = now_ms();
        let tracked = self
            .reservations
            .get_mut(reservation.id.as_str())
            .ok_or_else(|| BudgetError::UnknownReservation(reservation.id.clone()))?;
        if tracked.status == ReservationStatus::Active {
            tracked.status = if tracked.reservation.is_expired(now) {
                ReservationStatus::Expired
            } else {
                ReservationStatus::Released
            };
        }
        Ok(())
    }

    /// 把 `now_ms` 时已过期的活跃预留标记为 Expired 并返回。
    pub fn expire_reservations_at(&mut self, now_ms: u64) -> Vec<Reservation> {
        let mut expired = Vec::new();
        for tracked in self.reservations.values_mut() {
            if tracked.status == ReservationStatus::Active && tracked.reservation.is_expired(now_ms)
            {
                tracked.status = ReservationStatus::Expired;
                expired.push(tracked.reservation.clone());
            }
        }
        expired
    }

    /// 查询预留状态；过期的 Active 预留按 Expired 报告。
    #[must_use]
    pub fn reservation_status(&self, id: &str) -> Option<ReservationStatus> {
        let tracked = self.reservations.get(id)?;
        if tracked.status == ReservationStatus::Active && tracked.reservation.is_expired(now_ms()) {
            Some(ReservationStatus::Expired)
        } else {
            Some(tracked.status)
        }
    }

    /// 当前仍占用预算的预留。
    #[must_use]
    pub fn active_reservations(&self) -> Vec<&Reservation> {
        let now = now_ms();
        self.reservations
            .values()
            .filter(|tracked| {
                tracked.status == ReservationStatus::Active && !tracked.reservation.is_expired(now)
            })
            .map(|tracked| &tracked.reservation)
            .collect()
    }

    /// 记录一次不绑定预留的 usage（孤儿代理/迟到记录）。
    ///
    /// 账本失败或记录非法时进入 fail-closed，阻止后续超限调用。
    pub fn record_usage(&mut self, record: UsageRecord) -> Result<(), BudgetError> {
        if !record.is_valid() {
            let reason = format!("usage record {} has invalid id or cost", record.id);
            self.trip_fail_closed(reason.clone());
            return Err(BudgetError::InvalidUsage(reason));
        }
        if let Err(error) = self.ledger.append(record) {
            self.trip_fail_closed(format!("usage ledger append failed: {error}"));
            return Err(BudgetError::Ledger(error));
        }
        Ok(())
    }

    /// 计算最严层级的利用率与层级标签。
    fn pressure(
        &self,
        agent_id: &str,
        kind: AgentKind,
        turn_id: Option<&str>,
        estimate: BudgetEstimate,
    ) -> Pressure {
        let now = now_ms();
        let mut pressure = Pressure::new();

        let session = self.ledger.aggregate(&LedgerScope::all());
        let (reserved_usd, reserved_tokens) = self.active_reserved(now, None, None, None);
        pressure.observe(layer_pressure(
            "session",
            self.limits.session_usd,
            session.usd + reserved_usd + estimate.usd,
            self.limits.session_tokens,
            session
                .total_tokens
                .saturating_add(reserved_tokens)
                .saturating_add(estimate.tokens),
        ));

        let kind_totals = self.ledger.aggregate(&LedgerScope::agent_kind(kind));
        let (reserved_usd, reserved_tokens) = self.active_reserved(now, None, Some(kind), None);
        pressure.observe(layer_pressure(
            &format!("agent kind {kind}"),
            self.limits.per_kind_usd.get(&kind).copied(),
            kind_totals.usd + reserved_usd + estimate.usd,
            self.limits.per_kind_tokens.get(&kind).copied(),
            kind_totals
                .total_tokens
                .saturating_add(reserved_tokens)
                .saturating_add(estimate.tokens),
        ));

        match kind {
            AgentKind::Sub => {
                if let Some(limit) = self.limits.per_subagent_usd {
                    let totals = self
                        .ledger
                        .aggregate(&LedgerScope::agent(agent_id).with_kind(kind));
                    let (reserved_usd, _) =
                        self.active_reserved(now, Some(agent_id), Some(kind), None);
                    pressure.observe(layer_pressure(
                        &format!("subagent {agent_id}"),
                        Some(limit),
                        totals.usd + reserved_usd + estimate.usd,
                        None,
                        0,
                    ));
                }
            }
            AgentKind::Partner => {
                if let Some(limit) = self.limits.per_partner_usd {
                    let totals = self
                        .ledger
                        .aggregate(&LedgerScope::agent(agent_id).with_kind(kind));
                    let (reserved_usd, _) =
                        self.active_reserved(now, Some(agent_id), Some(kind), None);
                    pressure.observe(layer_pressure(
                        &format!("partner {agent_id}"),
                        Some(limit),
                        totals.usd + reserved_usd + estimate.usd,
                        None,
                        0,
                    ));
                }
            }
            AgentKind::Main => {}
        }

        if let Some(turn_id) = turn_id {
            if let Some(limit) = self.limits.per_turn_usd {
                let totals = self
                    .ledger
                    .aggregate(&LedgerScope::default().with_turn(turn_id));
                let (reserved_usd, _) = self.active_reserved(now, None, None, Some(turn_id));
                pressure.observe(layer_pressure(
                    &format!("turn {turn_id}"),
                    Some(limit),
                    totals.usd + reserved_usd + estimate.usd,
                    None,
                    0,
                ));
            }
        }

        pressure
    }

    /// 指定上下文的剩余金额/token（只返回已配置层级中的最小值）。
    fn remaining_for(
        &self,
        agent_id: &str,
        kind: AgentKind,
        turn_id: Option<&str>,
    ) -> (Option<f64>, Option<u64>) {
        let now = now_ms();
        let mut remaining_usd = None;
        let mut remaining_tokens = None;

        let session = self.ledger.aggregate(&LedgerScope::all());
        let (reserved_usd, reserved_tokens) = self.active_reserved(now, None, None, None);
        remember_usd(
            &mut remaining_usd,
            self.limits.session_usd,
            session.usd + reserved_usd,
        );
        remember_tokens(
            &mut remaining_tokens,
            self.limits.session_tokens,
            session.total_tokens.saturating_add(reserved_tokens),
        );

        let kind_totals = self.ledger.aggregate(&LedgerScope::agent_kind(kind));
        let (reserved_usd, reserved_tokens) = self.active_reserved(now, None, Some(kind), None);
        remember_usd(
            &mut remaining_usd,
            self.limits.per_kind_usd.get(&kind).copied(),
            kind_totals.usd + reserved_usd,
        );
        remember_tokens(
            &mut remaining_tokens,
            self.limits.per_kind_tokens.get(&kind).copied(),
            kind_totals.total_tokens.saturating_add(reserved_tokens),
        );

        match kind {
            AgentKind::Sub => {
                if let Some(limit) = self.limits.per_subagent_usd {
                    let totals = self
                        .ledger
                        .aggregate(&LedgerScope::agent(agent_id).with_kind(kind));
                    let (reserved_usd, _) =
                        self.active_reserved(now, Some(agent_id), Some(kind), None);
                    remember_usd(&mut remaining_usd, Some(limit), totals.usd + reserved_usd);
                }
            }
            AgentKind::Partner => {
                if let Some(limit) = self.limits.per_partner_usd {
                    let totals = self
                        .ledger
                        .aggregate(&LedgerScope::agent(agent_id).with_kind(kind));
                    let (reserved_usd, _) =
                        self.active_reserved(now, Some(agent_id), Some(kind), None);
                    remember_usd(&mut remaining_usd, Some(limit), totals.usd + reserved_usd);
                }
            }
            AgentKind::Main => {}
        }

        if let Some(turn_id) = turn_id {
            if let Some(limit) = self.limits.per_turn_usd {
                let totals = self
                    .ledger
                    .aggregate(&LedgerScope::default().with_turn(turn_id));
                let (reserved_usd, _) = self.active_reserved(now, None, None, Some(turn_id));
                remember_usd(&mut remaining_usd, Some(limit), totals.usd + reserved_usd);
            }
        }

        (remaining_usd, remaining_tokens)
    }

    /// 汇总指定过滤条件下仍活跃的预留。
    fn active_reserved(
        &self,
        now_ms: u64,
        agent_id: Option<&str>,
        agent_kind: Option<AgentKind>,
        turn_id: Option<&str>,
    ) -> (f64, u64) {
        let mut usd = 0.0;
        let mut tokens = 0_u64;
        for tracked in self.reservations.values() {
            if tracked.status != ReservationStatus::Active || tracked.reservation.is_expired(now_ms)
            {
                continue;
            }
            if let Some(filter) = agent_id {
                if tracked.reservation.agent_id.as_str() != filter {
                    continue;
                }
            }
            if let Some(filter) = agent_kind {
                if tracked.agent_kind != filter {
                    continue;
                }
            }
            if let Some(filter) = turn_id {
                if tracked.turn_id.as_deref() != Some(filter) {
                    continue;
                }
            }
            usd += tracked.reservation.usd;
            tokens = tokens.saturating_add(tracked.reservation.tokens);
        }
        (usd, tokens)
    }
}

/// 当前 Unix 毫秒。
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 某一层级的最高利用率及其标签。
#[derive(Debug, Clone)]
struct Pressure {
    ratio: f64,
    layer: String,
}

impl Pressure {
    fn new() -> Self {
        Self {
            ratio: 0.0,
            layer: String::new(),
        }
    }

    fn observe(&mut self, candidate: Option<Self>) {
        if let Some(candidate) = candidate {
            if candidate.ratio > self.ratio {
                *self = candidate;
            }
        }
    }
}

/// 计算一个层级的利用率（USD/token 双轨取较高者）。
fn layer_pressure(
    base: &str,
    usd_limit: Option<f64>,
    used_usd: f64,
    token_limit: Option<u64>,
    used_tokens: u64,
) -> Option<Pressure> {
    if usd_limit.is_none() && token_limit.is_none() {
        return None;
    }

    let mut pressure = Pressure::new();
    if let Some(limit) = usd_limit {
        pressure.ratio = ratio_of_usd(used_usd, limit);
        pressure.layer = format!("{base} usd");
    }
    if let Some(limit) = token_limit {
        let ratio = ratio_of_tokens(used_tokens, limit);
        if pressure.layer.is_empty() || ratio > pressure.ratio {
            pressure.ratio = ratio;
            pressure.layer = format!("{base} tokens");
        }
    }
    Some(pressure)
}

/// 金额利用率；非法/为零的上限视为“有消耗即爆”。
fn ratio_of_usd(used: f64, limit: f64) -> f64 {
    if !limit.is_finite() || limit <= 0.0 {
        if used > 0.0 {
            f64::INFINITY
        } else {
            0.0
        }
    } else {
        used / limit
    }
}

/// token 利用率；为零的上限视为“有消耗即爆”。
fn ratio_of_tokens(used: u64, limit: u64) -> f64 {
    if limit == 0 {
        if used > 0 {
            f64::INFINITY
        } else {
            0.0
        }
    } else {
        used as f64 / limit as f64
    }
}

fn format_ratio(ratio: f64) -> String {
    if ratio.is_finite() {
        format!("{:.1}%", ratio * 100.0)
    } else {
        "over a zero limit".to_owned()
    }
}

fn validate_estimate(estimate: BudgetEstimate) -> Result<(), BudgetError> {
    if !estimate.usd.is_finite() || estimate.usd < 0.0 {
        return Err(BudgetError::InvalidEstimate(format!(
            "usd={}",
            estimate.usd
        )));
    }
    Ok(())
}

fn remember_usd(remaining: &mut Option<f64>, limit: Option<f64>, used: f64) {
    if let Some(limit) = limit {
        let candidate = (limit - used).max(0.0);
        *remaining = Some(match *remaining {
            Some(current) => current.min(candidate),
            None => candidate,
        });
    }
}

fn remember_tokens(remaining: &mut Option<u64>, limit: Option<u64>, used: u64) {
    if let Some(limit) = limit {
        let candidate = limit.saturating_sub(used);
        *remaining = Some(match *remaining {
            Some(current) => current.min(candidate),
            None => candidate,
        });
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::budget::usage::{Cost, Operation, Usage, UsageSource};

    #[allow(clippy::too_many_arguments)]
    fn usage_record(
        id: &str,
        turn: &str,
        agent: &str,
        kind: AgentKind,
        operation: Operation,
        usd: f64,
        tokens: u64,
    ) -> UsageRecord {
        UsageRecord {
            id: id.to_owned(),
            session_id: "s1".to_owned(),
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

    fn seeded_ladder() -> BudgetGuard {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        guard
            .record_usage(usage_record(
                "r1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                49.0,
                0,
            ))
            .expect("r1");
        guard
    }

    #[test]
    fn action_ladder_uses_50_70_100_boundaries() {
        let mut guard = seeded_ladder();
        let main = AgentKind::Main;
        let zero = BudgetEstimate::default();

        assert_eq!(guard.check("main", main, zero), BudgetAction::Allow);

        guard
            .record_usage(usage_record(
                "r2",
                "t1",
                "main",
                main,
                Operation::Chat,
                1.0,
                0,
            ))
            .expect("r2");
        assert_eq!(
            guard.check("main", main, zero),
            BudgetAction::Notify {
                remaining_usd: 50.0
            }
        );

        guard
            .record_usage(usage_record(
                "r3",
                "t1",
                "main",
                main,
                Operation::Chat,
                19.0,
                0,
            ))
            .expect("r3");
        assert_eq!(
            guard.check("main", main, zero),
            BudgetAction::Notify {
                remaining_usd: 31.0
            }
        );

        guard
            .record_usage(usage_record(
                "r4",
                "t1",
                "main",
                main,
                Operation::Chat,
                1.0,
                0,
            ))
            .expect("r4");
        assert!(guard.check("main", main, zero).is_degrade());

        guard
            .record_usage(usage_record(
                "r5",
                "t1",
                "main",
                main,
                Operation::Chat,
                29.0,
                0,
            ))
            .expect("r5");
        assert!(guard.check("main", main, zero).is_degrade());

        guard
            .record_usage(usage_record(
                "r6",
                "t1",
                "main",
                main,
                Operation::Chat,
                1.0,
                0,
            ))
            .expect("r6");
        assert!(guard.check("main", main, zero).is_stop());
    }

    #[test]
    fn estimate_can_push_into_stricter_tiers() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        guard
            .record_usage(usage_record(
                "r1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                40.0,
                0,
            ))
            .expect("r1");

        let main = AgentKind::Main;
        assert_eq!(
            guard.check("main", main, BudgetEstimate::from_usd(9.0)),
            BudgetAction::Allow
        );
        assert_eq!(
            guard.check("main", main, BudgetEstimate::from_usd(10.0)),
            BudgetAction::Notify {
                remaining_usd: 60.0
            }
        );
        assert_eq!(
            guard.check("main", main, BudgetEstimate::from_usd(29.0)),
            BudgetAction::Notify {
                remaining_usd: 60.0
            }
        );
        assert!(guard
            .check("main", main, BudgetEstimate::from_usd(30.0))
            .is_degrade());
        assert!(guard
            .check("main", main, BudgetEstimate::from_usd(59.0))
            .is_degrade());
        assert!(guard
            .check("main", main, BudgetEstimate::from_usd(60.0))
            .is_stop());
    }

    #[test]
    fn strictest_layer_wins() {
        let limits = BudgetLimits::default()
            .with_session_usd(100.0)
            .with_kind_usd(AgentKind::Sub, 10.0);
        let mut guard = BudgetGuard::new(limits);
        guard
            .record_usage(usage_record(
                "r1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                60.0,
                0,
            ))
            .expect("r1");
        guard
            .record_usage(usage_record(
                "r2",
                "t1",
                "sub-a",
                AgentKind::Sub,
                Operation::SubagentRun,
                7.0,
                0,
            ))
            .expect("r2");

        assert_eq!(
            guard.check("main", AgentKind::Main, BudgetEstimate::default()),
            BudgetAction::Notify {
                remaining_usd: 33.0
            }
        );
        assert!(guard
            .check("sub-a", AgentKind::Sub, BudgetEstimate::default())
            .is_degrade());
        assert!(guard
            .check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(3.0))
            .is_stop());
    }

    #[test]
    fn per_agent_limits_are_scoped_to_the_agent() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_subagent_usd(5.0));
        guard
            .record_usage(usage_record(
                "r1",
                "t1",
                "sub-a",
                AgentKind::Sub,
                Operation::SubagentRun,
                4.0,
                0,
            ))
            .expect("r1");
        guard
            .record_usage(usage_record(
                "r2",
                "t1",
                "sub-b",
                AgentKind::Sub,
                Operation::SubagentRun,
                4.0,
                0,
            ))
            .expect("r2");

        assert!(guard
            .check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(1.0))
            .is_stop());
        assert!(guard
            .check("sub-b", AgentKind::Sub, BudgetEstimate::from_usd(0.9))
            .is_degrade());
        assert!(guard
            .check("sub-c", AgentKind::Sub, BudgetEstimate::from_usd(5.0))
            .is_stop());
        assert_eq!(
            guard.check("main", AgentKind::Main, BudgetEstimate::from_usd(1_000.0)),
            BudgetAction::Allow
        );

        let mut partner_guard = BudgetGuard::new(BudgetLimits::default().with_partner_usd(5.0));
        partner_guard
            .record_usage(usage_record(
                "p1",
                "t1",
                "partner-a",
                AgentKind::Partner,
                Operation::PartnerConsult,
                5.0,
                0,
            ))
            .expect("p1");
        assert!(partner_guard
            .check("partner-a", AgentKind::Partner, BudgetEstimate::default())
            .is_stop());
        assert_eq!(
            partner_guard.check("main", AgentKind::Main, BudgetEstimate::from_usd(1_000.0)),
            BudgetAction::Allow
        );
    }

    #[test]
    fn per_turn_limit_only_applies_to_the_current_turn() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_turn_usd(10.0));
        guard.set_current_turn(Some("t1".to_owned()));
        guard
            .record_usage(usage_record(
                "r1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                9.0,
                0,
            ))
            .expect("r1");

        assert!(guard
            .check("main", AgentKind::Main, BudgetEstimate::from_usd(1.0))
            .is_stop());

        guard.set_current_turn(Some("t2".to_owned()));
        assert_eq!(
            guard.check("main", AgentKind::Main, BudgetEstimate::default()),
            BudgetAction::Allow
        );
        assert_eq!(
            guard.check("main", AgentKind::Main, BudgetEstimate::from_usd(5.0)),
            BudgetAction::Notify {
                remaining_usd: 10.0
            }
        );
        assert!(guard
            .check_with_turn(
                "main",
                AgentKind::Main,
                Some("t1"),
                BudgetEstimate::from_usd(1.0)
            )
            .is_stop());
    }

    #[test]
    fn active_reservations_count_toward_limits() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        let reservation = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(60.0))
            .expect("reserve");

        assert_eq!(guard.reserved_usd(), 60.0);
        assert_eq!(guard.remaining_usd(), Some(40.0));
        assert!(guard
            .check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(10.0))
            .is_degrade());

        guard.release(&reservation).expect("release");
        assert_eq!(guard.reserved_usd(), 0.0);
        assert!(guard.active_reservations().is_empty());
        assert_eq!(
            guard.check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(10.0)),
            BudgetAction::Allow
        );
    }

    #[test]
    fn reserve_fails_when_estimate_would_exhaust() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        guard
            .record_usage(usage_record(
                "r1",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                99.0,
                0,
            ))
            .expect("r1");

        let error = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(1.0))
            .expect_err("100% must reject");
        assert!(matches!(error, BudgetError::Exhausted(_)));

        for bad in [f64::NAN, f64::INFINITY, -1.0] {
            let error = guard
                .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(bad))
                .expect_err("invalid estimate");
            assert!(matches!(error, BudgetError::InvalidEstimate(_)));
        }

        let reservation = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(0.5))
            .expect("99.5% still allowed");
        assert_eq!(reservation.usd, 0.5);
        assert_eq!(guard.active_reservations().len(), 1);
    }

    #[test]
    fn no_limits_allow_everything() {
        let mut guard = BudgetGuard::new(BudgetLimits::default());
        assert_eq!(
            guard.check("main", AgentKind::Main, BudgetEstimate::new(1e9, u64::MAX)),
            BudgetAction::Allow
        );
        let reservation = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::new(1e9, u64::MAX))
            .expect("unlimited");
        assert_eq!(reservation.usd, 1e9);
        assert_eq!(guard.remaining_usd(), None);
        assert_eq!(guard.remaining_tokens(), None);
    }

    #[test]
    fn zero_limit_allows_zero_estimate_and_stops_any_spend() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(0.0));
        assert_eq!(
            guard.check("main", AgentKind::Main, BudgetEstimate::default()),
            BudgetAction::Allow
        );
        assert!(guard
            .check("main", AgentKind::Main, BudgetEstimate::from_usd(0.01))
            .is_stop());
        assert!(matches!(
            guard.reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(0.01)),
            Err(BudgetError::Exhausted(_))
        ));
    }

    #[test]
    fn settle_replaces_reservation_with_actual_usage() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        let reservation = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::new(50.0, 5_000))
            .expect("reserve");

        guard
            .settle(
                &reservation,
                usage_record(
                    "u1",
                    "t1",
                    "sub-a",
                    AgentKind::Sub,
                    Operation::SubagentRun,
                    4.0,
                    400,
                ),
            )
            .expect("settle");

        assert_eq!(guard.reserved_usd(), 0.0);
        assert_eq!(guard.reserved_tokens(), 0);
        assert_eq!(guard.spent_usd(), 4.0);
        assert_eq!(guard.spent_tokens(), 400);
        assert_eq!(guard.remaining_usd(), Some(96.0));
        assert_eq!(
            guard.reservation_status(&reservation.id),
            Some(ReservationStatus::Settled)
        );
        assert_eq!(guard.records().len(), 1);

        let error = guard
            .settle(
                &reservation,
                usage_record(
                    "u2",
                    "t1",
                    "sub-a",
                    AgentKind::Sub,
                    Operation::SubagentRun,
                    4.0,
                    400,
                ),
            )
            .expect_err("double settle rejected");
        assert!(matches!(error, BudgetError::ReservationAlreadySettled(_)));
        assert_eq!(guard.spent_usd(), 4.0);
    }

    #[test]
    fn actual_usage_larger_than_reservation_replaces_the_estimate() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        let reservation = guard
            .reserve(
                "partner-a",
                AgentKind::Partner,
                BudgetEstimate::from_usd(10.0),
            )
            .expect("reserve");
        guard
            .settle(
                &reservation,
                usage_record(
                    "u1",
                    "t1",
                    "partner-a",
                    AgentKind::Partner,
                    Operation::PartnerConsult,
                    15.0,
                    1_500,
                ),
            )
            .expect("settle overrun");
        assert_eq!(guard.reserved_usd(), 0.0);
        assert_eq!(guard.spent_usd(), 15.0);
        assert_eq!(guard.remaining_usd(), Some(85.0));
    }

    #[test]
    fn settle_rejects_agent_mismatch_and_keeps_reservation_active() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        let reservation = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(50.0))
            .expect("reserve");

        let error = guard
            .settle(
                &reservation,
                usage_record(
                    "u1",
                    "t1",
                    "sub-b",
                    AgentKind::Sub,
                    Operation::SubagentRun,
                    1.0,
                    100,
                ),
            )
            .expect_err("agent mismatch");
        assert_eq!(
            error,
            BudgetError::AgentMismatch {
                stored: "sub-a".to_owned(),
                actual: "sub-b".to_owned()
            }
        );
        assert_eq!(guard.reserved_usd(), 50.0);
        assert_eq!(
            guard.reservation_status(&reservation.id),
            Some(ReservationStatus::Active)
        );
    }

    #[test]
    fn release_is_idempotent_and_late_usage_still_lands() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        let reservation = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(50.0))
            .expect("reserve");

        guard.release(&reservation).expect("release");
        assert_eq!(
            guard.reservation_status(&reservation.id),
            Some(ReservationStatus::Released)
        );
        guard.release(&reservation).expect("release is idempotent");
        assert_eq!(guard.reserved_usd(), 0.0);

        guard
            .settle(
                &reservation,
                usage_record(
                    "u1",
                    "t1",
                    "sub-a",
                    AgentKind::Sub,
                    Operation::SubagentRun,
                    5.0,
                    500,
                ),
            )
            .expect("late settlement");
        assert_eq!(guard.spent_usd(), 5.0);
        assert_eq!(
            guard.reservation_status(&reservation.id),
            Some(ReservationStatus::Settled)
        );
    }

    #[test]
    fn reserved_and_unknown_operations_are_reported() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        let unknown = Reservation::with_id("missing", "sub-a", 1.0, 10, u64::MAX);

        assert_eq!(
            guard.release(&unknown).expect_err("unknown release"),
            BudgetError::UnknownReservation("missing".to_owned())
        );
        let error = guard
            .settle(
                &unknown,
                usage_record(
                    "u1",
                    "t1",
                    "sub-a",
                    AgentKind::Sub,
                    Operation::SubagentRun,
                    1.0,
                    10,
                ),
            )
            .expect_err("unknown settle");
        assert!(matches!(error, BudgetError::UnknownReservation(_)));
    }

    #[test]
    fn expired_reservations_release_their_estimate() {
        let mut guard =
            BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0)).with_ttl_ms(1_000);
        let reservation = guard
            .reserve("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(60.0))
            .expect("reserve");
        assert!(guard
            .check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(10.0))
            .is_degrade());

        let expired = guard.expire_reservations_at(reservation.expires_at_ms);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].id, reservation.id);
        assert_eq!(guard.reserved_usd(), 0.0);
        assert_eq!(
            guard.reservation_status(&reservation.id),
            Some(ReservationStatus::Expired)
        );
        assert_eq!(
            guard.check("sub-a", AgentKind::Sub, BudgetEstimate::from_usd(10.0)),
            BudgetAction::Allow
        );
        guard
            .release(&reservation)
            .expect("release of expired is a no-op");
        assert_eq!(
            guard.reservation_status(&reservation.id),
            Some(ReservationStatus::Expired)
        );
    }

    #[test]
    fn ledger_failure_trips_sticky_fail_closed() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        guard
            .record_usage(usage_record(
                "dup",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                1.0,
                10,
            ))
            .expect("first append");
        let error = guard
            .record_usage(usage_record(
                "dup",
                "t1",
                "main",
                AgentKind::Main,
                Operation::Chat,
                1.0,
                10,
            ))
            .expect_err("duplicate id");
        assert!(matches!(
            error,
            BudgetError::Ledger(LedgerError::DuplicateId(_))
        ));
        assert!(guard.fail_closed_reason().is_some());
        assert!(guard
            .check("main", AgentKind::Main, BudgetEstimate::default())
            .is_stop());
        assert!(matches!(
            guard.reserve("sub-a", AgentKind::Sub, BudgetEstimate::default()),
            Err(BudgetError::FailClosed(_))
        ));
    }

    #[test]
    fn invalid_usage_record_trips_fail_closed() {
        let mut guard = BudgetGuard::new(BudgetLimits::default().with_session_usd(100.0));
        let mut record = usage_record(
            "bad",
            "t1",
            "main",
            AgentKind::Main,
            Operation::Chat,
            1.0,
            10,
        );
        record.cost.total = f64::NAN;

        let error = guard.record_usage(record).expect_err("invalid cost");
        assert!(matches!(error, BudgetError::InvalidUsage(_)));
        assert!(guard
            .check("main", AgentKind::Main, BudgetEstimate::default())
            .is_stop());
    }

    #[test]
    fn manual_trip_fail_closed_blocks_checks() {
        let mut guard = BudgetGuard::new(BudgetLimits::default());
        guard.trip_fail_closed("metering unavailable");
        let action = guard.check("main", AgentKind::Main, BudgetEstimate::default());
        match action {
            BudgetAction::Stop { reason } => {
                assert!(reason.contains("fail-closed"));
                assert!(reason.contains("metering unavailable"));
            }
            other => panic!("expected Stop, got {other:?}"),
        }
    }

    #[test]
    fn budget_action_serde_is_tagged_and_round_trips() {
        let value = serde_json::to_value(BudgetAction::Degrade {
            reason: "70%".to_owned(),
        })
        .expect("serialize");
        assert_eq!(value, json!({"action": "degrade", "reason": "70%"}));

        let restored: BudgetAction = serde_json::from_value(value).expect("deserialize");
        assert_eq!(
            restored,
            BudgetAction::Degrade {
                reason: "70%".to_owned()
            }
        );

        let allow = serde_json::to_value(BudgetAction::Allow).expect("serialize");
        assert_eq!(allow, json!({"action": "allow"}));
    }

    #[test]
    fn budget_limits_serde_round_trip_including_kind_maps() {
        let limits = BudgetLimits::default()
            .with_session_usd(10.0)
            .with_session_tokens(1_000)
            .with_kind_usd(AgentKind::Sub, 2.0)
            .with_kind_tokens(AgentKind::Sub, 200)
            .with_subagent_usd(1.0)
            .with_partner_usd(3.0)
            .with_turn_usd(0.5);
        let value = serde_json::to_value(&limits).expect("serialize");
        assert_eq!(value["per_kind_usd"]["sub"], json!(2.0));
        let restored: BudgetLimits = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored, limits);
    }
}

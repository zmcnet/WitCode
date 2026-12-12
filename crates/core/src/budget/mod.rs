//! 成本账本、预算护栏、预留-结算与可观测性字段（P13）。
//!
//! 契约：`data/decisions/0013-p13-budget-contract.md` §1/§2/§5、
//! `data/SPEC-v2.md` §11。
//!
//! 模块划分：
//!
//! - [`usage`]：`UsageRecord` 全字段、`AgentKind`/`Operation`/`Usage`/`Cost`
//!   与 `billable_input` 口径；
//! - [`ledger`]：append-only `UsageLedger` trait、内存实现与查询时聚合；
//! - [`reservation`]：预留结构与过期语义（无永久预留）；
//! - [`guard`]：多层 `BudgetLimits`、50/70/100 动作阶梯、预留-结算与
//!   fail-closed 记账；
//! - [`otel`]：OTel span 属性模型（只定义结构，不引入 SDK）。
//!
//! P13 不接真实计费：`MemoryUsageLedger` 用于测试与 MVP 验收，SQLite 账本可
//! 通过实现 [`ledger::UsageLedger`] 接入，无需改动护栏。

pub mod guard;
pub mod ledger;
pub mod otel;
pub mod reservation;
pub mod usage;

pub use guard::{BudgetAction, BudgetError, BudgetEstimate, BudgetGuard, BudgetLimits};
pub use ledger::{
    aggregate_records, breakdown_records, LedgerError, LedgerScope, MemoryUsageLedger,
    UsageBreakdown, UsageLedger,
};
pub use reservation::{Reservation, ReservationStatus, DEFAULT_RESERVATION_TTL_MS};
pub use usage::{AgentKind, Cost, Operation, Usage, UsageRecord, UsageSource, UsageTotals};

# 0013 预算、路由与 MVP 验收契约（P13）

- 编号：0013
- 标题：UsageRecord 账本、预留-结算、预算阶梯、成本分级路由、failover 链、MVP 验收
- 日期：2026-12-07
- 状态：已接受（P13 实施依据）
- 决策者：主代理

## 背景

P13 是 MVP 最后一环：成本可归因、预算可硬顶、模型可按成本分级、失败可转移，并把 P7/P11/P12 串成端到端验收。P13 不接真实 provider key；MVP 验收用 mock adapter/固定成本表。

## 决定

### 1. UsageRecord（core/budget 权威）

```rust
pub struct UsageRecord {
  pub id: String,
  pub session_id: String,
  pub turn_id: String,
  pub step_id: Option<String>,
  pub agent_id: String,
  pub agent_kind: AgentKind,           // Main|Partner|Sub
  pub parent_agent_id: Option<String>,
  pub profile_id: String,
  pub profile_version: String,
  pub provider: String,
  pub model: String,
  pub request_id: Option<String>,
  pub operation: Operation,            // chat|compact|summarize|partner_consult|subagent_run|memory_extract|memory_embed
  pub usage: Usage,
  pub usage_semantics: String,
  pub cost: Cost,
  pub price_table_version: String,
  pub source: UsageSource,             // Provider|Estimated|Mixed
  pub latency_ms: Option<u64>,
  pub ttft_ms: Option<u64>,
  pub retry_count: u32,
  pub failover_from: Option<String>,
}
```

- `billable_input = input - cached_input`；reasoning 若已含 output 不重复加；adapter 声明 usage_semantics。
- 账本 append-only：`UsageLedger` trait；P13 提供 `MemoryUsageLedger`（测试/验收）与 SQLite 预留接口；聚合由查询计算。
- `crates/llm::types::UsageRecord` 的 P6 最小版保持不变；宿主用 `From`/映射补全（core 不依赖 llm）。

### 2. 预算层级与预留-结算

```rust
pub struct BudgetLimits {
  pub session_usd: Option<f64>, pub session_tokens: Option<u64>,
  pub per_kind_usd: BTreeMap<AgentKind, f64>, pub per_kind_tokens: BTreeMap<AgentKind, u64>,
  pub per_subagent_usd: Option<f64>, pub per_partner_usd: Option<f64>, pub per_turn_usd: Option<f64>,
}
pub struct Reservation { pub id: String, pub agent_id: String, pub usd: f64, pub tokens: u64, pub expires_at_ms: u64 }
pub enum BudgetAction { Allow, Notify { remaining_usd: f64 }, Degrade { reason: String }, Stop { reason: String } }
```

- 多层同时生效取最严；预留失败 → 拒绝 spawn/咨询。
- `BudgetGuard::check(agent_id, kind, estimate) -> BudgetAction`：先按最严层级算 utilization；
  - <50% Allow；50–70% Notify；70–100% Degrade（换 economy 模型/降低投影/限制 spawn）；≥100% Stop。
- `reserve` 在 spawn/咨询前按“模型上限 × 预估轮次”扣预留；`settle(actual)` 替换预留；`release` 归还。
- 结算覆盖 finished/killed/failed/迟到伙伴/孤儿；不得留永久预留。
- 账本/计量失败按估算记账（fail-closed），并阻止继续超限调用。
- 事件：`budget/reserved|released|settled|exhausted`；动作阶梯写 `budget/action`。

### 3. 成本分级路由

- `ModelRef` 增加/使用 `cost_class: Frontier|Standard|Economy` 与 `context_window`。
- 按 `Operation` 路由：主循环/规划 Frontier/Standard；子代理 Standard；摘要/标题/记忆抽取/embedding Economy（禁止 reasoning 模型做记忆操作）。
- 预算 Degrade 时主动降级到 Economy（可逆）；故障转移是被动链（§4）；两条链都过预算检查。
- 事件 `model/downgraded { from, to, reason }`；UI/日志明示当前档位。

### 4. failover 链

```rust
pub struct FailoverChain { pub profile_id: String, pub targets: Vec<ModelRef> }
pub struct FailoverRouter { chains: BTreeMap<String, FailoverChain> }
impl FailoverRouter {
  pub fn next(&self, profile_id: &str, failed: &ModelRef, budget: &BudgetGuard) -> FailoverDecision;
}
pub enum FailoverDecision {
  RetrySame,
  Switch { from: ModelRef, to: ModelRef },
  Exhausted { candidates: Vec<ModelRef> },
  BudgetBlocked { reason: String },
}
```

- 触发：超时/限流/配额耗尽；先按 retry_policy 重试，仍失败按链切换；`model/failover` 事件。
- 切换前检查目标单价与剩余额度；全链失败给候选，不新开会话。
- 链是配置数据，与伙伴列表无关。

### 5. 可观测性（OTel 字段）

- Span：模型调用 `gen_ai.operation.name=chat`；工具 `execute_tool`；压缩 `witcode.operation=compact`。
- 标准字段：provider/model、usage tokens、agent name/id、conversation id；自定义：agent kind、parent id、profile id、budget remaining、cache hit ratio、compaction layer、tokens reclaimed。
- P13 只定义 `SpanAttributes` 结构与序列化，不引入 OTel SDK；指标查询由账本聚合。

### 6. MVP 端到端验收（P13-D）

- 真实仓库（临时 git repo）读→改→跑测试→修复→通过（复用 P7 demo + tools）。
- 崩溃恢复：P11 kill/recover 场景。
- 长会话：P12 216k token 压缩 + recall。
- 预算硬顶：mock provider 连续调用，70% 降级、100% 安全边界 Stop、子代理预留/结算无孤儿。
- Engine Profile：codex 示例加载 + 切换（P8）。
- 审批：always_ask/deny 绕过用例（P9）。
- 沙箱：Windows workspace-write 外部写拒绝（P10，条件执行）。
- 输出 `MVP ACCEPTANCE PASSED`；脚本 `data/acceptance/P13/accept.sh|ps1`。

### 7. 文件归属

- A：`crates/core/src/budget/{mod,usage,ledger,guard,reservation}.rs`、`crates/core/src/events/registry.rs`（budget/model kind）、`tmp/p13/budget/**`。
- B：`crates/llm/src/{routing,failover}.rs`、`crates/llm/Cargo.toml` 如需、`tmp/p13/routing/**`。
- C：`crates/core/src/budget/otel.rs`、`crates/core/tests/p13_budget.rs`、`p13_failover.rs`、`tmp/p13/tests/**`。
- D：`data/acceptance/P13/**`、`crates/core/tests/mvp_e2e.rs`、`tmp/p13/e2e/**`。

## 后果

- 正面：成本可归因、预算硬顶、模型可降级/转移；MVP 有端到端验收。
- 负面/代价：P13 不接真实 key/OTel SDK；SQLite 账本接口留后续；MVP E2E 部分条件执行（Windows 沙箱）。
- 后续需要关注：P14 伙伴/记忆预算子账本；P15 插件 Profile 路由；真实计费对账。

## 参考

- SPEC §11、§12、§14
- DEVELOPMENT-PLAN P13

## P13 实施记录（2026-12-07）

- `core/budget`：UsageRecord 全字段、MemoryUsageLedger（append-only/聚合/breakdown）、Reservation/TTL、BudgetGuard（49/50/70/100 阶梯、多层最严、reserve 仅在 100% 硬拒绝、settle/release/过期清理、sticky fail-closed）。
- 事件：`budget/reserved|released|settled|exhausted|action`、`model/downgraded|failover` 加入 Session/Emit（42 kinds）；事件发射由宿主/loop 接。
- `llm::routing`：Operation→cost_class 路由、degrade、ModelDowngradedEvent；`cost_class=None` fail-closed。
- `llm::failover`：FailoverChain/Router/FailoverDecision、BudgetView trait（llm 不依赖 core）、链外起点/去重/耗尽候选/BudgetBlocked；事件 payload 由宿主写。
- `budget::otel`：SpanAttributes + gen_ai/witcode.* keys + to_attributes/to_json，无 OTel SDK。
- MVP E2E（`mvp_e2e` 7）：预算 50/70/100 硬顶、子代理预留无孤儿、codex Profile 切换、always_ask/deny 绕过、open claim 恢复、P12 压缩/recall、Windows 沙箱外部写拒绝（条件）。
- 验收：budget 49 lib、p13_budget 28、p13_failover 25、mvp_e2e 7；P13 acceptance 输出 **MVP ACCEPTANCE PASSED**（含 P7 demo、P11/P12 关键测试、沙箱安全测试）。
- 偏差：`BudgetGuard` 的 turn 维度用 `set_current_turn`/`*_with_turn` 补充（保留契约签名）；`Operation` 在 core 与 llm 各一份，宿主映射；failover 用 BudgetView 而非 BudgetGuard。
- 残余：未接真实 provider key、OTel SDK、SQLite 账本；预算 UI 面板与实时账本展示未做；真实计费对账留后续。
- **MVP（P1–P13）完成，P14+ 等待用户确认。**

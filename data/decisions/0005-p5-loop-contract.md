# 0005 TurnMachine 与终止策略契约（P5）

- 编号：0005
- 标题：回合相位机、pending input 边界投递、TerminationPolicy 全叶求值与 StopReason
- 日期：2026-12-07
- 状态：已接受（P5 实施依据）
- 决策者：主代理

## 背景

P5 要求默认 loop 可跑、输入只在合法轮次边界投递、终止可解释。P6 才接真实模型，P7 才接真实工具，所以 P5 用纯状态机 + 条件树 + 场景测试把语义钉死，避免后续把审批/中断/输入投递塞进工具执行旁路。

## 决定

### 1. 回合相位

```rust
pub enum TurnPhase {
  Idle,
  ProcessingInput,
  AwaitingModel,
  Streaming,
  SchedulingTools,
  ExecutingTools,
  Aggregating,
  AwaitingPermission,
  Completing,
  Error,
  Terminal,
}
```

合法迁移（`TurnMachine::transition`）：

| from | event | to |
|---|---|---|
| Idle | `UserInput` | ProcessingInput |
| ProcessingInput | `InputAccepted` | AwaitingModel |
| AwaitingModel | `ModelStreamStarted` | Streaming |
| AwaitingModel | `ModelCompletedNoTools` | Completing |
| Streaming | `ToolBatchScheduled` | SchedulingTools |
| Streaming | `ModelCompletedNoTools` | Completing |
| SchedulingTools | `ToolBatchStarted` | ExecutingTools |
| ExecutingTools | `ToolFinished` | ExecutingTools |
| ExecutingTools | `ToolBatchCompleted` | Aggregating |
| Aggregating | `PermissionRequired` | AwaitingPermission |
| Aggregating | `AggregationDone` | Completing |
| AwaitingPermission | `PermissionResolved` | AwaitingPermission（还有待决）或 Completing |
| Completing | `TurnFinished` | Idle |
| any active | `Fail { reason }` | Error |
| Error / Terminal | `Reset` | Idle |

- 非法事件 → `LoopError::IllegalTransition { from, event }`，不改变相位。
- `Error/Terminal` 必须显式 `Reset` 才能回到 Idle；不得隐式恢复。

### 2. pending input

```rust
pub enum DeliveryClass { Control, Steer, Inform } // 优先级 Control > Steer > Inform
pub enum DeliveryPoint { AfterToolBatch, NextModelCall, Immediate } // P5 只实现 AfterToolBatch
pub struct PendingInput { pub class: DeliveryClass, pub text: String, pub created_seq: u64 }
```

- `enqueue_input` 在 `ExecutingTools`/`SchedulingTools`/`Streaming` 等阶段只入队，不投递。
- 合法投递点：`ToolBatchCompleted` 之后、进入 `Aggregating` 的瞬间；`drain_at_boundary()` 返回按优先级 + FIFO 排序的输入。
- `Control` 不丢弃；`Steer/Inform` 队列上限 64，溢出返回 `LoopError::InboxFull`（不静默丢）。
- 审批等待（`AwaitingPermission`）期间输入继续排队，**不得**写进审批决议，也不得代替 approve/reject。
- `Immediate` 仅允许 `Control`，且 P5 只记录请求、不打断单个工具执行；真正中断由宿主在工具结束后处理。

### 3. abort / pause

- `abort(cause)`：设置 `abort_requested`，不立即改相位、不打断执行中的工具；在下一个边界（工具批次结束/模型调用前）转 `Completing` 并产出 `StopReason { kind: Aborted, graceful: true }`。
- `pause()` / `resume()`：只影响是否开始下一个模型调用/工具批次；不改变已入队输入；P5 不实现持久化暂停。
- `abort` 优先于 `pause`：已 abort 时 resume 无效。

### 4. TerminationPolicy

严格按 SPEC §5.1 类型：

```rust
pub enum TerminationLeaf {
  MaxRounds { limit: u64 },
  TokenBudget { limit: u64, scope: TokenScope },
  CostBudget { limit_usd: f64 },
  WallClock { limit_ms: u64 },
  Handoff { target: String },
  External { signal_id: String },
  NoProgress { rounds: u64, detector: ProgressDetector },
  NoToolCalls,
  SubmitSignal { signal: String },
}

pub enum TerminationNode {
  Any { children: Vec<TerminationNode> },
  All { children: Vec<TerminationNode> },
  Not { child: Box<TerminationNode> },
  Leaf(TerminationLeaf),
}

pub struct TerminationPolicy {
  pub root: TerminationNode,
  pub evaluate_on: EvaluatePoint,   // AfterToolBatch | AfterRound
  pub reset_on: ResetPoint,         // RunStart | Resume
  pub hard_guards: HardGuards,      // max_rounds/max_tokens/max_cost_usd/max_wall_clock_ms
}
```

- `EvalContext` 由调用方填充：rounds、各 scope token、cost_usd、elapsed_ms、handoff/external/submit signals、last_round_tool_calls、progress_digest、previous_progress_digest、no_progress_rounds。
- **每轮评估全部叶子，不短路**；`any/all/not` 只组合布尔结果，但所有子节点都要产生 `LeafEvaluation` 证据。
- `EvaluationReport { leaves: Vec<LeafEvaluation>, matched: Option<StopMatched>, hard_guard: Option<HardGuardHit> }`。
- `LeafEvaluation { path: String, leaf: String, triggered: bool, evidence: Vec<String> }`；`path` 形如 `root.any.children[1].leaf`，可解释。
- `NoProgress` 用 `artifact_digest`/`step_repeat` 检测；P5 由调用方给 `no_progress_rounds`，不在模块内做启发式。
- `TokenScope`：Session/Agent/Subtree；`EvalContext` 分别提供。
- `handoff/external/submit` 叶子在对应 signal 存在时触发；`Not` 不翻转证据文本，只在报告里标注 `negated=true`。

### 5. StopReason 与硬护栏

```rust
pub enum StopKind {
  Condition, HardGuard, Aborted, Completed, Failed,
}

pub struct StopReason {
  pub kind: StopKind,
  pub path: String,          // 命中的条件路径；硬护栏为 "hard_guards.<field>"
  pub evidence: Vec<String>,
  pub stop_message: String,
  pub graceful: bool,        // 硬护栏/预算/abort 为 true；错误为 false
}
```

- 硬护栏（max_rounds/max_tokens/max_cost/max_wall_clock）独立于条件树，每次评估都检查；任一超限 → 强制 `StopKind::HardGuard`，`graceful=true`。
- 条件树命中 → `StopKind::Condition`；`SubmitSignal`/`NoToolCalls`/`NoProgress` 等正常完成 → `graceful=true`。
- 超预算/超轮次走优雅收尾：只读 + 总结，不 panic、不抛异常；P5 只返回 StopReason，收尾动作由 P8/P13 接。
- `StopReason.stop_message` 为稳定短句，供 UI/日志；不得包含密钥/绝对路径。

### 6. 时钟与确定性

- `TurnMachine` 不直接读系统时钟；`elapsed_ms` 由调用方放入 `EvalContext`，测试可注入固定值。
- `StopReason`/`EvaluationReport` 序列化稳定（字段排序由 serde 结构决定），同输入同输出。

### 7. 文件归属

- A：`crates/core/src/agent_loop/{mod,turn_machine}.rs`、`crates/core/src/lib.rs` 一行。
- B：`crates/core/src/agent_loop/termination.rs`。
- C：`crates/core/tests/p5_loop.rs`（场景测试）。
- D：`data/acceptance/P5/**`、`crates/core/tests/p5_edge.rs`（非法迁移/队列/abort/pause 边界）。

## 后果

- 正面：输入投递、abort、终止证据在接模型前固定；P9 审批相位有明确挂点。
- 负面/代价：P5 不执行真实工具/模型，场景测试用模拟事件；`pause` 不持久化。
- 后续需要关注：P6 接模型时必须按相位发事件；P9 审批等待必须映射 `AwaitingPermission`，不得旁路。

## 参考

- SPEC §5.1、§6.3、§8.3
- DEVELOPMENT-PLAN P5

## P5 实施记录（2026-12-07）

- 模块目录用 `agent_loop` 而非 `loop`，避免 Rust 关键字与 `r#loop` 引用噪音。
- `TurnMachine::enqueue_input` 返回 `Result<bool, LoopError>`；Steer/Inform 各自上限 64，Control 不限量且不丢。
- `ToolBatchCompleted` 进入 `Aggregating` 的同一次 `transition` 完成边界投递；之后 `drain_at_boundary` 只返回新入队项。
- abort 在 `ModelStreamStarted`/`ToolBatchStarted` 前与 `ToolBatchCompleted`/`ModelCompletedNoTools` 边界转 `Completing`；已运行工具不打断；abort 后已排队输入保留，跨 turn 投递留给 P6 宿主。
- `take_abort_reason` 取出 cause 但保持 abort flag，直到回到 Idle。
- `Termination` 的 `Not` 证据保留子叶证据并附加 `negated=true`；不翻转原文。
- 硬护栏优先于条件树；`EvaluationReport::stop_reason()` 在两者都命中时返回 `HardGuard`。
- `Terminal` 相位暂无进入事件，入口留给 P6+/终止集成；`Error/Terminal → Reset → Idle` 已实现。

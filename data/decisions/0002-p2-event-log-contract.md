# 0002 事件总线与会话日志 v0 契约（P2）

- 编号：0002
- 标题：事件三域、五派发、会话日志存储与历史投影 v0
- 日期：2026-12-06
- 状态：已完成（P2 实施记录见文末）
- 决策者：主代理（待用户复核）

## 背景

P2 要求事件总线与会话日志成为后续 P4 投影、P5 loop、P9 审批、P11 恢复的共同地基。SPEC §2/§9/§10.6 已给出原则，但未固定 Rust API、事件封套、存储双轨顺序与 deriveMessages 的降级规则。P2 三个子代理需要同一份可编译契约才能并行。

## 决定

### 1. 事件封套（JSON，snake_case）

```json
{
  "version": 1,
  "id": "0199c0f2-...",            // UUID v7，时间有序
  "session_id": "0199c0f0-...",
  "seq": 1,                         // 每会话单调递增，从 1 开始
  "ts": "2026-12-06T23:10:00.000Z", // RFC3339 UTC
  "domain": "session" | "agent" | "capability",
  "kind": "message/user",
  "agent_id": null,
  "turn_id": null,
  "step_id": null,
  "payload": {}
}
```

- `version` 是事件 schema 版本，P2 固定为 1；未知版本拒绝写入。
- `seq` 只由存储层分配；调用方传入的事件该字段可为 0，append 返回带 seq 的事件。
- `payload` 必须是 JSON object；typed 结构由 `events::payload` 提供。
- 只有 `domain=session` 的事件持久化；agent/capability 事件只走总线，不进日志。

### 2. 事件种类 v1（注册表闭集）

session 域（持久化）：

| kind | payload 关键字段 |
|---|---|
| `session/created` | workspace_key, workspace_path, profile_id? |
| `session/resumed` | from_seq |
| `session/closed` | reason |
| `turn/started` | run_count |
| `turn/completed` | status, stop_reason? |
| `turn/aborted` | reason |
| `step/started` | round |
| `step/completed` | round |
| `step/interrupted` | reason |
| `message/user` | text, attachments? |
| `message/assistant` | text?, tool_calls[] ({call_id,name,args}) |
| `message/tool` | call_id, status, body?, truncated? |
| `tool/intent` | call_id, name, args, target_paths[] |
| `tool/call` | call_id, name, args |
| `tool/result` | call_id, status, code?, summary?, body?, artifact_refs[] |
| `approval/asked` | correlation_id, subject, reason |
| `approval/decided` | correlation_id, outcome, decision? |
| `approval/policy` | policy |
| `profile/switching` / `profile/switched` / `profile/switch_failed` | from, to, diagnostics? |

agent 域（不持久化，P2 用作测试与后续流式事件）：`agent/text_delta`、`agent/tool_args_delta`、`agent/state_changed`、`agent/heartbeat`、`store/corrupted`。

capability 域（不持久化）：`capability/mounted`、`capability/unmounted`。

- 未注册 kind 一律 `BusError::UnknownKind`，不允许通配放行。
- 每种 kind 在注册表里绑定 domain 与 dispatch mode；`on()` 注册时 mode 必须与注册表一致，否则 `BusError::ModeMismatch`。

### 3. 五派发模式

```rust
pub enum DispatchMode { Emit, Waterfall, Parallel, Serial, Bail }
```

- **Emit**：观察者，`Fn(&Event)`，不可修改；全部调用，错误聚合后返回首个错误。
- **Waterfall**：中间件，`Fn(&mut Event, Next) -> Result<()>`；按注册顺序执行；**必须调用 `next.run(event)`**，未调用且未返回错误 → `BusError::WaterfallSkipped`。
- **Parallel**：`Fn(&Event)`，`std::thread::scope` 并发执行；事件不可变；全部结束后聚合错误，结果报告保持注册顺序。
- **Serial**：`Fn(&mut Event, Next) -> Result<()>`；按序执行；不调用 next 即停止后续（用于裁决链）。
- **Bail**：同 Serial 签名；第一个返回错误的处理器终止链并返回该错误；未调用 next 视为成功终止。

`SubscriptionId` 为 u64；`unsubscribe` 幂等。总线内部 `RwLock`，handler 不可重入调用同一 kind 的 dispatch（检测到返回 `BusError::ReentrantDispatch`）。

### 4. 存储布局（唯一真源 + 索引）

```
<data_root>/
  witcode.db                      # SQLite（WAL），索引/查询
  sessions/<session_id>/
    meta.json                     # workspace_key/path、created_at、profile_id
    events/event-{seq:05d}-{event_id}.json   # 事件真源，一事件一文件
    events.jsonl                  # 追加式镜像（快速顺序回放；损坏可重建）
    artifacts/                    # 大对象（P7/P12 使用）
    snapshots/                    # SessionSnapshot（P11 使用）
```

- `append` 顺序：会话目录锁 → 分配 seq → 写事件文件（临时文件 + rename + fsync）→ 追加 jsonl（fsync）→ SQLite 插入（WAL，`synchronous=FULL`）。事件文件是真源；SQLite 失败不丢事件，重开后可 `rebuild_index`。
- 读取：优先 `events.jsonl` 顺序读；缺失/截断时扫描 `events/` 重建并为损坏事件产生 **内存态** `store/corrupted` 占位（不写入日志真源），继续后续事件。
- 每会话单写者：进程内 `Mutex` + 跨进程 `fs2` 独占文件锁 `session.lock`；拿不到锁返回 `StoreError::Locked`。
- SQLite 表：`sessions`、`events`、`snapshots`、`usage`（usage 仅建表，P13 填充）；详见实现与迁移函数 `schema_v1()`。
- 崩溃语义：只可能丢"最后一条未完成 append"；不得出现 seq 断档或已返回成功的事件读不到。写入中 kill 的测试用子进程 + 截断模拟两组用例。

### 5. deriveMessages v0

```rust
pub fn derive_messages(events: &[Event]) -> DerivedHistory;

pub struct DerivedHistory {
  pub messages: Vec<ModelMessage>,
  pub warnings: Vec<DeriveWarning>,
  pub unmatched_calls: Vec<String>,
}

pub enum DeriveWarningKind {
  DuplicateObservation { call_id: String },
  MissingToolResult { call_id: String },
  BatchInterrupted { pending_calls: Vec<String> },
  BatchUnterminated { pending_calls: Vec<String> },
  CorruptEvent { seq: u64, reason: String },
}

pub struct DeriveWarning {
  pub kind: DeriveWarningKind,
  pub message: String,
}
```

- 输入只取 `message/user`、`message/assistant`、`message/tool`；其余事件忽略。
- 规则：
  1. **配对**：assistant 的每个 `tool_calls[].call_id` 必须有唯一 `message/tool` 结果；缺失时合成 `status=error, body="tool result missing (interrupted)"` 的 tool 消息，并记入 `unmatched_calls`。
  2. **批次原子性**：一个 assistant 消息触发的所有 tool 结果连续输出；期间出现的 user/assistant 消息视为新批次并告警，不把结果跨批次拼接。
  3. **缺失合成时机**：在批次边界（下一条 user/assistant 或流结束）统一补全；按 assistant 的 `tool_calls` 原始顺序输出（例如 calls=[c1,c2,c3]、results=[c2,c3] → 输出 c1 合成、c2、c3），同批次后续结果不改变补全位置。
  4. **observation 唯一**：同一 `call_id` 的重复结果只取第一条，后续丢弃并记 `DuplicateObservation`；已被合成补全的 call 再出现真实结果，同样按重复处理并告警。
  5. **确定性**：仅依赖事件顺序；同输入同输出（序列化 key 排序固定）。
- 字段类型：`turn_id` / `step_id` 为普通字符串；`tool/result.code` 为整数或 null；`approval/policy.policy` 接受任意 JSON；v0 所有 `payload` 为 `serde_json::Value`，按 kind 记录文档形状，P6 再引入强类型。
- 输出直接可映射为 provider messages（role/content/tool_call_id/tool_calls），P6 使用。

### 5.1 fixture 策略

- 入库：确定性生成器、golden 输入（约 12KB）、`golden-expected.json`、损坏日志（约 41KB）、README。
- 不入库：10k 事件生成结果（约 4.3MB）；测试运行时由生成器写入临时目录，保证 CI 与干净克隆可复现。
- fixture 存放：`test/fixtures/`（原 `example/` 已改名为 `test/`）。
- Node 生成器只作人工复现工具；Rust 测试不得依赖 Node 运行时。

### 6. 依赖（P2 批准）

`serde`、`serde_json`、`thiserror`、`uuid`（v7 + serde）、`chrono`（serde）、`rusqlite`（bundled）、`fs2`；dev：`tempfile`、`pretty_assertions`。均为实现 SPEC §9 明示能力所必需，不引入网络/外部服务。

### 7. 测试与验收口径

- 10k 事件 fixture：生成 → 写入 → 关闭 → 重开 → 重放 → 两次 `derive_messages` 结果逐字节一致。
- kill/截断：截断 jsonl 尾部与删除 SQLite 各一组，恢复后事件数/seq 一致。
- 总线：五模式各≥2 用例，含 waterfall 未 next、unknown kind、mode mismatch、并发顺序。
- 损坏事件：替换一个事件文件为非法 JSON，重放产生占位事件且后续事件仍可读。

## 后果

- 正面：P2 三路可并行；存储真源与索引职责清晰；后续 P11 恢复、P12 压缩可复用 deriveMessages。
- 负面/代价：事件文件与 jsonl 双写，写放大；跨进程锁在 Windows 依赖 fs2 的 LockFileEx。
- 后续需要关注：P11 引入 checkpoint 时不得改变事件真源语义；P4 投影使用独立环形缓冲，不读 jsonl 作为实时源。

## 参考

- SPEC §2、§9、§10.6
- DEVELOPMENT-PLAN P2

## P2 实施记录（2026-12-07）

- 生产 registry v1：session/agent/capability kind 默认 `Emit`，`agent/text_delta` 与 `agent/tool_args_delta` 为 `Parallel`；其余三模式通过 `EventRegistry::empty().register(...)` 在测试中覆盖，P9 再为审批 kind 注册 `Waterfall`。
- `EventBus::on` 需要 `Handler::observer` / `Handler::middleware` 包装（Rust 无法为两种闭包签名重载同一方法）。
- `deriveMessages` 的 `MissingToolResult` 变体保留但 v0 不发出；缺失由 `BatchInterrupted` / `BatchUnterminated` + `unmatched_calls` 结算，golden 按语义比较。
- `SessionStore` 的 SQLite 写失败只记 `StoreWarning`，不回滚事件文件；事件文件与 jsonl 仍为真源，`rebuild_index` 可修复。
- 10k fixture 不入库；Rust 测试内置固定种子生成器，Node 生成器仅作人工复现。
- 损坏事件的内存占位 id/ts 每次读取可能不同；P4/P11 若要求投影完全确定，需要稳定占位或快照。

## P2 审查修复记录（2026-12-07）

独立审查发现 2 个 P0、4 个 P1，已修复并回归：

- **seq 分配**：新增 `<session>/events/.seq` 持久 watermark；在 fs2 会话锁内按 `max(watermark, 文件扫描, sqlite_max)+1` 分配；顺序为事件文件 → watermark → JSONL → SQLite；SQLite 失败不丢事件，watermark 写失败删除未确认事件并报错；重复 seq 在读取/重建时硬报错，不静默跳过。
- **会话 ID**：只接受规范小写 UUID；拒绝尾随点/空格、保留名、路径分隔符、大写/URN/花括号形式，堵住 Windows 归一化别名。
- **JSONL**：按字节读取、逐行 UTF-8 校验；多字节截断回退事件文件；fast path 同时校验 event id。
- **损坏语义**：events/ 为空且 JSONL 不可解析 → `CorruptLog`；移除 mirror-only rescue，避免“读得到但写不回”的不一致。
- **测试**：10k 内存确定性 + 200 条真实 SessionStore 写入→重开→重放（全量 10k 经 store 在 Windows 约 338s，故分层）；并发 seq、SQLite failpoint、中文 UTF-8 截断、路径别名、symlink 拒绝均有覆盖。
- **残余风险**：Windows junction 的 symlink 检查是 best-effort；无 portable 目录 fsync，掉电可能丢最后一个未确认事件；极端崩溃窗口仍可能产生重复 seq，但读取会硬报错而非静默合并（见 P2-FIX 报告）。
- EventBus 重入检测改为 kind 级活动标记，保守 fail-closed：不同线程并发派发同一 kind 也会被拒绝。

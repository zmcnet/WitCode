# 0012 上下文压缩与输出安全契约（P12）

- 编号：0012
- 标题：L0 offload、L1 清旧工具结果、L2 ContextSummary、L3 快照重建、output_safety 三态、recall
- 日期：2026-12-07
- 状态：已接受（P12 实施依据）
- 决策者：主代理

## 背景

长会话必须能继续，同时关键工具输出不能被有损压缩。P12 只实现上下文投影（canonical transcript 不变）与 artifact recall；真实模型摘要由 P13 接 adapter，P12 用 `Summarizer` trait + fake 测试。

## 决定

### 1. ContextPolicy / State

```rust
pub struct ContextPolicy {
  pub context_window: u64,
  pub max_output_tokens: u64,
  pub inline_tool_result_tokens: u64,   // L0 阈值，默认 8k
  pub tool_clear_trigger_pct: u8,       // L1 触发，默认 60
  pub summary_trigger_pct: u8,          // L2 触发，默认 70
  pub keep_tool_pairs: usize,           // L1 保留最近 N 对，默认 5
  pub keep_recent_turns: usize,         // L2 保留最近 N 轮，默认 4
  pub clear_at_least_tokens: u64,       // 值得性检查，默认 max(5% window, 2k)
  pub hysteresis_pct: u8,               // 默认 5
  pub hysteresis_min_tokens: u64,       // 默认 4k
  pub cooldown_rounds: u32,             // 默认 2
  pub target_pct: u8,                   // 摘要目标，默认 70
}

pub struct ContextState { pub last_compaction_round: Option<u64>, pub tokens_at_last_compaction: u64, pub cooldown_remaining: u32, pub last_layer: Option<Layer> }
pub enum Layer { L0, L1, L2, L3 }
```

- 每次模型调用前评估；阈值基于 adapter 的 `context_window`，不写死 128k；预留 `max_output_tokens`。
- 迟滞：上次压缩后 token 增长 < `max(hysteresis_pct% window, hysteresis_min_tokens)` 不再压缩；冷却轮次内不重复触发。
- L1 值得性：预估可回收 < `clear_at_least_tokens` 时跳过（缓存失效不值得）。
- 压缩只改本次请求的投影，canonical transcript/日志不变；写 `cache_break` 事件并估算失效成本。

### 2. L0 写时 offload

- 工具结果超过 `inline_tool_result_tokens`：完整正文写 artifact，投影只留摘要 + 指针（`artifact://<session>/<id>#Lx-Ly`）。
- 按 `ToolSpec.output_safety`：
  - `exact`：禁止有损截断/摘要；只允许“落盘 + 指针 + 头尾保留”；
  - `compact`：可按工具类型 offload/摘要；
  - `passthrough`：完全不处理（二进制/图像/base64）。
- `read_file`：头 K 行 + 尾 K 行 + 总行数 + 路径 + hash；`recall` 可召回任意区间。
- `shell/exec`：command、exit code、stdout 尾部、stderr 关键段；**失败输出不 offload 成纯指针**。
- `grep/search`：top-K + 总数 + 查询参数；`web_fetch/browser`：URL/标题/时间/hash + 要点，正文落盘；`mcp_*`：结构化摘要 + 原始 JSON 指针。
- 排除名单：错误/堆栈、审批凭据摘要、用户原始指令、伙伴结论不进自动清除。

### 3. L1 清旧工具结果

- 输入 token 超 `tool_clear_trigger_pct` 或 tool 对数超限时，清除最旧工具结果，保留最近 `keep_tool_pairs` 对与 `exclude_tools`。
- 工具调用与结果必须成对保留或成对清除；清除后替换为 `<persisted-output ref="...">` 指针。
- 先落盘再清除；指针必须可 recall；recall 失败显式报错，不静默空。
- 失败输出（status=error/truncated）不参与自动清除。

### 4. L2 结构化摘要（ContextSummary）

```rust
pub struct ContextSummary {
  pub v: u32,                       // 1
  pub covered: CoveredRange,        // from_seq,to_seq,message_ids
  pub goal: String,
  pub constraints: Vec<String>,
  pub decisions: Vec<DecisionSummary>,   // what/why/alternatives
  pub artifacts: Vec<ArtifactSummary>,   // ref/kind/status/note
  pub tool_outcomes: Vec<ToolOutcomeSummary>, // tool/target/status/evidence_ref
  pub errors_learned: Vec<ErrorLearned>, // error/cause/avoid
  pub open_questions: Vec<String>,
  pub next_steps: Vec<String>,
  pub verbatim: Vec<VerbatimItem>,  // 路径/命令/API/错误串，逐字保留
}
```

- `Summarizer` trait：`summarize(input, covered, budget) -> Result<ContextSummary, ContextError>`；P12 fake；P13 接真实模型。
- 校验：schema/必填字段；失败重试一次，仍失败 → L3；摘要超过目标窗口 10% → 要求再压缩。
- 摘要条目带 summary_model/prompt_version/tokens/covered；完整历史仍在日志，可经 covered 回溯。
- 摘要请求复用同一 system/tools/历史前缀（cache-safe），只在末尾追加摘要指令；摘要后按白名单重载根 AGENTS.md/计划/最近文件锚点。

### 5. L3 快照重建

- L2 失败/校验不过/摘要超预算时，用 `SessionSnapshot`（history_ref 游标 + digests）重开投影段；不删除日志。
- `SnapshotProvider` trait：`snapshot(up_to_seq) -> Option<SessionSnapshot>`；P12 fake；P11 的真快照后续接。
- L3 后必须写 `context/compacted {layer:L3, snapshot_id, covered}` 与 `cache_break`。

### 6. artifact/recall

```rust
pub struct ArtifactStore { /* root: <data>/artifacts/<session>/ */ }
impl ArtifactStore {
  pub fn put(&self, session_id: &str, content: &[u8], media_type: &str) -> Result<ArtifactRef, ContextError>;
  pub fn get_range(&self, r: &ArtifactRef, start: usize, len: usize) -> Result<Vec<u8>, ContextError>;
  pub fn len(&self, r: &ArtifactRef) -> Result<usize, ContextError>;
}
pub fn parse_ref(s: &str) -> Result<ArtifactRef, ContextError>; // artifact://<session>/<id>#Lx-Ly
```

- 内容寻址：id = sha256(content) hex；相同内容去重。
- 区间读取按字节；文本指针 `#Lx-Ly` 按行；无效 ref/越界 → 显式 `ContextError`。
- 压缩/清除/召回均写日志事件（`context/offloaded`、`context/cleared`、`context/compacted`、`context/recalled`），新增 kind 由 A 登记。

### 7. cache_break

- 任何改变稳定前缀的操作（L1/L2/L3/工具 schema 变化）写 `cache_break { layer, before_tokens, after_tokens, estimated_invalidated_tokens }`。
- `PreparedContext` 返回 `cache_break_estimate`；P13 账本用它估算成本。

### 8. 测试与验收

- L0：exact 工具超限只 offload 不截断；recall 原文逐字节一致；compact/passthrough 区别。
- L1：最旧结果清除、最近 N 对保留、失败输出不清、值得性检查、成对性。
- L2：summary schema/covered/verbatim、校验失败重试→L3、超预算再压缩。
- 迟滞/冷却：阈值附近不反复压缩。
- L3：fake snapshot 重建、历史不删。
- 长会话：构造 200k token 投影，压缩后 < window；关键路径/命令 recall 100%；`cache_break` 有估算。
- 验收脚本 `data/acceptance/P12/accept.sh|ps1` → `P12 ACCEPTANCE PASSED`。

### 9. 文件归属

- A：`crates/core/src/context/{mod,policy,offload,l1}.rs`、`crates/core/src/recall/**`、`crates/core/src/events/registry.rs`（context/* kind）、`tmp/p12/offload/**`。
- B：`crates/core/src/context/{summary,l2,l3}.rs`、`tmp/p12/summary/**`。
- C：`crates/core/src/context/output_safety.rs`、`crates/core/tests/p12_context.rs`、`p12_recall.rs`、`tmp/p12/tests/**`。
- D：`crates/core/tests/p12_long_session.rs`、`data/acceptance/P12/**`、`tmp/p12/accept/**`。

## 后果

- 正面：长会话可继续；exact 输出可 recall；压缩可审计/可估缓存成本。
- 负面/代价：P12 用 fake summarizer/snapshot；真实模型摘要 P13 接；artifact 存储占用磁盘。
- 后续需要关注：P13 账本需记录 compact/summarize 成本；P14 伙伴投影复用 ProjectionBudget。

## 参考

- SPEC §10.1–§10.6、§5.1
- DEVELOPMENT-PLAN P12

## P12 实施记录（2026-12-07）

- `context::policy`：ContextPolicy 全字段/默认值、trigger_tokens/clear_at_least/hysteresis、CharTokenEstimator（ceil chars/4）、PolicyDecision；阈值基于 `context_window - max_output_tokens` 的输入预算。
- L0：`offload::ingest_tool_result` + `output_safety::prepare_tool_output`；exact 超限先落盘再 head/tail + 指针，失败输出保留 error/stack；compact 按工具类型摘要；passthrough 原样。
- L1：`l1::clear_old_tool_results` 只读输入、成对清除、保留最近 N 对、失败/审批/用户指令/伙伴结论/exclude 不清、值得性检查、指针不嵌套、cache_break 估算。
- L2/L3：ContextSummary 全量字段、covered/verbatim、fake Summarizer、失败/校验/超预算重试一次→L3、FakeSnapshotProvider 重建、reload 计划（AGENTS.md/计划/最近锚点）；输入只读。
- recall：sha256 内容寻址/去重、字节与行区间、无效 ref/越界显式错误；修复 `#Lx-Ly` 双层 strip L 的 bug。
- 事件：`context/offloaded|cleared|compacted|recalled`、`context/cache_break` 加入 Session/Emit（35 kinds）。
- 测试：context 62 lib、p12_context 36、p12_recall 18、p12_long_session 1（约 216k token，压缩后 < 窗口、exact recall 字节一致、cache_break>0、迟滞/冷却、日志不变）。
- 残余：真实摘要器/快照接 P13/P11；reload 插入位置由 pipeline 决定；保护名单用文本启发式；artifact 占磁盘；极小历史 L3 anchor 可能 after>before（长会话不触发）。

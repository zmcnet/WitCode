# 0016 伙伴与记忆契约（P14）

- 编号：0016
- 标题：伙伴 consult/投影/quorum/answerer + 长期记忆闭环（抽取→审核→召回→引用→遗忘）
- 日期：2026-12-07
- 状态：已接受（P14 实施依据；用户已确认继续开发）
- 决策者：主代理

## 背景

P1–P13 MVP、H1 真实链路、H2 ZCode 风格工作台已完成。P14 是 DEVELOPMENT-PLAN 的 M4：
伙伴辅助决策 + 长期记忆闭环。本阶段坚持最小闭环，不做插件市场/外部运行时/隔离。

## 决定

### 1. 伙伴核心（`crates/core/src/partner/`）

严格按 SPEC §13.1 定义类型（serde snake_case，未知字段拒绝）：

```rust
pub struct EvidenceRef { pub path: String, pub start_line: Option<u32>, pub end_line: Option<u32>,
                         pub excerpt: Option<String>, pub snapshot_digest: String }
pub enum PartnerVerdict { Approve, Reject, Conditional, InsufficientInfo }
pub struct PartnerRisk { pub description: String, pub severity: RiskSeverity, pub evidence: Vec<EvidenceRef> }
pub enum RiskSeverity { Low, Medium, High }
pub struct PartnerConsultResult { pub verdict: PartnerVerdict, pub guidance: String,
    pub risks: Vec<PartnerRisk>, pub confidence: Option<f32>, pub assumptions: Vec<String>,
    pub blocking: bool, pub requested_info: Vec<String> }
pub struct ConsultRequest { pub consult_id: Uuid, pub decision_point_id: String, pub partner_id: String,
    pub question: String, pub snapshot: SnapshotRef { id, digest },
    pub scope: ConsultScope { paths: Vec<String>, diff_ref: Option<String>, profile_digest: String },
    pub deadline_ms: u64, pub budget: ConsultBudget { max_tokens: u64, max_usd: f64 } }
pub enum ConsultStatus { Ok, Timeout, Unavailable, InvalidOutput, BudgetExhausted, Cancelled }
pub struct ConsultEnvelope { request, partner_id, profile_id, profile_digest, snapshot_digest,
    transport: TransportKind { Primary, Fallback }, attempt: u32, status: ConsultStatus,
    result: Option<PartnerConsultResult>, usage: UsageRecord, started_at, ended_at,
    validation_errors: Vec<String> }
pub struct Quorum { kind: QuorumKind { Any, Majority, All }, min: u32 }
pub struct ConsultPanel { decision_point_id, quorum, quorum_met, envelopes: Vec<ConsultEnvelope>,
    synthesis: Option<ConsultSynthesis { verdict, guidance, dissent: Vec<String>, blocking_risks: Vec<PartnerRisk> }> }
```

- `PartnerProfile { id, display_name, description, model, tags, projection: ProjectionVerbosity, deadline_ms, max_tokens, max_usd, enabled }`；
  `PartnerRegistry::{new, register, list, select(tags, description)}` 去重、按匹配度排序。
- 投影器纯函数：
  ```rust
  pub fn project(events: &[Event], decision_point: &DecisionPoint, verbosity: ProjectionVerbosity,
                 budget: ProjectionBudget) -> Projection
  ```
  `ProjectionBudget { min_tokens: 2_000, std_tokens: 6_000, deep_tokens: 16_000 }`；
  顺序：goal → constraints → 近期决策/失败轨迹 → 决策点前后 ±K 条原文 → artifacts 元数据（deep 才带摘录）→ open_questions；
  硬截断到 budget；输出 `projection_hash`（sha256 canonical JSON）、`source_seq_range`、`projection_version = 1`。
  失败轨迹必须进投影（`failed_attempts`）。
- 校验 `validate_result(raw: &str, snapshot_digest: &str) -> Result<PartnerConsultResult, PartnerError>`：
  严格 schema；verdict/severity 越界 → `InvalidOutput`；evidence 的 `snapshot_digest` 必须等于请求 digest（否则 invalidd）；
  guidance 非空；最多一次修复重试由 caller 决定。
- 汇总 `evaluate_quorum(quorum, envelopes) -> ConsultPanel`：
  只统计 `status=Ok && result=Some`；`quorum_met` 按 min/kind；synthesis 优先级
  `Reject > Conditional > InsufficientInfo > Approve`；dissent 收集与最终 verdict 不同的 guidance；
  `blocking_risks` 收集最高 severity 的 risk（仅 blocking 或 severity=High）。
- `PartnerBroker`（同步、可跨线程）：
  - 去重：同一 `decision_point_id` 在飞时，第二次调用返回同一 panel 句柄（`Condvar` 等待）；
  - 并发上限 `max_parallel`（默认 2），超出排队而不是拒绝；
  - 顺延：profile 列表按顺序；某一伙伴 timeout/unavailable/invalid_output 时记 envelope 并尝试下一个，`transport=Fallback`，`attempt` 递增；
  - 预算：每次 consult 前检查 profile.max_tokens/max_usd；超限直接 `BudgetExhausted` envelope，不调用；
  - 不执行工具、不写工作区；只返回结果。
  ```rust
  pub trait PartnerCaller: Send + Sync {
      fn consult(&self, profile: &PartnerProfile, request: &ConsultRequest,
                 projection: &Projection) -> Result<ConsultEnvelope, PartnerError>;
  }
  ```
- 事件：`partner/consulted`（每个 envelope 一条，含 panel_id/decision_point/status/verdict/transport/attempt）。

### 2. 记忆核心（`crates/core/src/memory/`）

按 SPEC §10.7 定义 `MemoryRecord`、`MemoryPolicy`（字段逐字一致），附加：

```rust
pub enum MemoryStatus { Pending, Active, Forgotten }
pub struct MemoryCandidate { pub candidate_id: String, pub record: MemoryRecord, pub confidence: f32, pub reason: String }
```

- `scope_key`：project/workspace 作用域必填（仓库/工作区标识，由宿主传 workspace_key）；user/local 可为空。
- `MemoryStore`（JSON 持久化 `<data>/memory/memory.json`，原子写；vectors 存 `<data>/memory/vectors/<id>.json>`）：
  ```rust
  pub fn open(root) -> Result<Self, MemoryError>;
  pub fn policy(&self) -> &MemoryPolicy;  pub fn set_policy(&mut self, policy) -> Result<(), MemoryError>;
  pub fn put(&mut self, record: MemoryRecord) -> Result<MemoryRecord, MemoryError>; // Active
  pub fn add_candidate(&mut self, c: MemoryCandidate) -> Result<(), MemoryError>;
  pub fn list_candidates(&self) -> &[MemoryCandidate];
  pub fn confirm(&mut self, candidate_id) -> Result<MemoryRecord, MemoryError>;
  pub fn reject(&mut self, candidate_id) -> Result<(), MemoryError>;
  pub fn supersede(&mut self, old_ids: &[String], new: MemoryRecord) -> Result<MemoryRecord, MemoryError>;
  pub fn forget(&mut self, id) -> Result<(), MemoryError>;                 // 软删除 + forgotten_at
  pub fn forget_scope(&mut self, scope, scope_key) -> Result<usize, MemoryError>; // workspace 级联
  pub fn get(&self, id) -> Option<&MemoryRecord>;
  pub fn list(&self, filter: MemoryFilter) -> Vec<&MemoryRecord>;
  pub fn recall(&self, query: &str, ctx: RecallContext, top_k, min_score) -> Vec<RecalledMemory>;
  pub fn rebuild_vectors(&mut self) -> Result<usize, MemoryError>;
  ```
- 校验：content 非空、长度 <= 8k、importance 0..=1、scope/kind/durability 闭集、supersedes 存在且未遗忘；
  同主题 supersede 后旧记录保留但 `forgotten_at` 不设、`superseded_by` 写入新记录 id（加字段 `superseded_by: Option<String>`）；
  **secret 扫描**：content/tags 命中 `sk-`、`Bearer `、`api_key`、`password=` 等模式 → `SecretDetected`，拒绝入库。
- Embedding：`Embedder` trait；P14 提供 `HashedEmbedder`（字符 3-gram → 256 维 L2 归一化，确定性）；
  `recall` = 余弦相似度 * 0.7 + 关键词命中 * 0.3；低于 min_score 丢弃；`top_k` 截断；
  返回 `RecalledMemory { record, score, matched_terms, vector_ref }`。
- 抽取：`extract_candidates(messages: &[MemoryMessage], policy: &MemoryPolicy) -> Vec<MemoryCandidate>`：
  P14 用确定性启发式（偏好/约定/决策句式 + 重要度），默认 `auto_extract=ask` → 只产生 candidate，不直接入库；
  `off` 不抽取；`auto` 直接 put；Incognito 时零抽取。
- 注入：`build_injection(recalled: &[RecalledMemory], token_budget: u64) -> Injection { text, refs: Vec<String>, tokens_estimated }`；
  文本每条带 `[memory:<id>]`；硬截断到 budget；`refs` 必须与文本一一对应。
- 事件：`memory/extracted|confirmed|superseded|forgotten|retrieved|injected|policy`，全部写入会话日志（宿主负责 append）。
- 事件注册：`EventRegistry::v1` 增加 `partner/consulted` 与上述 memory kinds（session 域 Emit）；更新 registry 测试计数。

### 3. 引擎/宿主集成

- `crates/engine/src/memory.rs`：
  - `MemoryRuntime` 持有 `Arc<Mutex<MemoryStore>>`、每 session 的 incognito 标记、policy；
  - run_turn 组装请求前：若未 incognito，用最近 user 消息 + 目标召回 top-k，`build_injection`，以 system 片段注入（stable 前缀之后），写 `memory/retrieved` + `memory/injected`；
  - turn 完成后：按 policy 抽取；ask 时写 `memory/extracted`（candidate 持久化），auto 时直接 put + `memory/confirmed`；
  - incognito：零召回、零抽取、零写入；`memory/policy` 记录。
- `crates/tools/src/memory.rs`：`memory_write` 工具（name/description/input_schema），`always_ask=true`、`risk_level=High`、`side_effect_scope=Workspace`；
  写入仍走 `MemoryStore::put`；引擎注册该工具。
- 伙伴：`crates/engine/src/partner.rs` 实现 `PartnerCaller`（用现有 adapter.complete，economy/standard model，严格 JSON 输出 + validate_result）；
  `partner_consult` 由宿主命令触发；结果写 `partner/consulted` 事件；超时/不可用/无效输出按 SPEC 返回 envelope，不打断工具批次。
- 审批 answerer（P9 接入）：`PartnerAnswerer` 可选注册（settings `partner_answerer_enabled` 默认 false）；
  `approve→Approved`、`reject→Denied{rejection=guidance}`、`conditional→Denied{rejection="条件批准：..."}`、`insufficient_info/timeout→Unavailable`；
  必须排在内置 UI answerer 之前仅当 enabled；审计仍由 ApprovalService 生成。
- Tauri 命令（全部 ACL/三处接线）：
  - `partner_list() -> Vec<PartnerProfileView>`；`partner_consult(question, quorum, verbosity, partner_ids?) -> ConsultPanelView`；
  - `partner_panels(session_id) -> Vec<ConsultPanelView>`（从 `partner/consulted` 重建）；
  - `memory_list(filter) -> MemoryRecordView[]`；`memory_candidates(session_id)`；`memory_add(record)`；`memory_confirm(candidate_id)`；
    `memory_reject(candidate_id)`；`memory_forget(id)`；`memory_forget_scope(scope, scope_key)`；`memory_recall(query, top_k)`；
    `memory_set_policy(policy)`；`memory_set_incognito(session_id, enabled)`；
  - 视图字段 camelCase；API key/secret 永不返回。

### 4. UI

- 右侧面板新增两个 tab：**伙伴**、**记忆**（与审批/活动/会话并列，顺序：审批/活动/伙伴/记忆/会话）。
- 伙伴 tab：
  - 伙伴列表（名称/tags/启用）；问题输入 + verbosity（min/std/deep）+ quorum（any/majority/all）；“咨询”按钮；
  - 结果卡：verdict chip、guidance、risks（severity 颜色 + evidence path）、assumptions、requested_info、dissent；
  - 状态：ok/timeout/unavailable/invalid_output/budget_exhausted/cancelled；fallback/attempt 可见；
  - 咨询历史（session 内 `partner/consulted` 重建）。
- 记忆 tab：
  - 待审核 candidates（确认/拒绝）；活跃记录按 scope 分组；搜索/召回预览（显示 score/matched terms）；
  - 新增/编辑/遗忘；scope/kind/durability/importance/tags 表单；遗忘为软删除；
  - incognito 开关（当前会话），开启时提示“零读写”；
  - 引用：记录显示 memory_id 与 source session；注入的引用在对话消息中可点击跳到记忆（简化：显示 citation chip）。
- 设置“通用”增加记忆策略：auto_extract、require_review、inject_top_k、min_score、scopes_enabled、incognito_default。
- 样式沿用 H2 token，不新增依赖；所有新组件测试。

### 5. 测试与验收

- A：partner 单测/集成 `crates/core/tests/p14_partner.rs`：
  - 投影顺序/预算硬截断/hash/source range/失败轨迹；
  - validate_result 严格 schema、evidence digest 不符、越界 verdict/severity；
  - quorum any/majority/all、dissent、blocking risks、优先级；
  - broker 去重（同 decision point 并发）、max_parallel 排队、fallback/timeout/attempt、budget_exhausted；
  - registry 选择/排序/去重。
- B：memory 单测/集成 `crates/core/tests/p14_memory.rs`：
  - put/list/get、scope 过滤、supersede 链/旧记录不参与召回、forget 软删除、forget_scope 级联；
  - recall top-k/min_score/关键词、Hasher 确定性、rebuild_vectors；
  - secret 拒绝、长度/importance/闭集校验；
  - extract ask/off/auto、incognito 零读写；
  - injection 引用与截断；
  - 事件 kind 注册（registry 计数/域）。
- C：engine/Tauri 测试：召回注入事件、incognito、memory_write always_ask、candidate 确认、partner caller JSON 校验/超时、命令 ACL/序列化。
- D：UI 测试 + `data/acceptance/P14/accept.sh|ps1` → `P14 ACCEPTANCE PASSED`（含 H1/H2 回归、workspace tests、UI tests/build、src-tauri tests、p4_acl）。
- 手工（主代理）：用用户提供的真实 provider（base_url `https://a.kybll.io`，去掉 `/v1` 后缀；model `deepseek-v4.1-flash`；context 1,000,000；max output 384,000）配置；
  对话→伙伴咨询→记忆写入/审核/召回/遗忘→incognito；截图与事件验证。密钥只进加密 secrets，不落仓库/日志。

### 6. 文件归属

- A：`crates/core/src/partner/**`、`crates/core/tests/p14_partner.rs`、`tmp/p14/a/**`。
- B：`crates/core/src/memory/**`、`crates/core/src/events/registry.rs`、`crates/core/tests/p14_memory.rs`、`tmp/p14/b/**`。
- C：`crates/engine/src/{memory.rs,partner.rs,lib.rs,engine.rs 必要接线}`、`crates/tools/src/{memory.rs,lib.rs}`、`src-tauri/**`、`tmp/p14/c/**`。
- D：`ui/src/partner/**`、`ui/src/memory/**`、`ui/src/panels/{SidePanel.tsx,panels.css}`、`ui/src/settings/{GeneralSection.tsx,types.ts,SettingsPanel.tsx}`、`data/acceptance/P14/**`、`tmp/p14/d/**`。
- 禁止：A/B 不碰 engine/tools/src-tauri/ui；C/D 不碰对方文件；D 可改 `ui/src/panels/SidePanel.tsx`，C 不改 UI。

### 7. 风险

- P14 是 2–3 周阶段，本轮先完成最小闭环；真实 embedding/自动抽取模型后续替换 HashedEmbedder/启发式。
- 伙伴调用真实模型可能超时/输出非法；所有失败必须 envelope + audit，不得打断主 loop。
- 记忆跨会话存储需立即做 secret 扫描与 scope 隔离；user/project 级联删除要可审计。
- 真实 provider 测试密钥仅用于本次联调，禁止写入代码/文档/日志。

## 参考

- SPEC §6.2、§10.4、§10.7、§13
- DEVELOPMENT-PLAN P14

## P14 实施记录（2026-12-07）

- 伙伴核心（`core/partner`）：SPEC §13 类型、PartnerRegistry、纯投影器（min/std/deep 2k/6k/16k 硬截断、hash/source range/失败轨迹）、严格结果校验（evidence digest 绑定、verdict/severity 闭集）、quorum（any/majority/all、dissent、blocking、优先级）、PartnerBroker（同 decision point 去重、max_parallel 排队、fallback/attempt/transport、budget_exhausted）。
- 记忆核心（`core/memory`）：MemoryRecord/Policy（SPEC §10.7）、JSON 原子存储 + vectors、put/get/list/候选确认/拒绝、supersede 链、forget/forget_scope、HashedEmbedder（3-gram 256 维）、recall（余弦+关键词、top-k/min_score）、启发式抽取（off/ask/auto、require_review 降级、Incognito 零抽取）、build_injection（`[memory:<id>]` + 硬截断）、secret 扫描。
- 事件：registry 42 → 50，新增 `partner/consulted` 与 `memory/extracted|confirmed|superseded|forgotten|retrieved|injected|policy`（session 域 Emit）。
- engine：turn 前召回 + system 片段注入（稳定 system 前缀之后）、`memory/retrieved|injected`；turn 后抽取（ask candidate/auto put）；Incognito 只写 `memory/policy`；`memory_write` 工具（High/always_ask/Workspace）注册。
- 伙伴：`LlmPartnerCaller` 用现有 adapter.complete + Projection + 严格 JSON 校验；宿主 broker 缓存、`partner/consulted` 审计、`partner_consult`/`partner_panels` 命令；base_url 归一化（带/不带 `/v1` 均可）。
- Tauri：14 个命令三处 ACL 一致；`settings.memory_policy` 持久化并启动/保存时镜像到 MemoryRuntime。
- UI：右侧面板 5 tab（审批/活动/伙伴/记忆/会话）；伙伴咨询（verbosity/quorum/结果卡/风险/dissent/历史）；记忆（候选确认、按 scope 分组、新增/遗忘、召回预览、Incognito 开关）；设置“通用”增加记忆策略。
- 验收：`bash data/acceptance/P14/accept.sh` → **`P14 ACCEPTANCE PASSED`**（主代理独立复跑 + D 的 sh/ps1 均通过）。core lib 522、p14_partner 13、p14_memory 13、engine 37、tools 77、src-tauri 51、UI 162 tests/typecheck/build/lint、p4_acl 3、workspace fmt/clippy 与 src-tauri fmt/clippy 全绿。
- 偏差/残余：`memory_set_policy` 保留但 UI 走 settings_save；缺少 `memory_get_incognito` 读取命令（UI 初始状态可能未反映 incognito_default）；`partner_panels.createdAt` 为 null；伙伴超时用 detach 线程，迟到响应丢弃且可能仍计费；incognito 为进程内 per-session，重启丢失；记忆注入预算固定 1000 tokens；抽取为启发式（HashedEmbedder/真实 embedding 留后续）；`partner_consult` 审计写最近打开会话。

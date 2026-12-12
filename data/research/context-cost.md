# WitCode 上下文管理与成本治理调研笔记

日期：2026-12-06
目的：为 SPEC-v2 §10（上下文管理）与 §11（成本与预算）提供修订依据。
素材：`tmp/context-research/` 已有下载（Manus 博客、Anthropic context editing / effective context / multi-agent、OpenAI compaction / conversation state）+ 按需补充的官方文档。
说明：本笔记按来源分节追加；引用均为机制概述，非原文照抄。

---

## 1. 各来源关键机制

### 1.1 Manus：Context Engineering for AI Agents（manus.im/blog，已下载 manus.txt）

**KV-cache 是生产级 Agent 的第一指标**
- Agent 循环中上下文每步增长、输出很短，Manus 实测输入/输出 token 比约 **100:1**；缓存前缀与非缓存前缀成本可差 10 倍（Claude Sonnet：$0.30 vs $3 /MTok），直接影响 TTFT 与账单。
- 三条布局纪律：
  1. **前缀稳定**：系统提示开头不要放时间戳（精确到秒的时间戳会击穿缓存）；任何单 token 变化都会使其后的缓存失效。
  2. **只追加**：不修改既往 action/observation；序列化必须确定性（JSON key 顺序不稳定会静默破坏缓存）。
  3. **显式缓存断点**：不支持自动前缀缓存的 provider 需手动打点；断点至少覆盖系统提示末尾；自托管 vLLM 要开启 prefix caching，并用 session id 把同一会话路由到同一 worker。

**Mask, Don't Remove（工具集不要中途增删）**
- 动态增删工具会同时造成两类问题：工具定义位于上下文前部，改动使后续 KV-cache 全部失效；历史里引用了已不存在的工具，模型会 schema 违规或幻觉调用。
- 解决：保持工具声明稳定，用**响应 prefill / logit masking** 按状态约束可选动作子集；工具命名用统一前缀（`browser_*`、`shell_*`）便于按组约束。

**文件系统即上下文（可恢复压缩）**
- 不把压缩视为不可逆丢失：网页可丢正文但保留 URL，文档可丢内容但保留沙箱内路径；文件系统容量无限、持久、Agent 可直接读写，是外部化记忆。
- 原则：**压缩必须可恢复（restorable）**，上下文里只留"指针"（URL/path/命令），需要时再取回。

**Recitation（todo 复述）**
- 复杂任务维护 `todo.md`，每步重写并勾选进度，把全局计划**复述到上下文末尾**，压进模型近期注意力，缓解 lost-in-the-middle 与目标漂移；Manus 平均任务约 50 次工具调用。

**保留错误轨迹**
- 失败动作、报错、stack trace 不清理；让模型看到失败证据，隐式更新先验，降低重复犯错概率。错误恢复能力是 agentic 行为的重要标志。

**不要被 few-shot 带偏**
- 上下文中大量相似 action-observation 对会让模型机械模仿（如批量审 20 份简历时陷入节奏化重复）；需引入少量结构化变化（序列化模板、措辞、顺序/格式微扰）打破模式。

### 1.2 Anthropic Context Editing（Claude Platform Docs，已下载 anthropic-context-editing.txt）

**服务端 context editing（beta，header `context-management-2025-06-27`）**
- 两种策略：`clear_tool_uses_20250919`（清工具结果）与 `clear_thinking_20251015`（清旧 thinking block）；在 prompt 到达模型前由服务端应用。
- 触发与保留参数：
  - `trigger`: `input_tokens`（默认 100,000）或 `tool_uses`；超过阈值开始清理。
  - `keep`: 保留最近 N 个 tool use/result 对（默认 3）或 thinking turns；从最旧的开始清。
  - `clear_at_least`: 每次至少清掉多少 token，否则本次不执行——专门用于**让缓存失效"值得"**（清得太少不划算）。
  - `exclude_tools`: 永不清除的工具名单；`clear_tool_inputs` 默认 false（保留调用参数，只清结果）。
- 响应中的 `context_management` 字段回传实际应用的编辑与清理 token 统计，可直接做可观测性。
- 缓存交互：清工具结果会使已缓存前缀失效并产生 cache write 成本；`clear_at_least` 是对冲手段。thinking block 清理的缓存影响随模型/策略不同。
- 可与 memory tool 组合；另有 SDK 侧 compaction（摘要替换全量历史），服务端 compaction 通常优先。

### 1.3 Anthropic Effective Context Engineering（已下载 anthropic-effective-context.txt）

- 上下文是**有限资源、边际收益递减**（attention budget / context rot）；目标是"最小的高信号 token 集合"。
- **Compaction**：接近窗口上限时摘要并重开新窗口；是长任务第一杠杆。风险是过度压缩丢掉"十步后才显得关键"的细节；摘要 prompt 要在真实复杂 trace 上反复调，先求覆盖全部相关信息，再删冗余。
- **工具结果清理**是最轻的压缩：先问"Agent 是否真的需要再看原始结果？"。
- **结构化笔记（agentic memory）**：把进度/决策写到上下文外的文件（如 NOTES.md、todo），之后按需拉回；适合有清晰里程碑的迭代开发。
- **Just-in-time 检索**：上下文只保留轻量标识（文件路径、URL、查询），运行时用 glob/grep 等取回；与"启动时预载 CLAUDE.md"形成混合策略，避免陈旧索引。
- **子代理架构**：子代理用干净上下文深挖（可花数万 token），只向主代理返回 **1,000–2,000 token 的浓缩摘要**；关注点隔离，主代理保留高层计划。
- 手段选择：压缩适合长对话连续推进；笔记适合里程碑式迭代；多代理适合可并行的研究/分析。

### 1.4 Anthropic Multi-Agent Research System（已下载 anthropic-multiagent.txt）

- 成本量级：普通 Agent 约为 chat 的 **4×** token，多代理系统约为 **15×**；只有任务价值足够高时才经济。
- BrowseComp 分析：**token 用量单独解释 80% 的性能方差**，加上工具调用数与模型选择共解释 95%。
- 主代理把计划写入 Memory（外部记忆），因为上下文超 200k 会被截断；子代理各自干净上下文，产物写文件系统再引用，避免"传话游戏"式信息失真。
- 不适合多代理的场景：所有代理需共享同一上下文、或存在大量相互依赖（文中明确点名**编程任务**多属此类）。
-  effort scaling：简单查证 1 个代理 3–10 次工具调用；对比类 2–4 个子代理各 10–15 次；复杂研究 10+ 子代理。子代理任务书要写清目标、输出格式、工具指引、边界。

### 1.5 OpenAI Responses API：Compaction 与 Conversation State（已下载 openai-compaction.txt / openai-conversation-state.txt）

- **服务端自动压缩**：`POST /responses` 带 `context_management: {compact_threshold: N}`；渲染 token 数越过阈值时，服务端在流中执行压缩、发出 **encrypted compaction item**，并在继续推理前裁剪上下文。无需单独调用 compact 端点。
- compaction item 不透明、不可人工解释；携带前序关键状态、推理与（自动压缩时）开发者中途追加的工具声明。使用 `previous_response_id` 链式调用时**不要手工再裁剪**。
- 两种续接模式：无状态——把 response.output（含 encrypted reasoning items）整体追加到下次 input；有状态——传 `previous_response_id`，每轮只发新 user 消息。
- 独立压缩端点 `/responses/compact`：返回新的压缩窗口（compaction item + 可能保留的近期 items），用于显式控制。
- 存储：Response 对象默认保存 30 天；`store=false` 时服务端压缩仍可 ZDR-friendly。
- 截断：超出上下文窗口的输出可能被截断；对话状态文档把 compaction 作为超窗治理手段（truncation 细节以各端点参数为准）。
- 会话记忆（Agents SDK）：Sessions 自动维护历史；文档区分"传完整历史 / previous_response_id / SDK session"三种状态管理路径。

### 1.6 LangChain / LangGraph Memory 与 Summarization（docs.langchain.com）

- **短期记忆**：按 `thread_id` 隔离，通过 checkpointer 持久化（生产用 PostgresSaver 等）；状态在每步开始读取、调用或工具步骤结束时更新，线程可随时恢复。
- **长期记忆**：JSON 文档存 Store，按 `namespace`（类似文件夹，常带 user/org id）+ `key` 组织；支持按内容过滤与向量语义检索，跨 thread 召回。
- **SummarizationMiddleware**：配置 `model`（可用小模型）、`trigger=("tokens", N)`（或按消息数）、`keep=("messages", N)`；token 超阈值时把较早消息摘要后替换，保留最近 N 条。
- **裁剪（trim）**：在 `@before_model` 中间件里保留首条系统消息 + 最近若干条，用 `RemoveMessage(id=REMOVE_ALL_MESSAGES)` + 新列表整体替换；裁剪后必须保证历史合法（部分 provider 要求以 user 开头；tool call 后必须跟对应 tool result）。文档提到可指定 max token 数与边界策略，具体参数以所用版本的 `trim_messages` API 为准。

### 1.7 多 Agent 成本治理：LiteLLM Budgets 与 OTel GenAI 语义约定

**LiteLLM Proxy 预算（docs.litellm.ai/docs/proxy/users）**
- 预算主体分层：全局 / team / team member（`max_budget_in_team`、`team_member_budget`）/ 内部 user / virtual key / customer / agent；多层同时生效（取交集），也可对同一模型按键/用户/团队设独立预算。
- `max_budget` 为金额上限，默认 null 不校验；`budget_duration` 支持 `30s/30m/30h/30d` 周期重置，不设则永不复位。团队 key 默认跳过成员个人预算，可用 `apply_user_budget_to_team_keys` 打开。
- token 侧有 `tpm_limit`（可统计 input/output/total），无 max_tokens 时按估算值预留。
- 超预算默认返回 `budget_exceeded` 错误阻断；团队支持软预算仅告警；零成本模型超预算仍放行。
- 持久化：PostgreSQL 记录花费，服务每 10 分钟检查重置；Redis 做跨实例计数缓存，可开 `fail_closed_budget_enforcement`（Redis 异常时强制查库，失败返回 503）。无数据库时预算不生效——**预算必须有持久账本，不能只靠内存计数**。

**OpenTelemetry GenAI 语义约定（semconv 已迁移到 open-telemetry/semantic-conventions-genai）**
- 原 `opentelemetry.io` 页面已下线，本次只能取到迁移后仓库的部分文档：`gen_ai.operation.name`（必需，如 `chat`、`fetch_response`、`execute_tool`）、`gen_ai.provider.name`（如 `openai`、`aws.bedrock`）、`gen_ai.response.model`（推荐）；span 类型按操作拆分（inference / embeddings / retrieval / execute_tool / memory / fetch_response），不再是单一“agent span”文档。
- token 计数字段（`gen_ai.usage.input_tokens` / `output_tokens`）与 `gen_ai.agent.name/id`、`gen_ai.conversation.id` 属于同一套 `gen_ai.*` 命名空间，落库字段名建议直接对齐，便于未来接 OTel exporter。
- 可观测性含义：每次模型调用应是独立 span，带 operation/provider/request/response model 与 usage；工具执行另起 `execute_tool` span；会话/代理归因用 conversation.id、agent.name/id 关联，而不是塞进单个大 span。

---

## 2. 对 §10 的修订建议

### 2.1 压缩触发：从"单一 70%"改为分层多触发器 + 迟滞

现状 §10.1 只有 L2 "窗口预算 70%" 一个触发。建议改为**按层设触发、统一在模型调用前评估**：

| 层 | 触发 | 动作 | 默认参数（可配） |
|---|---|---|---|
| L0 写时 offload | 单条工具结果超过 `inline_tool_result_tokens` | 落盘/入日志，上下文只放摘要 + 指针 | 8k tokens；按工具类型覆写 |
| L1 清旧工具结果 | 输入 token 超 `tool_clear_trigger`，或 tool 对数超限 | 清除最旧工具结果，保留最近 N 对与 `exclude_tools` | trigger 60% 窗口或 100k；keep 3–5 对 |
| L2 轮次摘要 | 输入 token 超 `summary_trigger` | 保留最近 N 轮原文，更早折叠为结构化摘要 | 70% 窗口；保留 4–6 轮 |
| L3 快照重建 | L2 失败/摘要校验不通过/摘要自身超预算 | 用 SessionSnapshot 重开派生日志段 | 仅兜底 |

补充规则：
- **迟滞（hysteresis）**：压缩后必须等上下文再增长 ≥ `max(5% 窗口, 4k tokens)` 才允许再次触发，并设冷却轮次；否则会在阈值附近反复压缩、反复击穿缓存。
- **值得性检查（clear_at_least 思想）**：预估可回收 token < `max(5% 窗口, 2k)` 时跳过本次压缩——清得太少不值得让缓存失效。Anthropic 的 `clear_at_least` 正是为此设计。
- **触发点固定在轮次边界/模型调用前**，不在工具执行中途改历史；工具调用与结果必须成对保留或成对清除，保证消息序列合法（LangChain 的教训）。
- **压缩成本单独计量**：摘要调用本身消耗的 token 计入会话预算（见 §11），失败重试也计入。
- **窗口大小来自 adapter `capabilities.context_window`**，不能写死 128k；不同模型/不同 provider 的可用输出预算要预留 `max_output_tokens`。

### 2.2 摘要 schema：自由文本改为可校验结构

建议 `ContextSummary`（存日志 `context/compacted`，可审计、可重建）：

```ts
interface ContextSummary {
  v: 1
  covered: { from_seq: number; to_seq: number; message_ids: string[] } // 覆盖范围，便于回查
  goal: string
  constraints: string[]                 // 用户约束、不可违背的不变量
  decisions: { what: string; why: string; alternatives?: string[] }[]
  artifacts: { ref: string; kind: 'file'|'url'|'commit'|'output'; status: 'created'|'modified'|'deleted'; note?: string }[]
  tool_outcomes: { tool: string; target?: string; status: 'ok'|'failed'; evidence_ref: string }[]
  errors_learned: { error: string; cause?: string; avoid: string }[]   // 失败轨迹的压缩形态，不删除
  open_questions: string[]
  next_steps: string[]
  verbatim: { label: string; text: string }[]  // 路径/命令/API 名/错误串，禁止改写
}
```

- 摘要 prompt 先求**覆盖全部相关信息**，再删冗余；必须在真实复杂 trace 上迭代（Anthropic 明确建议）。
- **标识符逐字保留**：文件路径、命令、API/函数名、错误码、版本号进 `verbatim`，不允许模型改写或概括。
- 校验：schema 校验 + 必填字段检查；不通过 → 重试一次 → 仍失败走 L3；摘要 token 超过目标窗口的 10% → 要求再压缩。
- 摘要条目必须带 `summary_model`、`summary_prompt_version`、输入/输出 token、覆盖 seq 区间；模型升级或 prompt 改版后可重放对比。
- **摘要不是唯一真相**：完整历史仍在 append-only 日志，摘要只是投影；任何摘要字段都应能通过 `covered` 回溯到原始事件。

### 2.3 工具输出 offload 规则：按工具类型，而不是一刀切截断

建议在 §10.1 增加"offload 策略表"（由工具声明或宿主策略提供）：

- `read_file`：超过阈值保留**头 K 行 + 尾 K 行 + 总行数 + 路径 + hash**；模型可 `read_artifact(ref, range)` 召回任意区间。
- `shell/exec`：保留 command、exit code、stdout 尾部、**stderr 全文或头部**；完整输出落 artifact。失败命令的输出**不 offload 成纯指针**，至少保留错误关键段（Manus：保留错误轨迹）。
- `grep/search`：保留 top-K 命中 + 总数 + 可复现的查询参数；其余落盘。
- `web_fetch/browser`：保留 URL、标题、抓取时间、内容 hash、要点摘要；正文落盘（Manus：丢正文留 URL 即可恢复）。
- `mcp_*`：默认按"结构化结果摘要 + 原始 JSON 指针"处理；工具可声明 `offload_policy: 'never'|'always'|'threshold'`。
- **指针必须可解析**：统一 `artifact://<session>/<id>#Lx-Ly` 或日志 `seq`；提供 `recall(ref, query?)` 工具；指针失效要有明确错误，不能静默返回空。
- **写时 offload 优先于事后清除**：在结果进入上下文前就压缩，避免后续修改历史导致 KV-cache 失效；L1 的"事后清旧结果"只作为窗口仍超限时的补充。
- **排除名单**：错误/堆栈、审批凭据摘要、用户原始指令、伙伴结论不进自动清除；对应 Anthropic `exclude_tools` 与"保留错误"原则。

### 2.4 伙伴与子代理的上下文投影

**伙伴（§10.2）**
- 明确 `ProjectionBudget`：`min` ≈ 2k、`std` ≈ 6k、`deep` ≈ 16k tokens（示例值，可配），投影器必须**硬截断**，不能"尽量少"。
- 投影内容顺序建议：goal → constraints → 近期决策/失败轨迹 → 决策点前后原文窗口（±K 条）→ 相关 artifacts 元数据（deep 档才带摘录）→ open_questions。
- 必须包含**已尝试且失败的方案**，否则伙伴会重复建议死路（对应 Manus 保留错误）。
- 投影器签名固定为纯函数：`project(snapshot, decision_point, verbosity, budget) -> Projection`；输出带 `projection_hash`、`source_seq_range`、`projection_version`，便于复现与审计。
- 伙伴不执行工具，但可给"需要查看的 artifact 引用"；主代理可二次取回后再咨询（保持伙伴无状态）。
- 伙伴返回增加可选 `assumptions: string[]` 与 `evidence_refs: string[]`，便于主代理核对；不改变原 verdict 契约。

**子代理（§10.3）**
- 初始注入改为结构化 `SubagentBrief`：`objective / deliverables / constraints / side_effect_declaration / artifact_refs / definition_of_done / report_format / budget`；明确"不注入主会话历史，但可按 ref 读取指定产物"。
- 子代理有自己的上下文预算与压缩策略，压缩事件带 `agent_id`；不得因压缩丢失 `side_effect_declaration` 与任务边界。
- 回传改为结构化 `SubagentReport`：`status / summary(≤N tokens) / artifacts / decisions / errors / open_questions / tokens_used`；主代理只接收 report + refs，原始轨迹留在子代理日志。
- 续跑（stopped resume）注入"上次 report + pending messages + 未完成 deliverables"，不重放全量历史。
- 多代理只用于**可独立并行**的工作流；强耦合编码任务默认单主代理（Anthropic 明确把编程列为多代理不适用场景），这与 §8 的写冲突控制一致。

### 2.5 缓存友好布局（跨 §10 的硬约束）

- 系统提示前缀稳定：时间、cwd、预算余额等**易变信息放系统提示末尾或首条 user 消息**，不放开头（Manus）。
- 历史只追加；序列化确定性（JSON key 排序固定）；压缩/清除是少数允许"改历史"的操作，需在日志标记 `cache_break` 并估算失效成本。
- 工具声明会话内稳定：需要动态可用性时用**可见性掩码/策略**而非增删声明；若必须增删，集中在压缩点一起做，避免每轮击穿缓存。
- 建议在 §10 增加一条："上下文布局以 KV-cache 命中率为一等指标；缓存读/写 token 进 §11 账本"。

---

## 3. 对 §11 的修订建议

### 3.1 token 账本字段（`usage/recorded` 事件）

在现有 session/agent/profile/model 维度上补全：

```ts
interface UsageRecord {
  id: string; session_id: string; turn_id: string; step_id?: string
  agent_id: string; agent_kind: 'main'|'partner'|'sub'
  parent_agent_id?: string
  profile_id: string; profile_version: string
  provider: string; model: string; request_id?: string
  operation: 'chat'|'compact'|'summarize'|'partner_consult'|'subagent_run'
  usage: {
    input_tokens: number
    cached_input_tokens: number        // 缓存读，通常是 input 的子集
    cache_write_input_tokens: number   // 缓存写，单独计价
    output_tokens: number
    reasoning_tokens: number           // 通常已含在 output，按 usage_semantics 声明
  }
  usage_semantics: string              // adapter 声明口径版本，如 "openai.responses.v1"
  cost: { input: number; cached_input: number; cache_write: number; output: number; total: number; currency: string }
  price_table_version: string
  source: 'provider'|'estimated'|'mixed'
  latency_ms?: number; ttft_ms?: number
  retry_count?: number; failover_from?: string
}
```

- **分部不重复相加**：汇总必须按 `usage_semantics` 计算 `billable_input = input - cached_input`，`reasoning` 若已含在 output 则不再加；adapter 必须声明口径（保留 §11 原意并具体化）。
- 每次模型调用一条，不用聚合值覆盖；聚合（session/agent/day）由 SQLite 物化视图算，日志保持 append-only。
- 压缩/摘要/伙伴/子代理调用全部落账；`operation` 字段用于拆分"执行成本 vs 治理成本"。
- 价格表按 provider+model+生效日期版本化；缓存读/写、reasoning 单独单价；UI 展示"单价表版本"。

### 3.2 预算护栏：预留—结算模型 + 分级动作

- **预算层级**（对齐 LiteLLM）：session 总预算（金额 + token 双轨）→ agent_kind 预算（main/partner/sub）→ 单子代理预算 → 单次伙伴咨询预算 → 单 turn 预算（可选）。多层同时生效，取最严。
- **预留（reserve）**：spawn 子代理/发起伙伴咨询前，按"模型上限 × 预估轮次"预留预算；预留失败直接拒绝 spawn，避免 N 个并发子代理把余额透支。事件 `budget/reserved` / `budget/released` / `budget/settled`。
- **结算**：finished/killed/failed 都按已发生 usage 结算（保留原 §11 要求）；迟到伙伴结果也结算（`partner/late`）；孤儿子代理先 kill 再结算。
- **触发动作阶梯**（软/硬顶分离）：
  - 50%：UI 提示 + 系统提示注入"预算剩余"（注意放在稳定前缀之后）。
  - 70–85%：降级——主模型切到 `cost_class` 更低的档、伙伴并行降为 1、投影档位降级、工具输出阈值收紧、限制 spawn。
  - 100% 硬顶：当前 tool batch 结束后的安全边界终止 loop；kill 活跃子代理并结算；写 `budget/exhausted`；向用户给出"追加预算/换模型/导出后新会话"选项。
- **failover/retry 不得绕过预算**：切换前检查目标模型单价与剩余额度；全链都超预算则直接终止，不无限试错。
- **预算周期**：默认按会话；可配 `budget_duration`（对齐 LiteLLM 的 30m/1d 等），重置只清当期花费，账本历史保留。
- **fail-closed**：账本持久化失败或计量缺失时，按已估算值记账并阻止继续超限调用（LiteLLM 的 Redis 故障策略可借鉴）；不能因为"没记上"就放行。

### 3.3 模型分级路由（与 §12 联动）

- 给 `ModelRef` 增加 `cost_class: 'frontier'|'standard'|'economy'` 与 `context_window`，`cost_table` 含缓存读写价。
- 路由策略按 `operation` 映射：主循环/规划用 frontier 或 standard；子代理执行用 standard；摘要/压缩/标题生成用 economy（LangChain SummarizationMiddleware 支持单独指定小模型）；伙伴按各自 profile。
- 降级事件 `model/downgraded {from,to,reason:'budget'|'latency'|'failure'}` 入日志；UI 明示当前档位，避免用户误以为一直是强模型。
- 预算降级与故障转移是两条链：预算降级是**主动**、可逆；failover 是**被动**、按链切换；两者都要过预算检查。

### 3.4 可观测性字段（对齐 OTel GenAI）

- Span 划分：每次模型调用一个 span（`gen_ai.operation.name=chat`），工具执行 `execute_tool`，压缩 `chat` 但加自定义 `witcode.operation=compact`。
- 标准属性：`gen_ai.provider.name`、`gen_ai.request.model`、`gen_ai.response.model`、`gen_ai.usage.input_tokens`、`gen_ai.usage.output_tokens`、`gen_ai.agent.name`、`gen_ai.agent.id`、`gen_ai.conversation.id`（= session_id）。
- 自定义属性：`witcode.agent.kind`、`witcode.parent_agent.id`、`witcode.profile.id`、`witcode.budget.remaining`、`witcode.cache.hit_ratio`、`witcode.compaction.strategy/layer`、`witcode.tokens.reclaimed`。
- 指标：token/cost counter（按 session/agent/profile/model/operation）、预算利用率 gauge、缓存命中率 histogram、压缩次数与回收 token、伙伴超时率/迟到率、子代理每任务 token 分布、failover 次数。
- 事件：`usage/recorded`、`budget/warning|degraded|exhausted`、`model/downgraded|failover`、`context/offloaded|compacted|projected`、`partner/consulted|timeout|late`。
- 成本归因要能回答三个问题：**哪个 agent 花的、花在什么操作上、缓存省了多少**；否则多代理预算无法治理。

---

## 4. 最值得采纳的做法与风险

1. **写时 offload + 可恢复指针（Manus / Anthropic）**
   - 做法：工具结果进上下文前就压缩为"摘要 + artifact 指针"，完整内容留在日志/文件；错误输出例外，保留关键错误段。
   - 收益：上下文增长可控、无需事后改历史、缓存友好。
   - 风险：模型不主动 recall 导致信息缺失；指针失效。缓解：提供显式 `recall` 工具、在摘要中写明"如何取回"、指针有效性校验。

2. **clear_at_least / keep N / exclude 的"值得才清"策略（Anthropic）**
   - 做法：清除旧工具结果时保留最近 N 对，设最小回收量，错误与关键工具排除；清除集中在断点，不连续小清。
   - 收益：避免为省一点 token 反复击穿缓存，净成本更低。
   - 风险：阈值调不好会该清不清、窗口仍爆。缓解：按模型窗口比例配置 + 监控回收率与 cache hit rate。

3. **结构化摘要 schema + 小模型 + 校验兜底（Anthropic / OpenAI / LangChain）**
   - 做法：固定字段（goal/constraints/decisions/artifacts/errors/open_questions/verbatim），小模型生成，schema 校验，失败降级 L3；保留 `covered` 区间可回溯。
   - 收益：摘要可审计、可重建，减少"摘要漂移"。
   - 风险：**摘要失真**——模型把推测写成决策、丢掉十步后才关键的细节。缓解：标识符逐字保留、`verbatim` 白名单、保留最近 N 轮原文、L3 兜底、定期用原始日志抽检。

4. **预算预留—结算 + 分层硬顶（LiteLLM）**
   - 做法：spawn/咨询前预留，结束/被杀/失败都结算；session/agent/partner/subagent 多层预算取最严；70% 降级、100% 安全边界终止；fail-closed 记账。
   - 收益：多代理 N 倍 token 不会瞬间透支；孤儿代理有账可结。
   - 风险：预估偏差导致误杀或预留浪费；并发预留需原子性。缓解：预留按模型上限、实际结算回补、单会话串行化预算事务（SQLite 事务/单写者）。

5. **KV-cache 友好布局 + 缓存命中率一等指标（Manus）**
   - 做法：稳定前缀、只追加、确定性序列化、工具声明不中途增删（用掩码）、易变信息后置；账本记录 cached/cache_write token，看板展示命中率。
   - 收益：延迟与成本双降，长会话尤其明显（agent 输入/输出比可达 100:1）。
   - 风险：**缓存失效**——一次压缩、一次工具集变更、一个时间戳就全废；过度追求缓存会阻碍必要的上下文修正。缓解：把压缩/工具变更集中到断点、记录 `cache_break` 与失效成本、以净成本而非命中率单指标决策。

**可选补充（不计入上述 5 条）：进度复述（Manus todo.md）**
   - 做法：里程碑或高风险动作前，把 goal/当前步骤/未决问题复述到上下文末尾，而非改写系统提示。
   - 收益：缓解 lost-in-the-middle 与目标漂移。
   - 风险：**复述噪声**——每步都复述会推高 token、诱发重复行为。缓解：只在阶段边界/压缩后复述，长度受限，内容来自结构化 todo 而非自由生成。

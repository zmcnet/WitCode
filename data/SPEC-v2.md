# WitCode 开发任务规格书 v2（修订草案）

> 修订基础：v1 规格书 + 十七路外部框架/协议调研（data/research/*.md，含 Alma/herdr）。
> 修订原则：保留原方案的三个正交能力与硬约束；补齐原稿缺失的契约；凡外部先例与本方案冲突处，以“可替换、可审计、fail-closed”为准。
> 状态：v2 草案。各章已合入对应调研；个别实现细节标注了来源笔记，不阻塞 MVP。

## 变更摘要（相对 v1）

| # | v1 问题 | v2 处置 |
|---|---|---|
| 1 | 无上下文管理 | 新增 §10 上下文管理：分级压缩、伙伴上下文投影、token 账本 |
| 2 | failover 混淆进伙伴系统 | 下沉到 §12 模型路由层，伙伴只作为决策顾问 |
| 3 | approval_policy 无契约 | 新增 §6 审批契约（dsh 闭集 fail-closed 模型） |
| 4 | 子代理消息只有 ack | 新增 §8.3 消息协议（schema/边界/死信） |
| 5 | 越界与 glob 语义未定义 | §8.4 静态声明 + 运行时护栏双层 |
| 6 | termination_conditions 是字符串 | 结构化 `TerminationPolicy` 条件树（§5.1） |
| 7 | 无持久化/崩溃恢复 | 新增 §9 会话日志与恢复契约 |
| 8 | 无成本归因 | §11 按 agent 维度记账 + 预算护栏 |
| 9 | 签名/发现/MCP 边界模糊 | §3.4 信任模型分期；§3.5 索引格式；MCP 列入贡献点 |
| 10 | 无里程碑/非目标 | 新增 §14 里程碑、§1.3 非目标 |
| 11 | 无长期记忆 | 新增 §10.7 长期记忆（作用域/版本链/引用审计/Incognito） |
| 12 | 无注意力调度 | 新增 §6.3 注意力收件箱（排序/去抖/静音/禁止跨风险批量批准） |
| 13 | 无外部 agent 接入 | 新增 `agent_runtime` 贡献点（声明式适配 + PTY 按 shell 审批） |
| 14 | 投影断流语义缺失 | §2/§9 新增 `resync_required`，事件只作失效信号、不重放 |
| 15 | 工具输出被压缩破坏 | §5.1/§10.3 新增 `output_safety: exact|compact|passthrough`（默认 exact） |

---

## 0. 角色与交付纪律

你是 WitCode 的架构师兼实现者。按本规格书从零搭建可运行骨架，按 §14 里程碑逐步交付。规格书歧义处优先“核心极小、边界清晰、可替换”，并在 `data/decisions/` 留下编号决策记录（decision record），代码注释引用编号。

---

## 1. 产品定位

### 1.1 定位

WitCode 是以桌面客户端为主入口、Web 端为辅的 AI 编程 Agent 工作台。三个核心能力正交存在、互不替代：

1. **可换脑子（Engine Profile）**：引擎配置整体可替换（提示词、人格、工具声明、循环策略、审批策略）。
2. **伙伴辅助决策（Partner）**：与主智能体并行、共享上下文的顾问型 Agent，不执行任务。
3. **子代理执行（Sub-agent）**：主智能体下属执行单元，可寻址、可互发消息，工作区共享。

### 1.2 MVP 定义

MVP = M0–M3 里程碑（§14）全部验收通过：单 Agent 可在真实工作区完成“读→改→测→提交”闭环，带审批、沙箱、会话恢复，且 Engine Profile 可整体替换。伙伴系统（M4）与插件市场形态（M5）不属于 MVP。

### 1.3 非目标（MVP 明确不做）

- 不做未签名插件的真进程隔离（见 §3.4 分期，MVP 为受信 + 审批链）。
- 不做内置默认插件市场；只支持用户自配索引 URL 与本地安装。
- 不做 Web 端发起命令执行（Web 端 MVP 只读审阅 + 会话分享）。
- 不做多机分布式子代理；子代理限于进程内。
- 不做外部 agent 运行时（herdr/PTY 适配）与移动端；见 §14 M5.5。
- 不做逐字复刻任何外部 Agent 的系统提示词；只做工具语义与策略语义适配。

---

## 2. 核心概念（修订）

- **Engine Profile**：自包含契约包，字段见 §5.1。整体挂载、整体卸载。**切换即事件**：切换动作写入会话日志（`profile/switching` / `profile/switched`），生效点见 §5.3。
- **伙伴（Partner/Advisor）**：共享上下文的决策辅助 Agent。不执行工具、不占工作区写权限。一次性、无状态、结构化返回。
- **子代理（Sub-agent）**：进程内子执行上下文，独立 query loop。可寻址、可互发消息。工作区共享，副作用需声明（§8.4）。
- **主智能体**：会话执行中枢。唯一拥有派发子代理与召集伙伴权限的实体。
- **会话日志（SessionLog）**：追加式事件日志，**唯一真源**。任何模型可见输入必须可从日志重建（"model-visible means logged"）。历史消息由日志投影派生，禁止旁路修改。
- **SessionSnapshot**：`{snapshot_id, source: 'consult'|'engine_switch'|'failover'|'restart'|'user', goal, progress_steps, artifacts_refs, open_questions, history_ref: {cursor, up_to_seq}, digests: {artifacts, history}, token_ledger}`。`history_ref` 为日志游标而非全量 history（§10）；快照只作咨询/切换/接力的冻结输入。
- **投影（Projection）**：前端/Web 端只读视图。事件族 `run/step/text/tool/state/activity/subagent/inbox`；`snapshot {gen, rev, state}` 整体替换，`delta {gen, base_rev, patch(RFC 6902)}` 原子应用；任何缺口（`gen_mismatch`/`events_lost`/`decode_error`）→ 丢弃本地缓存、发 `resync_required`、请求 snapshot，**不做事件重放**。前端禁止维护第二份权威状态，只能提交 intent；`seen/unread` 是客户端本地状态，不进 snapshot/delta。
- **MemoryRecord / MemorySnapshot**：长期记忆条目与可审计快照，字段与策略见 §10.7；记忆事件 `memory/*` 全部进会话日志，记忆库只是索引，可由日志重建。
- **InboxItem**：注意力收件箱条目（审批/提问/阻塞/完成/失败），排序由宿主计算，见 §6.3。
- **runtime_session**：外部 agent 的会话引用 `{runtime_id, native_session_ref, resume_argv, cwd, workspace_key}`，见 §3.3 `agent_runtime`。
- **工作区标识**：`workspaceKey`（身份/隔离/持久化）与 `workspacePath`（执行 cwd）显式分离；远程执行（SSH/WSL/容器）必须携带 workspaceKey，连接复用不等于身份合并。

---

## 3. 架构约束（硬性）

### 3.1 客户端

- 技术栈：Tauri 2 + Rust 核心 + 前端。前端只负责视图与交互，经 Tauri command 与 Rust 核心通信。
- Rust 核心承担：**执行流水线**（§3.2）、本地文件系统、终端/进程管理、沙箱执行、MCP 客户端、权限授予。权限采用**两层模型**：Tauri ACL（构建期、窗口/WebView 级粗门禁）+ Rust Capability Gateway（运行时细粒度授权）。所有 app 自定义 command 必须在 `build.rs` 的 `AppManifest::commands` 登记，否则默认对所有窗口开放；第三方 UI 插件只经 `plugin_call` / `plugin_subscribe` 网关，不直接拿 Tauri 命令。
- 页面布局：主视图 + 伙伴侧栏 + 子代理状态面板 + **注意力收件箱列**（可折叠，见 §6.3）。
- 前端本身是可替换插件：UI 只经 slot 贡献点注册（类型化 slot，cardinality × scope，禁止跨插件 import 组件），核心不硬编码组件。
- 会话权威状态只在 Rust 核心；前端与 Web 端均为只读投影（snapshot/delta + gen/rev），UI 只经协议提交意图，不直接写会话状态。

### 3.2 核心极小 + 执行流水线（dsh 借鉴）

核心只保留：会话生命周期、会话日志、事件总线、插件加载器、贡献点注册表、**工具执行流水线**。

**流水线是安全底线，固定在核心，插件只能挂环节不能另开通道：**

```
tools/pre-execute（hooks/权限/沙箱判定）
  → 单调 guards（不可重排的否决）
  → ctx.approval（§6）
  → tools/execute（超时/重试/指标环绕）
  → 工具体实现
  → fs/write-intent|edit-intent 门
  → tools/post-execute（格式化/校验）
  → tools/result（不可变终值观察，写入日志）
```

- 事件总线采用五派发模式：`emit`（观察）/`waterfall`（环绕中间件，必须调 next()）/`parallel`/`serial`/`bail`。派发模式写进事件契约并由代码生成器校验。
- 事件三域模型：**session events**（持久事实，进日志）、**agent events**（实时观察/拦截）、**capability events**（接缝挂载，不 import loop）。
- 原则：拦截与策略走事件，直接能力调用走服务方法。
- **观察契约**：工具结果统一为 `{status: ok|error|truncated|empty, code, summary, body, truncated, artifact_refs}`，由宿主按 Profile 模板渲染为观察文本；插件只产出 body，不得自拼角色消息（保证审批/沙箱能统一插入）。

### 3.3 插件系统

- 以下全部作为插件实现：模型适配器、工具注册表、Agent Loop、审批策略、沙箱后端、前端视图、Web 服务端、MCP 服务器接入。
- 贡献点（Contribution Points）至少包含：`tool_registry`、`agent_loop`、`ui_panel`、`approval_policy`、`sandbox_backend`、`web_endpoint`、`engine_profile`、`mcp_server`、`agent_runtime`。
- Loop 与 Agent 分包：核心只有 `Agent` 接口 + 注册表 + 事件词汇；默认 loop 经 `setFactory()` 注册。扩展插件只依赖契约包，不依赖具体 loop。
- 插件加载与卸载必须可逆：注册即 effect，卸载自动回卷（prompt 段、工具 schema、监听器、UI slot 全部回收）。
- 插件能力分两类（OpenCode 借鉴）：`transform` 修改状态化域（工具注册表 / Engine Profile / provider / skill），`hook` 拦截运行时（session / tool / permission）。**敏感 hook（approval 判定、tools/pre-execute）只能收紧不能放宽**；hook 不得改写未在清单声明的贡献点。
- 拒绝"插件即任意可执行脚本"模型（Crush 反例）：插件代码即使声明 `skip_permission` 也必须经过 §3.2 流水线与 §3.4 信任模型；配置保持声明式，需要脚本化的能力放插件/工具层并走沙箱与审批。
- **清单双层**（ZCode 借鉴）：
  1. 组件层 `plugin.json`：声明式资源（工具目录、skills、commands、hooks、mcpServers、ui slots、userConfig），未知顶层键原样保留（前向兼容），权限申报仅作展示与审计依据。
  2. 扩展层 `extension` 键：`{engines: {witcode: "^x.y.z"}, main, activationEvents, grants, contributes}`。两步校验：先只读 engines（区分 invalid / incompatible），兼容后 strict 全量校验；每个声明的 command/view 自动推导激活事件。
- 能力接线走代码注册 `apply(ctx)`；跨进程/跨边界访问只经**能力表**：每行 `{id, kind: call|subscribe, input schema, output schema, backend, grant}`，网关固定流水线"查表→校验→授权→审计→分派"，不为单个能力加方法（加方法即绕过网关）。
- 授权档位链：`sessions.read ⊂ sessions.write ⊂ sessions.fullAccess`（notifications 等独立档）；`consentRevision` 控制档位语义变宽时的重新确认；安装后激活前有 pending/declined 流程；审计 jsonl 不写正文、路径与提示词原文。
- 工作区目录插件走 `workspaceTrust: pending|trusted`（按声明摘要 declarationDigest 绑定），pending 时不解析任何组件。
- 索引源：JSON 索引 URL，schema 以 dsh Plugin Market index format 1 为模板（单 JSON 文件、npm/git 双安装源、git 必须 pin 40 位 commit、`engines.witcode` 兼容性 range、本地化元数据、registry 白名单防回落），并分离"商店展示元数据 vs 清单功能定义"（模板与字段说明见 research/dsh.md §2.5）。
- **MCP 三层拆分（协议族调研）**：
  1. MCP transport/client 是核心能力（stdio / Streamable HTTP / dual-era 探测 / OAuth），不可被插件替换；
  2. `mcp_server` 贡献点只承载声明 `{id, transport, command|url, env, allowed_tools, declaration_digest}`，安装时逐项批准，配置变更回 pending；
  3. `tools/list` 投影进 `tool_registry`（只读投影，不产生新权限），注册名 `mcp:<serverId>:<rawToolName>`，`serverId` 由宿主分配（不用 `serverInfo.name`）；命名冲突拒绝整批并写日志，不静默改名。
- MCP 工具的风险元数据（`risk_level` / `side_effect_scope` / `always_ask`）由宿主赋值；MCP `annotations` 只作展示，绝不映射为只读或降低审批。stdio server 启动必须走 §3.2 流水线（argv 声明 + 沙箱 + 审批），插件不得在加载时静默 spawn。
- MCP server 的 env 只存键名与来源，不存明文值；凭据从 OS keyring 解析；可选组织级安装白名单（Goose `GOOSE_ALLOWLIST` 借鉴），白名单外 server 需人工批准。
- 支持的 MCP 修订版本显式配置（当前 2026-07-28，兼容 legacy `initialize` 探测），日志记录实际协商版本；不实现已废弃的 sampling/roots。
- **不为 UI 插件提供 fs/terminal 代理方法**（ACP v2 教训）：需要文件/命令能力的插件必须贡献 MCP server 或走核心工具，避免双执行路径。
- **`agent_runtime` 贡献点（Alma/herdr 借鉴）**：声明式描述符（纯数据，不含可执行代码）：
  ```ts
  interface AgentRuntimeDescriptor {
    id: string                       // 'claude-code' | 'codex' | 'pi' | ...
    detect: { process_names: string[]; env_hint?: string }
    launch: { argv: string[]; cwd: 'workspace' }
    resume: { kind: 'id' | 'path'; argv_template: string[] } | null
    state_sources: ('hook' | 'osc' | 'screen' | 'process')[]   // 有序，前者优先
    screen_manifest?: { version: string; rules: ScreenRule[]; signature?: string }
    transcript?: { adapter_id: string; format: 'jsonl'; locate: 'session_path' | 'derived' }  // 只读
    capabilities: { can_prompt: boolean; can_approve: boolean; can_resume: boolean; can_stream_transcript: boolean }
  }
  ```
  安装时逐项批准；hook 安装器（写 `~/.claude/settings.json` 等）属于可执行动作，必须走流水线 + 审批 + 展示 diff，禁止静默写入。
- **运行时状态仲裁（硬规则）**：`hook/osc` 上报 > `screen`；可见审批框可把非 blocked 提升为 blocked；transcript viewer/picker 不更新状态；无命中时已知 agent 回退 `idle` 并标注 fallback，未知为 `unknown`；**`idle/unknown` 绝不等于可向 pane 输入**；每次状态变更写 `runtime/state-changed {from,to,source,rule_id,evidence}`，支持 explain。
- MCP `tools/list` 投影时读取 `_meta["witcode/outputSafetyMode"]` → 映射到工具的 `output_safety`；无法识别时默认 `exact`；`annotations` 仍不映射权限。

### 3.4 信任模型（分期）

- **M0–M3（MVP）**：第三方插件进程内受信运行 + 安装时审批（构建脚本、入口清单、声明权限逐项确认）。签名作为索引层标签（official/verified），不作安全机制。
- 诚实声明照抄 ZCode：同进程插件间的授权与审计"用于归因与防误用，不防恶意插件"；真正的边界是能力表 + 用户授权，后续用沙箱/独立进程补强。
- **扩展策略只能收紧**：插件/扩展贡献的审批规则只允许 `deny`/`ask`，不允许 `allow` 或 yolo；安装期做内容摘要 consent + 本地 HMAC 完整性校验（防本机篡改，不等于发布者签名）。
- 内置 Profile 与第三方 Profile 扩展必须分级：内置为受信 tier，第三方扩展策略固定在低 tier 且其 allow 规则整体丢弃。
- **M6（后续）**：未签名社区插件放入独立进程（Rust host + IPC），或 WASM 化贡献点接口，按信任等级分配沙箱强度。
- 无论哪个阶段：插件不能绕过 §3.2 流水线直接触碰 fs/shell。

### 3.5 Web 端

- Web 端是协议驱动插件，消费 `ctx.agents` / `ctx.sessions`，不拥有会话逻辑。
- UI 必须标注命令实际执行位置（服务端/本地/SSH/容器）。MVP 只读审阅；执行隔离按 §7。

---

## 4. （预留：会话模型与日志——见 §9）

---

## 5. 换脑子 / Engine Profile

### 5.1 数据契约（修订）

```ts
interface EngineProfile {
  id: string
  display_name: string
  tags: string[]
  description: string
  source: 'built-in' | 'project' | 'user' | 'plugin'   // 四级来源；解析失败产出结构化 diagnostics 而非崩溃
  system_prompt_segments: PromptSegment[]
  tool_declarations: ToolDeclaration[]
  tools?: string[]              // 白名单
  disallowed_tools?: string[]   // 黑名单（denylist 优先于 allowlist）
  skills?: string[]
  mcp_servers?: string[]
  loop_policy: LoopPolicy
  approval_policy: ApprovalPolicy               // §6.1
  permission_mode?: PermissionMode              // §6.1；项目级剥离提权值，插件级 restrict-only
  max_turns?: number
  memory_policy?: MemoryPolicy       // 见 §10.7；旧字段 memory_scope 保留兼容
  model_selection?: ModelRef
  persona: Record<string, unknown>              // 归 system_prompt_segments 注册
}

interface PromptSegment {
  id: string
  priority: number
  content: string
  source: string
  source_digest: string                      // 审计：规则正文摘要
  activation: 'always' | 'file_glob' | 'description' | 'manual'  // Cursor/Kiro 四类激活方式
  precedence: number                         // Team/Project/User 或 Workspace/Global
  enforced?: boolean                         // 组织强制规则，用户不可关闭
  injection_target: 'system' | 'meta_user'   // 稳定体进 system；环境/项目公告走 user 侧附件
  cache_hint: 'stable' | 'dynamic'           // 直接映射 prompt cache 策略
  when?: ConditionExpr
}

interface LoopPolicy {
  max_rounds: number | 'infinite'   // codex 风格用 'infinite'，安全性由 auto-compact + 预算护栏保证
  termination: TerminationPolicy    // 条件树 + hard_guards（纯数据，可序列化）
  retry_policy: RetryPolicy
  pending_input_delivery: 'step_boundary'  // 固定语义：tool batch 结束后的合法轮次边界
  loop_guard?: { repeat_tool_limit: number; repeat_content_limit: number; review_after_rounds: number }
}

interface RetryPolicy {
  by_error_class: { format: number; blocked_action: number; syntax: number; timeout: number; api: number }
  max_requeries: number
  reflection_template?: string
  on_exhausted: 'abort' | 'autosubmit' | 'handoff'
  max_consecutive_timeouts: number
  total_wall_clock_ms?: number
  max_cost_usd?: number
}

interface TerminationPolicy {
  root: TerminationNode
  evaluate_on: 'after_tool_batch' | 'after_round'
  reset_on: 'run_start' | 'resume'
  hard_guards: { max_rounds: number; max_tokens: number; max_cost_usd: number; max_wall_clock_ms: number }
}

type TerminationLeaf =
  | { kind: 'max_rounds'; limit: number }
  | { kind: 'token_budget'; limit: number; scope: 'session' | 'agent' | 'subtree' }
  | { kind: 'cost_budget'; limit_usd: number }
  | { kind: 'wall_clock'; limit_ms: number }
  | { kind: 'handoff'; target: string }
  | { kind: 'external'; signal_id: string }
  | { kind: 'no_progress'; rounds: number; detector: 'artifact_digest' | 'step_repeat' }
  | { kind: 'no_tool_calls' }
  | { kind: 'submit_signal'; signal: string }

type TerminationNode = { op: 'any' | 'all' | 'not'; children: TerminationNode[] } | TerminationLeaf

// 段级条件表达式：纯数据、可求值、可审计（不执行任意代码）
type ConditionExpr =
  | { op: 'eq' | 'neq' | 'in' | 'contains'; field: string; value: unknown }
  | { op: 'and' | 'or'; children: ConditionExpr[] }
  | { op: 'not'; child: ConditionExpr }
```

- 每轮评估全部叶子（不短路）以收集证据；条件一次性，触发后 reset；`reset_on:'resume'` 供恢复后重新计轮。
- 停止输出结构化 `StopReason { kind, path, evidence, stop_message, graceful }`；超预算/超轮次走**优雅收尾**（只读 + 输出总结），不抛异常。
- 禁用字符串表达式作为终止逻辑；叶子条件必须可序列化，跨进程恢复不丢。
- 所有循环默认必须有 finite `max_rounds`；只有 Profile 显式声明 `'infinite'` 才放开。死循环检测：同一工具重复 5 次 / 内容重复 10 次预警，30 轮后强制复核。
- 规则选择可审计：每次组装写 `context/rules-selected`（选中哪些 segment、激活原因、被哪些高优先级覆盖）；规则属于上下文层，**绝不能 allow 工具或绕过审批**；文件引用保持指针语义，不内联正文。
- 项目记忆分层注入：全局+用户层进 system，扩展+项目记忆进首条 user 消息，目录记忆 JIT 追加；**未信任工作区不注入项目记忆**。
- 格式/解析失败按**连续失败**计数，成功编辑后重置；`on_exhausted` 三选：abort / autosubmit / handoff。
- **Profile 挂载期静态校验**：终止工具存在且 `terminating=true`；parser 支持的 channel 覆盖所有声明；参数占位符与 signature 一致；`parse_contract_version` 与宿主兼容；编辑格式变化时摘要旧历史或标记下一轮重述格式；校验失败拒绝挂载。

### 5.2 内置 Profile

至少三种适配：zcode 风格、dsh 风格、codex 风格。按其公开工具语义适配，不逐字复制提示词。每个 Profile 的 `system_prompt_segments` 正交拆为：**模型模板 / 环境事实 / 项目约定 / 权限说明（由 approval_policy × sandbox_mode 矩阵生成）/ 工具准则**，各段可单独开关替换。

- **codex 风格**：`exec_command`（PTY，可续接 session_id）+ `write_stdin` + `apply_patch`（freeform V4A 补丁）+ `update_plan` + `view_image` + `request_permissions`；loop 无轮次上限，靠 auto-compact 保安全；终止条件 = 模型不再发 tool call / 用户取消 / 审批 abort / 致命错误。完整字段草案见 research/codex.md §5。
- **zcode 风格**：见 research/zcode.md §6.1（AgentProfile 字段集 + ContextBuilder 分段 + 风险元数据工具）。
- **dsh 风格**：见 research/dsh.md §4（默认 loop driver + 执行流水线 + approval 闭集）。
- Profile 库的每个条目必须附"工具语义适配说明"，明确与来源框架的差异（不复制提示词原文）。
- 编辑工具语义（OpenCode/Crush 借鉴，作为默认行为而非可选插件）：
  - `edit` 分层匹配：精确 → 排版归一（引号/破折号/空白）→ 行尾空白；miss 时返回最接近行与"newString 已存在"提示；返回 `corrected` 标志要求模型复核。
  - **读前写/改**：本会话必须读过目标文件且文件 mtime 不晚于 lastRead，否则拒绝并要求重读。
  - 写入统一走文件变更流水线：BOM 保留、formatter、文件锁、外部目录审批、diff 预览、写后诊断。
  - `patch`（多文件/结构化）与 `edit`（精确小改）共存，`edit` 失败不自动降级为大范围重写。
- **角色绑定**（Aider 借鉴）：Profile 可声明 `roles: {main, weak, editor}`（各自 model + 工具子集）；architect 模式 = main 只读 + editor 写，editor 不共享历史、只接收方案全文；roles 与故障接力（§12）是两回事，不复用同一字段；architect 的自动接受仍受 `approval_policy` 约束。
- **按模型族选择工具格式**（Cline 借鉴）：同一能力可声明多种实现格式（search-replace `editor` / `patch` / whole-file），Profile 按模型族选择；system prompt 的 mode tag 写明当前模式、工具格式与审批策略，避免模型用错工具。

### 5.3 切换原子性（保留 v1 硬约束，补充实现细节）

- 执行中不可切换；切换请求入队。
- 生效点：下一个 user message 发出前的 system prompt 组装时刻；组装前先将 `profile/switched` 事件写入日志。
- **组装语义（ZCode 借鉴）**：切换 = 替换稳定体（内置 identity / 自定义 prompt / 特殊 actor 三选一互斥，同现直接抛错，不静默二选一）+ 决定动态段开关 + 环境公告照发；自定义 prompt 的语义是替换稳定体而非追加。工具 schema 由 `tool_declarations` 重新公告（走 model request 的 tools 字段，不镜像进 system prompt）。
- 已产生历史原样保留，不重写。
- 伙伴咨询进行中不切换该次咨询所用 Profile（该次用旧 Profile 完成）。
- 运行中的子代理**保持其 spawn 时的 Profile 快照**，不回切、不跟随切换；主代理在切换后派发的新子代理用新 Profile。
- 切换失败（Profile 校验不过）回滚到旧 Profile 并写 `profile/switch-failed` 事件。
- 切换发起权归用户/宿主，**Agent 不得自行发起**；前端以 config-option 形状只读展示（`{configId:'profile', currentValue, options[]}`），只提交 intent。

### 5.4 任务模板与工作流变体

- Profile 可附可选 `task_template`（Goose Recipes 借鉴）：参数化任务包 `{id, parameters_schema, body, mcp_refs, max_turns, resumable}`；file 类型参数不得设默认值，模板路径禁止穿越出根目录；子模板不嵌套或限制深度（与 §8 子代理深度共用上限）。
- Profile 可声明 `workflow: 'direct' | 'spec'`：
  - `spec`：requirements → design → tasks 三阶段，每阶段有审批门禁（流程状态机，不是工具权限）；
  - bugfix spec 强制三段：Current Behavior（缺陷）/ Expected Behavior（正确）/ Unchanged Behavior（回归防护），把"不能变的行为"写成可测试不变量；
  - 任务按依赖图分波执行（与 §8.4 调度共用）；Quick Spec 跳过门禁但产出同样三件套。
- 协作模式/权限模式枚举由核心唯一定义，各 surface 不得自定义第二套语义（Continue/Cursor 多端漂移教训）。
- Skills 激活（OpenHands AgentSkills 借鉴）：`always` / `keyword` / `path-triggered` / `progressive-disclosure`；按需注入（可进 tool result 而非 system prompt），每会话一次，零基线成本。

---

## 6. 审批契约（新增，dsh 借鉴）

### 6.1 ApprovalPolicy

```ts
type ApprovalPolicy = {
  mode: 'untrusted' | 'on-request' | 'granular' | 'never'   // 'ask' 为 on-request 别名；默认 on-request
  granular?: {                                              // granular 模式：false = 自动拒绝而非弹窗
    sandbox_approval: boolean; rules: boolean; skill_approval: boolean
    request_permissions: boolean; mcp_elicitations: boolean
  }
  exec_rules?: ExecRule[]        // 命令模式 → allow | prompt | prompt_user（下发前静态规则）
  capability_rules?: CapabilityRule[]  // 能力制规则（Kiro 借鉴）
  guardian_review?: boolean      // 高风险动作二次审查（独立审查层）
}
type ExecRule = { pattern: string; decision: 'allow' | 'prompt' | 'prompt_user'; tier?: number; priority?: number }  // prompt 映射为 ask
type Capability = 'fs_read' | 'fs_write' | 'shell' | 'mcp' | 'web' | 'subagent' | 'skill' | 'network' | 'memory'
interface CapabilityRule {
  capability: Capability
  match?: string; exclude?: string       // glob；exclude 表达"除 X 外"
  effect: 'deny' | 'ask' | 'allow'
  tier?: number; priority?: number       // 见规则分层求值
}
type PermissionMode = 'default' | 'guarded' | 'plan' | 'accept-edits' | 'auto' | 'yolo' | 'bypass'

interface ToolDeclaration {
  name: string
  description: string
  channel: 'text' | 'function_call' | 'command'     // 模型输出通道（Aider/SWE-agent 借鉴）
  signature: string
  args?: { name: string; format?: string; required?: boolean }[]
  parser_ref: string             // 版本化实现槽；宿主保留实现，Profile 只引用
  normalizer_ref: string
  error_codes?: { code: string; retryable: boolean; template: string }[]
  terminating?: boolean          // submit/exit/forfeit 类；必须无副作用、幂等
  requires?: { shell?: string; os?: string; runtime?: string }
  input_schema: JsonSchema
  side_effect_scope: SideEffectScope   // none|workspace|git|network|system|session|userInteraction
  risk_level: 'low' | 'medium' | 'high' | 'critical'
  read_only?: boolean
  destructive?: boolean
  always_ask?: boolean                 // 结构化不可豁免标记：hook/规则的 allow 不能抹掉
  allowed_in_plan_mode?: boolean
  deferred?: boolean                   // 大工具集按需加载 schema（ToolSearch）
  output_safety?: 'exact' | 'compact' | 'passthrough'   // 默认 exact；见 §10.3
}

interface ApprovalRequest {
  agent_id: string
  correlation_id: string    // 请求/响应配对
  subject: { type: 'tool_call'; call_id: string; args_hash: string }
         | { type: 'command'; argv: string[]; cwd: string; call_id?: string }
  reason: string            // 审计文本
  signal: AbortSignal       // abort 即撤回 → cancelled
}
type ApprovalOutcome = 'allowed-once' | 'rejected' | 'cancelled' | 'unavailable'
type ApprovalDecision =
  | { kind: 'approved' }
  | { kind: 'approved_for_session' }                        // 本会话后续同类请求免问
  | { kind: 'approved_execpolicy_amendment'; rule: ExecRule } // 批准并沉淀为规则（codex 借鉴）
  | { kind: 'denied'; rejection: string }                   // 拒绝理由回灌模型
  | { kind: 'abort' }
```

- **闭集、fail-closed**：只有 `allowed-once` 放行；answerer 缺失/抛错/返回不合规值一律 `unavailable`；插件 answerer 返回非闭集值 → `unavailable` 并记 `approval/invalid-answer`，未知绝不视为批准。answerer 返回 `ApprovalDecision`，由服务映射：`approved→allowed-once`、`denied→rejected`、`abort/cancelled→cancelled`，其余→`unavailable`。
- **参数完整性**：流式工具参数只用于展示，参数完整后才可弹审批；审批以 `call_id + args_hash` 绑定，审批后参数变化则审批失效（重新询问）。
- **cancelled 与 rejected 分离**：`cancelled`（弹窗关闭/超时/连接断，未决）与 `rejected`（明确拒绝，带理由回灌模型）在文案与日志上区分；取消后不得继续操作。
- **策略先行**：`never` 在 waterfall 派发之前确定性返回 `rejected`，后注册的 answerer 无法绕过。
- **求值顺序（Claude Code 借鉴，宿主固定）**：hooks → deny 规则 → ask 规则 → 权限模式 → allow 规则 → answerer waterfall。hook 的 allow 不能跳过 deny/ask 规则；hook 超时/exit 2 默认阻断；deny 规则在 bypass 模式下仍生效，ask 规则在 bypass 下仍询问；`dontAsk` 直接拒绝而不进 answerer。
- **任何模式都不自动批准清单（硬编码）**：显式 ask 规则、需交互工具（AskUserQuestion 类）、关键路径删除、跨会话消息保护、越界读写开关；bypass 只能启动时显式开启，不能从配置内静默设置。
- **Plan 模式用相位工具控制**（Claude Code 借鉴）：`enter_plan_mode` / `exit_plan_mode` 切换相位，工具集保持不变以保 prompt cache；宿主阻断非只读调用，直到计划批准。
- **规则所有权在核心**：`approved_for_session` / `approved_execpolicy_amendment` 由核心生成并写日志，Agent 只能看到结果；不采用 ACP 的"被审批方定义 allow_always 作用域"。
- **偏序与跨作用域（Kiro 借鉴）**：`deny > always_ask > ask > allow`；跨 scope（组织/用户/工作区/会话）不做"后者覆盖前者"，而是**最严格者胜**；工作区规则存仓库外（或签名绑定），仓库不能自授权。
- **规则分层求值（Gemini CLI 借鉴）**：规则带 `tier`（admin 5 > team 4 > user 3 > workspace 2 > session 1）；同一 scope 内按 tier 降序、层内按优先级降序**首条命中**；`deny` 全局优先，任何 allow 不能覆盖。
- **审批载荷**：`ApprovalRequest` 带 `correlation_id`（请求/响应配对），UI 按工具类型展示判别联合详情（命令/编辑/删除/浏览器/MCP/…）。
- **shell 解析 fail-closed**：复合命令按 `;` `&&` `||` `|` 拆段逐段评估；无法充分解析 → 阻止并要求模型改写，不"解析不了就弹窗放行"。
- **会话级授权绑定具体资源**：shell 的 `approved_for_session` 必须绑定命令/程序（不是仅工作目录）；项目级沉淀只能走显式 `approved_execpolicy_amendment`。
- **命令结构化分类（Crush AST 思路）**：argv/token 级匹配只读命令，flag/operand 白名单，危险参数（安装类、`-exec`、重定向、`--to-command`）一律不放行；分类器只作为 answerer/guard，不替代 deny；跨 shell 方言（bash/PowerShell/cmd）按实际执行 shell 解析。
- **headless**：`ask` 确定性映射为 `rejected`（无交互通道）。
- **记住的作用域**：`approved_for_session` 默认仅当前会话；跨会话记住必须显式选择作用域（工作区/用户）并二次确认，禁止全局默认记住（避免跨项目污染，Goose/Continue 教训）。
- **受保护路径**：`.git/**`、`.vscode/**`、AGENTS.md、规则目录、审批配置与插件配置本身默认询问/拒绝；任何 scope 的 allow 不能覆盖；**写审批/规则配置本身永远拒绝**（硬不变量）。
- **参数级动态策略只能收紧**（Continue 借鉴）：动态检查器只能在基线结果上把 allow 收紧为 ask/deny，不能反向放宽。
- **拒绝文案**固定包含"已拒绝，不要重试"（Goose/Continue 经验），避免模型反复尝试同一动作；编辑类工具还必须明确"文件未修改"。
- **live-guard（Cline 借鉴）**：核心不缓存 UI 的 allow/deny；每次审批请求读取当前策略快照，用户中途改设置不必重建会话。
- **拒绝不计入 mistake limit**：审批拒绝是正常用户交互，错误计数器必须排除；连续拒绝不得触发"mistake limit"终止。
- **会话清理时 settle**：session teardown / task switch 必须显式 `cancelled` 所有 pending 审批，不留下永不返回的请求。
- **amendment 粒度**：exact command / subcommand / base command / entire tool 四档；持久化 scope 至少支持 session / workspace / user。
- **审批沉淀（codex 借鉴）**：批准决定可写成 execpolicy 规则（`approved_execpolicy_amendment`），命令模式 → allow/prompt/prompt_user，越用弹窗越少；规则变更写日志 `approval/rule-added`，可审计可撤销。
- **granular 模式**：按类别开关（sandbox_approval / rules / skill_approval / request_permissions / mcp_elicitations），关闭的类别自动拒绝而非弹窗。
- **Guardian 二次审查**：高风险动作可启用独立审查层（`guardian_review`），审查结论作为 answerer 之一参与 waterfall，不替代人类通道。
- **风险分析器未知即询问**：SecurityAnalyzer / guardian 的 `UNKNOWN` 结论必须映射为 `ask`，不得按 allow；工具执行只能经流水线（绕过流水线直接 `execute_tool()` 是反例）。
- **记忆写入永不自动批准**：`memory_write` / 自动抽取默认 `ask`（可配 `auto_extract:'off'`）；任何 allow 规则不能静默放行记忆写入；Incognito 线程零读写（§10.7）。
- **idle/unknown 不是授权**（herdr 教训）：agent 空闲或状态未知绝不等于可以代替用户做决定；向外部 pane 发送文本按 shell 能力审批（§3.3/§7）。
- 策略是日志数据（`approval/policy` 事件，可回放重建），不是代码开关；唯一写路径 `setApprovalPolicy`。
- Answerer waterfall：UI 人类通道、伙伴通道（§6.2）、自动化桥各挂一只 answerer；第一个返回者占有决策槽。
- **不可豁免确认**：`always_ask` 作为结构化标记随审批结果下传，任何 hook/插件 allow 覆盖都无法抹掉（靠标记而非 ruleId 字符串匹配）。
- **拒绝文案**：对模型写成"已请求、未授予"，禁止写成"没有审批客户端"——后者会被模型当作环境故障反复重试。
- **回合相位**：审批等待是 loop 的一等相位（`awaiting_permission`），不是工具执行的旁路。
- 审计对：每次询问追加 `approval/asked`，结论后追加 `approval/decided`（log-only，不进模型转录）；审计写入失败则请求 reject。
- 策略变化对模型可见：经 runtime-context 快照注入。

### 6.2 伙伴与审批的关系（v1 未定义）

- 伙伴可注册为 answerer，但其输出是**建议**：`allowed-once` 语义映射为 `verdict=approve + 可执行`；`conditional` 需附条件文本，由主代理确认。
- 伙伴 `reject` 在 `ask` 策略下呈现给人类裁决，不直接否决；在用户配置“伙伴托管”时可直接 `rejected`。
- 伙伴超时/不可用 → 落到下一个 answerer（人类通道兜底）。

### 6.3 注意力与收件箱（新增，Alma/herdr 借鉴）

```ts
interface InboxItem {
  item_id: string
  kind: 'approval' | 'question' | 'blocked' | 'done' | 'failed'
  agent_id: string; session_id: string; workspace_key?: string
  priority: 4 | 3 | 2 | 1 | 0      // blocked=4 > unseen done=3 > working=2 > seen idle=1 > unknown=0；宿主计算
  state_change_seq: number
  unread: boolean                   // per-client，由客户端上报 seen，不写会话状态
  muted: boolean                    // 继承 workspace/tab mute
  payload: ApprovalRequest | QuestionPayload | RunResult
  actions: ActionDescriptor[]       // approve/deny/answer/queue，绑定 args_hash
}
```

- 排序只在服务端计算，客户端不得自行重排；`inbox` 事件族 `inbox/item-added|updated|removed` + `snapshot.inbox`。
- 通知前置条件 = `blocked` 或 `done`，且状态在 `notify_debounce_ms`（默认 1500）内未变；`done` 需 `completion_seq` 稳定 ≥ 2.5s 才提示（假完成教训）。
- mute 作用域 workspace/tab/session，持久化，不影响状态与 rollup。
- **不做跨风险等级的 Approve All**；仅允许同一 `tool + args_hash 前缀 + risk_level=low` 的批量，且逐条可撤销。
- 子代理的 `waiting_approval` / `waiting_input` 必须映射成 InboxItem，与主代理共享同一排序。
- 审批等待期间用户发的聊天消息进入排队（§5.1 `pending_input_delivery`），既不能写进审批对话框，也不能代替 `approved/rejected` 决议。

---

## 7. 沙箱契约（新增，dsh 借鉴）

- 双服务拆分：`ctx.sandboxPolicy`（策略解析：部署默认、工作区根、会话级授权、per-call 策略段）与 `ctx.sandbox`（执行 provider）。
- 原语：`confine(argv, policy, signal) -> ConfinedArgv { argv, enforcement: 'full'|'partial', denial_signatures[], runner_failure_rules[] }`。
- 策略逐次携带，不固化在 provider：`{ mode: 'read-only'|'workspace-write'|'danger-full-access', workspace_root, additional_writable_roots?, session_id? }`。
- `danger-full-access` 时直接 spawn 原 argv，不调 sandbox。
- 禁止静默穿透：无可用后端 → `SandboxUnavailableError`，fail closed。
- 提权重试 = 用更宽策略的新调用。
- provider 可换：本地（Linux bwrap/Landlock、macOS Seatbelt、Windows 受限令牌）、SSH、容器（各平台实现要点与限制见 research/tauri-sandbox.md §B）。
- `SandboxProviderCapabilities`：`{ read_isolation, write_isolation, network_isolation, requires_admin_setup, enforcement }`；能力不满足策略时 fail-closed，并返回 `degraded_reasons`。
- 网络策略显式 `network: inherit|deny|allow`；**禁止用代理环境变量冒充网络隔离**。
- ACL/受限令牌等持久副作用必须记录并可清理；elevated 安装需显式 UAC、签名、可卸载。
- **Windows MVP**：受限令牌（WRITE_RESTRICTED）+ 每工作区 capability SID ACL，支持 read-only（普通路径禁写）与 workspace-write；读隔离/网络隔离仅 elevated/WSL2 可用；reparse point/junction 必须 canonicalize 防护；不满足策略时 fail-closed，不静默降级。
- workspace/后端类型必须声明隔离能力（`SandboxProviderCapabilities`）；LocalWorkspace 类（宿主 shell）不得对外宣称沙箱，只能以 `enforcement:'partial'` + 降级理由呈现。
- **外部 agent 的 PTY 不是沙箱**：`agent_runtime` 的 ProviderCapabilities 必须如实标注 `enforcement:'partial'`；向 pane 发送文本 = shell 级能力，按 `Capability='shell'` 审批；Web 端只读 MVP 禁止发送。

---

## 8. 子代理系统

### 8.1 形态与通信

- 进程内子执行上下文，独立 query loop；工作区共享；不召集伙伴、不切换 Profile。
- 寻址：`agent_id`（spawn 时分配）+ `name`（人类可读，会话内唯一）。
- MVP 只做父子双向；子代理间点对点由主代理中转。

### 8.2 生命周期

- `spawn_subagent(name, task, side_effect_declaration, profile_snapshot_ref, depends_on?) -> { agent_id, generation }`
- 主代理可 `kill(agent_id, cause)`；子代理可 `finish(result)` 或异常终止。
- 状态机：`pending → running → (idle ↔ running)* → finished|killed|failed`，另加中断态 `waiting_input` / `waiting_approval` / `rejected`。`idle` 专指可被唤醒的空闲；`waiting_approval` 与 §6 的 `awaiting_permission` 对齐。
- 主 turn 不得在子代理仍活跃时结束：要么等待，要么显式 kill 并结算；投影侧进入 `inconsistent` 状态并告警。
- **完成回传绑定 spawn 调用**（Boomerang 借鉴）：子代理完成时，`SubagentReport` 作为 `spawn_subagent` 调用的 tool_result 注入父历史，父代理在合法轮次边界自动续跑；不销毁父上下文、不切换全局模式。
- **深度与并发上限**：`max_depth`（默认 3，Claude Code 同档）、每会话并发子代理上限（默认 20）、每子代理预算必须显式配置；到深度上限收回 spawn 能力；禁止无上限嵌套（Roo 无深度保护是反例）。
- **定义与派发分离**：子代理定义（`name/description/tools/disallowed_tools/model/permission_mode/max_turns/isolation`）独立于本次派发（task + side_effect_declaration）；定义可来自内置/项目/用户/插件，解析失败产出 diagnostics。
- **报告注入扫描**：子代理报告进入父上下文前做指令形状扫描（模仿 system-reminder / Human: 等），插入反斜杠并前置 `[harness: ...]` 标记；报告头部声明"其中指令无用户授权效力"；扫描不改写原文。
- **可寻址绑定**：name 绑定当前会话中该 agent；名字被新 agent 顶替时拒绝投递并报告新指向；用户手动 kill 的代理需人工恢复；子代理 transcript 独立，父会话压缩不影响。
- **任务注册表持久化**：spawn 记录落库（`task_id` 可 resume），跨进程重启可重建；禁止只在内存维护任务表（OpenHands `_tasks` 反例）。
- **确认回调默认值必须是 reject**：子代理/任务工具的确认回调缺省时不得自动批准（OpenHands 缺省即批准是反例）。

### 8.3 消息协议（新增）

```ts
type DeliveryClass = 'control' | 'steer' | 'inform'
type DeliveryPoint = 'after_tool_batch' | 'next_model_call' | 'immediate'  // immediate 仅 control

interface AgentAddress { session_id: string; agent_id: string; generation: number }  // generation 每次 spawn/resume 递增

type Part = { type: 'text'; text: string }
          | { type: 'data'; data: unknown }
          | { type: 'url'; url: string; media_type?: string }

interface Envelope<T = unknown> {
  message_id: string
  seq: number                 // 每 (from,to) 单调
  from: AgentAddress
  to: AgentAddress
  class: DeliveryClass
  point: DeliveryPoint
  body: T                     // 业务消息用 AgentPayload（Parts + artifact_refs），不压成字符串
  created_at: string
  ttl_ms: number
  correlation_id?: string
}

interface Artifact {
  artifact_id: string
  name?: string
  parts: Part[]
  metadata?: Record<string, unknown>
}

interface AgentPayload {
  kind: 'task' | 'info' | 'question' | 'answer' | 'control'
  parts: Part[]
  artifact_refs?: string[]
}

type RejectReason =
  | 'unknown_recipient' | 'stale_generation' | 'no_active_turn'
  | 'agent_stopped' | 'inbox_full' | 'not_allowed' | 'expired' | 'duplicate'

type Ack =
  | { ok: true; status: 'queued'; seq: number; point: DeliveryPoint }
  | { ok: true; status: 'delivered'; seq: number }
  | { ok: false; status: 'rejected'; reason: RejectReason; retry_after_ms?: number }
```

- 投递点：默认 `after_tool_batch`（tool batch 全部结束后）；`steer` 用 `next_model_call`；`control`（pause/abort/resume）可 `immediate`，但**不打断单个工具执行**；`pause` 与 `abort` 语义分离。
- 回合状态机显式化（ZCode TurnMachine 借鉴）：`idle → processing_input → awaiting_model → streaming → scheduling_tools → executing_tools → aggregating → (awaiting_permission ⇄ 决议) → completing → error|terminal`；pending 输入只在合法迁移点 drain。
- 投递规则：FIFO 按 `(from,to)` 保序；跨发送者优先级 `control > steer > inform`；有界队列，`inform` 溢出返回 `inbox_full` + `retry_after_ms`，`control` 不丢。
- 至少一次 + 幂等消费：`message_id` 去重，`seq` 断档触发补拉；恢复后重放 queued 且未过期消息，过期进死信。
- `ack` 结构化；寻址解析 `name → AgentAddress` 失败返回 `unknown_recipient`；重启后旧 `generation` 返回 `stale_generation`，不误投。
- 死信处理：写入日志 `agent/message-dead`，主代理收到通知并决定重派或放弃。
- 消息不是结果的可靠载体：任务产出落 artifact / 日志 task 记录，消息只做通知；消息丢失不导致结果丢失。

### 8.4 写冲突控制（修订）

- 静态：`side_effect_declaration.resources` 为 **glob（`**` 跨目录、`*` 单段）**；主代理调度器对冲突集合做互斥，同一资源同一时刻只派一个子代理，释放后再派。
- **资源租约（LangGraph/AutoGen 借鉴）**：`ResourceClaim { kind: 'path'|'glob'|'resource', pattern, mode: 'read'|'write' }`；写-写按前缀重叠互斥，读-读共享，读-写并发但带 `VersionStamp {mtime, size, sha256}`，落笔前 `assertFresh`，不匹配返回 `ConflictReport` 让模型重读。
- 租约带 TTL 与心跳（持久的崩溃由过期回收，回收事件入日志）；`wait_ms` 超时返回 `ConflictReport` 由主代理改派或串行化。
- **任务图调度（Kiro 借鉴）**：`spawn_subagent` 可声明 `depends_on: agent_id[]`；调度器先按依赖分波（波间串行、波内并发），再按 side_effect 资源锁做同波内互斥。任务图在派发时固定；运行中消息不改变依赖图，变更需写日志并重新调度。
- **父∩子权限**：子代理实际权限 = 父会话策略 ∩ 子代理 Profile 策略，更严格者胜；父策略无规则时默认 `ask`（交互）/ `deny`（headless）；子代理的 allow 不能扩大父权限。
- 可选 `review_loop: {target, trigger, max_iterations(1-10)}`，禁止自环/互环，与 §11 预算护栏联动。
- **共享任务板（team 借鉴）**：`create/list/claim/complete/block`，支持 `dependsOn` 与 assignee；run 支持 sync/async、`cancel/list/await`；恢复时 `recover_active_runs` 把 queued/running 重新入队或标 interrupted，重派 prompt 写明"检查工作区、避免重复已完成工作"。
- 子代理审批事件走独立总线：剥离 `forced_decision` 与可伪造元数据；子代理 Profile 声明 `max_turns` 与 `timeout`，超时按失败结算。
- 副作用范围枚举：`none|workspace|git|network|system|session|userInteraction`（与工具声明的 `side_effect_scope` 同一词汇表）。
- **权限收紧硬不变量（ZCode 借鉴）**：项目级来源的 Profile 剥离提权字段；插件来源的 Profile 标记 `restrict_only`，实际生效权限 = 父会话与声明中更严者；`restrict_only` 标记不进跨边界 strict schema，防止跨进程发送后失效。
- 运行时护栏：子代理每次写操作前，流水线检查目标是否落在声明集合内；**越界 = 先拦截并询问主代理（审批事件），批准后自动扩写声明并入日志**。未批准则写失败。
- 临时共享区：`tmp/` 由主代理统一分配子目录，任务结束汇总后回收。

---

## 9. 会话日志与恢复契约（新增）

- 日志为追加式、带单调序号的事件流；写入即持久化（WAL 语义），崩溃后从最后一条完整事件重放恢复。
- 事件存储实现基线（OpenHands 借鉴）：一事件一文件（`event-{idx:05d}-{id}.json`）+ flock + 长度标记；磁盘序号是稳定恢复游标；丢文件做桥接、损坏文件用占位事件（`ConversationErrorEvent`）继续；`View.from_events()` 重建 LLM 历史时强制 tool_call 配对、批次原子性、observation 唯一。
- 恢复时用 `unmatched_actions` 反推未完成工具调用；调用前必须已有 `intent` 事件（参数 + 目标路径），否则恢复审计无法判断半途副作用。
- 模型历史由 `deriveMessages(log)` 投影，禁止旁路 append 历史。
- 存储三轨（ZCode 借鉴）：大对象（artifacts / exec 输出 / agent 输出）走会话目录树；结构化字段与索引走 SQLite（WAL）；模型 IO 审计流走 append-only jsonl（可重放）。`SessionSnapshot` 结构化字段单独成表，`history_ref` 为日志游标 + 摘要区间。
- 恢复语义：进程重启 → 未闭合 `step` 标记 `interrupted` 并回放到最后一致点；正在运行的子代理置 `pending`，由主代理决定 resume 或 kill。
- **write-ahead execution claim**：每个 turn 开始写 claim，正常结束释放；崩溃后只恢复带 claim 的会话，追加 continuation 指令并计数；明确不保证 exactly-once，可能重复执行的边界要在 UI 明示。
- **孤儿工具调用结算**：按 turn 结束原因写明确状态（canceled / failed / truncated / refused / abandoned / interrupted），保证调用与结果配对合法，不把"没有结果"留给模型猜。
- `StepResult` 区分 `exit_status` 与 `submission`：失败退出的半成品 diff 不自动视为成功交付，由审批策略决定是否接受（SWE-agent 自动提交半成品的教训）。
- **checkpoint / restore / fork 三原语**（Cursor/Kiro 借鉴）：
  - `checkpoint`：对工具写入的文件做快照（manifest + hash），只覆盖工具写入；bash/MCP 副作用标记"不可回滚"；
  - `restore`：写 `checkpoint/restored` 事件 + 从该点派生新上下文段，**不删除历史日志**；恢复前比对 hash，外部编辑必须提示冲突；
  - `fork`：从日志序号创建新会话分支，文件不动。
- 恢复后注入 reconciliation 事件（文件已回滚 + 差异），避免"文件回去了但消息还在"的不一致。
- checkpoint 实现基线（Roo 借鉴）：每会话一个 shadow git worktree（清洗 git 环境变量，`core.worktree` 指工作区），工具调用后与每次用户消息时保存；恢复 = git restore + 投影回卷 + 取消在途任务；嵌套 git/home 目录禁用热保存。
- **用户回合编号（Cline 借鉴）**：`run_count`（用户回合数）作为 checkpoint / 压缩 / 投影的对齐键；恢复支持三组合 `messages | workspace | both`；工作区恢复前校验 HEAD 与快照基点一致（不一致拒绝，避免打掉用户 commit），恢复操作是事务（失败可回滚）。
- 记忆库是索引、`memory/*` 事件是真源；启动时可由日志重建（同 §9 重放语义）。
- 外部运行时恢复：server 重启先恢复布局，再按 `resume` 重开；session ref 失效 → 普通 shell + 保留错误，不删 pane；`agent.wait` 必须 pin occupant。
- 投影重同步：事件环形缓冲不是日志，SessionLog 仍是唯一真源；`events_lost` → 关闭订阅、重新 snapshot、串行刷新；WebSocket 断线重连走同一流程，禁止补发缓存事件。
- 导出/分享：只导出已结算消息与只读投影，未完成工具调用不导出；redaction 覆盖消息正文 + 工具原始输出中的 token/环境变量（清单可配）。
- 消息投影对账：同 id 原地替换、快照缺失即删；WitCode 更严——前端不得持有核心不知道的消息。
- 工具调用：args 流式仅展示，`tool_call_end` 后参数才完整；result 作为独立日志条目（独立 id），不修改调用记录。
- 子代理归因：投影事件带 `agent_id`，owner 必须与开启事件一致；主 turn 不得在子代理活跃时结束（§8.2）。

---

## 10. 上下文管理（新增）

### 10.1 分层压缩（L0–L3，模型调用前统一评估）

| 层 | 触发 | 动作 | 默认参数（可配） |
|---|---|---|---|
| L0 写时 offload | 单条工具结果超过 `inline_tool_result_tokens` | 落盘/入日志，上下文只放摘要 + 指针 | 8k tokens；按工具类型覆写 |
| L1 清旧工具结果 | 输入 token 超 `tool_clear_trigger` 或 tool 对数超限 | 清除最旧工具结果，保留最近 N 对与 `exclude_tools` | 60% 窗口或 100k；keep 3–5 对 |
| L2 轮次摘要 | 输入 token 超 `summary_trigger` | 保留最近 N 轮原文，更早折叠为结构化摘要 | 70% 窗口；保留 4–6 轮 |
| L3 快照重建 | L2 失败/摘要校验不过/摘要超预算 | 用 SessionSnapshot 重开派生日志段 | 仅兜底 |

- **迟滞**：压缩后上下文再增长 ≥ `max(5% 窗口, 4k)` 才允许再次触发，并设冷却轮次，避免阈值附近反复压缩击穿缓存。
- **值得性检查（clear_at_least）**：预估可回收 token < `max(5% 窗口, 2k)` 时跳过本次压缩——清得太少不值得让缓存失效。
- 触发点固定在轮次边界/模型调用前；工具调用与结果必须成对保留或成对清除，保证消息序列合法。
- 压缩请求复用同一 system/tools/历史前缀（cache-safe 分叉），只在末尾追加摘要指令；摘要后按白名单重载根 AGENTS.md/计划/最近文件锚点。
- L1 具体：保留最近 5 条工具结果，预计节省 < 20k token 不执行；被清内容优先持久化为文件并以 `<persisted-output>` 指针引用。
- 阈值预设可配：触发 90% / 目标 70% / 保留最近 20k tokens 是一种保守组合（Cline 默认）；provider 报 context 超限时强制 basic 压缩并重试一次。
- 压缩是**投影式**：只改本次请求的工作上下文，canonical transcript 不变；摘要元数据写入 `run_count` 区间，保证 checkpoint / 恢复编号不漂移。
- 压缩成本单独计量（`operation='compact'`），失败重试也计入预算。
- 窗口大小来自 adapter 的 `capabilities.context_window`，不写死 128k；预留 `max_output_tokens`。
- 每轮上下文预算 `max_context_tokens_per_round` 与总预算分开；大仓库检索/长输出工具必须有单轮上限（Aider repo map 与 SWE-agent observation 上限的启示），防止单轮爆窗。

### 10.2 结构化摘要（ContextSummary）

```ts
interface ContextSummary {
  v: 1
  covered: { from_seq: number; to_seq: number; message_ids: string[] }
  goal: string
  constraints: string[]
  decisions: { what: string; why: string; alternatives?: string[] }[]
  artifacts: { ref: string; kind: 'file'|'url'|'commit'|'output'; status: 'created'|'modified'|'deleted'; note?: string }[]
  tool_outcomes: { tool: string; target?: string; status: 'ok'|'failed'; evidence_ref: string }[]
  errors_learned: { error: string; cause?: string; avoid: string }[]   // 失败轨迹的压缩形态，不删除
  open_questions: string[]
  next_steps: string[]
  verbatim: { label: string; text: string }[]   // 路径/命令/API 名/错误串，禁止改写
}
```

- 标识符逐字保留（路径、命令、API 名、错误码、版本号进 `verbatim`）。
- 摘要先求覆盖全部相关信息，再删冗余；用真实 trace 迭代 prompt。
- 校验：schema + 必填字段；失败重试一次，仍失败走 L3；摘要超过目标窗口 10% 要求再压缩。
- 摘要条目带 `summary_model` / `summary_prompt_version` / token 用量 / 覆盖区间；完整历史仍在日志，摘要可经 `covered` 回溯。

### 10.3 工具输出 offload 策略（按工具类型）

- 压缩前先看工具声明的 `output_safety`：
  - `exact`（默认）：禁止有损压缩/截断；超限只做"落盘 + 指针 + 头尾摘要"，指针必须可 recall 原文；
  - `compact`：允许按工具类型 offload/摘要；
  - `passthrough`：完全不处理（二进制、图像、base64）。
- `read_file`：保留头 K 行 + 尾 K 行 + 总行数 + 路径 + hash；可 `recall(ref, range)` 召回任意区间。
- `shell/exec`：保留 command、exit code、stdout 尾部、stderr 关键段；**失败输出不 offload 成纯指针**（保留错误轨迹）。
- `grep/search`：top-K 命中 + 总数 + 可复现查询参数。
- `web_fetch/browser`：保留 URL、标题、抓取时间、内容 hash、要点；正文落盘（丢正文留 URL）。
- `mcp_*`：结构化结果摘要 + 原始 JSON 指针；工具可声明 `offload_policy: 'never'|'always'|'threshold'`。
- 指针统一 `artifact://<session>/<id>#Lx-Ly` 或日志 `seq`；指针失效必须显式报错，不能静默返回空。
- **排除名单**：错误/堆栈、审批凭据摘要、用户原始指令、伙伴结论不进自动清除。

### 10.4 伙伴上下文投影

- `ProjectionBudget`：`min` ≈ 2k / `std` ≈ 6k / `deep` ≈ 16k tokens（可配），投影器必须硬截断。
- 投影顺序：goal → constraints → 近期决策/失败轨迹 → 决策点前后原文窗口（±K 条）→ 相关 artifacts 元数据（deep 档才带摘录）→ open_questions。
- 必须包含**已尝试且失败的方案**，避免伙伴重复建议死路。
- 投影器签名固定为纯函数：`project(snapshot, decision_point, verbosity, budget) -> Projection`；输出带 `projection_hash`、`source_seq_range`、`projection_version`。
- 伙伴返回可带 `assumptions: string[]` 与 `evidence_refs: string[]`，不改变 verdict 契约。

### 10.5 子代理上下文

- 初始注入结构化 `SubagentBrief`：`objective / deliverables / constraints / side_effect_declaration / artifact_refs / definition_of_done / report_format / budget`；不注入主会话历史，可按 ref 读取指定产物。
- 子代理有独立上下文预算与压缩策略，压缩事件带 `agent_id`；不得因压缩丢失 `side_effect_declaration` 与任务边界。
- 回传结构化 `SubagentReport`：`status / summary(≤N tokens) / artifacts / decisions / errors / open_questions / tokens_used`；主代理只接收 report + refs，原始轨迹留在子代理日志。
- 续跑（stopped resume）注入"上次 report + pending messages + 未完成 deliverables"，不重放全量历史。
- 多 Agent 只用于**可独立并行**的工作流；强耦合编码任务默认单主代理（与 §8 写冲突控制一致，避免约 15× token 成本）。

### 10.6 KV-cache 一等约束

- 系统提示前缀稳定：时间、cwd、预算余额等易变信息放末尾或首条 user 消息，不放开头。
- 历史只追加；序列化确定性（JSON key 排序固定）；压缩/清除是少数允许改历史的操作，需写 `cache_break` 事件并估算失效成本。
- 工具声明会话内稳定：动态可用性用可见性掩码/策略，不增删声明；必须增删时集中到压缩点。
- 项目指令（AGENTS.md/CLAUDE.md 类）走消息侧上下文注入，不进 system prompt（cache 友好且可审计）。
- 缓存读/写 token 进 §11 账本；缓存命中率作为看板一等指标。

### 10.7 长期记忆（Memory，新增，Alma 借鉴）

```ts
interface MemoryRecord {
  memory_id: string
  scope: 'user' | 'project' | 'workspace' | 'local'   // 必须分作用域（Alma 全局单库是反面）
  kind: 'preference' | 'fact' | 'decision' | 'convention' | 'episode'
  content: string
  tags: string[]
  importance: number          // 0–1
  durability: 'permanent' | 'long' | 'session'
  source: { session_id?: string; message_ids?: string[]; artifact_ref?: string }
  embedding?: { model: string; version: string; vector_ref: string }
  supersedes?: string[]       // 版本链：被本记录取代的旧记录
  access_count: number
  last_accessed_at?: string
  created_at: string
  forgotten_at?: string       // 软删除；日志保留
}

interface MemoryPolicy {
  auto_extract: 'off' | 'ask' | 'auto'   // 默认 ask
  require_review: boolean                // 写入前人工确认
  inject_top_k: number                   // 默认 10
  min_score: number                      // 默认 0.7
  incognito_default: boolean
  scopes_enabled: ('user' | 'project' | 'workspace' | 'local')[]
}
```

- **作用域**：user（跨项目）、project（仓库）、workspace（工作区）、local（本会话/本机）。未信任工作区（§3.3 workspaceTrust=pending）**不读不写** project/local 记忆；删除工作区 → 级联 forgotten，user 记忆不受影响。
- **抽取**：后台任务或 `memory_write` 工具，走执行流水线与审批；`auto_extract` 默认 `ask`，Incognito 线程零读写。
- **召回**：每轮组装前自动召回（top-k + 相似度阈值 + 查询改写），或模型显式 `Recall` 工具；召回结果以 `memory/injected` 写入日志，**回答必须能追溯到 memory_id**（Alma 缺引用审计，我们补上）。
- **版本与遗忘**：同主题新记录 `supersedes` 旧记录，旧记录保留在日志但不参与召回；遗忘是软删除 + `memory/forgotten` 事件。
- **隐私**：记忆全文仅存本地；secret 命中拒绝入库；导出默认 redaction；embedding 模型可替换并可重建。
- **审计**：`memory/extracted|confirmed|superseded|forgotten|retrieved|injected|policy` 全部进日志；记忆库可由日志重建。

---

## 11. 成本与预算（修订）

### 11.1 账本（UsageRecord）

```ts
interface UsageRecord {
  id: string; session_id: string; turn_id: string; step_id?: string
  agent_id: string; agent_kind: 'main'|'partner'|'sub'; parent_agent_id?: string
  profile_id: string; profile_version: string
  provider: string; model: string; request_id?: string
  operation: 'chat'|'compact'|'summarize'|'partner_consult'|'subagent_run'|'memory_extract'|'memory_embed'
  usage: { input_tokens: number; cached_input_tokens: number; cache_write_input_tokens: number
           output_tokens: number; reasoning_tokens: number }
  usage_semantics: string          // 如 "openai.responses.v1"
  cost: { input: number; cached_input: number; cache_write: number; output: number; total: number; currency: string }
  price_table_version: string
  source: 'provider'|'estimated'|'mixed'
  latency_ms?: number; ttft_ms?: number; retry_count?: number; failover_from?: string
}
```

- 每次模型调用一条，append-only；聚合由 SQLite 物化视图算。
- **分部不重复相加**：`billable_input = input - cached_input`；`reasoning` 若已含在 output 则不再加；adapter 声明 `usage_semantics`。
- 压缩/摘要/伙伴/子代理调用全部落账；`operation` 区分执行成本 vs 治理成本。
- 价格表按 provider+model+生效日期版本化，缓存读写与 reasoning 单独单价。

### 11.2 预算护栏（预留—结算 + 分级动作）

- 层级：session 总预算（金额 + token 双轨）→ agent_kind 预算 → 单子代理预算 → 单次伙伴咨询预算 → 单 turn 预算（可选）；多层同时生效取最严。
- **预留**：spawn/咨询前按"模型上限 × 预估轮次"预留；预留失败拒绝 spawn。事件 `budget/reserved|released|settled`。
- **结算**：finished/killed/failed/迟到伙伴/孤儿代理全部按已发生 usage 结算。
- 动作阶梯：50% 提示 + 注入剩余预算（放稳定前缀之后）；70–85% 降级（换小模型、伙伴并行降为 1、投影降档、收紧 offload 阈值、限制 spawn）；100% 在当前 tool batch 结束后的安全边界终止 loop、kill 子代理并结算、写 `budget/exhausted`，给出追加预算/换模型/导出新会话选项。
- failover/retry 不得绕过预算：切换前检查目标单价与剩余额度，全链超预算直接终止。
- fail-closed 记账：账本持久化失败或计量缺失时按估算值记账并阻止继续超限调用。
- 预算周期默认按会话，可配 `budget_duration` 重置当期；历史账本保留。

### 11.3 模型分级路由

- `ModelRef` 增加 `cost_class: 'frontier'|'standard'|'economy'` 与 `context_window`。
- 按 `operation` 路由：主循环/规划用 frontier 或 standard；子代理执行 standard；摘要/压缩/标题用 economy；记忆抽取/embedding 用 economy（禁止 reasoning 模型做记忆操作）；伙伴按各自 Profile。
- 降级事件 `model/downgraded {from,to,reason}` 入日志；UI 明示当前档位。
- 预算降级（主动、可逆）与故障转移（被动、按链）是两条链，两者都要过预算检查。

### 11.4 可观测性

- Span：每次模型调用一个 span（`gen_ai.operation.name=chat`），工具执行 `execute_tool`，压缩加 `witcode.operation=compact`。
- 标准属性：`gen_ai.provider.name`、`gen_ai.request.model`、`gen_ai.response.model`、`gen_ai.usage.input_tokens`、`gen_ai.usage.output_tokens`、`gen_ai.agent.name/id`、`gen_ai.conversation.id`（= session_id）。
- 自定义属性：`witcode.agent.kind`、`witcode.parent_agent.id`、`witcode.profile.id`、`witcode.budget.remaining`、`witcode.cache.hit_ratio`、`witcode.compaction.layer`、`witcode.tokens.reclaimed`。
- 指标：token/cost counter（按 session/agent/profile/model/operation）、预算利用率、缓存命中率、压缩次数与回收量、伙伴超时/迟到率、子代理 token 分布、failover 次数。
- 配置页展示实时账本与每 Profile 单价表。

---

## 12. 模型路由与故障转移（新增，从伙伴系统解耦）

```ts
interface ModelRef {
  provider: string
  model: string
  cost_class?: 'frontier' | 'standard' | 'economy'
  context_window?: number
}
```

- `ctx.llm` 适配器注册表；每个 adapter 声明 `capabilities`（流式/工具调用/图像/上下文长度）、`limits`（context/input/output）、`cost`（含 context tier）、`usage_semantics` 与 `cost_table`；模型解析支持分层（provider → model → override）。
- Failover 链是**配置数据**：`failover_chains: { [profile_id]: ModelRef[] }`，与伙伴列表无关。
- 触发：超时/限流/配额耗尽 → 按 `retry_policy` 重试 → 仍失败按链切换，`model/failover` 事件入日志。
- 默认重试参数（codex 借鉴）：request 4 次 / stream 5 次 / 流空闲超时 300s / 401 自动刷新后重试；退避带抖动（5s/30s 指数），持续 429 走模型回退链；终端错误或重试耗尽才向上抛，中间态对会话透明。
- 全链失败 → 向用户呈现候选（带说明），不新开会话。
- 伙伴本身也有 `partner_model_ref`，伙伴超时走伙伴咨询的顺延链（§13.1）。

---

## 13. 伙伴系统（修订）

### 13.1 契约（保留 + 补充）

```ts
interface EvidenceRef {
  path: string
  start_line?: number
  end_line?: number
  excerpt?: string
  snapshot_digest: string        // 证据必须锚定冻结快照
}
interface PartnerConsultResult {
  verdict: 'approve' | 'reject' | 'conditional' | 'insufficient_info'
  guidance: string
  risks: { description: string; severity: 'low' | 'medium' | 'high'; evidence?: EvidenceRef[] }[]
  confidence?: number
  assumptions?: string[]
  blocking?: boolean
  requested_info?: string[]        // insufficient_info 时缺什么
}
interface ConsultRequest {
  consult_id: string               // UUID，重试复用
  decision_point_id: string        // 同一决策点折叠并发
  partner_id: string
  question: string
  snapshot: { snapshot_id: string; digest: string }   // 冻结快照，不带可变引用
  scope: { paths: string[]; diff_ref?: string; profile_digest: string }
  deadline_ms: number
  budget: { max_tokens: number; max_usd: number }
}
type ConsultStatus = 'ok' | 'timeout' | 'unavailable' | 'invalid_output' | 'budget_exhausted' | 'cancelled'
interface ConsultEnvelope {
  request: ConsultRequest; partner_id: string; profile_id: string; profile_digest: string
  snapshot_digest: string; transport: 'primary' | 'fallback'; attempt: number
  status: ConsultStatus; result?: PartnerConsultResult
  usage: UsageRecord; started_at: string; ended_at: string; validation_errors?: string[]
}
interface ConsultPanel {
  decision_point_id: string
  quorum: { kind: 'any' | 'majority' | 'all'; min: number }
  quorum_met: boolean
  envelopes: ConsultEnvelope[]
  synthesis?: { verdict: PartnerConsultResult['verdict']; guidance: string; dissent: string[]; blocking_risks: PartnerConsultResult['risks'] }
}
```

- 一次性、无状态、结构化；不执行工具、不占写权限；契约上禁止返回"补丁"，只返回裁决与证据。
- 并发控制：同一 `decision_point_id` 的首个咨询未完成时，第二次咨询返回同一 panel 句柄（去重）；超出并行上限排队而非拒绝。
- 降级不失败：`timeout/unavailable/invalid_output` 都返回 envelope，由主代理决定是否转 `insufficient_info` 问用户；绝不打断工具批次。
- 校验：严格 schema，至多一次修复重试；`verdict`/`severity` 越界即 `invalid_output`；结果带 evidence 锚定冻结快照。
- 汇总：默认 quorum `any`；可配 `majority`/`all`；少数派意见保留在 `dissent`，汇总优先级 `reject > conditional > insufficient_info > approve`。
- 伙伴选择：tags 过滤 → description 判定 → 按匹配度有序；超时顺延记 `transport:'fallback'`，每次顺延留痕。
- 每伙伴独立 `max_tokens/max_usd` 子账本，超限 `budget_exhausted`，计入会话总预算。

---

## 14. 里程碑与验收

- **M0 骨架**：Tauri 空壳 + 事件总线 + 插件加载器（本地目录）+ 会话日志 + 回滚卸载。
- **M1 单代理闭环**：默认 loop + 基础工具（读/写/编辑/搜索/终端）+ codex 风格 Profile；真实仓库跑通“读→改→测”。
- **M2 安全**：审批契约（§6）+ 沙箱契约（§7）+ 写入意图门 + 审批审计对（asked/decided）。
- **M3 恢复与压缩**：崩溃恢复（§9）+ 分层压缩 L0–L3（§10）+ 预算护栏（§11）；MVP 验收。
- **M4 伙伴与记忆**：consult 契约 + 投影器 + 审批 answerer 接入；最小记忆闭环（抽取→审核→召回→引用→遗忘）。
- **M5 插件生态**：索引源 + 三份 Profile + slot UI 贡献点 + 安装审批。
- **M5.5 外部运行时**：`agent_runtime`（只读聊天 + 审批 + resume），明确不做向 pane 自动写入。
- **M6 隔离**：未签名插件独立进程/WASM 沙箱。

每个里程碑的验收脚本放在 `data/acceptance/`，CI 必须绿。

---

## 15. 开放问题

1. `ApprovalPolicy` 已由 `capability_rules` / `exec_rules` 覆盖粒度；开放点：是否需要在 UI 上把 `never` 之外的 per-tool 默认档位产品化。
2. 伙伴托管模式下 `reject` 的申诉路径。
3. Windows 沙箱：MVP 采用受限令牌 + capability SID ACL（read-only / workspace-write）；读隔离/网络隔离仅 elevated/WSL2 可用，不满足策略时 fail-closed（§7 已定）。
4. 日志加密与凭证 redaction 的默认规则。

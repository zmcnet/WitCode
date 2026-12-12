# OpenHands 调研笔记

- 调研日期：2026-12-06
- 调研对象：OpenHands（主仓库 `OpenHands/OpenHands`，Agent 核心已拆分为 `OpenHands/software-agent-sdk`）
- 代码基线：`software-agent-sdk` main @ `f168c45ca764ef476b5ada7b5fd5a78b98574daf`
- 主要来源：
  - 官方文档站 `https://docs.openhands.dev`（Mintlify，支持 `.md` 直出与 `/llms.txt` 索引）
  - SDK 源码定向读取（GitHub raw，未整仓克隆）：`openhands-sdk/openhands/sdk/{event,conversation,context,workspace,subagent}`、`openhands-tools/openhands/tools/task`
  - 主仓库现状：`OpenHands/OpenHands` 已是 Agent Canvas/Electron 客户端与部署资产，旧的 Python Agent 不再位于该仓库

> 术语更正：当前 SDK 中**没有名为 `EventStream` 的类**。V0 的 EventStream（发布/订阅式事件流）已演进为 `EventLog`（持久化事件日志）+ `View`（LLM 可见投影）+ 回调/WebSocket（实时观察）。下文按此实现描述；旧版 EventStream 源码未读取，相关判断标为推断。

---

## 0. 一句话结论

OpenHands 的核心可概括为：**“一个会话 = 一棵事件树 + 一份可重写的 base_state.json + 一个从事件投影出的 LLM View”**；子代理是**独立子会话的同步阻塞调用**；沙箱是**workspace 级隔离（本地 / Docker / 远程容器）**，不是 per-call 策略；确认模式只有三档策略 + 风险分析器，粒度明显粗于 WitCode v2 §6。

---

## 1. 事件流（EventStream / EventLog）

### 1.1 事件模型

基类 `Event`（`openhands-sdk/openhands/sdk/event/base.py`）：

| 字段 | 说明 |
|---|---|
| `id: EventID` | UUID；不可被 secret masking 改写（否则事件文件名破坏、会话无法重载） |
| `timestamp` | ISO 时间戳 |
| `source` | `agent` / `user` / `environment` / `hook` |
| `parent_id` | 事件树父节点；`None` 表示根或旧版线性事件；`__root__` 是保留哨兵 |

- `Event` 是 `frozen=True, extra="forbid"` 的 Pydantic 模型；事件不可变。
- `LLMConvertibleEvent` 子类必须实现 `to_llm_message()`；`events_to_messages()` 把事件流投影为 LLM 消息，并按 `llm_response_id` 合并同一轮并行 tool calls，合并相邻纯 user 消息。

事件类型（来自 `event/__init__.py`，均带 `source` 与 `parent_id`）：

- 会话/模型可见：`SystemPromptEvent`、`MessageEvent`、`ActionEvent`、`ObservationEvent` / `ObservationBaseEvent`、`AgentErrorEvent`、`UserRejectObservation`
- 控制/状态：`InterruptEvent`、`PauseEvent`、`ConversationStateUpdateEvent`、`HookExecutionEvent`
- 压缩：`Condensation`、`CondensationRequest`、`CondensationSummaryEvent`
- 安全/审计：`SecurityAnalysisEvent`、`LLMCompletionLogEvent`
- 其他：`MessageEditEvent`、`ReactionEvent`、`StreamingDeltaEvent`、`ACPToolCallEvent`、`ConversationErrorEvent`

`ActionEvent` 关键字段：`thought`、`reasoning_content`、`thinking_blocks`、`action`、`tool_name`、`tool_call_id`、`tool_call`、`llm_response_id`、`security_risk`、`critic_result`、`summary`。注意 `action` 可为 `None`（参数校验失败），此时紧跟一条 `AgentErrorEvent`，二者仍属于同一 `llm_response_id` 批次。

### 1.2 持久化

目录结构（每个会话一个目录）：

```
<persistence_dir>/<conversation-id>/
  base_state.json                 # 配置、状态、统计、secrets、agent_state
  events/
    event-00000-<event-id>.json
    event-00001-<event-id>.json
  observations/                   # 环境观察的大对象
```

- 默认 `persistence_dir = "workspace/conversations"`；未提供时退回 `InMemoryFileStore`（不跨进程持久化）。
- 事件文件命名固定为 `event-{idx:05d}-{event_id}.json`（`persistence_const.py`）。
- `EventLog`（`conversation/event_store.py`）：
  - 每个事件一个文件，**追加式**，不在原文件上修改；
  - 进程/线程锁 `.eventlog.lock`，超时 30s；
  - 计数侧车 `.eventlog-len-{length}.marker`，写入前先删旧标记，避免“rename 成功但 fsync 失败”的歧义；
  - 内存维护 `idx -> id` 稠密索引与 `disk_idx`（磁盘序号）；**磁盘序号是稳定的恢复游标**，即使中间文件丢失也不重排；
  - 打开时扫描目录重建索引；利用 `_effective_parent_id` 把旧版无 `parent_id` 的事件按线性链回退；
  - 丢文件不阻塞后续事件：空位被“桥接”，只告警；
  - **损坏/空/非 UTF-8 的事件文件**：生成一条 `ConversationErrorEvent` 占位（保留 id 与位置，不发给 LLM），会话仍可打开；
  - 重复 id：保留首次出现，忽略后者并告警。
- 写入路径：`append()` 在锁内校验 id 唯一、显式 parent 必须存在，然后写事件文件、更新索引与 marker，返回序号。
- `base_state.json`：每次公共字段变化都整体重写（`ConversationState.__setattr__` 自动持久化）；`with state:` 块内合并为一次写；`leaf_event_id` / `head_is_empty` 不广播，避免事件量翻倍。
- secrets：有 cipher 则加密写入；**无 cipher 则序列化为 `**********`，恢复时丢失**（源码显式 warning）。

### 1.3 回放与投影

- `EventLog.path_to_root(leaf)`：沿 `parent_id` 走到根，返回根在前的活动分支；`walk_back` 支持 `until` 与 `limit`，可只读尾部窗口。
- 分支：`parent_id` 构成树；`leaf_event_id` 是 HEAD；`navigate_to(event_id | None)` 重定根基；`fork(from_event_id)` 复制分支到新会话。
- `ConversationState.view`：活动分支的惰性缓存投影。
  - 线性追加时只回放新增尾部（O(k)）；
  - 分支切换/分叉/恢复时全量 `View.from_events(path_to_root(leaf))`（O(n)）；
  - `rebuild_view()` 在冷加载、fork、导航、错误恢复时调用。
- `View`（`context/view/view.py`）：
  - 只收录 `LLMConvertibleEvent`；`ConversationStateUpdateEvent`、`PauseEvent`、`CondensationRequest` 等内部事件不进 LLM 视图；
  - `Condensation.apply(events)` 在投影时生效，**不修改磁盘历史**；
  - `enforce_properties()` 在重建时强制三条 LLM API 属性：**tool_call 配对、批次原子性、observation 唯一性**；违反则丢弃不完整事件并告警，直到稳定。
- 消息投影的另一条路径：`LLMConvertibleEvent.events_to_messages()`，把同一 `llm_response_id` 的多个 `ActionEvent` 合并成一条带多个 `tool_calls` 的 assistant 消息。

### 1.4 崩溃后恢复语义

- 冷加载：读 `base_state.json` → 校验会话 id → 挂载 `EventLog` 并扫描 → `_repair_missing_leaf()` 修正丢失 HEAD → `rebuild_view()` 全量投影。
- 状态恢复：`execution_status` 持久化在 base_state 中；状态机有显式迁移表，非法迁移直接抛错（`InvalidExecutionStatusTransitionError`）。
- **未完成的工具调用**：`ConversationState.get_unmatched_actions(events)` 从事件反推“有 Action 无 Observation/UserReject/AgentError”的调用；`waiting_actions()` 只回溯到最近一批 tool calls，避免全量扫描。
- **没有显式 `interrupted` 标记**：崩溃后 base_state 可能仍是 `RUNNING`；再次 `run()` 时 `_start_running()` 对 `IDLE/PAUSED/ERROR/STUCK` 迁移到 `RUNNING`，`RUNNING` 保持不变并继续循环。`WAITING_FOR_CONFIRMATION` 也会保留，等待重新确认。
- 远程会话（`RemoteConversation`）：
  - 连接顺序：REST 同步 → WebSocket 订阅 → 订阅就绪后再次 `reconcile()`，弥补二者之间的空隙；
  - 断线重连：`on_reconnect` 先 `reconcile()`，再把“已记录但回调未见过的”事件按 id 补投一次；`delivered_ids` / `replayed_ids` 去重；
  - WebSocket 只投递连接后的事件，历史不被当作回调重放；
  - 终态另有 REST 轮询兜底。
- ACP 会话的“引导式恢复”：当 ACP 服务端会话存储被清空、`session/load` 不可用时，`render_resume_transcript()` 把持久事件渲染成一条带 `<<RESUMED CONVERSATION>>` 标记的 user 消息，要求新会话“把历史当背景继续”；默认总长 60k 字符、单消息 8k、单工具块 2k，**保留尾部（最新）内容**。这是“引擎原生会话不可恢复”时的降级方案。

---

## 2. ConversationState 与恢复

### 2.1 状态内容

`ConversationState`（`conversation/state.py`）公共字段：

- `id`、`agent`、`workspace`、`persistence_dir`
- `max_iterations`（默认 500）、`max_budget_per_run`（USD，None 不限）、`stuck_detection`
- `execution_status`、`confirmation_policy`、`security_analyzer`
- `activated_knowledge_skills`、`invoked_skills`、`activated_path_rules`（技能触发去重）
- `runtime_mcp_servers`、`ambient_plugin_skills/mcp_servers`
- `blocked_actions` / `blocked_messages`（hook 拦截原因）
- `last_user_message_id`
- `leaf_event_id` / `head_is_empty`（事件树 HEAD）
- `stats`（`ConversationStats`）、`secret_registry`、`tags`、`agent_state`、`hook_config`

私有、不持久化：`_fs`、`_events`（EventLog）、`_view`、`_view_branch_leaf`、`_cipher`、`_lock`、`_save_depth`、`_dirty`。

### 2.2 创建与恢复

`ConversationState.create()` 是“打开或新建”的唯一工厂：

1. 无 `base_state.json` → 新建；写入初始 base_state；开启 autosave。
2. 有 `base_state.json` → `model_validate` 恢复；校验 `id` 一致；挂载 EventLog、扫描、修 HEAD、`rebuild_view`。
3. Agent 校验：
   - `agent is None`：保留持久化的 agent（这是 `switch_llm` 在空闲驱逐后仍生效的原因）；
   - 提供 agent：`agent.verify(persisted_agent, events)`，**工具必须匹配**（历史里用过），LLM/prompt/condenser 等可自由改。
4. `workspace`、`max_iterations`、`max_budget_per_run` 可由调用方覆盖。
5. **不重置 stats**，累计指标延续。

### 2.3 恢复语义要点

| 场景 | 行为 |
|---|---|
| 进程崩溃后重启 | base_state 是最新已写状态；事件日志扫描重建；View 全量重建 |
| 事件文件丢失 | 后续事件仍可读；父链桥接；日志告警 |
| 事件文件损坏 | 占位 `ConversationErrorEvent`，不中断会话 |
| HEAD 指向丢失事件 | `_repair_missing_leaf()` 回退到存活祖先 |
| 待确认动作 | `WAITING_FOR_CONFIRMATION` + `get_unmatched_actions` 重建待确认集合 |
| 正在运行的子代理 | 子会话独立持久化；但父进程 `TaskManager._tasks` 是内存字典，**父进程重启后 task_id→conversation 映射不会自动重建**（源码观察，推断为当前限制） |
| 压缩 | `Condensation` 事件随日志持久化；重建 View 时按顺序 apply |

### 2.4 恢复的边界与风险

- `base_state.json` 与 `events/` 是**两条写路径，不是同一事务**：字段状态可能领先或落后事件日志。OpenHands 用“base_state 为准 + View 从事件重建”并容忍不一致；WitCode §9 要求“日志唯一真源、快照可重建”，比这更严格。
- 没有工具执行的**意图/结果两阶段记录**：如果工具已产生副作用但 observation 未落盘，恢复时该 Action 仍会被视为“未匹配”，可能被重新执行或重新询问。OpenHands 没有幂等键/副作用账本，这是崩溃恢复的语义缺口。
- 没有显式 `step/start` / `step/end` 事件；批次边界靠 `llm_response_id` 推导。WitCode §9 的“未闭合 step 标记 interrupted”无法直接照搬。
- autosave 每次公共字段变化重写整个 base_state；高频状态字段（如进度、token）会造成写放大。WitCode 若用 SQLite/WAL 应做增量。

---

## 3. 委派（TaskToolSet / TaskManager）

### 3.1 形态

- 旧 `DelegateTool` 已退役；当前是 **`TaskToolSet` + `TaskManager`**（`openhands-tools/openhands/tools/task/`）。
- 父代理调用 `task(prompt, subagent_type, description, resume?)`；
- `TaskManager` 创建/恢复一个**独立的 `LocalConversation`（子会话）**，同步 `run()` 到结束，提取最终回复作为 `TaskObservation` 返回父代理。
- 子代理**同步阻塞**父代理；要并行，给父代理配 `tool_concurrency_limit`，让多个独立 task 调用并发执行。
- 另有 `WorkflowToolSet`（`openhands/tools/workflow`）：父代理生成 Python workflow，用 `wf.map_agents(max_concurrency=N)` 扇出、`wf.reduce_agent` 汇总，适合大批量 fan-out。

### 3.2 参数与返回值

`TaskAction`：

| 参数 | 说明 |
|---|---|
| `prompt` | 必填，子任务说明 |
| `subagent_type` | 默认 `general-purpose`，可选注册类型（`code_explorer`、`bash_runner`、`web_researcher`、`default` 等） |
| `description` | 3–5 词标签，用于 UI/追踪 |
| `resume` | 之前的 `task_id`，恢复该子会话的完整上下文 |
| `max_turns` | 已弃用，忽略 |

`TaskObservation`：`task_id`（如 `task_00000001`）、`subagent`、`status`（`completed` / `error`）、`text`（最终回复或错误详情）。

### 3.3 上下文与权限传递

`TaskManager` 创建子会话时：

- `workspace=parent.state.workspace.working_dir`：**共享同一工作区**；
- `secrets=parent.state.secret_registry.secret_sources`：继承父 secrets；
- `mcp_tool_provider` / `_mcp_config_from_parent=True`：**子代理强制继承父的 MCP 配置**；子代理自己声明的 MCP 被丢弃（`inherit_mcp_config`）；
- `hook_config=factory.definition.hooks`：子代理定义可带 hooks；
- `_parent_llm_call_context`：继承 LLM 调用上下文（追踪/路由）；
- `persistence_dir = parent.persistence_dir/subagents`（父有持久化）或临时目录；
- `delete_on_close=True`：任务结束 `pause()+close()`，但事件已持久化，可 resume；
- `stream=False`：子代理 LLM 关闭流式；
- `prompt_cache_key=parent.state.id`：共享 prompt cache 键。

### 3.4 工具范围与预算

- `SubAgentScope.tools: bool`（默认 false）：
  - true 时，子代理工具集合必须是父代理工具集合的子集（`missing_from`）；会话本地工具不计；
  - 委派工具本身会递归收窄 `sub_agent_scope`；
  - `mcp_servers` 字段已废弃：**MCP 永远整体继承父配置**。
- 迭代上限：子代理定义 `max_iteration_per_run`，否则继承父 `max_iteration_per_run`。
- 预算：子代理定义 `max_budget_per_run`，否则继承父；`_budget_exceeded_detail()` 在运行中检查累计成本。
- 指标：任务结束（包括失败/停止）在 `finally` 中把子会话 combined metrics 写入父 `conversation_stats.usage_to_metrics["task:{task_id}"]`；**替换而非累加**（子代理可 resume，指标是累计值）。
- 结果：`FINISHED` → `get_agent_final_response`；任何非 FINISHED 终态（run-limit、stuck、paused）→ `TaskStatus.ERROR`，并附 `Partial result:`，避免父代理拿到空“完成”。

### 3.5 确认的传递

- 子会话有自己的 `confirmation_policy`：定义里显式指定则用之，否则**继承父会话策略**。
- `TaskToolSet.create(confirmation_handler=...)`：子代理进入 `WAITING_FOR_CONFIRMATION` 时，`TaskManager._run_until_finished` 把 `(task_id, pending_actions)` 交给 handler；handler 返回 True 继续，False 则 `reject_pending_actions("User rejected the actions")`。
- **如果 handler 为 None，默认批准**（`if self._confirmation_handler is None or handler(...)`）。这是一个宽松默认，WitCode 不应照搬。

### 3.6 子代理定义与发现

- 代码注册：`register_agent(name, factory_func, description)`。
- 文件定义：`.agents/agents/*.md`（项目）、`~/.agents/agents/*.md`（用户），YAML frontmatter：`name`、`description`、`tools`、`model: inherit` 等；正文即 system prompt；优先级：显式注册 > 插件 agents > 项目文件 > 用户文件。
- 内置 preset：`code_explorer`、`bash_runner`、`web_researcher`、`default`（`openhands-tools/openhands/tools/preset/subagents/*.md`）。

### 3.7 与 WitCode §8 的结构差异

- OpenHands 子代理是**同步调用 + 结果返回**，没有：
  - 运行中向子代理 `send_message` 的 steer 通道；
  - 子代理间点对点消息；
  - 主代理在子代理运行期间继续做别的事（除非用并行 tool calls，但仍阻塞该批 tool 的完成）；
  - `stop`/`kill` 的独立控制面（只能等任务结束或父级取消）。
- 子代理结果只有一段最终文本 + 错误详情，没有结构化的 `AgentMessage` / `artifact_refs`。
- `task_id` 到子会话的映射在 `TaskManager` 内存中；父进程重启后无法直接 resume（除非调用方另行保存 task_id 并重建映射）。

---

## 4. 沙箱运行时抽象

### 4.1 Workspace 抽象

`BaseWorkspace`（`openhands-sdk/openhands/sdk/workspace/base.py`）是统一执行面：

```python
class BaseWorkspace:
    working_dir: str
    def execute_command(command, cwd=None, timeout=30.0) -> CommandResult
    def file_upload(source_path, destination_path) -> FileOperationResult
    def file_download(source_path, destination_path) -> FileOperationResult
    def git_changes(path) -> list[GitChange]
    def git_diff(path) -> GitDiff
    def pause() / resume()
```

- `LocalWorkspace`：直接在宿主 shell 执行；`cwd` 只是默认目录，**不做路径/命令限制**。
- `DockerWorkspace` / `DockerDevWorkspace`：启动带 agent-server 的容器，通过 HTTP/WebSocket 代理命令与文件操作；上下文管理器负责拉镜像、启动、等待就绪、清理。
- `ApptainerWorkspace`：rootless HPC 场景。
- `APIRemoteWorkspace`：连接托管的 Runtime API（`runtime.all-hands.dev` 一类）。
- `CloudWorkspace`：OpenHands Cloud 托管沙箱。
- `AgentSandboxWorkspace`：Kubernetes agent-sandbox（含 warm pool / deferred init）。
- Modal、K8s/Helm、VM 等部署方式由 agent-server 承载。

统一语义：**切换 workspace 类即可从本地切到容器/远程，Conversation API 不变**；远程时 `Conversation` 自动变成 `RemoteConversation`，走 HTTP/WebSocket。

### 4.2 权限边界

- 隔离强度由 **workspace 类型**决定，而不是每次工具调用的策略：
  - `LocalWorkspace` = 无隔离（宿主权限）；
  - `DockerWorkspace` / `Apptainer` / 远程 sandbox = 容器/VM 边界；
  - 同一会话内所有工具调用共享该边界。
- 没有：
  - `read-only` / `workspace-write` / `danger-full-access` 的 per-call 策略；
  - `confine(argv, policy)` 原语；
  - 无后端时 fail-closed 的 `SandboxUnavailableError`；
  - 提权重试 = 更宽策略的新调用；
  - Windows 原生受限令牌/Job Object 后端（文档只给 Docker 路径）。
- 工具确认与安全分析器是**会话循环内的客户端逻辑**，不是沙箱强制：
  - `conversation.execute_tool()` 明确**绕过** analyzer 与 confirmation policy（文档 WARNING）；
  - Analyzer 只返回风险等级，不做 hard deny；官方建议配 Docker 隔离。
- 远程 agent-server 的持久化仍是 JSON 文件（atomic temp+rename、flock、加密/脱敏），未确认使用 SQLite。

### 4.3 对 WitCode §7 的意义

OpenHands 验证了“**执行 provider 可换、远程与本地同一 API**”的方向，但它的安全模型是“**部署级隔离**”，不是 WitCode 要求的“**每次调用携带策略、宿主强制、fail-closed**”。两者不是同一层能力，不能直接用 workspace 抽象替代 `ctx.sandboxPolicy`。

---

## 5. Microagents / Skills

### 5.1 概念演进

- 旧版 OpenHands 的 **microagents**（`.openhands/microagents/*.md`）仍被兼容，但官方推荐迁移到 **AgentSkills** 标准：`.agents/skills/<name>/SKILL.md`。
- 当前文档不再单独描述 microagent 格式；`.openhands/microagents/` 仅作为 legacy 目录被 loader 接受。
- 现行格式是 AgentSkills + OpenHands 扩展（`triggers`、`paths`）。

### 5.2 文件格式

```markdown
---
name: my-skill                 # 必填；小写+连字符，需与父目录一致
description: >                 # 必填；给模型看的摘要
  What this skill does and when to use it.
license: MIT                   # 可选
compatibility: Requires bash   # 可选
metadata:                      # 可选
  author: ...
triggers:                      # 可选；OpenHands 扩展，关键词自动注入
  - keyword1
  - keyword2
paths:                         # 可选；路径触发规则
  - "src/api/**/*.ts"
---
正文（完整指令）
```

目录可含 `scripts/`、`references/`、`assets/`。

### 5.3 注入方式（关键）

| 格式 | 触发 | 内容出现位置 | 是否模型中介 |
|---|---|---|---|
| AgentSkills `SKILL.md` | 任意 | `<available_skills>` 仅 name/description/location | 是，模型调用 `invoke_skill()` 读全文 |
| AgentSkills `SKILL.md` | 有 `triggers` | `<available_skills>` + 命中时自动注入 | 是 |
| Legacy 内联/`*.md` | `trigger=None` | **`<REPO_CONTEXT>` 初始 system prompt 全文**，后续每轮仍在上下文 | 否 |
| Legacy 内联/`*.md` | 有关键词 | `<available_skills>` + 命中时注入 user message 的 `<EXTRA_INFO>` | 是 |
| Rule（`paths`） | 触碰匹配文件 | 注入到该次 **tool result** 的 `<EXTRA_INFO>` | 否，确定性 |

- Legacy `trigger=None` 的 token 警告：全文进入初始 `SystemPromptEvent`，并在后续 LLM 调用中持续占用上下文；大技能应改用 `SKILL.md` 渐进披露。
- 路径规则：
  - gitignore 风格 glob，相对 workspace 的 POSIX 路径，大小写敏感；
  - `**` 跨目录（含零段），`*` 单段，`?` 单字符，无斜杠的 `*.ts` 等价于 `**/*.ts`；
  - 每会话只注入一次；不进入 `<available_skills>` / `<REPO_CONTEXT>`；强制 `disable_model_invocation`；
  - 仓库外文件不触发；ACP 会话不注入（工具执行在 ACP 服务端）。
- 优先级：显式传入 > 项目 `.agents/skills` > 用户 `~/.agents/skills` > 公共 registry；同名按优先级覆盖，不合并正文；`.agents/skills` 优先于 legacy 目录。
- 状态记录：`activated_knowledge_skills`、`invoked_skills`、`activated_path_rules` 持久化，保证重启后不重复注入。

### 5.4 与 WitCode 的对应关系

- 对应 WitCode §5 的 `system_prompt_segments`（always-on）+ §10 的上下文管理（渐进披露、token 预算）。
- OpenHands 的“路径触发 + 注入 tool result”是 WitCode 未细化的一个高价值模式：**确定性、零基线成本、与文件操作强绑定**。
- 但 OpenHands 没有 `PromptSegment` 的 `priority`、`cache_hint`、`injection_target` 契约；它的 legacy 全量注入还会破坏 prompt cache 稳定性。

---

## 6. 工具确认模式（Confirmation Mode）

### 6.1 三档策略 + 风险分析器

`ConfirmationPolicyBase`：

- `AlwaysConfirm()`：所有 action 都需批准；
- `NeverConfirm()`：全部直接执行（默认）；
- `ConfirmRisky(threshold=SecurityRisk.HIGH, confirm_unknown=True)`：只有风险达到阈值才询问。

`SecurityAnalyzerBase.security_risk(action) -> LOW | MEDIUM | HIGH | UNKNOWN`：

- `LLMSecurityAnalyzer`：用**独立 LLM** 评估 action；也可利用 agent 自己在 `tool_call` 里标注的 `security_risk`；
- `PatternSecurityAnalyzer`：正则签名（`rm -rf`、`eval`、`curl|sh` 等），分“可执行字段”与“注入语料”两套扫描；
- `PolicyRailSecurityAnalyzer`：确定性规则，识别组合威胁（fetch 管道进 exec、裸盘写、灾难删除），要求两个 token 出现在同一字段；
- `EnsembleSecurityAnalyzer`：取所有子分析器的**最高具体风险**；`propagate_unknown=True` 时任一 UNKNOWN 也触发确认；
- 限制：30k 字符扫描上限；不检测同形字；`execute_tool()` 绕过；无法 hard deny。

### 6.2 运行语义

- `conversation.set_confirmation_policy(policy)`；策略持久化在 `ConversationState`。
- Agent 产出一批 actions 后，若需确认，`execution_status = WAITING_FOR_CONFIRMATION`，循环暂停。
- 客户端用 `ConversationState.get_unmatched_actions(events)` 取待确认 actions。
- 批准：再次 `conversation.run()`；拒绝：`conversation.reject_pending_actions("理由")` → 生成 `UserRejectObservation`，理由回灌模型，循环继续让模型换方案。
- `security_policy.j2` 可自定义并渲染进 system prompt，指导 agent 自己评估 `security_risk`（LOW/MEDIUM/HIGH 的判定标准）。
- `ConfirmationPolicy` 与 `SecurityAnalyzer` 是两个独立开关：设置 analyzer 不会自动改变确认行为，必须同时设置 policy。

### 6.3 与 WitCode §6 的差距

OpenHands 的确认模型是**粗粒度、客户端、可绕过**的：

- 没有 `call_id + args_hash` 绑定；审批后参数变化无法检测；
- 没有 `allowed-once` / `approved_for_session` / `approved_execpolicy_amendment` 的闭集结果；
- 没有 per-tool `always_ask`、`granular` 类别开关、`exec_rules`、guardian 二次审查；
- 没有 `approval/asked` / `approval/decided` 审计事件对；
- 策略变化在本地 SDK 默认只写 base_state（状态快照），不是独立的审批审计事件；`ConversationStateUpdateEvent` 只在有状态订阅者（如 agent-server）时推送，且它不是历史树节点，无法按日志回放审批策略历史；
- 子代理 handler 缺省即批准，是 fail-open 默认。

### 6.4 可借鉴的局部

- “审批等待是 loop 的一等状态”（`WAITING_FOR_CONFIRMATION`）与 WitCode §6 的 `awaiting_permission` 相位一致；
- “拒绝理由回灌模型”与 WitCode §6 的 `denied.rejection` 一致；
- “风险分类器只给等级，策略层决定动作”的分层，可作为 WitCode guardian/answerer 的输入；
- Ensemble 取最高风险、UNKNOWN 默认确认，符合 fail-closed 方向。

### 6.5 顺带：Ask Oracle（与 WitCode 伙伴最接近的组件）

- `ask_oracle` 工具：对保存为 `oracle` 的 LLM profile 做一次**无状态**调用；不传会话历史、不给工具；只接收问题 + 调用方显式提供的上下文；不会回退到主模型。
- 与 WitCode Partner 的差异：没有结构化 verdict/risks、没有并行 N、没有 tags 选择、没有 deadline/迟到丢弃、没有审批 answerer 集成；但“一次性、无状态、独立模型、无工具”的形态可直接作为 §13 的最小实现参考。

---

## 7. 对 WitCode 的借鉴建议（按章节）

### 建议 1（§9 会话日志）：采纳“事件一文件 + 磁盘序号 + 损坏容忍”，但补 step 边界与幂等账本

- 采纳：
  - 追加式事件日志，**磁盘序号即恢复游标**，不因中间文件丢失而重排（OpenHands `EventLog.get_seq` / `index_after_seq`）；
  - 单一 append chokepoint 负责 stamp `parent_id`/seq，禁止旁路写入（OpenHands `ConversationState.append_event`）；
  - 事件文件损坏时生成占位错误事件而不是让整个会话打不开（OpenHands `_unreadable_stand_in`）；
  - 投影重建时强制 tool_call 配对、批次原子性、observation 唯一性（OpenHands `View.enforce_properties`）。
- 补足：OpenHands 没有 `step/start|step/end`，WitCode 必须在日志中显式记录 step 边界，才能实现 §9 的“未闭合 step → interrupted”和 §8.3 的“tool batch 结束后投递”。同时增加工具调用的 `intent` / `result` 两阶段记录与幂等键，避免“副作用已发生但结果未落盘”被当成未执行。

### 建议 2（§9/§10）：压缩作为日志事件，投影时 apply

- OpenHands 的 `Condensation` / `CondensationSummaryEvent` 是**持久事件**，`View.from_events` 按顺序 apply，不改写磁盘历史；`CondensationRequest` 用 `unhandled_condensation_request` 状态位表达“待压缩”。
- 这正好满足 WitCode §10.1 “压缩动作本身写日志，可审计”与 §9 “model-visible means logged”。建议 WitCode 采用同样结构：压缩结果是一个事件，`deriveMessages(log)` 在投影时应用；压缩失败/降级也写事件，而不是修改历史消息。
- 参考 `resume_transcript.py` 的“历史渲染成一条 bootstrap user message”作为 L3 快照重建的兜底：当引擎原生会话不可恢复时，用带标记、限长、保尾部的 transcript 重建上下文。

### 建议 3（§8 子代理）：子代理 = 独立子会话 + 可 resume 的 task_id + 工具范围收窄

- 采纳：
  - 子代理拥有独立的 `LocalConversation` / 事件日志 / 状态 / 预算 / 指标，而不是主会话里的一段消息；
  - `task_id` 持久化，支持“完成后 resume 继续问”；
  - 子代理工具集合 ⊆ 父代理（`SubAgentScope`），MCP 强制继承父配置；
  - 指标按 `task:{id}` 回滚到父账本，失败/停止也要结算（OpenHands 在 `finally` 中同步）。
- 不采纳：OpenHands 的同步阻塞、无 steer、无子代理间通信、无 stop/kill 控制面。WitCode §8.1/§8.3 要求异步可寻址、轮次边界消息、pending queue、死信，这些必须在子会话之上再加一层消息总线，而不能直接复用 `TaskToolSet` 的调用模型。

### 建议 4（§7 沙箱）：采纳 workspace provider 抽象与远程事件对账，不采纳“隔离=部署类型”

- 采纳：
  - `BaseWorkspace` 式统一执行面（exec / file / git / pause / resume），本地、容器、远程同一 Conversation API；
  - 远程 `RemoteConversation` 的 **REST 同步 + WebSocket 增量 + 重连 reconcile + 按 id 去重**，可直接用于 WitCode §9 的前端/Web 端投影对账；
  - `workspaceKey` 与 `working_dir` 分离（OpenHands 的 workspace 对象与 `working_dir` 字段也是分离的）。
- 不采纳：OpenHands 把隔离强度绑定在 workspace 类型上，`LocalWorkspace` 直接宿主 shell，没有 per-call policy、没有 `confine(argv)`、没有 fail-closed。WitCode §7 的 `sandboxPolicy` + `sandbox` 双服务、逐次策略、`SandboxUnavailableError` 必须保留；容器只是 provider 之一。
- 另外：OpenHands 文档没有 Windows 原生沙箱后端（只给 Docker），WitCode §15 开放问题 3 不能从 OpenHands 得到答案。

### 建议 5（§5/§10 提示片段）：路径触发规则 + 渐进披露，但保留 PromptSegment 契约

- 采纳：
  - `.agents/skills/<name>/SKILL.md` 兼容格式作为外部作者入口（name/description 必填，triggers/paths 可选）；
  - **路径触发规则注入 tool result**（而非 system prompt），每会话一次、零基线成本、确定性；
  - 渐进披露：system 里只放 name/description/location，正文由 `invoke_skill()` 按需读取；
  - 技能激活状态持久化（`activated_*`），重启后不重复注入。
- 不采纳：legacy `trigger=None` 全量进 system 的做法（token 陷阱、破坏 prompt cache）。WitCode 的 `PromptSegment` 应保留 `priority` / `cache_hint` / `injection_target`，把“稳定体”和“动态公告/规则”分开；路径规则作为 `injection_target: meta_user` 或 tool-result 附件的一种实现。

> 备选第 6 条（§6 审批）：采纳 `WAITING_FOR_CONFIRMATION` 作为 loop 一等相位、拒绝理由回灌、风险分析器分层；但不采纳其无 args_hash、无会话级授权、`execute_tool()` 可绕过的设计。若只保留 5 条，此条并入建议 1 的“投影属性”与建议 3 的“确认传递”。

---

## 8. 差异与风险

1. **同步委派 vs 异步可寻址子代理（§8 核心冲突）**
   OpenHands 的 `TaskToolSet` 是阻塞调用：父代理等子代理跑完才拿到一段文本。WitCode 要求子代理可寻址、可互发消息、主代理可在子代理运行期间继续工作、支持 pending queue/stop/resume。直接照搬会把 §8.3 的消息协议退化成“函数调用”。

2. **没有 step 边界与工具副作用账本（§9 恢复缺口）**
   OpenHands 用 `llm_response_id` 推导 tool batch，没有 `step/end`；崩溃时“已执行但未记录 observation”的调用无法与“未执行”区分，只能当作未匹配 action 重新询问/执行。WitCode 若要求“崩溃后回放到最后一致点”，必须增加 step 事件与工具执行 intent/result 对，不能只学事件文件格式。

3. **base_state 与事件日志双写非事务（§9 真源冲突）**
   OpenHands 让 `base_state.json` 承载配置/状态/统计并整体重写，事件日志承载历史；两者可能不一致，且策略/状态变化不在 append-only 日志里。WitCode §9 规定日志是唯一真源、快照由日志投影，不能把 base_state 当成第二权威源；最多作为缓存/索引。

4. **沙箱粒度不足（§7 安全冲突）**
   OpenHands 的 `LocalWorkspace` 是宿主 shell；容器隔离是部署级，不是 per-call。没有 read-only/workspace-write、没有 `confine(argv)`、没有 fail-closed。把 OpenHands 的 workspace 抽象当成 WitCode 的 `ctx.sandbox` 会直接违反 §7 的“策略逐次携带、无后端 fail closed”。

5. **审批可绕过且 fail-open（§6 安全冲突）**
   `execute_tool()` 绕过 analyzer/confirmation；子代理 confirmation handler 缺省即批准；没有 args_hash 绑定、没有审计事件对、没有 per-tool `always_ask`。WitCode §6 的闭集 fail-closed、`call_id+args_hash`、`always_ask` 不可豁免必须保留，不能以 OpenHands 的“三档策略”替代。

6. **task resume 的进程内限制（§8.2 生命周期风险）**
   `TaskManager._tasks` 是内存字典；父进程重启后，持久化的子会话目录仍在，但 task_id→conversation 映射不会自动重建。WitCode 的 `spawn_subagent` 若承诺“崩溃后子代理置 pending 可 resume”，需要把 task 注册表也写入会话日志/索引，而不是只依赖内存。

7. **文件型事件日志的规模风险（§9 存储）**
   一事件一文件 + 每次字段变化整体重写 base_state，在长会话/高频状态下有写放大与 inode 压力；OpenHands 用 marker + 缓存优化读，但没有 WAL 事务。WitCode 采用 SQLite(WAL) + 大对象目录树的三轨方案更稳，事件文件格式可作为导出/审计格式而非主存储。

8. **分支模型的复杂度（§9 投影）**
   OpenHands 用 `parent_id` 事件树 + `leaf_event_id` HEAD + `navigate_to`/`fork`，投影靠“增量追加或全量重建”。WitCode §2 的 `snapshot {gen, rev}` + `delta` 是更强的客户端一致性协议；两者不要混用，否则 gen/rev 与 leaf/HEAD 的失效语义会打架。

9. **Secrets 恢复语义（§9/§15）**
   OpenHands 无 cipher 时把 secrets 脱敏为 `**********`，恢复即丢失；有 cipher 才加密保存。WitCode 需要明确“日志/快照中 secrets 的加密与 redaction 默认规则”，不能默认丢失，也不能默认明文。

10. **提示注入与技能边界（§10）**
    路径规则注入 tool result 是确定性优点，但规则正文本身可能被仓库内容污染；OpenHands 没有对技能正文做信任分级。WitCode 应把项目来源的 skills/rules 视为不可信输入，限制其可注入的目标与权限。

---

## 9. 未获取到 / 推断

| 项目 | 状态 | 说明 / 推断 |
|---|---|---|
| V0 `EventStream` 源码与旧版 `trajectory.json` 细节 | 未获取到 | 主仓库已重构为 Agent Canvas/Electron；旧 Python Agent 不在主仓库。当前实现是 `EventLog` + `View`，`EventStream` 仅作为历史概念。推断：V0 的 EventStream 是 pub/sub + 文件存储，V1 将其拆为 EventLog（持久化）与回调/WS（观察）。 |
| 现行 microagent 的完整格式规范 | 未获取到 | 文档只说明 `.openhands/microagents/` legacy 目录仍被支持，统一到 AgentSkills。推断：legacy microagent 是带可选 `triggers` frontmatter 的 Markdown，加载后映射为 `Skill(trigger=KeywordTrigger(...))`；与 legacy `.md` skill 同构。 |
| Docker/Apptainer 的具体加固参数 | 未获取到 | 文档只描述 `DockerWorkspace` 生命周期与“完整隔离”，未列出 seccomp/cap-drop/非 root/网络策略/只读挂载等容器参数。推断：这些由 agent-server 镜像与 DockerWorkspace 实现决定，不在 SDK 文档承诺范围内。 |
| Windows 原生沙箱后端 | 未获取到 | 文档的 Windows 路径是安装/运行，不是原生受限令牌沙箱；隔离仍建议 Docker。推断：OpenHands 没有 WitCode §7 意义上的 Windows 本地 provider。 |
| Agent Server 是否使用 SQLite | 未获取到 | 读到的 `persistence/store.py` 是 JSON 文件 + flock + atomic temp/rename；未见 SQLite。推断：V1 agent-server 仍是文件型持久化。 |
| `TaskManager` 跨进程 resume | 未获取到（源码观察） | `_tasks` 为内存字典，构造时不扫描 `subagents/` 目录。推断：父进程重启后 task_id 映射丢失，resume 需要调用方自行保存 task_id 并重新建立映射；当前 SDK 未提供自动重建。 |
| 事件写入的 fsync 保证 | 部分获取 | `EventLog.append` 注释提到“rename 可能成功而后续 fsync 失败”，说明 FileStore 采用临时文件+rename；但未逐行确认 `LocalFileStore` 的 fsync 实现。推断：单事件写入是原子的，跨 base_state/events 不是事务。 |
| OpenHands 的 per-call 沙箱策略 | 确认不存在 | 源码/文档均无 `sandboxPolicy`/`confine`/`read-only` 模式；只有 workspace 类型。 |

---

## 10. 参考来源（本地缓存与 URL）

本地只读缓存（`C:\Data\work\agent\WitCode\tmp\openhands\`）：

- `openhands-sdk_openhands_sdk_conversation_state.py` — ConversationState 全文
- `event_store.py` — EventLog 全文
- `event_base.py`、`event_types.py`、`event_init.py`、`action_event.py` — 事件模型
- `local_conversation.py`、`remote_conversation.py` — 本地/远程会话循环
- `view.py`、`view_init.py` — View 投影与属性强制
- `task_definition.py`、`task_manager.py`、`task_impl.py` — 委派
- `subagent_scope.py`、`subagent_registry.py` — 子代理范围/注册
- `workspace_base.py`、`workspace_local.py` — workspace 抽象
- `persistence_const.py`、`server_store.py` — 持久化常量/服务端 store
- `resume_transcript.py` — 引导式恢复
- 文档：`convo-persistence.md`、`task-tool-set.md`、`security.md`、`skill.md`、`overview-skills.md`、`agent-server-overview.md`、`docker-sandbox.md`、`context-condenser.md`、`convo-ask-agent.md`、`convo-pause-and-resume.md`、`dynamic-workflow.md`、`agent-file-based.md`、`ask-oracle.md`

关键 URL：

- `https://docs.openhands.dev/llms.txt`
- `https://docs.openhands.dev/sdk/guides/convo-persistence.md`
- `https://docs.openhands.dev/sdk/guides/task-tool-set.md`
- `https://docs.openhands.dev/sdk/guides/security.md`
- `https://docs.openhands.dev/sdk/guides/skill.md`
- `https://docs.openhands.dev/overview/skills.md`
- `https://docs.openhands.dev/sdk/guides/agent-server/overview.md`
- `https://docs.openhands.dev/sdk/guides/agent-server/docker-sandbox.md`
- `https://github.com/OpenHands/software-agent-sdk`（main @ `f168c45`）
- 源码路径示例：
  - `openhands-sdk/openhands/sdk/conversation/state.py`
  - `openhands-sdk/openhands/sdk/conversation/event_store.py`
  - `openhands-sdk/openhands/sdk/context/view/view.py`
  - `openhands-tools/openhands/tools/task/manager.py`
  - `openhands-sdk/openhands/sdk/workspace/base.py`
  - `openhands-sdk/openhands/sdk/event/resume_transcript.py`

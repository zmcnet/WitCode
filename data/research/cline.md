# Cline 调研笔记（WitCode 参考）

- 仓库：`C:\Data\work\agent\WitCode\tmp\cline`
- 版本：commit `fa6a345`（"Ship third-party notices in the JetBrains standalone package (#15892)"），约 162 MB，完整 git 工作树
- 阅读范围：`apps/vscode`（VS Code 扩展与 webview）、`sdk/packages/{core,shared,agents,llms}`、`docs/`
- 方法：只读源码与文档，未执行仓库内代码/构建；下文路径均相对仓库根目录
- 重要背景：Cline 已完成从"单体扩展"向 `@cline/core` SDK 的迁移；VS Code 侧保留 adapter（`apps/vscode/src/sdk`）做 UI 映射。部分 `docs/` 仍在描述旧实现（下文会标注漂移）

---

## 0. 关键结论摘要

1. 审批是"按工具大类 + 全局开关"的粗粒度模型：读文件 / 改文件 / 执行命令 / 浏览器与网页 / MCP 五类，加一个 YOLO 总开关；没有工具级 risk_level、没有 exec 规则、没有 "always allow for session"。审批决定发生在宿主 adapter，核心 runtime 只认 `ToolPolicy.autoApprove` 与一个 `requestToolApproval` 回调。
2. 但"UI 设置实时生效"的处理方式很值得借鉴：所有受控工具在 SDK 侧被强制设为 `autoApprove:false`，真正的自动批准判断放在审批回调里读取最新设置，因此任务中途切换开关立即生效，不需要重建会话（`apps/vscode/src/sdk/sdk-tool-policies.ts`）。
3. Plan/Act 不是"同一会话内换 prompt"，而是**重建 session**：中止正在跑的 turn，读出历史消息，用新模式的工具集重新 `startSession`。Plan 模式禁 `editor`，但保留 `run_commands`，用静态命令黑名单 hook 兜底（这是有意的"提示词 + 硬拦截"双层设计）。
4. Checkpoints 在当前代码中**不是 shadow git 仓库**，而是直接操作用户仓库：每个 user run 开始时创建一个 stash-compatible 快照提交，存到私有 ref `refs/cline/checkpoints/{sessionId}/{runCount}`；恢复支持 messages / workspace / both 三种组合，并在 workspace 恢复前做事务性 stash 与 HEAD CAS 校验。文档仍写 "shadow Git repository / after each tool use"，与代码不一致。
5. 上下文管理是"投影式压缩"：`prepareTurn` 只改本次 model request，不改 canonical transcript；VS Code 另存 compaction sidecar。自动阈值 90%、目标 70%、保留最近 20k tokens；agentic（LLM 摘要，默认）与 basic（确定性裁剪）双策略，provider overflow 强制走 basic 重试一次；工具结果有 48k 字符/中间截断，MCP/插件等 oversized 结果另有 `cline://cache/...` 指针 + `read_files` 可回读的 L1 机制。

---

## 1. 审批 UX 状态机

### 1.1 设置模型：五类动作 + 通知

`apps/vscode/src/shared/AutoApprovalSettings.ts`

```ts
actions: {
  readFiles: boolean
  editFiles: boolean
  executeSafeCommands?: boolean   // UI 文案实际是 "Execute commands"
  useBrowser: boolean
  useMcp: boolean
}
enableNotifications: boolean
```

- 默认值：`readFiles/editFiles/useBrowser/useMcp = true`，`executeSafeCommands = false`（`DEFAULT_AUTO_APPROVAL_SETTINGS`，同文件 28-44 行）。
- 历史字段 `enabled / favorites / maxRequests / readFilesExternally / editFilesExternally / executeAllCommands` 仅保留向后兼容；注释明确 "Auto-approve is now always enabled by default"。
- 每项设置带 `version` 做竞态防抖（`version` 在每次变更时递增）。
- UI：`apps/vscode/webview-ui/src/components/chat/auto-approve-menu/AutoApproveBar.tsx` + `AutoApproveModal.tsx` + `constants.ts`；五个条目对应 Read / Edit / Commands / Web Fetch / MCP，文案 "Let Cline take these actions without asking for approval."
- 文档：`docs/features/auto-approve.mdx`（五类权限表、YOLO 警告、建议默认只开 Read）。

### 1.2 判定链路：核心只认 autoApprove，宿主做真实判断

核心策略类型（`sdk/packages/shared/src/llms/tools.ts:7-18`）：

```ts
interface ToolPolicy {
  enabled?: boolean;      // 默认 true
  autoApprove?: boolean;  // 默认 true
}
```

- `sdk/packages/shared/src/agents/types.ts:834` 明确："Tool names not listed here default to enabled + autoApprove."
- 执行前 gate 在 `sdk/packages/agents/src/agent-runtime.ts:2463-2524`：
  1. 先跑 `beforeTool` hooks；hook 可改 input、给 `policy` 覆盖、`skip` 直接拦截；
  2. 合并 `resolveToolPolicy()` 与 hook 覆盖；
  3. `enabled === false` → skip；
  4. `autoApprove === false` → 调 `requestToolApproval()`；未批准 → `skipReason = reason + " -- " + TOOL_REJECTION_SUFFIX`。
- `TOOL_REJECTION_SUFFIX = "NOT a tool or system failure. Clarify with user before proceeding."`（`sdk/packages/shared/src/llms/tools.ts:104-105`）。这是对模型行为很关键的一句：明确告诉模型"不是环境故障"，避免反复重试。
- 被拒绝的审批在 VS Code adapter 侧不会计入 consecutive mistake limit（`isDeniedToolApprovalMistake()`），避免用户连续点拒绝触发 `mistake_limit_reached`。
- 无审批回调时（`requestToolApproval` 缺失）核心直接返回 `{approved:false, reason:"...requires approval but no approval callback..."}`，即 fail-closed（`agent-runtime.ts:2534-2566`）。

VS Code 的关键 adapter 技巧（`apps/vscode/src/sdk/sdk-tool-policies.ts`）：

- `buildToolPolicies()` 把 read / edit / command / browser / 所有 MCP 工具统一写为 `{ autoApprove: false }`；
- 注释解释：SDK 默认未列出的工具是 auto-approved，所以必须显式强制进入审批回调；
- 审批回调里再调用 `isToolAutoApproved(toolName, latestSettings)` 读取**最新** UI 设置，命中则静默 `{approved:true}`；
- 这样 active session 中途切换 AutoApproveBar 立即生效，无需重建 session（`SdkController.ts:418-420` 的 `shouldAutoApproveTool` 也做同样 live guard）。

工具归类（`sdk-tool-policies.ts:54-98`）：

| 类别 | 工具名 |
|---|---|
| Read | `read_files`, `read_file`, `list_files`, `list_code_definition_names`, `search_codebase`, `search_files` |
| Edit | `editor`, `replace_in_file`, `write_to_file`, `apply_patch`, `delete_file` |
| Command | `run_commands`, `execute_command` |
| Browser/Web | `fetch_web_content`, `web_fetch`, `web_search` |
| MCP | `serverName__toolName`（第一个 `__` 分隔；全局 `useMcp` 一个开关） |

注意：MCP 的 per-tool autoApprove UI 被硬编码关闭：`SHOW_MCP_PER_TOOL_AUTO_APPROVE = false`（`apps/vscode/webview-ui/src/components/mcp/.../McpToolRow.tsx:17`），且 `isToolAutoApproved` 注释写明 "One global toggle governs all MCP tools; there is no per-tool opt-in."。MCP 配置文件里的 `autoApprove: string[]` 仍被 `McpHub` 读取用于旧路径（`apps/vscode/src/services/mcp/McpHub.ts:891-900`），但 SDK adapter 不用它。

### 1.3 审批状态机（回合相位）

权威 UI 状态是 `TurnPhase`（`apps/vscode/src/shared/ExtensionMessage.ts:169-186`）：

```ts
type TurnPhase =
  | "idle"               // 无活动回合，输入可用
  | "streaming"          // 模型输出/工具执行，Thinking + Cancel
  | "awaiting_approval"  // 工具/命令/MCP/子代理审批待决
  | "awaiting_followup"  // ask_question / plan_mode_respond / 无 completion 的结束
  | "completed"          // 完成，Start New Task
  | "error"              // api_req_failed / fatal，Retry
  | "resumable"          // 被取消/中断，Resume Task
```

审批请求的完整流转（`apps/vscode/src/sdk/sdk-interaction-coordinator.ts:118-175, 225-290`）：

1. `handleRequestToolApproval(request)`：
   - `policy.autoApprove === true` 或 `shouldAutoApproveTool()` 为真 → 立即 `{approved:true}`，不产生 UI 消息。
   - 否则先 `onToolApprovalAsk` 打开 diff 预览（仅编辑工具；见 1.4），再构造 `ClineMessage {type:"ask", ask:"tool"|"command"|"use_mcp_server"|"use_subagents", ...}` 并 `appendAndEmit`。
   - `setTurnPhase("awaiting_approval", message.ts)`。
2. 用户点击前，resolver 已注册，避免 webview post 期间点击丢失。
3. `resolveToolApproval(responseType, prompt, images, files)`：
   - `responseType === "yesButtonClicked"` → approved；
   - 拒绝时可带文字/图片/文件：先作为 `say:"user_feedback"` 追加到 UI，再把 `denialReason` 作为拒绝理由回灌模型；
   - 无论批准/拒绝，都 `setTurnPhase("streaming")`，因为 agent 会继续同一 turn；
   - `buildToolApprovalDenialReason(toolName, prompt)` 会强调"操作没有发生"（对编辑：文件未改变），避免模型把用户意见当成"已改完的迭代要求"。
4. 若用户在审批待决时发送普通消息（`responseType === "messageResponse"`）：审批**保持 pending**，消息作为 queued follow-up 路由，不把该消息误当审批答复。
5. 任务切换/清理：`clearPending("Task switched"/"Task cleared")` 会拒绝待决审批；`denyPendingToolApproval` 在 session teardown 前 settle promise，防止 outgoing run 悬挂。
6. 审批在 VS Code 路径**没有超时**：只有 desktop IPC 版本 `requestDesktopToolApproval` 有 5 分钟超时（`sdk/packages/core/src/runtime/tools/tool-approval.ts:74-101`，文件轮询 `.request/.decision.json`）。VSCode 的 promise 会一直等到用户操作或 session 被清理。
7. 拒绝后的呈现：工具结果里是 `skipReason`，附 `TOOL_REJECTION_SUFFIX`；UI 端 `buttonConfig.ts` 中 `tool_approve` / `tool_save` 的按钮是 `Approve / Reject`，`command` 是 `Run Command / Reject`，`use_mcp_server` / `use_subagents` 是 `Approve / Reject`。
8. 拒绝文案分工具：编辑工具用 `"The user denied this edit. The file was NOT modified and still contains its original content."`，非编辑工具用 `"This tool call was rejected by the user and not executed."`，两者都可附加用户 `<feedback>`（`apps/vscode/src/sdk/tool-approval-denial.ts`）。
9. 被拒绝的审批**不计入 consecutive mistake limit**：`isDeniedToolApprovalMistake()` 识别已知拒绝文案，避免用户连续拒绝把 agent 推进 "mistake_limit_reached"（`tool-approval-denial.ts:50-80`）。这是 WitCode §6 值得吸收的细节：审批拒绝是正常交互，不是模型错误。

没有实现的能力（对比 WitCode §6）：

- 没有 `approved_for_session` / `approved_execpolicy_amendment` / session 级规则；
- 没有 `always_ask` 结构化标记；
- 没有 `args_hash` 绑定（审批绑定 `toolCallId`；参数流式只用于展示，approval ask 只在参数完整后构造）；
- 没有 `cancelled` vs `rejected` 的闭集类型，只有 `approved:boolean + reason?`；
- 审批设置不是日志数据，没有 `approval/asked|decided` 审计事件（有 telemetry，但不是可回放日志）；
- 核心与 UI 之间的策略所有权在 adapter，不在核心。

### 1.4 按工具类型的审批 UX

**文件编辑：diff 预览先于批准，预览只读**

`apps/vscode/src/sdk/sdk-diff-edit-coordinator.ts`

- `onToolApprovalAsk` 在审批 ask 渲染前调用 `openForApproval(toolCallId, toolName, input)`；只处理 `editor` 与 `apply_patch`。
- 预览是 **virtual-document diff**：两侧都是虚拟文档，真实文件不被预览打开或修改；拒绝只关一个 tab；同一文件多预览互不干扰。类注释明确 "the real file is never opened or modified by the preview"。
- 打开预览有 5s 上限（`PREVIEW_OPEN_TIMEOUT_MS`），预览失败不阻塞审批或编辑。
- 用户在预览中**不能编辑**（与旧版可编辑 diff 不同）；批准/拒绝后执行真实写盘。
- 自动批准的编辑没有预先预览：执行时临时打开预览并在写盘后停留 1.5s（`AUTO_APPROVE_PREVIEW_LINGER_MS`），纯观赏、不阻塞。
- 写盘成功后打开真实文件编辑器 tab，再关闭 diff，顺序与旧 `DiffViewProvider` 一致。
- 冲突/错误字符串由 SDK 默认 executor 原样回给模型，preview 层不改写结果。
- Webview 的 `DiffEditRow.tsx` 只负责解析 SEARCH/REPLACE 或 `*** Begin Patch` 文本并渲染带图标/行号的 diff 卡片；审批按钮来自 ChatRow 的 `ask:"tool"`。

**命令：批准后执行，流式输出可 "Proceed While Running"**

- `buildToolApprovalAskMessage()`（`apps/vscode/src/sdk/message-translator.ts:1192-1235`）：
  - `run_commands` / `execute_command` → `ask:"command"`，text 为命令预览；
  - `spawn_agent` → `ask:"use_subagents"`，text 为 `{prompts:[task]}`；
  - MCP → `ask:"use_mcp_server"`，text 为 server/tool/args JSON；
  - 其他 → `ask:"tool"`，text 为 `ClineSayTool` JSON。
- `command_output` 另有 `Proceed While Running`（不结束命令，只是让 agent 继续），见 `buttonConfig.ts`。
- 命令执行本身的输出上限 48k 字符，中间省略，保留 head/tail 与 "Refine the command (grep, head, tail)" 提示（`executors/output-limits.ts`）。

**浏览器 / 网页**：`fetch_web_content`、`web_search` 都归入 `useBrowser` 开关；真正的浏览器动作（旧 `browser_action_launch`）仍有独立 ask 类型与按钮配置。当前 SDK 主路径更多是 web fetch，不是交互式浏览器。

**MCP**：批准 UI 显示 server + tool + 参数；全局 `useMcp` 开关；失败/拒绝走同一 `tool` 结果通道。MCP 工具结果若超大，走 1.5 节的 `cline://cache` 指针。

**子代理（spawn_agent）**：批准 `spawn_agent` 本身即视为批准子代理后续动作；文档明确 "Approving the spawn_agent call approves everything the subagent then does: its own tool calls don't ask for approval."（`docs/features/subagents.mdx`）。代码侧 `createSpawnAgentTool` 没有向子代理传 `requestToolApproval`，子代理工具策略默认 autoApprove=true，与该文档一致。风险：用户只看到一个抽象 task 文本，实际子代理可执行全部工具。

### 1.5 命令风险提示：只有 Plan 模式静态黑名单

- `sdk/packages/core/src/extensions/tools/command-guard.ts`：Plan 模式 `run_commands` 黑名单。命令会做轻量预处理（掩码引号/heredoc/转义/注释），按 shell 分隔符拆分，比较首命令词；重定向写文件也拒绝。
- 黑名单覆盖 `rm/mv/cp/dd/touch/mkdir/ln/chmod/...`、Windows `del/move/copy/...`、PowerShell `New-Item/Set-Content/Out-File/...`，以及 `git add/commit/checkout/reset/...`、`npm install/...`、`pip install/...`、`cargo add/...` 等子命令。
- 注释坦诚局限："It will not catch every possible mutation (e.g. `python -c \"open(..., 'w')\"` or commands hidden inside a quoted `bash -c` string)"。
- 该 hook 由 `runtime-builder.ts:578-600` 在 `mode === "plan"` 时注册为 beforeTool extension；模式切换会重建 runtime，因此 guard 随模式出现/消失。
- **不存在**运行时命令风险分级、危险命令二次确认、`requires_approval` 模型标记的实际执行。`requires_approval` 只出现在旧 prompt 的错误示例里（`apps/vscode/src/core/prompts/responses.ts:113-122`）和它的测试中；新 SDK 的工具 schema 没有这个字段。
- 文档 `docs/features/auto-approve.mdx` 仍写 "The model marks each command with a `requires_approval` flag... Execute safe commands covers safe commands." 当前代码里 `executeSafeCommands` 实际是"是否自动批准所有命令"的单一开关（`sdk-tool-policies.ts:56`，测试也写明 "uses executeSafeCommands as the single command approval flag"）。这是文档/实现漂移，也是 WitCode 不应照搬的弱点。

### 1.6 本节主要来源

- `apps/vscode/src/shared/AutoApprovalSettings.ts`
- `apps/vscode/src/sdk/sdk-tool-policies.ts`
- `apps/vscode/src/sdk/sdk-interaction-coordinator.ts`
- `apps/vscode/src/sdk/sdk-diff-edit-coordinator.ts`
- `apps/vscode/src/sdk/message-translator.ts`
- `apps/vscode/src/shared/ExtensionMessage.ts`
- `apps/vscode/webview-ui/src/components/chat/chat-view/shared/buttonConfig.ts`
- `apps/vscode/webview-ui/src/components/chat/auto-approve-menu/*`
- `apps/vscode/webview-ui/src/components/chat/DiffEditRow.tsx`
- `sdk/packages/agents/src/agent-runtime.ts`
- `sdk/packages/shared/src/llms/tools.ts`
- `sdk/packages/core/src/extensions/tools/command-guard.ts` / `command-guard-extension.ts`
- `apps/vscode/src/core/prompts/responses.ts`

---

## 2. Plan / Act 模式

### 2.1 语义

`docs/core-workflows/plan-and-act.mdx` 的产品语义：

- Plan：探索、分析、讨论方案，不改文件、不执行变更命令；
- Act：执行计划，可改文件、跑命令；
- 切换保留完整对话历史，无需重复上下文；
- 可为两个模式配置不同模型（`planModeApiProvider` / `actModeApiProvider`，`SdkController.ts:860, 1310`）；
- 推荐 Plan → Act；小任务可直接 Act；大任务用 `/deep-planning`。

代码中的模式枚举更宽：`AgentMode = "act" | "plan" | "yolo" | "zen"`（`sdk/packages/shared/src/session/runtime-config.ts:3`）。`zen` 仅出现在云端/handoff schema，未见本地实现；`yolo` 有独立 preset。

### 2.2 工具可用性差异（preset）

`sdk/packages/core/src/extensions/tools/presets.ts:20-111`

| 工具 | act | plan | yolo |
|---|---|---|---|
| read_files | 是 | 是 | 是 |
| search_codebase | 是 | 是 | 否 |
| run_commands | 是 | 是（命令 guard） | 是 |
| fetch_web_content | 是 | 是 | 否 |
| apply_patch | 否（可由 model routing 打开） | 否 | 否 |
| editor | 是 | **否** | 是 |
| skills | 是 | 是 | 否 |
| ask_question | 是 | 是 | 否 |
| submit_and_exit | 否 | 否 | 是 |
| spawn_agent | 是 | 是 | 否 |
| agent_teams | 是 | 是 | 否 |

补充：

- Plan 模式保留 `run_commands` 是有意设计：读代码/看 git 状态需要 shell；硬约束靠 `createPlanModeCommandGuardExtension`，只拦"像改文件"的命令，不拦只读命令。
- VSCode adapter 明确设置 `enableSpawnAgent: false`、`enableAgentTeams: false`（`apps/vscode/src/sdk/cline-session-factory.ts:1170-1174`），所以 VS Code 里 spawn/teams 不生效；文档 `subagents.mdx` 也写 "VS Code and JetBrains extensions don't use them."
- YOLO preset 的工具集反而更窄（无 search/web/skills/ask/spawn/teams），但 `createToolPoliciesWithPreset("yolo")` 给 `"*"` 和所有默认工具 `{enabled:true, autoApprove:true}`，即"工具少但全自动"。

### 2.3 切换时机与实现：重建 session，而非只换提示词

`apps/vscode/src/sdk/sdk-mode-coordinator.ts:113-280`

1. `togglePlanActMode()` 在 `rebuilds.runExclusive` 内执行，先等所有 in-flight session start 落定，避免"看的时候没 session，只改设置，结果新 session 用错模式工具"。
2. 云 session 是 Act-only，直接拒绝；设置和 active session 模式都相同则 no-op。
3. 若存在 active session：
   - 判断是否已"呈现计划"：最新 finalized 的 assistant 结果必须是 `say:"plan_completion_result"`，且 `!isRunning`，turnPhase 为 `awaiting_followup|completed`；
   - `autoContinue = (target === "act" && planPresented)`；只有这种情况会把用户可选输入/图片/文件作为 continuation 发过去；
   - 若正在运行：先 `cancelRunningTurnForModeChange`（中止当前 turn）；
   - 等待 turn send 完成（避免刚发送就切换、prompt 还没进历史导致丢失）；
   - `loadInitialMessages(oldHost, oldSessionId)` → 用新模式 `config.sessionConfigBuilder.build()` → `config.sessionId = oldSessionId` → 重新 `startSession`，seeding 历史；
   - 失败/无 auth 时回滚 mode 设置，保持 UI 与真实工具一致。
4. 无 active session：只 `setGlobalState("mode")` 并刷新 webview。
5. 模式提示通过用户消息包装 `<user_input mode="...">` 和 `<mode_notice>` 下发（`sdk/packages/shared/src/prompt/cline.ts:15-17`），模型据此知道模式切换。

含义：**模式切换等价于"同一 session id 下重建 runtime + 工具集 + system prompt"**，历史保留；不是 WitCode §5.4 所说的"下一个 user message 前的 system prompt 组装时刻"那种纯原子挂载，而是先中止、再重建。好处是工具集与 prompt 严格一致；代价是运行中切换会打断当前 turn。

### 2.4 Plan 模式的系统提示词

`sdk/packages/shared/src/prompt/cline.ts:28-53`

- `PLAN_MODE_INSTRUCTIONS_BASE`：明确"explore, analyze, plan -- not execute"；禁止编辑/破坏性命令；`run_commands` 仅只读；列出会被硬拦的命令类别；要求以结构化 outline 呈现计划、解释 tradeoff。
- `PLAN_MODE_INSTRUCTIONS`（CLI/有 `switch_to_act_mode` 工具时）：用户明确批准计划后调用 `switch_to_act_mode`；不得在同一 turn 里"呈现计划 + 立即执行"；不得把原始需求当批准。
- `PLAN_MODE_INSTRUCTIONS_MANUAL_SWITCH`（VS Code 无该工具时）：要求用户手动切 Plan/Act，并让模型说 "toggle to Act mode"。
- `planModeSwitchTool` 选项由宿主决定；VS Code `buildClineSystemPrompt({ planModeSwitchTool: false })`（`cline-session-factory.ts:1060-1063`）。

### 2.5 模式相关缺口 / 风险

- Plan 的"只读"不是沙箱，只是工具集 + 命令黑名单；`python -c`、`bash -c` 等可绕过，源码注释已承认。
- Plan 模式下 `apply_patch` 被 preset 禁用，但 model routing 规则只在 `mode: "act"` 生效（`model-tool-routing.ts`），所以不会意外打开。
- 运行中切模式会 cancel 当前 turn；用户可能感知为"切模式把我的任务停了"。
- `plan_completion_result` 是 turn 结束时推断的 UI 行（`ExtensionMessage.ts` 注释 "turn-final plan-mode response inferred at turn end (SDK path)"），不是模型显式调用的完成工具；因此 auto-continue 判定依赖 UI 翻译层，存在与真实"计划已呈现"不完全等价的风险。

### 2.6 本节主要来源

- `docs/core-workflows/plan-and-act.mdx`
- `sdk/packages/core/src/extensions/tools/presets.ts`
- `sdk/packages/core/src/extensions/tools/command-guard.ts`
- `sdk/packages/core/src/extensions/tools/command-guard-extension.ts`
- `sdk/packages/core/src/runtime/orchestration/runtime-builder.ts`（402, 578-600）
- `sdk/packages/shared/src/session/runtime-config.ts`
- `sdk/packages/shared/src/prompt/cline.ts`
- `apps/vscode/src/sdk/sdk-mode-coordinator.ts`
- `apps/vscode/src/sdk/cline-session-factory.ts`
- `apps/vscode/src/sdk/sdk-tool-policies.ts`

---

## 3. Checkpoints

### 3.1 当前实现不是 shadow git，而是"用户仓库 + 私有 ref"

代码事实（`sdk/packages/core/src/hooks/checkpoint-hooks.ts`）：

- 创建快照：`createWorktreeStashCommit(cwd, scratchDir, message)`
  - 先 `git stash create <message>` 捕获 tracked 变更；
  - 再为 untracked（非 ignored）文件创建一个独立 commit（third parent），因为 `git stash create` 不含 untracked；
  - 把 stash commit 的 tree + base + index parent + untracked parent 合成为新的 `commit-tree`，形成 `git stash apply` 可识别的多父提交；
  - tracked 工作树干净但有 untracked 时，合成一个以 HEAD tree 为基础的 stash-shape commit；
  - 完全没有变更时返回 undefined，回退到 HEAD commit checkpoint。
- untracked 捕获用持久化 `GIT_INDEX_FILE`（`checkpointScratchDir(cwd, sessionId)`，按 cwd+session hash 放在 Cline data dir 下），避免每轮重新 hash 所有 untracked 文件；带 `core.ignorestat=false`、`core.splitIndex=false` 防止用户 git 配置破坏跨轮检测；14 天未用的 scratch dir 会被清理。
- 存储：私有 ref `refs/cline/checkpoints/{sessionId}/{runCount}`，不写 `refs/stash`，因此不出现在用户 `git stash list`，但对象可达、GC 安全。
- 删除 session 时 `deleteCheckpointRefs()` 清 refs + scratch dir；`retainCheckpointRefs()` 在 restore 后保留 <= 目标 run 的历史 ref。

### 3.2 快照时机与粒度

- 只在**每个 root agent run 的第一次 model 请求前**创建一次（`beforeModel` 且 `snapshot.parentAgentId == null && iteration === 1`），不是"每次工具调用后"。
- 粒度是 `runCount`：用户消息回合数（`countUserRunMessages`），不是消息序号、也不是 tool step。
- 判断"是否值得新建"：
  - 本 run 是否引入了新的 user run（`introducedUserRun`）；
  - 或持久化历史里是否已有同 `runCount` 的 checkpoint（`alreadyCheckpointed`，进程重启后仍有效）；
  - 两者都为假（例如 continuation/resume 重跑已 checkpoint 的 run）则跳过，避免把已经变脏的 workspace 覆盖掉 pre-run 快照。
- compaction 生成的 summary 消息带 `userRunSpan`，`countUserRunMessages` 按 span 计数，因此压缩后 run 编号仍稳定（`checkpoint-hooks.ts:669-673`；`compaction-shared.ts:44-52`）。
- 子代理不创建 checkpoint（`parentAgentId != null` 直接 return）。

这与 `docs/core-workflows/checkpoints.mdx` 的 "After each tool use... commits the current state" 明显不一致：当前代码是"每用户回合一次"，docs 是旧版 shadow-repo 行为。

### 3.3 恢复：三种组合 + 事务

API 类型（`apps/vscode/src/shared/WebviewMessage.ts:21`）：

```ts
type ClineCheckpointRestore = "task" | "workspace" | "taskAndWorkspace"
```

核心恢复（`sdk/packages/core/src/session/checkpoint-restore.ts`）：

- `createCheckpointRestorePlan()`：按 `checkpointRunCount` 找到"<= 该 run 的最近 checkpoint"；messages 侧 `trimMessagesToCheckpoint()` 用 `findUserRunMessage()` 定位该 run 的 user message 并截断到它（含）。
- `applyCheckpointToWorktree()`：
  - 校验是 git repo、checkpoint 对象存在；
  - `restoreBase = (kind === "commit") ? ref : ref^{1}`；
  - **HEAD CAS 守卫**：当前 HEAD 必须等于 restoreBase，否则拒绝并提示"有 N 个 commit 会被删掉，请只恢复聊天或手动 reset"；不会静默把用户 commit 从分支上打掉；
  - `git update-ref HEAD <restoreBase> <currentHead>` 做原子比较交换，再 `reset --hard` 同步 index/worktree；
  - 若 checkpoint 捕获了 untracked（third parent），恢复时 `git clean -fd` 后从 third parent 恢复 untracked 文件（`checkpointCapturedUntracked`）。
- `beginWorktreeRestoreTransaction()`：恢复前把**当前**工作树（含 untracked）用 `stash push --include-untracked` 捕获，移到私有 ref `refs/cline/restore-transactions/{uuid}`，立即 `stash drop`；成功 `commit()` 删除私有 ref，失败 `rollback()` 用 `reset --hard + clean -fd + stash apply --index` 还原。目的是恢复失败时不丢用户当前改动。
- `SessionVersioningService.restoreCheckpoint()`（`sdk/packages/core/src/session/session-versioning-service.ts:142-260`）：
  - messages 恢复必须提供 `start`（新建 session 的输入）；
  - `omitCheckpointMessageFromSession` 为真时用 `trimMessagesBeforeUserRun`（不含该 user message，用于"重新发送编辑后的消息"）；
  - 先启动新 session，再应用 workspace；任一步失败会清理新 session；
  - 返回 `sourceSnapshot` / `restoredSnapshot` / checkpoint。
- VS Code 调用（`apps/vscode/src/sdk/SdkController.ts:1943-2043`）：
  - `restoreMessages = task|taskAndWorkspace`，`restoreWorkspace = workspace|taskAndWorkspace`；
  - 正在跑则先 `cancelTask()`；
  - messages 恢复时用 `findVisibleCheckpointUserMessageByRun` 找到 UI 上对应 user message，截断 UI 消息并新建 TaskProxy；
  - `checkpointRestoreInput` 把被恢复的 user 文本/图片/文件回填到输入框，让用户确认后重发。

### 3.4 Compare / View Changes

- `checkpoint-diff.ts`：`compareCheckpointToWorkspace()` 比较 checkpoint 的 tracked tree + checkpoint-time untracked blobs 与当前工作树；只返回内容不同的文件；用 `git cat-file --batch` 批量读 blob，避免每文件一个 git 进程；50MB 输出上限；路径逃逸 workspace 会抛错。
- `buildCheckpointWorkspaceDiff()`：对 tracked 变更用 `git diff` 列路径，untracked 用 `ls-files --others`，checkpoint untracked 用 third parent 的树；最后按内容相等过滤。
- UI：`CompletionOutputRow.tsx` 的 "View Changes" 只在最新 finalized 完成行、且 `checkpointLatestChangesCount() > 0` 时显示；点击 `checkpointViewLatestChanges()` 打开多文件 diff。
- 旧文档的 "Compare / Restore 三选项菜单" 在当前 webview 中未找到对应组件；当前可见的恢复入口主要是 user message 编辑时的 "Reset Code"（`UserMessage.tsx`，`editMessageAndRegenerate` + `restoreWorkspace:true`）和 core API。`checkpointRestore` gRPC 还在，但新 UI 未挂完整菜单。这是又一处 docs/实现漂移。

### 3.5 局限 / 风险

- 必须有 git repo；非 git 工作区无 checkpoint。
- 快照只覆盖每个 user run 开始前；同一 run 内多个工具步骤之间不能回滚到中间态。
- 恢复 workspace 要求 HEAD 未移动；用户中途 commit/rebase 会被拒绝（这是安全设计，但 UX 上会"不能一键恢复"）。
- untracked 捕获对超大/大量 untracked 文件成本高；`checkpoint.snapshot` telemetry 记录 outcome/duration 但不记路径/内容。
- 文档仍是 shadow git 叙事，容易让实现者误判隔离性与粒度。

### 3.6 本节主要来源

- `sdk/packages/core/src/hooks/checkpoint-hooks.ts`
- `sdk/packages/core/src/session/checkpoint-restore.ts`
- `sdk/packages/core/src/session/checkpoint-diff.ts`
- `sdk/packages/core/src/session/session-versioning-service.ts`
- `sdk/packages/core/src/session/session-snapshot.ts`
- `sdk/packages/core/src/types/config.ts`（CoreCheckpointConfig，184-210）
- `apps/vscode/src/sdk/SdkController.ts`（1943-2043）
- `apps/vscode/src/sdk/sdk-checkpoints.ts`
- `apps/vscode/src/shared/WebviewMessage.ts`
- `apps/vscode/webview-ui/src/components/chat/CompletionOutputRow.tsx`
- `apps/vscode/webview-ui/src/components/chat/UserMessage.tsx`
- `docs/core-workflows/checkpoints.mdx`（旧叙事）

---

## 4. 上下文管理

### 4.1 配置与默认值

- VS Code 设置 `useAutoCondense` 默认 `true`（`apps/vscode/src/shared/storage/state-keys.ts:283`；`FeatureSettingsSection.tsx` 的 "Auto Compact"）。
- 会话配置（`apps/vscode/src/sdk/cline-session-factory.ts:1080-1175`）：
  - `useAutoCondense` 为真时传 `compaction: { enabled: true, strategy: compactionStrategy }`；
  - `compactionStrategy` 全局默认 `"agentic"`（`sdk/packages/core/src/services/global-settings.ts:259-261`）；
  - UI 可选 Basic / Agentic（`FeatureSettingsSection.tsx:200-214`）。
- `CoreCompactionConfig`：`{enabled, strategy, preserveRecentTokens, summarizer, compact?}`（`sdk/packages/core/src/types/config.ts:157-170`）；`compact` 允许宿主完全自定义。
- `CoreSessionConfig.compaction?` 缺省即不压缩；`enabled !== true` 时 `createContextCompactionPrepareTurn` 返回 undefined（`compaction.ts:290-294`）。

### 4.2 触发阈值

`sdk/packages/core/src/extensions/context/compaction-shared.ts:15-32`

```ts
DEFAULT_MAX_INPUT_TOKENS = 128_000
CONTEXT_WINDOW_INPUT_RATIO = 0.9        // 只有 contextWindow 时，可用输入 = 90%
COMPACTION_TRIGGER_RATIO = 0.9          // 请求输入达到可用预算的 90% 触发
DEFAULT_TARGET_RATIO = 0.7              // 压缩后目标 70%
DEFAULT_PRESERVE_RECENT_TOKENS = 20_000 // 最近 20k 原文保留
DEFAULT_SUMMARY_MAX_OUTPUT_TOKENS = 8_192
TOOL_RESULT_CHAR_LIMIT = 2_000          // 摘要输入里工具结果截断
FILE_CONTENT_CHAR_LIMIT = 2_000
```

- 有效输入预算：`maxInputTokens` 优先，且不超过 `contextWindow`；只有 context window 时取 `contextWindow * 0.9`（`resolveEffectiveMaxInputTokens`）。
- 请求 token 估算 = system prompt + messages + tools（`estimateRequestInputTokens`）；触发条件是 `requestInputTokens >= maxInputTokens * 0.9`。
- 估算修正：如果 provider 上一轮实际 input tokens 比当前估算还高，说明 char-based 估算低估，按比例缩小预算；修正系数上限 4 倍（`MAX_INPUT_UNDERESTIMATE_FACTOR`），避免估算过小导致每轮都压。
- 模型未知 `maxInputTokens/contextWindow` 时，`auto` 模式**不压缩**（注释：未知上限不是"满了"的证据）；manual 和 overflow recovery 才用 `DEFAULT_MAX_INPUT_TOKENS`。
- `overflowRecovery` 强制压缩并走 deterministic basic 策略，因为"恢复不能依赖再一次成功 LLM 请求"（`compaction.ts:46-53`）。

### 4.3 Agentic 压缩（默认）

`sdk/packages/core/src/extensions/context/agentic-compaction.ts` + `summarize-conversation.ts`

- 用独立 summarizer 连接（`resolveSummarizerConfig`，可配 `providerId/modelId/apiKey/...`），system prompt：
  > "Write a concise, factual continuation note for another coding agent, ideally under 800 words. Start with the concrete goal. Include the current state, relevant decisions and constraints, unfinished work and next steps, and verification performed or still missing. Distinguish established facts from assumptions..."
- 摘要输入预算：`MAX_INPUT_TOKENS = 32_000`，`MAX_OUTPUT_CHARS = 12_000`，`maxOutputTokens` 默认 8192。
- 保留策略：
  - 去掉 thinking；
  - 保留 previous summary（`findLatestSummaryIndex`）；
  - 保留最新 user turn 和最新 assistant response（`latestUser` 之后最后一个 assistant 起的尾部）；
  - 更早消息投影到剩余预算；工具结果截 2k 字符、文件内容截 2k；
  - 要求 budget projection 能装入，否则报错（不会硬塞）。
- 失败处理：摘要为空 / incomplete / 模型调用了工具 / 预算装不下 → 返回 undefined，由上层记录 `task.compaction_skipped`；不会把半截摘要写入。
- 输出：一条 summary message（`displayRole:"system"`，metadata 含 `kind:"compaction_summary"`, `userRunSpan`, `details:{readFiles,modifiedFiles}`, `tokensBefore`, `generatedAt`）+ 保留的最近尾部；`ensureFilesSection()` 保证文件清单存在。
- `preserveRecentTokens` 默认 20k 决定 `cutIndex`（最近尾部保留多少）。

### 4.4 Basic 压缩（确定性 / overflow 兜底）

`sdk/packages/core/src/extensions/context/basic-compaction.ts:452-660`

目标：不调用 LLM，也能把上下文压到 target。

- 只处理 role=user 的"typed turn start"消息；所有 typed user prompt 都保留（sanitize 空文本）。
- 附件只保留最新一条 user prompt 的 file/image block；旧 prompt 的附件丢弃（文件路径由摘要清单承载）。
- 之前 compaction 的输出（`isPreservedByCompaction`）冻结，不再二次折叠。
- 最新 typed turn：从尾部向前按预算保留，遇到非 assistant 起始则跳过，保证 tool_use/tool_result 成对（tool pair 不被切半）。
- 更早 typed turn：每轮尽量保留"结论性 assistant 回答"（跳过带 tool_use 的 assistant），从新到旧填预算。
- 被丢掉的工作用 `<SYSTEM_NOTICE>Earlier context was compacted. Summary of your actions...` 概括：工具活动摘要 + 最近 3 条 assistant 文本（`PRESERVED_ASSISTANT_TEXT_COUNT = 3`）。
- 安全阀：估算漂移时用 budget projection 再裁，但保留"typed prompts + 之前摘要"的地板；trigger 仍是硬上限。

### 4.5 投影 vs 持久化：canonical transcript 不被改写

- `AgentConfig.prepareTurn` 文档（`sdk/packages/shared/src/agents/types.ts:845-860`）：返回值只影响**本次 provider 请求**，不替换 canonical runtime transcript，不持久化为 session history，也不反映到 `AgentRunResult.messages`。
- `SessionRuntime.createRuntimePrepareTurn()`（`session-runtime-orchestrator.ts:1243-1290`）把 agent messages 转成 `MessageWithMetadata`，调用 core 的 `prepareTurn`，返回 messages/systemPrompt 给本次请求。
- VS Code 手动 `/compact`（`apps/vscode/src/sdk/sdk-compaction.ts` + `sdk-compaction-coordinator.ts`）：
  - 读当前 transcript；
  - 调 `createContextCompactionPrepareTurn(..., {mode:"manual"})` 强制 enabled；
  - 返回的 compacted messages 存成 `SessionCompactionState` sidecar（`session-compaction.ts`），不替换 canonical transcript；
  - 后续 turn/resume 使用 sidecar 作为工作上下文，保存的消息保持原样；
  - 不允许 turn 运行中压缩（提示 "Cannot compact while a response is in progress"）。
- Core `local-runtime-host.ts` 把 compaction sidecar 持久化到 session artifacts，并用 conversationId 校验，避免把别的会话的 sidecar 投影进来。

### 4.6 截断层（多层）

| 层 | 上限 | 行为 | 来源 |
|---|---|---|---|
| read_files | 2000 行 / 48k 字符/次 | 超过则分页；单行 2k 截断；报告总行数 | `executors/output-limits.ts` |
| run_commands | 48k 字符 | head/tail 保留，中间省略 + 提示 refine | 同上 |
| search_codebase | 48k 字符 | 同上 | 同上 |
| message builder 工具结果 | 8k 字符（默认） | 中间截断；read 工具另有过期文件重写 | `session/services/message-builder.ts:29` |
| message builder 文件内容 | 50k 字符 | 中间截断 | 同上:34 |
| 总文本预算 | 6MB | 超预算时按比例裁 | 同上:39 |
| assistant 文本 | 200k 字符 | 中间截断 | 同上:40 |
| assistant 工具标记 | 12k 字符 | 重复 tool-call markup 折叠 | 同上:41 |
| @-mention 文件 | 400KB | 截断 + `[FILE TRUNCATED]` + 建议用 search/grep | `apps/vscode/src/shared/content-limits.ts` |
| compaction 摘要输入 | 工具 2k / 文件 2k | 投影时截断 | `compaction-shared.ts:56-57` |

### 4.7 Oversized tool result：`cline://cache` 指针（L1 的近亲）

- 只对声明 `resultPolicy: "cache-oversized"` 的工具启用：MCP 工具（`extensions/mcp/tools.ts:31`）、plugin 工具、artifact publish、composio、ux_verification 等；内置 read/command/search 不走这个缓存（它们有自己的 48k 截断）。
- `SessionRuntime` 的 `afterTool`：如果 preview 文本超过 `maxCachedResultChars`，把完整输出存进 `ToolResultCache`（YAML 可读格式），得到 `cline://cache/{sessionId}/{uuid}.result.txt`。
- message builder 投影时：超长结果做中间截断，并附一条 notice：
  > "Full result is temporarily saved to cline://cache/.... Only read_files can access this cache URI. Use read_files with specific line ranges if omitted content is needed."
- `read_files` executor 识别 `cline://cache` URI 并从 `context.metadata.toolResultCache` 读取（`executors/file-read.ts:220-224`）。
- 缓存是**易失**的：LRU，16MB 上限，5 个 idle iteration 未读即逐出；miss 时返回固定文案，明确让模型"重新发起工具调用，不要重复有副作用的动作"（`TOOL_RESULT_CACHE_MISS`）。
- 这是一个非常接近 WitCode §10.1 L1 microcompact 的机制：**截断 + 指针 + 可召回**；但只覆盖部分工具，不是统一策略。

### 4.8 @-mention 与大文件

`apps/vscode/src/core/mentions/index.ts`

- 支持：`@/path/file`、`@/path/folder/`、`@workspace:name/path`、URL、`@problems`、`@terminal`、`@git-changes`、7-40 位 commit hash。
- 文件：二进制检测 → `(Binary file, unable to display content)`；文本经 `extractTextFromFile()`，超过 400KB 截断（`truncateContent`, `content-limits.ts`），提示用 `search_files` 或 `grep/head/tail` 定向读取。
- 文件夹：**只列直接子项**，不递归；对每个直接子文件读取内容并包 `<file_content>`；目录只显示名字。
- 多 root：不带 workspace hint 时并行搜索所有 root；唯一命中则带 workspace 名；多个命中全部输出；带 hint 只搜指定 root。
- 防御：裸 `@/` 被跳过（注释：会展开整个 workspace、膨胀上下文、可触发递归）。
- 展开结果是**完整内容内联**到 user message 的 `<file_content>`，不是指针；后续 compaction 才可能把它压缩。对大文件/文件夹，这会直接把大量 token 塞进当前 user turn，且 `userRunSpan` 计为 1 个 run。
- 另有 `FileContextTracker` 记录 `file_mentioned`，供过期文件检测/重写使用（message-builder 的 outdated-file-content rewrite）。

### 4.9 上下文管理缺口 / 风险

- 没有 WitCode §10.1 的 L2 "按轮次结构化摘要" 与 L3 "快照重建" 的明确分层；Cline 只有"summary + 保留尾部"一档（agentic）或"确定性裁剪"一档（basic）。
- 没有压缩失败自动降级到小模型：agentic 失败返回 undefined，basic 只在 overflow 时强制；`summarizer` 可配置，但无 chain/fallback 策略。
- 压缩动作有 telemetry（`task.compaction_executed/skipped`）和 UI row（CompactionRow），但不像 WitCode 那样写 `context/compacted` 可回放日志。
- @-mention 是"全文注入"，不是"文件引用 + 按需读取"；大文件夹会非常贵。
- 只有部分工具结果有指针缓存；命令/搜索的 48k 截断是**不可召回**的（中间内容直接丢失）。
- `auto` 模式下未知模型上限不压缩，长期任务可能突然撞 provider 上限；靠一次 overflow recovery 兜底。

### 4.10 本节主要来源

- `sdk/packages/core/src/extensions/context/compaction.ts`
- `sdk/packages/core/src/extensions/context/compaction-shared.ts`
- `sdk/packages/core/src/extensions/context/basic-compaction.ts`
- `sdk/packages/core/src/extensions/context/agentic-compaction.ts`
- `sdk/packages/core/src/extensions/context/summarize-conversation.ts`
- `sdk/packages/core/src/extensions/context/summary-generation.ts`
- `sdk/packages/core/src/session/services/message-builder.ts`
- `sdk/packages/core/src/session/services/tool-result-cache.ts`
- `sdk/packages/core/src/session/models/session-compaction.ts`
- `sdk/packages/core/src/extensions/tools/executors/output-limits.ts`
- `sdk/packages/core/src/extensions/tools/executors/file-read.ts`
- `apps/vscode/src/sdk/sdk-compaction.ts` / `sdk-compaction-coordinator.ts`
- `apps/vscode/src/sdk/cline-session-factory.ts`（1080-1175）
- `apps/vscode/src/core/mentions/index.ts`
- `apps/vscode/src/shared/content-limits.ts`
- `apps/vscode/src/shared/storage/state-keys.ts`
- `docs/features/auto-compact.mdx`

---

## 5. Tasks 任务系统与恢复

### 5.1 "Task = session" 的新模型

- 旧版 Cline 的 `src/core/task` 已被 SDK 取代；现在一个 Task 就是一个 `SessionRecord`（`sessions.db` + 每 session 的 messages/manifest/compaction artifacts）。
- 会话类型字段：`sessionId`, `source`（core/cli/subagent/desktop/kanban/api/web/vscode/enterprise/ide/jetbrains）, `pid`, `startedAt`, `endedAt`, `status`, `interactive`, `provider`, `model`, `cwd`, `workspaceRoot`, `teamName`, `enableTools`, `enableSpawn`, `enableTeams`, `parentSessionId`, `parentAgentId`, `agentId`, `conversationId`, `isSubagent`, `prompt`, `metadata`, `messagesPath`（`sdk/packages/shared/src/session/records.ts:1-50`; `sdk/packages/core/src/session/stores/session-manifest-store.ts` / `sqlite-session-store.ts`）。
- 状态闭集（`SESSION_STATUS_VALUES`）：
  - 非终态：`idle`, `running`, `pending`；
  - 终态：`completed`, `failed`, `cancelled`。
  - 没有单独的 `interrupted` 终态；中断/取消用 `cancelled`，进程外部退出由 reconciler 标 `failed`。
- 持久化三部分：
  1. SQLite `sessions.db`（`SqliteSessionStore`，WAL 由 `@cline/shared/db` 的 `loadSqliteDb` 负责）——结构化索引/状态/`status_lock` OCC；
  2. 每 session 的 `messages` artifact（JSON）+ `manifest`（JSON，含 status/endedAt/exitCode/metadata）；
  3. compaction sidecar（`session-compaction`）。
- OCC：`updateSessionStatus` 用 `statusLock` + `withOccRetry`（最多 4 次）避免并发覆盖。

### 5.2 崩溃/外部退出恢复

`sdk/packages/core/src/session/services/persistence-service.ts:445-514`

- `reconcileDeadRunningSession()`：当 status 非终态且 `pid` 不存活（`isPidAlive`）时，标为：
  - `status: "failed"`, `exitCode: 1`, `endedAt: now`；
  - metadata 写 `terminal_marker: "failed_external_process_exit"`, `terminal_marker_at`, `terminal_marker_pid`, `terminal_marker_source: "stale_session_reconciler"`；
  - 同步把子 session（team children）标 `failed`；
  - 写 manifest + stale hook log。
- `listSessions()` 会先 `reconcileDeadSessions(scanLimit)`，所以打开历史列表就会修复"僵尸 running"。
- 这是"进程存活探测 + 标失败"，不是 WitCode §9 那种"从最后一条完整事件重放"。Cline 的 transcripts 是消息快照，不是 append-only 事件流。

### 5.3 历史与搜索

- `sdk/packages/core/src/session/search/session-history-search.ts`：
  - SQLite FTS5 索引（`INDEX_VERSION = 2`）；
  - 每 session 最多索引 128KB 文本（`MAX_INDEXED_TEXT_LENGTH`），最多 100k sessions，2000 候选；
  - 跳过 `data/image/images/reasoning/thinking/metadata` 字段；
  - query 按空白分词并加 `*` 前缀，`AND` 连接；
  - BM25 权重按列位置（title 权重高、body 次之）；
  - 5 分钟 reconcile 间隔。
- `apps/vscode/src/sdk/sdk-task-history.ts` 把 SDK session 历史映射成 `HistoryItem`（title、ts、tokens、cost、favorite、size、modelId、legacyTask），并合并 cloud sessions。旧 legacy task 从 `state/taskHistory.json` + `tasks/<id>/` 读取（`legacy-state-reader.ts`）。
- UI：`apps/vscode/webview-ui/src/components/history/HistoryView.tsx`；文档 `docs/core-workflows/task-management.mdx` 描述搜索、排序（Newest/Oldest、Most Expensive/Most Tokens、Most Relevant、Favorites）、favorite 保护。

### 5.4 恢复（Resume）流程

`apps/vscode/src/sdk/sdk-task-control-coordinator.ts` + `sdk-followup-coordinator.ts` + `sdk-task-resume.ts`

1. 打开历史 task：`showTaskWithId(taskId)`
   - 读取 `HistoryItem` 和 session status；
   - 加载 `ClineMessages`；
   - 如果是 legacy task，加一条警告 "This is a legacy task. It may not work as well because tool names may have changed."；
   - 根据 session status 在末尾追加 `ask:"resume_completed_task"`（completed）或 `ask:"resume_task"`（其它/未知）；
   - 设置 TurnPhase 为 `completed` 或 `resumable`。
2. 点击 Resume：`resumeSessionFromTask(task, prompt?, images?, files?)`
   - `prepareTaskResumeStartInput(taskId)`：
     - `findHistoryItem` 拿 `cwdOnTaskInitialization`；
     - 读取全局 mode，构建 session config；
     - `config.sessionId = taskId`（复用原 id）；
     - 从持久化读 initialMessages；legacy task 用 `legacyApiHistoryToSdkMessages` 转换并合并 UI 消息；
   - `startNewSession({...resumeStart, interactive:true})` 用 `initialMessages` seed；
   - 更新 history item 的 ts/model；
   - 发送 `prompt?.trim() || "[TASK RESUMPTION] Please continue where you left off."`（`TASK_RESUMPTION_PROMPT`，`sdk-followup-coordinator.ts:27`）；
   - 该 synthetic prompt 以 `[TASK RESUMPTION]` 前缀被 `isSyntheticUserPrompt` 隐藏，不进入可见 transcript。
3. 取消/中断：`cancelTask()` 先 raise cancel fence（旧 epoch 事件丢弃），abort SDK session，追加 `resume_task` ask，TurnPhase `resumable`。
4. 切换 task：`clearPending("Task switched")` 拒绝旧审批，`endActiveSession("showTaskWithId")`，加载新 task。

关键差异：Cline 的 resume 是"用保存的消息重新 seed 一个新 session"，不是"在原进程/原日志上继续"；`initialMessages` 是完整消息快照，没有 `step/end` 游标或 WAL replay。对 WitCode §9，这是反面参照：WitCode 要的"未闭合 step 标 interrupted + 回放到最后一致点"在 Cline 中不存在。

### 5.5 手动压缩与任务恢复的交互

- `sdk-compaction-coordinator.ts` 支持对"仅展示、无 active session"的历史 task 做压缩：先在隔离 host 里 resume 成临时 session，压缩后写 sidecar，再 dispose；下次真正 resume 时使用该 sidecar。
- 压缩与恢复都在 `rebuilds.runExclusive` 互斥内，避免并发读写 transcript。
- 压缩后的 summary 带 `userRunSpan`，checkpoint 的 `runCount` 仍可映射；`trimMessagesToCheckpoint` 若发现目标 run 被折叠进 summary，会抛 "Run N is folded into a compacted message spanning runs..."；`trimMessagesBeforeUserRun` 更严格，span != 1 直接拒绝 fork。

### 5.6 Agenda / Todo / Scheduled Tasks（另一套"Tasks"）

`docs/features/subagents.mdx` 之外，Cline 还有一套持久任务系统（CLI/桌面，不是 VS Code 会话历史）：

- `sdk/packages/core/src/tasks/task-tool.ts`：统一 `tasks` 工具，`kind: "todo" | "scheduled"`。
  - todo：持久 Agenda 条目，agent 创建需用户批准；用户直接创建则即时 approved；`available_at` 只控制可见性，不是执行定时器。
  - scheduled：一次性 `run_at` 或五段 cron；在用户的 schedules home workspace 中运行，不在当前会话 cwd；要求 prompt 自包含、带绝对路径。
- `AgendaTaskCreateInput`（`sdk/packages/shared/src/tasks.ts:104-130`）：
  - `requiresApproval` 默认 true → 初始 status `pending_approval`，`approvedRevision = null`；false 才 `approved` / revision 1。
  - 字段包括 title/description/instructions/scope/workspaceRoot/cwd/resourcePaths/priority/assignee/modelSelection/mode/systemPrompt/maxIterations/timeoutSeconds/availableAt/expiresAt/automationEligible/createdBy/originSessionId/originTaskId。
- `AgendaTaskManager`（`agenda-task-manager.ts`）：
  - SQLite task store + 文件 spec store（`specs/task-spec-file-store.ts`，支持 workspace `.cline` 文件 reconcile/watcher）；
  - run 生命周期：create/claim/complete/block、scheduled run、abort；
  - durable run status 包含 `interrupted`；`recoverActiveRuns` 把 `queued/running` 重新入队或标 `interrupted`（team 侧同理）。
- 这套系统更接近 WitCode 的"任务/待办/计划执行"，但它是独立于会话历史的领域对象；WitCode 设计时不要把它与 §9 的会话日志恢复混为一谈。

### 5.7 本节主要来源

- `sdk/packages/shared/src/session/records.ts`
- `sdk/packages/core/src/types/common.ts`
- `sdk/packages/core/src/services/storage/sqlite-session-store.ts`
- `sdk/packages/core/src/session/services/persistence-service.ts`
- `sdk/packages/core/src/session/stores/conversation-store.ts`
- `sdk/packages/core/src/session/stores/session-manifest-store.ts`
- `sdk/packages/core/src/session/search/session-history-search.ts`
- `sdk/packages/core/src/session/session-versioning-service.ts`
- `apps/vscode/src/sdk/sdk-task-history.ts`
- `apps/vscode/src/sdk/sdk-task-resume.ts`
- `apps/vscode/src/sdk/sdk-task-control-coordinator.ts`
- `apps/vscode/src/sdk/sdk-followup-coordinator.ts`
- `apps/vscode/src/sdk/sdk-compaction-coordinator.ts`
- `sdk/packages/core/src/tasks/task-tool.ts`
- `sdk/packages/core/src/tasks/agenda-task-manager.ts`
- `sdk/packages/core/src/tasks/store/sqlite-task-store.ts`
- `sdk/packages/shared/src/tasks.ts`
- `docs/core-workflows/task-management.mdx`

---

## 6. 工具声明与文件编辑格式

### 6.1 工具声明：极简 + 策略元数据

`sdk/packages/shared/src/agent.ts:174-240`

```ts
interface AgentToolDefinition {
  name: string;
  description: string;
  inputSchema: Record<string, unknown>;
  resultPolicy?: "cache-oversized";
  lifecycle?: { completesRun?: boolean };
}

interface AgentTool<TInput, TOutput> extends AgentToolDefinition {
  policyDependencies?: readonly string[];
  successContext?: string;
  executionMode?: "sequential" | "parallel";
  timeoutMs?: number;
  retryable?: boolean;
  maxRetries?: number;
  execute(input, context): Promise<TOutput> | TOutput;
}
```

- 没有 `side_effect_scope`、`risk_level`、`read_only`、`destructive`、`always_ask`、`allowed_in_plan_mode`、`deferred` 等 WitCode §6 需要的字段。
- 工具的策略完全由 `toolPolicies`（`enabled/autoApprove`）与宿主审批回调表达；"是否允许在 plan 模式"由 preset 决定，不是工具自身声明。
- `policyDependencies` 用于 wrapper 工具继承被代理工具的禁用/审批限制（例如配置化 agent）。
- `executionMode: "parallel"`：相邻并行调用可重叠；顺序调用形成排序边界。`spawn_agent` 声明为 parallel。
- `lifecycle.completesRun`：工具成功即结束 run；`submit_and_exit` 用此机制。
- `resultPolicy: "cache-oversized"`：超大结果可缓存为 `cline://cache` 指针（见 4.7）。

内置工具目录（`sdk/packages/core/src/extensions/tools/runtime.ts:37-110`）：

`web_search`, `read_files`, `search_codebase`, `run_commands`, `editor`, `fetch_web_content`, `skills`, `ask_question`, `tasks`, `spawn_agent`, `ux_verifier`, `teams`（headless tool names 多个）。

### 6.2 文件编辑：`editor` = 精确 old_text/new_text，非 whole-file

`sdk/packages/core/src/extensions/tools/schemas.ts:198-253`

```ts
EditFileInput = {
  path: string                 // 绝对路径
  old_text?: string            // 必须精确匹配一次；创建新文件时可省略
  new_text: string             // 替换文本 / 新文件内容 / insert 文本
  insert_line?: number|null    // 1-based，给定时在行前插入
}
```

- 三种模式：
  1. `insert_line != null` → 在指定行前插入 `new_text`（`line_count + 1` 可 append）；
  2. 文件不存在且未给 `old_text` → 用 `new_text` 创建文件（自动 mkdir）；
  3. 否则 → `old_text` 精确替换为 `new_text`；要求 `old_text` 在文件中恰好出现一次。
- 输出不是 whole-file，而是**行级 diff 预览**：`createLineDiff()` 去掉公共前缀/后缀，按 `maxDiffLines`（默认 200）分配删除/新增预算，超出显示 "... diff truncated ..."（`executors/editor.ts:74-140`）。
- 行尾：读文件时 readline 去掉 `\r`，模型输出 LF；editor 按目标文件 EOL 规范化，避免混合换行导致后续 exact-match 失败（`executors/line-endings.ts`）。
- 大小限制：`INPUT_ARG_CHAR_LIMIT = 6000`（`schemas.ts:10`）；`old_text/new_text` 超过 6k 字符直接返回错误，建议拆成多次小编辑（`helpers.ts:21-34`）。这是为了减少 timeout/截断，不是硬性模型限制。
- 超时默认 30s，`retryable:false`（编辑有状态，不自动重试）。
- 路径：`restrictToCwd` 默认 true；绝对路径直接接受，相对路径必须落在 cwd 内（`executors/editor.ts:40-63`）。这与工具描述要求"absolute path"一致，但实现允许相对路径（受 cwd 限制）。

历史 `write_to_file` / `replace_in_file` 已不在新默认工具集；`runtime-builder.ts:105-117` 有别名映射：

```
apply_diff → editor
replace_in_file → editor
write_to_file → editor
read_file → read_files
search_files → search_codebase
execute_command / bash → run_commands
attempt_completion → submit_and_exit
```

旧 prompt/错误文案仍引用 `write_to_file`、`replace_in_file`、`SEARCH/REPLACE`（`apps/vscode/src/core/prompts/responses.ts`），属于 legacy/兼容路径。

### 6.3 `apply_patch`：Codex 风格自由格式 patch

`sdk/packages/core/src/extensions/tools/definitions.ts:619-655` + `executors/apply-patch-parser.ts`

- 语法：
  ```
  *** Begin Patch
  *** Update File: path
  @@ optional section
   context
  -old
  +new
   context
  *** End Patch
  ```
- 支持 `*** Add File:`, `*** Update File:`, `*** Delete File:`, `*** Move to:`；`@@` 用于消歧重复代码块；行号不使用，纯上下文定位。
- Add File 每行必须以 `+` 开头；兼容 `%%bash` / `apply_patch <<"EOF"` / ``` 包装，但不推荐。
- 解析器做 Unicode 标点 canonicalize、转义处理、上下文匹配；失败抛 `DiffError`，工具结果 `success:false`。
- 与 `editor` 的分工：`editor` 适合小范围精确替换/创建/插入；`apply_patch` 适合多文件/结构化 patch。
- 默认 act preset **不启用** `apply_patch`，由 model routing 对特定模型打开（见 6.4）。

### 6.4 模型路由：按 provider/model 切换编辑格式

`sdk/packages/core/src/extensions/tools/model-tool-routing.ts:80-110`

```ts
DEFAULT_MODEL_TOOL_ROUTING_RULES = [
  {
    name: "openai-native-use-apply-patch",
    mode: "act",
    providerIdIncludes: ["openai-native"],
    enableTools: ["apply_patch"],
    disableTools: ["editor"],
  },
  {
    name: "codex-and-gpt-use-apply-patch",
    mode: "act",
    modelIdIncludes: ["codex", "gpt"],
    enableTools: ["apply_patch"],
    disableTools: ["editor"],
  },
]
```

- 规则按 provider/model 子串匹配，mode 限定；`enableTools`/`disableTools` 覆盖 preset。
- 这意味着"Cline 的 Profile"不仅换 prompt，还会换**文件编辑工具语义**：GPT/Codex 系用 patch，其它模型用 old/new 精确替换。
- 对 WitCode §5 "Engine Profile 可整体替换 tool_declarations" 是直接先例：不要假设所有模型都用同一种编辑格式。

### 6.5 读取/搜索工具

`read_files`（`definitions.ts:270-305`）：

- 输入支持多个文件，单个文件可带 `start_line/end_line`（1-based inclusive）；
- 每次最多 2000 行 / 48k 字符；超出报告总行数并提示分页；
- 支持 `cline://cache/...` URI（4.7）；
- 二进制非图片文件、大文件不支持；
- 超时默认 10s × 2，`retryable:true`, `maxRetries:1`。

`search_codebase`：regex 搜索，48k 输出上限，中间省略；具体 executor 在 `executors/search.ts`。

`run_commands`：

- 输入可以是字符串数组，也可以是结构化 `{command, args}`（不经 shell 解析）；
- 支持 heredoc 合并（`coalesceSplitHeredocCommands` / `coalesceAdjacentStringHeredocs`）；
- 默认/配置 timeout，`retryable:false`；
- 输出 48k 上限，head/tail 保留。

### 6.6 工具声明与审批的耦合风险

- 因为 `AgentTool` 没有 risk/side-effect 元数据，审批只能按"工具名大类"判断；`editor` 无法区分"创建临时文件"和"删除生产配置"（删除还要靠 `run_commands` 或 `apply_patch`）。
- `apply_patch` 的 `*** Delete File:` 与普通修改共用同一个 `editFiles` 开关；没有 destructive 标记。
- `run_commands` 无法区分只读 `git status` 与 `git push --force`；Plan 模式有黑名单，Act 模式只有"命令类别"总开关。
- 子代理的 `spawn_agent` 没有 `side_effect_declaration`，无法做 WitCode §8.4 的资源互斥；团队系统（team tools）也没有 workspace 级冲突声明，只有 shared task `dependsOn`/assignee。

### 6.7 本节主要来源

- `sdk/packages/shared/src/agent.ts`
- `sdk/packages/shared/src/llms/tools.ts`
- `sdk/packages/core/src/extensions/tools/schemas.ts`
- `sdk/packages/core/src/extensions/tools/definitions.ts`
- `sdk/packages/core/src/extensions/tools/helpers.ts`
- `sdk/packages/core/src/extensions/tools/executors/editor.ts`
- `sdk/packages/core/src/extensions/tools/executors/apply-patch.ts` / `apply-patch-parser.ts`
- `sdk/packages/core/src/extensions/tools/executors/file-read.ts`
- `sdk/packages/core/src/extensions/tools/executors/output-limits.ts`
- `sdk/packages/core/src/extensions/tools/model-tool-routing.ts`
- `sdk/packages/core/src/extensions/tools/presets.ts`
- `sdk/packages/core/src/runtime/orchestration/runtime-builder.ts`（105-117 别名）
- `apps/vscode/src/core/prompts/responses.ts`（legacy 文案）

---

## 7. 对 WitCode 的借鉴建议（标注规格章节）

### 建议 1（§6 审批契约）：借"强制进审批 + 宿主 live 判定"的分层，但补齐核心所有权

Cline 的做法：

- 核心只暴露 `ToolPolicy.autoApprove` + `requestToolApproval`；
- adapter 为所有受控工具强制 `autoApprove:false`，在回调里读取最新 UI 设置决定静默批准或弹窗；
- 拒绝理由带 `NOT a tool or system failure`，明确告诉模型不是环境故障；
- 审批期间有独立 turn phase `awaiting_approval`，任务切换/清理会显式 settle pending。

WitCode 可借：

- 保留"策略先行、审批回调、fail-closed"的水落石出结构；
- **采纳 live-guard 模式**：核心不缓存 UI 的 allow/deny，每次请求在审批阶段读取当前策略快照；这样用户中途改设置不需要重建会话；
- **采纳拒绝文案纪律**：拒绝回灌必须写"已请求、未授予 / 不是工具故障"，编辑工具还要明确"文件未修改"，否则模型会重试或基于未落盘的文本继续改；
- **拒绝不计入 mistake limit**：审批拒绝是正常用户交互，应被错误计数器识别并排除，否则连续拒绝会把 agent 推向 "mistake_limit_reached"；
- **采纳 `awaiting_permission` 作为一等回合相位**，并在 session teardown/task switch 时显式 `cancelled`。

但必须补齐（Cline 的缺口正是 §6 的要求）：

- 审批绑定 `call_id + args_hash`，参数变化则审批失效；
- `allowed-once` 闭集 + answerer 缺失/异常 → `unavailable`；
- `always_ask` 结构化标记不可被 hook allow 抹掉；
- `approved_for_session` / execpolicy amendment 由核心生成并写日志，插件只能看到结果；
- 审计 `approval/asked` / `approval/decided` 与策略事件 `approval/policy`，可回放。

### 建议 2（§9 恢复契约）：借 run 级 checkpoint 的三模式恢复与事务，但升级为事件日志

Cline 可借的具体机制：

- `runCount = 用户回合数` 作为 checkpoint 主键，与 UI 消息、compaction 的 `userRunSpan` 对齐，压缩后仍稳定；
- 恢复三组合 `messages | workspace | both`，messages 恢复用"截到/截到之前"两种 trim 模式，分别对应"保留该 prompt"与"编辑后重发"；
- workspace 恢复前 `stash push --include-untracked` 捕获当前工作树到私有 ref，失败可 rollback；HEAD 不等于快照基点时拒绝恢复，避免打掉用户 commit；
- compare 用 checkpoint tree/untracked blob 与当前工作树做内容 diff，而不是依赖工作区状态。

WitCode 应借其"恢复操作是事务 + 有拒绝条件"的思路，但不要照搬其"消息快照"：

- §9 要求 append-only 事件流 + `deriveMessages(log)`；Cline 是"保存 messages 数组，resume 时重新 seed"，没有 `step/end` 游标，无法精确知道崩溃时哪个工具执行到一半；
- 建议在 WitCode 中把 checkpoint 作为"工作区恢复"的一个 provider，而不是会话恢复的主机制；会话恢复走日志重放；
- `runCount` / `userRunSpan` 这个"用户回合编号"设计很实用，可作为 WitCode 日志投影与 checkpoint 对齐的键；
- Cline 的 SQLite `sessions.db` + 每 session 消息 artifact + FTS5 索引，可作为 §9 "结构化字段/索引 SQLite + 大对象会话目录 + 审计流 jsonl" 三轨的一个现实参照，但 WitCode 要把审计流做成可重放的事件流。

### 建议 3（§10 上下文管理）：借分级阈值、双策略与 L1 指针，补 L2/L3

Cline 可借：

- 固定阈值组合：触发 90%、目标 70%、保留最近 20k tokens；
- 两档策略：
  - agentic：独立 summarizer，固定"continuation note"prompt（目标/现状/决策/未完成/验证/事实 vs 假设），保留最新 user turn + 最新 assistant response，工具/文件内容在摘要输入中截 2k；
  - basic：确定性裁剪，保留所有 user prompt、tool pair 完整、每轮结论性 assistant 回答，被丢弃工作用 `<SYSTEM_NOTICE>` 工具活动摘要 + 最近 3 条 assistant 文本；
- overflow recovery：provider 报 context window 超限 → 强制 basic 压缩 + 重试一次；max-tokens 纯文本截断 → 压缩重试；
- **投影式压缩**：`prepareTurn` 只改本次请求，canonical transcript 不变；VSCode sidecar 保存压缩后的工作上下文；
- `userRunSpan` 写进 summary metadata，保证 checkpoint/恢复的 run 编号不漂移；
- oversized tool result 的 `cline://cache` 指针 + `read_files` 回读，是 L1 "截断 + 指针 + 可召回" 的现成实现；
- 截断层明确：read 2000 行/48k、command/search 48k、message builder 8k 工具结果/50k 文件/6MB 总预算/200k assistant。

WitCode 应补：

- §10.1 的 L2 "结构化摘要（决策/产物/未决问题）"与 L3 "快照重建 + 新派生日志段"在 Cline 中没有明确分层；Cline 的 summary prompt 是自由文本 continuation note，不是结构化字段；
- 压缩失败的小模型降级链、`context/compacted` 审计事件；
- 为**所有**工具结果提供统一指针/召回，而不是只给 MCP/插件；Cline 的 command/search 48k 截断是不可召回的；
- @-mention 不要全文注入 400KB；WitCode 应改为"文件引用 + 按需 read"，并把大文件引用作为 artifact/指针，避免 user turn 直接膨胀。

### 建议 4（§8 子代理）：借 team 原语做 MVP 消息/异步，但补副作用声明与冲突调度

Cline 有两套：

- `spawn_agent`：简单、阻塞、只返回 `{text, iterations, finishReason, usage}`；子代理有独立上下文窗口，但不寻址、不能互发消息、不声明副作用；批准 spawn 即批准其全部工具调用。
- `teams`（CLI/桌面）：更接近 WitCode §8：
  - `team_spawn_teammate(agentId, rolePrompt)`（仅 lead 可调）；
  - `team_task` 共享任务板：create/list/claim/complete/block，支持 `dependsOn`、assignee；
  - `team_run_task` sync/async，`team_cancel_run` / `team_list_runs` / `team_await_runs`；
  - `team_send_message` / `team_broadcast` / `team_read_mailbox`，消息进 mailbox，未读时通过 `pendingSteerMessage` 通知；
  - `team_mission_log`、`team_create_outcome` / `team_attach_outcome_fragment` / `team_finalize_outcome`；
  - durable team state 持久化；`recoverActiveRuns` 把 queued/running 重新入队或标 interrupted，重派 prompt 明确"自动恢复，检查工作区，避免重复已完成工作"。

WitCode 可借：

- MVP 的消息原语（send/broadcast/read mailbox/await/run list/cancel）可以直接参考 team tools 的 schema 与状态机；
- 共享任务板 + `dependsOn` + claim/complete/block 可作为 §8 子代理调度的基础；
- 恢复语义（interrupted → requeue 或标记，附恢复 prompt）与 §8.2 的 `pending/running/idle/finished/killed/failed` 可对齐。

但必须补 Cline 没有的：

- `side_effect_declaration`（glob + resource_types）与主代理互斥调度；Cline teams 没有 workspace 冲突声明；
- 子代理消息的 `id` 幂等、`deadline_ms`、死信队列、轮次边界投递；Cline 的 mailbox 是工具调用式读取，不是自动在 step 边界 drain；
- 子代理审批传播策略：Cline 是"批准 spawn = 批准全部"，WitCode 应显式定义（可继承父策略、可收紧、不可绕过 `always_ask`）；
- 子代理上下文只注入 task + 声明 + 产物引用（Cline 子代理有独立 prompt，但是否注入父上下文由调用方 systemPrompt 决定；没有统一投影器）。

### 建议 5（§5 Engine Profile / §6 工具声明）：把"编辑格式/工具集按模型路由"纳入 Profile

Cline 的证据：

- act/plan/yolo preset 是工具集层面的 Profile 差异；
- model routing 对 `openai-native` / `codex` / `gpt` 打开 `apply_patch` 并关闭 `editor`，其它模型用 `editor`；
- 系统 prompt 由 `buildClineSystemPrompt` 按 mode 拼接（YOLO 去掉 plan/act 指令；Plan 加 plan-mode 段；mode 切换用 `<user_input mode>` + `<mode_notice>` 传给模型）。

WitCode 可借：

- `EngineProfile.tool_declarations` 不要只声明"有哪些工具"，还要声明"同一能力的实现格式"（search-replace vs patch vs whole-file），并按模型家族选择；
- `loop_policy` / `approval_policy` / `persona` 与工具集一起作为 Profile 的原子包；切换时按 §5.3 在下一个 user message 前整体替换；
- 系统提示词中显式写入"当前模式/当前工具格式/审批策略"的 mode tag，避免模型用错工具或误判权限；
- 但不要把 Cline 的"工具名大类审批"直接映射成 `approval_policy`；WitCode §6 需要更细的 `risk_level` / `side_effect_scope` / `always_ask` / `allowed_in_plan_mode`，这些应在 `ToolDeclaration` 中结构化声明，而不是靠工具名列表。

---

## 8. 差异与风险清单

| # | Cline 现状 | WitCode 规格要求 | 风险 / 结论 |
|---|---|---|---|
| 1 | 无 OS 沙箱；审批 + Plan 命令黑名单 + YOLO 全自动 | §7 沙箱契约：`confine(argv, policy)`、fail-closed、双服务拆分 | **不要把审批当沙箱**。Cline 的 `run_commands` 直接在宿主 shell 跑；WitCode 必须保留独立 sandbox provider，审批只是策略层 |
| 2 | 审批粒度：5 类工具 + MCP 全局 + YOLO | §6 逐工具 `risk_level` / `side_effect_scope` / `always_ask` / `exec_rules` / `granular` | 直接照搬会导致"删除生产配置"和"创建临时文件"同一开关；必须结构化工具声明 |
| 3 | 审批结果 `{approved:boolean, reason?}` | §6 闭集 `allowed-once/rejected/cancelled/unavailable` + `approved_for_session` + execpolicy amendment | Cline 无法区分取消与拒绝，也没有会话级规则沉淀；WitCode 要按闭集实现 |
| 4 | 审批策略在 UI/adapter，设置可实时变 | §6 策略是日志数据，唯一写路径 `setApprovalPolicy`，可回放 | Cline 的策略不可审计/不可回放；WitCode 要写 `approval/policy` 事件 |
| 5 | Checkpoint 每 user run 一次，直接操作用户 git 私有 ref | §9 append-only 事件流 + WAL + 最后一致点重放 | Cline 没有"未闭合 step → interrupted → 回放"；WitCode 不要把 checkpoint 当会话恢复主机制 |
| 6 | 文档写 shadow git / after each tool | 代码是用户仓库 + per-run 快照 | 若照文档实现会得到错误隔离性与粒度；以代码为准 |
| 7 | Resume 用消息快照重新 seed 新 session | §9 从日志重放，恢复运行中子代理为 pending | Cline resume 可能重复已执行副作用（它用 `[TASK RESUMPTION]` prompt 提醒模型检查工作区）；WitCode 需要日志级幂等/游标 |
| 8 | 压缩是"summary 替换工作上下文"，canonical 消息保留 | §10 L1/L2/L3 分级，压缩写 `context/compacted` | Cline 没有 L3；summary 是自由文本，不是结构化 `{goal, progress, open_questions}` |
| 9 | @-mention 全文注入，400KB 截断 | §10 大对象走 artifact/指针，模型只见摘要+可召回引用 | Cline 的大文件 mention 会直接吃满 user turn；WitCode 应改为引用 |
| 10 | 命令/搜索 48k 截断不可召回 | §10.1 L1 "截断+指针" | Cline 只有部分工具（MCP/plugin）有 `cline://cache`；WitCode 应统一 |
| 11 | `spawn_agent` 阻塞、无寻址、无副作用声明；teams 有 mailbox/async 但无冲突声明 | §8 可寻址、互发消息、side_effect_declaration、互斥调度 | 可借 teams 的消息/任务板，但必须补副作用与并发控制 |
| 12 | 子代理审批：批准 spawn = 批准全部 | §8.4 权限收紧硬不变量：子代理权限 ≤ 父会话与声明 | Cline 的子代理是"全权代理"；WitCode 必须可收紧、不可提权 |
| 13 | 工具声明无 risk/side-effect/plan 允许字段 | §6 `ToolDeclaration` 结构化字段 | 需要自建工具声明 schema，不要复用 `AgentTool` 的极简形态 |
| 14 | 编辑格式二选一（editor old/new 或 apply_patch），按模型路由 | §5 Profile 可整体替换 `tool_declarations` | 这是可借鉴的；但 WitCode 要把"格式选择"写进 Profile 而非硬编码在 runtime |
| 15 | docs 与代码多处漂移（auto-approve safe/requires_approval、checkpoint shadow/每工具、restore 三选项 UI） | — | 调研/实现时以源码为准；引用文档需标注版本 |

---

## 9. 待核实 / 文档漂移备忘

1. `docs/features/auto-approve.mdx` 的 "requires_approval 模型标记 / execute safe commands" 与当前 SDK 实现不一致：当前只有 `executeSafeCommands` 单一开关，旧 prompt 的 `requires_approval` 不参与运行时判定。
2. `docs/core-workflows/checkpoints.mdx` 的 "shadow Git repository / after each tool use / Compare+Restore 三选项" 与当前代码不一致：当前是用户仓库私有 ref、每 user run 一次；webview 可见入口主要是 "Reset Code" 与 "View Changes"，core 仍支持三种 restore 组合但新 UI 未挂完整菜单。
3. `docs/features/subagents.mdx` 说 "VS Code/JetBrains 不使用 subagents"，与 `cline-session-factory.ts` 的 `enableSpawnAgent:false` 一致；但 plan/act preset 默认 `enableSpawnAgent:true`，所以 CLI/desktop 行为不同，文档需按客户端区分。
4. `zen` 模式只在 cloud/handoff schema 出现，未见本地 runtime 实现；不要把它当作可用模式。
5. MCP per-tool autoApprove：配置文件仍支持 `autoApprove: string[]`，但 UI 开关硬编码 `SHOW_MCP_PER_TOOL_AUTO_APPROVE=false`，SDK adapter 只用全局 `useMcp`；旧配置在 SDK 路径不生效。
6. `agent-runtime.ts` 对 `maxTokens` 截断的恢复只处理"纯文本、无 tool call"的 turn；带 tool call 的截断会走正常 loop，不会压缩重试。
7. `ToolResultCache` 是易失内存缓存，进程重启/超过 5 个 idle iteration 即失效；不能当作持久 artifact 存储。

---

## 10. 一句话总结

Cline 的可借鉴之处不在"审批模型有多细"，而在**工程分层**：核心只留最小策略接口，宿主 adapter 做实时策略判定与 UX；checkpoint 以用户回合为粒度做事务性恢复；压缩以投影方式保护 canonical transcript；工具格式按模型路由。其明显短板（无沙箱、无工具级风险声明、无会话级审批规则、无事件日志恢复、@-mention 全文注入、subagent 无副作用声明）恰好是 WitCode §6/§7/§8/§9/§10 要补的部分，应作为"反例 + 局部机制借鉴"而非整体照搬。

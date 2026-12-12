# Roo Code 调研笔记（面向 WitCode SPEC v2 §5 / §6 / §8 / §9 / §10）

- 调研对象：本地克隆 `C:\Data\work\agent\WitCode\tmp\roo`
- 版本：`b867ec9 Remove roocode.com web app (#12375)`（约 37MB，完整）
- 方法：只读源码，未执行仓库内任何代码/构建。下文路径均相对 `tmp/roo/`。
- 结构：Roo 是 VS Code 扩展；核心在 `src/core`，可复用类型在 `packages/types/src`。**所有"任务"（Task）共享一个进程级 provider，任意时刻只有一个活跃 Task 实例（single-open invariant）**——这是理解 Roo 一切编排/审批/恢复行为的前提。

---

## 1. Custom Modes（对应 SPEC §5 Engine Profile 的模式系统）

### 1.1 Schema 字段

来源：`packages/types/src/mode.ts:96-105`

```ts
modeConfigSchema = z.object({
  slug: z.string().regex(/^[a-zA-Z0-9-]+$/, "Slug must contain only letters numbers and dashes"),
  name: z.string().min(1),              // 必填，可含 emoji
  roleDefinition: z.string().min(1),    // 必填，人格/角色定义
  whenToUse: z.string().optional(),     // 何时选此模式（注入 system prompt 的模式列表）
  description: z.string().optional(),
  customInstructions: z.string().optional(),
  groups: groupEntryArraySchema,        // 工具组（能力集）
  source: z.enum(["global","project"]).optional(), // 运行时打标，不来自用户文件
})
```
- `slug` 仅字母数字与 `-`；`customModesSettingsSchema` 禁止重复 slug（`mode.ts:113-133`）。
- 内置模式：`architect / code / ask / debug / orchestrator`（`mode.ts:168-227`）。Orchestrator 的 `groups: []`，只剩 always-available 工具，是纯协调者。
- `groups` 条目两种形态：`"read"` 或 `["edit", { fileRegex, description }]`；重复组禁止；已废弃组（如 `browser`）在校验前被剥离以兼容旧配置（`mode.ts:62-94`）。

### 1.2 toolGroups 与 fileRegex

来源：`src/shared/tools.ts:296-325`、`src/core/tools/validateToolUse.ts:120-239`

| 组 | 工具 |
|---|---|
| `read` | `read_file`, `search_files`, `list_files`, `codebase_search` |
| `edit` | `apply_diff`, `write_to_file`, `generate_image`；customTools（opt-in，需模型 includedTools 显式包含）：`edit`, `search_replace`, `edit_file`, `apply_patch` |
| `command` | `execute_command`, `read_command_output` |
| `mcp` | `use_mcp_tool`, `access_mcp_resource`（含动态 `mcp_*` 工具） |
| `modes` | `switch_mode`, `new_task`（alwaysAvailable） |

始终可用（不受模式限制，除非被 disabledTools 显式禁用）：`ask_followup_question`, `attempt_completion`, `switch_mode`, `new_task`, `update_todo_list`, `run_slash_command`, `skill`。

fileRegex 约束：
- 只对 **`edit` 组**生效（`validateToolUse.ts:206`），`read` 组无法用 fileRegex 限制。
- 执行期校验：需要同时满足"有 `path`/`file_path` 参数"且"存在编辑类参数"（diff/content/operations/patch/old_string/new_string 等）才校验（`validateToolUse.ts:65-76, 207-214`）。
- `apply_patch` 从补丁文本提取 `*** Add File:` / `*** Delete File:` / `*** Update File:` 后的路径逐个校验（`validateToolUse.ts:87-104, 216-230`）。
- 非法正则直接 `false`；不匹配抛 `FileRestrictionError`，错误文案包含模式名与期望 pattern，回灌给模型（`src/shared/modes.ts:135-143`）。
- 风险：只是对传入路径做 `new RegExp(pattern).test(filePath)`，未做路径规范化/绝对路径/符号链接解析，存在绕过空间。

### 1.3 模式来源与优先级

来源：`src/core/config/CustomModesManager.ts:226-247, 356-395`；`src/shared/modes.ts:51-91`；`src/services/roo-config/index.ts:26-31`

优先级（高 → 低）：
1. 项目根 `.roomodes`（YAML 或 JSON）→ 运行时标 `source: "project"`
2. 全局设置目录 `custom_modes.yaml`（`GlobalFileNames.customModes`）→ `source: "global"`
3. 内置 `DEFAULT_MODES`

合并规则：按 slug 去重，project 先入、global 只补充不覆盖（`mergeCustomModes`）；`getModeBySlug` 先查 customModes 再查内置；`getAllModes` 用同 slug 自定义模式**整体替换**内置模式（不是字段合并）。另有 `customModePrompts`（globalState）可按模式覆盖 `roleDefinition / whenToUse / customInstructions`（`getFullModeDetails`，`modes.ts:176-217`）。

热加载：`.roomodes` 与全局 yaml 都被 `createFileSystemWatcher` 监听，变更/创建/删除后重新合并并刷新（`CustomModesManager.ts:261-352`）。解析失败仅弹窗并保留旧状态（无结构化 diagnostics 落盘）。

### 1.4 模式切换生效时机

来源：`src/core/tools/SwitchModeTool.ts:16-77`；`src/core/webview/ClineProvider.ts:1255-1338`；`src/core/task/Task.ts:3633-3700`；`src/core/task/build-tools.ts:117-125`

流程：
1. `switch_mode(mode_slug, reason)` 校验模式存在、非当前模式，走 `askApproval("tool", {tool:"switchMode"})`（可被 `alwaysAllowModeSwitch` 自动批准）。
2. `handleModeSwitch`：先把新 mode 写入该任务 history item，成功后才设 `task._taskMode`；再写 global state `mode`；若未锁定 `lockApiConfigAcrossModes`，切换该模式绑定的 API provider profile（每模式可绑不同模型/凭据）。
3. `SwitchModeTool` 切换后 `await delay(500)`，等模式生效再执行下一个工具。
4. 真正生效点：**下一次 API 请求**——`getSystemPrompt()` 每次请求重建，`buildNativeToolsArrayWithRestrictions` 按 mode 重新过滤工具并随请求 `tools` 字段公告。历史不重写。

关键事实：
- **Agent 可自行发起 `switch_mode`**（需用户/auto-approve 同意）。WitCode SPEC §5.3 明确"Agent 不得自行发起"，此处不可照搬。
- `getSystemPrompt()` 读的是 provider 全局 `state.mode`；`_taskMode` 只用于任务历史/元数据持久化（`Task.ts:1186`）。即 Roo 的"当前模式"是 provider 级全局量，不是每任务独立的。多任务/多子代理场景下这会串味，WitCode 必须按会话/子代理绑定 Profile 快照。
- 模式列表（name/slug/whenToUse）由 `getModesSection` 注入 system prompt（`src/core/prompts/sections/modes.ts:9-38`），供模型选择 `switch_mode`/`new_task` 的目标模式。

---

## 2. Boomerang Tasks / Orchestrator（SPEC §8 最重要参考）

### 2.1 派发工具 `new_task`

来源：`src/core/tools/NewTaskTool.ts:20-146`；native schema `src/core/prompts/tools/native-tools/new_task.ts`

参数：`{ mode: string, message: string, todos?: string }`
- `mode`/`message` 必填；`todos` 为 markdown checklist，可用设置 `newTaskRequireTodos` 强制要求（`NewTaskTool.ts:57-83`）。
- 校验目标模式存在（`getModeBySlug(mode, state.customModes)`）。
- `message` 中 `\\@` 反转义为 `\@`，用于多级子任务避免 `@` mention 被重复解析（`NewTaskTool.ts:87-89`）。
- 审批：`askApproval("tool", {tool:"newTask", mode, content, todos})`；`alwaysAllowSubtasks` 可自动批准（`src/core/auto-approval/index.ts:160-162`）。
- 调用 `provider.delegateParentAndOpenChild({parentTaskId, message, initialTodos, mode})`。

Orchestrator 模式（`packages/types/src/mode.ts:216-226`）的 `customInstructions` 规定了派发纪律：拆分子任务、为每个子任务选择合适模式、message 必须包含全部必要上下文 + 明确范围 + "只做这些、不要偏离" + 要求用 `attempt_completion` 汇总结果（该汇总作为项目事实源）+ "本指令优先于子任务模式的通用指令"。

### 2.2 父→子委派序列（单开不变量）

来源：`src/core/webview/ClineProvider.ts:2783-2913`

1. 校验 parent 就是当前 task。
2. **flush 父任务待写入的 tool_result**（`flushPendingToolResultsToHistory`），失败重试一次；仍失败告警"父任务最近上下文可能丢失"。原因：`new_task` 之前的工具结果可能只在内存 `userMessageContent`，未落 API history；不 flush 会导致父任务恢复时 tool_use 缺 tool_result（400）。
3. `removeClineFromStack({skipDelegationRepair:true})`：**先销毁父任务实例**，保证任意时刻最多一个打开的 Task（single-open invariant）。
4. 在创建子任务**之前** `handleModeSwitch(childMode)`，确保子任务的 system prompt/工具集按目标模式初始化。
5. `createTask(message, undefined, parent, {initialTodos, initialStatus:"active", startTask:false})`：子任务带 `parentTask` 引用、只从 message 初始化。
6. **先**持久化父任务 history：`status:"delegated"`, `delegatedToId`, `awaitingChildId`, `childIds`（去重追加）。
7. 再 `child.start()`；emit `TaskDelegated(parentId, childId)`。

要点：父任务不是"并行等待"，而是被保存并关闭；子任务是唯一活跃任务。上下文不共享——子任务只有 `message` + `initialTodos`，父历史不会带过去。

### 2.3 子→父完成回传（completion_result）

来源：`src/core/tools/AttemptCompletionTool.ts:38-178`；`src/core/webview/ClineProvider.ts:2918-3112`

子任务 `attempt_completion(result)`：
1. 若本 turn 有工具失败 → 拒绝完成；可选 `preventCompletionWithOpenTodos` 阻止未完成 todo 时结束。
2. `say("completion_result", result)`。
3. 若 `task.parentTaskId` 且 history 状态为 `active`：`askFinishSubTaskApproval()`（`askApproval("tool", {tool:"finishTask"})`，可被 `alwaysAllowSubtasks` 自动批准）；拒绝则回 `toolDenied` 继续；批准则 `reopenParentFromDelegation`。
4. 若状态已是 `completed`（用户从历史回访），跳过注入，只走普通完成 UI 流程，避免重复 tool_result。

`reopenParentFromDelegation`：
1. 读父任务 UI messages 与 API messages。
2. 追加 UI 消息 `say:"subtask_result"`（摘要文本）。
3. 在父 API history 中**倒查最后一条 assistant 的 `new_task` tool_use**，注入/更新匹配的 `tool_result`：`Subtask <childId> completed.\n\nResult:\n<summary>`；找不到 tool_use 则退化为普通 user text，保证仍能恢复。随后 `validateAndFixToolResultIds` 校验 Anthropic tool_use/tool_result 配对。
4. 保存父 API history；关闭子任务实例；把子任务 history 置 `completed`。
5. 父 history 置 `active`，写 `completedByChildId`, `completionResultSummary`，清 `awaitingChildId`，追加 `childIds`。
6. 以 `startTask:false` 重建父实例，覆盖 UI/API 历史后调用 `resumeAfterDelegation()`：清空 ask/abort 状态、`skipPrevResponseIdOnce=true`、把最新 environment details 合并进最后一条 user 消息，**无需用户点"继续"自动恢复循环**（`src/core/task/Task.ts:2361-2400`）。

### 2.4 并发 / 嵌套 / 模式选择

- **并发子任务：不存在**。single-open invariant（`ClineProvider.ts:2837-2849, 3039-3047`），父任务被 dispose，子任务独占。无并发上限配置、无队列、无并行分支。
- **嵌套深度：代码中无任何上限**。支持多级子任务（`\\@` 反转义、`parentTaskId` 链路、UI `SubtaskRow` 注释"arbitrary nesting depth"，`webview-ui/src/components/history/types.ts:42`）。实际约束仅：每个 `new_task` 需一次人工审批（除非 alwaysAllowSubtasks）、`consecutiveMistakeLimit` 纠错上限、用户可随时停止。存在递归派发烧 token 的风险。
- **子任务模式选择**：父在 `new_task.mode` 指定；子任务创建前切到该模式；父任务重新打开时从 history item 恢复自己原来的 `mode`（`createTaskWithHistoryItem`）。模式列表由 system prompt 的 MODES 段提供。
- **任务元数据/状态**：`active | completed | delegated`（`packages/types/src/history.ts:23`），加 `parentTaskId`, `childIds`, `delegatedToId`, `awaitingChildId`, `completedByChildId`, `completionResultSummary`。持久化位于 `<globalStorage>/tasks/<taskId>/`：`api_conversation_history.json`, `ui_messages.json`, `task_metadata.json`（`src/shared/globalFileNames.ts`）。这套元数据是恢复"父在等哪个子、谁完成了父"的关键。

---

## 3. 审批与 auto-approve（SPEC §6 参考）

### 3.1 逐工具开关

来源：`src/core/auto-approval/index.ts:17-35, 47-183`

- 总开关 `autoApprovalEnabled`；关闭则一律 `ask`。
- 分类开关：`alwaysAllowReadOnly`, `alwaysAllowWrite`, `alwaysAllowMcp`, `alwaysAllowModeSwitch`, `alwaysAllowSubtasks`, `alwaysAllowExecute`, `alwaysAllowFollowupQuestions`。
- 附加选项：`alwaysAllowReadOnlyOutsideWorkspace`, `alwaysAllowWriteOutsideWorkspace`, `alwaysAllowWriteProtected`, `followupAutoApproveTimeoutMs`, `mcpServers`（按 server/tool 白名单）, `allowedCommands`, `deniedCommands`。
- 特例：`update_todo_list` 与 `skill` 恒自动批准；`newTask`/`finishTask` 只看 `alwaysAllowSubtasks`；只读/写入工具需同时满足 in-workspace（或 outside 开关）与 protected（或 protected 开关）。
- `followup` 可按超时自动选择**第一个建议答案**（`approval.decision === "timeout"`），Task 侧用 `setTimeout` 自动回填（`Task.ts:1327-1335`）。
- 预算护栏：`allowedMaxRequests` / `allowedMaxCost` 超限时弹一次 `auto_approval_max_req_reached` 人工确认，确认后重置计数（`src/core/auto-approval/AutoApprovalHandler.ts:21-135`）。

### 3.2 命令 denylist / allowlist

来源：`src/core/auto-approval/commands.ts`；`src/shared/parse-command.ts`

- 判定入口 `getCommandDecision(command, allowedCommands, deniedCommands)`。
- 复合命令先用 shell-quote 拆分 `&& || ; | &` 与换行（正确处理引号、子 shell、`$()`、反引号、PowerShell `2>&1`）；**任一子命令被 deny 则整条 deny**（`commands.ts:256-293`）。
- 单命令：allowlist/denylist 各自取**最长前缀匹配**；两者都匹配时更长者胜，等长 deny 胜（`commands.ts:340-368`）。
- 危险参数展开（`${var@P}` 等）、间接引用 `${!var}`、here-string 命令替换、zsh 进程替换/glob 限定符 → **永不自动批准，强制 ask**（`commands.ts:22-65, 281-284`）。
- 无 allowlist 时没有任何命令能自动批准（`isAutoApprovedSingleCommand` 早退，`commands.ts:133-136`）；仅 denylist 命中可确定 auto-deny。
- 仅当 `alwaysAllowExecute === true` 时才启用上述判定，否则 ask。

### 3.3 受保护文件

来源：`src/core/protect/RooProtectedController.ts:15-26, 40-58, 101-104`

受保护 pattern（ignore 语法，相对工作区）：
`.rooignore`, `.roomodes`, `.roorules*`, `.clinerules*`, `.roo/**`, `.vscode/**`, `*.code-workspace`, `.rooprotected`, `AGENTS.md`, `AGENT.md`

- 写入工具在审批前计算 `isWriteProtected`，作为 `isProtected` 传入 `task.ask`；`checkAutoApproval` 要求 `alwaysAllowWriteProtected === true` 才自动放行（`index.ts:173-179`）。即默认"受保护文件写操作必须人工批准"，但该保护可被全局开关**一键放宽**。
- `list_files` 给受保护文件加 🛡 前缀；系统提示注入 `# Protected Files` 说明段。
- 未覆盖：hooks/规则无法抹掉保护（Roo 没有 hook 级 allow），但也没有 WitCode `always_ask` 那种"任何自动批准都抹不掉"的结构化标记。

### 3.4 写入延迟（write delay）

来源：`packages/types/src/global-settings.ts:18-23`；`src/integrations/editor/DiffViewProvider.ts:196-270`

- `DEFAULT_WRITE_DELAY_MS = 1000`；设置项 `writeDelayMs`（>=0）。
- 在 `saveChanges`/`saveDirectly` 中，**仅在 diagnostics 开启时**，保存后 `await delay(writeDelayMs)` 再采集诊断，目的是给 goimports/linter 等时间清理 unused imports；延迟失败只告警不阻断。与审批无直接关系，但属于"写完到反馈"的可配置节奏。

### 3.5 模型局限

Roo 的审批是**阻塞式 UI 布尔问答**（`yesButtonClicked` 等），没有：
- 闭集 outcome（allowed-once / cancelled / unavailable 分离）
- `call_id + args_hash` 绑定、参数变更失效
- `approved_for_session` / execpolicy 规则沉淀
- answerer waterfall、granular 类别开关、guardian 二次审查
- 审计事件（asked/decided）与策略日志回放

可复用的是命令匹配算法、危险模式升级、受保护路径清单、预算阈值触发审批这几块"静态预判"，其余需 WitCode 自建。

---

## 4. Checkpoints 与任务恢复（SPEC §9 参考）

### 4.1 快照机制

来源：`src/core/checkpoints/index.ts:27-130, 211-298`；`src/services/checkpoints/ShadowCheckpointService.ts:79-200`；`src/services/checkpoints/RepoPerTaskCheckpointService.ts:6-12`

- 每个任务一个 **shadow git 仓库**：`<globalStorage>/tasks/<taskId>/checkpoints/.git`，`core.worktree` 指向真实工作区；提交只写对象库，不动用户仓库。
- 初始化时清洗 `GIT_DIR/GIT_WORK_TREE/GIT_INDEX_FILE/...` 环境变量，避免 Dev Container 等场景串库；禁用 GPG 签名，固定 `user.name=Roo Code`。
- 拒绝在 `$HOME`、`Desktop`、`Documents`、`Downloads` 作为工作区时启用。
- 检测到工作区内有**嵌套 git 仓库**则整个任务禁用 checkpoints 并强提示（`ShadowCheckpointService.ts:134-146`）。
- 自动生成 exclude（构建产物 `.next/dist/node_modules/target/...`、媒体文件、缓存/DS_Store 等，`src/services/checkpoints/excludes.ts`）。

### 4.2 保存与恢复

- 保存点：每次工具调用后 `checkpointSave(force=true)`（`presentAssistantMessage.ts:957-967`，每轮流式只存一次），以及用户发消息时（`Task.ts:1464-1469`，`messageResponse` 时静默保存）。`force` 允许空提交，保证时间线完整。
- UI 记录 `say:"checkpoint_saved"` 存 commit hash。
- 恢复 `checkpointRestore`：`git restore <hash>` → 按消息时间戳回卷 UI/API 历史（`rewindToTimestamp`，`operation:"delete"` 或 `"edit"` 保留目标消息）→ 统计并写入 `api_req_deleted` 指标 → `provider.cancelTask()` 让任务重新初始化。
- diff 四种模式：`from-init`（首个快照→选中）、`checkpoint`（选中→下一个）、`to-current`、`full`。
- 超时：`DEFAULT_CHECKPOINT_TIMEOUT_SECONDS = 15`；初始化/等待超时会禁用该任务 checkpoints 并提示（不打断任务）。

### 4.3 任务恢复

来源：`src/core/task/Task.ts:1946-2060`；`src/core/task-persistence/*`

- 每个任务目录持久化 `api_conversation_history.json`、`ui_messages.json`、`task_metadata.json`。
- `resumeTaskFromHistory`：裁掉尾部 `resume_task`/`resume_completed_task`、仅 reasoning 的 UI 消息、无 cost 且无 cancelReason 的 `api_req_started`；读取 API history；最后一条是 `completion_result` 则问 `resume_completed_task`，否则 `resume_task`；用户可带文本/图片继续。
- 委派恢复走 `resumeAfterDelegation`（见 §2.3），**不弹 resume 询问**，自动续跑并把环境信息并入最后一条 user 消息。
- 恢复依赖 git 安装与 shadow 仓库可用；git 缺失则 checkpoints 关闭但任务照常恢复（消息级恢复不依赖 git）。

---

## 5. 规则文件：`.roo/rules` 与 `AGENTS.md` 的注入方式

来源：`src/core/prompts/sections/custom-instructions.ts:230-560`；`src/services/roo-config/index.ts:26-31, 274-320`

### 5.1 目录规则

- `.roo/rules/`：递归读取目录下所有文件（按文件名不区分大小写排序；符号链接解析最大深度 5 防环；过滤 `*.log/*.lock/node_modules` 类缓存文件），每个文件以 `# Rules from <相对路径>:` 开头拼接。
- 搜索顺序：全局 `~/.roo/rules` → 项目 `<cwd>/.roo/rules` → 子目录 `.roo/rules`（仅 `enableSubfolderRules=true` 时，用 ripgrep `**/.roo/**` 发现，按字母序）。
- 兼容旧格式：若没有任何 `.roo/rules` 内容，才回退读取项目根 `.roorules` / `.clinerules`（全局无回退）。
- 模式规则：`.roo/rules-{mode}/`（全局→项目→子目录），否则回退 `.roorules-{mode}` / `.clinerules-{mode}`（仅项目根）。模式规则与通用规则**都会注入**，模式规则在前。

### 5.2 AGENTS.md

- 每个目录优先 `AGENTS.md`，其次 `AGENT.md`（找到标准文件就不再找替代名）；**总是**额外加载 `AGENTS.local.md`（个人覆盖，可不入库）。
- 开关 `useAgentRules !== false`（默认开启）；子目录 AGENTS.md 仅 `enableSubfolderRules=true` 时加载（加载 `.roo` 子目录所在父目录的 AGENTS.md）。
- 标题区分 `# Agent Rules Standard (AGENTS.md)` / `# Agent Rules Local (AGENTS.local.md)`，子目录带 `from <相对路径>`。

### 5.3 组装顺序与注入位置

`addCustomInstructions` 产出依次为：
1. Language Preference（可选）
2. `Global Instructions:`（全局自定义指令）
3. `Mode-specific Instructions:`（模式自定义指令）
4. `Rules:` 段内部顺序：
   - 模式规则（`rules-{mode}` 或 legacy 模式规则文件）
   - `.rooignore` 指令（`RooIgnoreController.getInstructions()`，受保护文件不可读/不可写说明）
   - AGENTS.md 内容（含 local）
   - 通用规则（`.roo/rules` 或 legacy 根文件）

整体包裹为：

```
====

USER'S CUSTOM INSTRUCTIONS

The following additional instructions are provided by the user, and should be followed to the best of your ability.

<上面各节>
```

该段**每次请求动态拼接进 system prompt**（`getSystemPrompt` → `SYSTEM_PROMPT` → `addCustomInstructions`），没有按文件 mtime 做稳定缓存；对 prompt cache 不友好。WitCode 的 `PromptSegment.cache_hint` 应把规则标为 `dynamic`（或按内容 hash 提升为 stable）。

---

## 6. 上下文管理：condense 策略（SPEC §10 参考）

来源：`src/core/context-management/index.ts:20-24, 243-380`；`src/core/condense/index.ts:109-110, 234-502`

### 6.1 触发条件

在**每次 API 请求前** `manageContext`：
- `autoCondenseContext` 默认 true；阈值 `autoCondenseContextPercent` 默认 100，可设 5–100；支持按 provider profile 覆盖，`-1` 表示继承全局（`context-management/index.ts:282-301`）。
- 当 `contextPercent >= threshold` **或** `prevContextTokens > contextWindow*(1-0.1) - maxTokens`（`TOKEN_BUFFER_PERCENTAGE=0.1`）时触发摘要。
- 自动压缩失败则继续走截断兜底。

### 6.2 摘要算法（非破坏式）

- 用当前 apiHandler 调 LLM，`SUMMARY_PROMPT` + 可自定义 `customCondensingPrompt`；把 tool_use/tool_result 块转成文本表示（避免某些 provider 要求 tools 参数）；对孤儿 tool_call 注入 synthetic tool_result；按模型能力移除图片。
- 摘要消息：`role:"user"`, `isSummary:true`, 唯一 `condenseId`，内容分块：
  1. `## Conversation Summary\n<LLM 摘要>`
  2. 原任务首条中的 `<command>` 块 → 独立 `system-reminder` "Active Workflows"（跨多次压缩保留）
  3. 已读文件折叠上下文：tree-sitter 提取代码定义，按文件生成 `system-reminder` 块
  4. 自动触发时附 environment details（手动压缩不附，下一轮会重新注入）
- **非破坏**：给压缩前所有消息打 `condenseParent = condenseId` 标签，摘要追加在最后；`getEffectiveApiHistory` 过滤掉"其 summary 仍存在"的旧消息 → API 只看到摘要（fresh start model）。原始消息仍可回看/回卷。
- 记录成本与 `newContextTokens`；UI 发 `condense_context` 消息。

### 6.3 兜底截断

- 若仍超 `allowedTokens`，`truncateConversation(messages, 0.5)`：可见消息（剔除首个）的前 50%（取偶数）打 `truncationParent` 标签并插入 truncation marker；同样非破坏，回卷时由 MessageManager 清理孤儿标签（`condense` 索引 636-690）。
- 初始有 `messagesToSummarize.length <= 1` / 最近刚压缩过 → 报错不压缩（防抖）。

### 6.4 与循环策略的关系

Roo 没有 `max_rounds` 形式的循环策略；靠用户取消、`attempt_completion`、`consecutiveMistakeLimit`（`ToolRepetitionDetector`）和 condense/truncate 作为安全网。这正对应 WitCode `loop_policy.max_rounds: 'infinite'` 的 codex 风格——必须配套 auto-compact + 预算护栏。

---

## 7. 对 WitCode 的借鉴建议（标注章节）

### 建议 1（§5.1 / §5.2）：把 Roo 的"模式 = 能力束"升级为完整 EngineProfile

Roo 的 `groups` 本质是工具能力集声明，`alwaysAvailableTools` 保证编排工具永不被裁剪，Orchestrator 用空 groups 实现"只协调不执行"。WitCode 可直接映射：
- `groups` → `EngineProfile.tool_declarations`（组级批量声明）+ `tools/disallowed_tools` 白/黑名单（denylist 优先）。
- `["edit",{fileRegex}]` → 工具级 `side_effect_scope` + 路径约束；但要在**执行期**用规范化后的工作区相对路径复核（Roo 只在 edit 组、只对原始 path 做正则，易绕过）。
- 内置三种 Profile 可参考 Roo 的 `whenToUse` 注入方式：把 profile 的适用场景列表放进动态段，供主代理选择派发目标。

### 建议 2（§5.3）：保留 WitCode 的"用户发起 + 下一 user message 生效"，拒绝 Roo 的全局 mode

Roo 的 `switch_mode` 允许 Agent 自行请求切换，且模式是 provider 全局状态（`getSystemPrompt` 读 `state.mode`），在多任务下会互相污染。WitCode 应：
- 维持 SPEC 硬约束：Agent 只能提交 intent，切换由用户/宿主发起，组装下一 user message 时生效；
- 采纳 Roo 的**顺序**：先持久化切换事件/元数据，再替换内存状态，失败回滚（Roo 先写 history 成功才改 `_taskMode`）；
- 采纳"切换后重建 system prompt + 重新公告 tools"的语义（Roo 每次请求都重建，天然满足）；
- 运行中的子代理保持 spawn 时的 `profile_snapshot_ref`，不回切（SPEC 已有，Roo 因单任务模型没有此问题，需 WitCode 自建）。

### 建议 3（§6.1 / §6.4）：复用 Roo 的命令静态预判与受保护清单，但不要复用其"可一键放宽"的审批模型

可直接采纳：
- 复合命令拆分 + 最长前缀 allow/deny + deny 等长胜出 + 危险参数展开强制人工（作为 `ExecRule` 的确定性预判，满足 fail-closed）；
- 受保护路径集合思路：`.witcode/**`、Engine Profile 定义文件、审批策略文件、`AGENTS.md`、`.git/**`、`.vscode/**` 列入 `always_ask`（WitCode 的 `always_ask` 是结构化不可豁免标记，正好补上 Roo `alwaysAllowWriteProtected` 可被全局开关抹掉的缺陷）；
- 预算阈值触发审批：Roo 的 `allowedMaxRequests/allowedMaxCost` 超额弹确认，可映射为 WitCode §11 的"预算软阈值 → 审批事件"，而非硬停。

不要采纳：布尔式阻塞审批、单一 `alwaysAllowXxx` 总开关、缺少 `call_id + args_hash` 绑定、缺少 cancelled/rejected 区分。这些 SPEC §6 已要求更严格，需自建。

### 建议 4（§8.2 / §8.3）：Boomerang 的"完成回传绑定 tool_use_id + 父任务自动 resume"值得照搬；单开/顺序执行不能照搬

Roo 最有价值的三个工程细节：
1. **派发前 flush 父任务 tool_result**，保证父历史 tool_use/tool_result 完整（否则恢复 400）；
2. **完成回传注入到 `new_task` 对应的 tool_result**（找不到才退化为 user text），并做 tool_result id 校验；
3. **父任务元数据状态机**：`delegated → active`，`awaitingChildId / completedByChildId / completionResultSummary / childIds`，配合 `resumeAfterDelegation` 自动续跑、不弹 resume。
WitCode 的 `spawn_subagent`/`finish(result)` 应采用同样的"结果绑定到 spawn 调用 id + 父自动续跑"语义，并写入 §9 日志。

不能照搬：
- Roo 严格单开（父被 dispose）、无并发、无消息通道、无深度限制。WitCode §8 要求并发子代理 + `side_effect_declaration` 互斥 + 消息投递，必须自建调度器、资源锁、`max_depth` 与每子代理预算；Roo 的"任务栈"只适合顺序调用/返回。
- Roo 子任务上下文只有 `message` 字符串（+todos），父历史不共享；WitCode 有 SessionSnapshot/artifacts，建议派发时传"任务书 + snapshot 引用"而非整段历史，保留 Roo 的"显式任务书"纪律但避免其有损摘要。

### 建议 5（§9 / §10）：shadow 快照 + 非破坏标签 + 事件化压缩

- Roo 的每任务 shadow git（独立对象库、`core.worktree` 指向工作区、排除构建产物）是"不污染用户仓库"的干净做法，可映射为 WitCode 的**会话级/子代理级工作区快照**；保存点对齐 §8.3 的 step boundary（Roo 是每次工具调用后 + 用户消息）。
- Roo 的 `condenseParent` / `truncationParent` 非破坏标签 + 摘要作为 user 消息 + 保留 `<command>` 活动工作流 + 折叠已读文件，适合 WitCode §10；但**摘要不能成为唯一事实源**：WitCode 应保留 `artifacts_refs`、`open_questions` 等结构化字段，并把 `context/condensed` 事件写入 §9 日志（Roo 只在消息里打标签，无独立事件流）。
- Checkpoint 恢复 = git restore + 消息回卷，二者必须同时成功；WitCode 恢复前应校验工作区未漂移（Roo 依赖 shadow repo 的 `core.worktree` 一致性检查，可借鉴）。

---

## 8. 差异与风险（WitCode 采用时需注意）

1. **单任务全局状态 vs 多代理并发**：Roo 的模式是 provider 全局量，`getSystemPrompt` 读 `state.mode`，任务切换靠销毁/重建实例。WitCode 是多会话 + 并发子代理，必须按 agent 绑定 Profile 快照与模式，不能复用"全局 mode + 单一活跃 Task"假设。
2. **子代理能力缺失**：Roo 没有并发、没有 agent 间消息、没有 ack/幂等/死信、没有 `side_effect_declaration` 互斥，也没有嵌套深度上限。WitCode §8.3 的消息协议与 §8.4 的写冲突控制需完全自建；Roo 只能提供"完成回传/元数据/自动 resume"的参考。
3. **审批模型代差**：Roo 是 UI 布尔审批 + 分类开关，无闭集 outcome、无 `call_id+args_hash` 绑定、无 waterfall/granular/guardian、无审计事件。直接照搬会达不到 SPEC §6 的 fail-closed 与可回放要求。
4. **fileRegex 防绕过不足**：Roo 只对 edit 组、只对传入 path 做正则，未 canonicalize、未解析符号链接、且 `write_to_file` 走 path 参数可含 `..`。WitCode 应使用工作区相对规范化路径 + glob，并在执行期（而非仅声明期）复核。
5. **无深度/预算硬限制**：Roo 的 boomerang 可无限嵌套，仅靠每次人工审批与 `consecutiveMistakeLimit` 兜底；WitCode 必须有 `max_depth`、并发上限、每子代理 token/费用预算（§11），否则递归派发会放大成本。
6. **Checkpoints 的适用边界**：Roo 在嵌套 git 仓库、home/Desktop/Documents/Downloads 工作区、git 缺失时直接禁用 checkpoints；per-task shadow repo 还会造成对象库随任务数膨胀。WitCode 若面向 monorepo/已有 git 的工作区，需要更明确的降级策略与清理策略。
7. **规则注入无缓存分层**：Roo 把所有规则/AGENTS.md 拼进 system prompt 的动态段，每请求重算；WitCode 的 `PromptSegment` 有 `cache_hint`，应把规则按内容 hash/mtime 归入 stable 段或单独 meta_user 附件，避免破坏 prompt cache。
8. **Roo 允许 Agent 自切模式**：与 SPEC §5.3"切换发起权归用户/宿主，Agent 不得自行发起"冲突；借鉴时只取实现顺序与重建语义，不取权限模型。

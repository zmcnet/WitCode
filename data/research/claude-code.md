# Claude Code / Claude Agent SDK 架构调研笔记（WitCode 规格补缺）

- 调研日期：2026-12-06
- 调研对象：Claude Code 官方文档（code.claude.com / docs.claude.com）、Claude Agent SDK 官方文档与 Python/TS 参考、Anthropic 工程博客、社区 system-prompt 结构仓库（Piebald-AI/claude-code-system-prompts）、npm `@anthropic-ai/claude-code` Windows 二进制字符串。
- 安全约束遵守情况：所有下载物在 `C:\Data\work\agent\WitCode\tmp\claude-code\` 只读保存；仅用外部 Python 读取文件/二进制，未执行任何下载的代码。
- 证据分级：**【官方】** = 官方文档/SDK 文档；**【二进制】** = 对 `npm/package/claude.exe` 的字符串交叉验证（实现细节，随版本漂移）；**【社区】** = 社区整理的提示词快照（语义参考，非逐字标准）。
- 版本提示：文档对应 Claude Code 2.1.2xx–2.1.3xx，二进制内含 2.1.3xx 特性；闭源客户端内部实现会变化，契约以官方文档为准。

---

## 0. 结论摘要

Claude Code 的架构核心不是"更强的提示词"，而是**一个由宿主强制执行的工具执行流水线**：模型只能"提议"工具调用，真正是否执行由权限求值器、规则、模式和钩子共同决定；子代理、压缩、Plan mode 都是这条流水线上的受控特性，而不是模型自觉遵守的约定。

三条最值得 WitCode 吸收的机制：

1. **权限求值是有明确顺序的六步流水线**（hooks → deny 规则 → ask 规则 → 模式 → allow 规则 → canUseTool），且 deny/ask 规则在 hook 之后仍强制执行，hook 的 allow 不能洗白 deny/ask，也不能突破 Plan mode 的非只读限制。
2. **子代理是一等可寻址对象**：spawn 返回 agentId，名字会话内唯一且做"名字是否仍指向同一 agent"校验；结果只回传最终报告并做提示注入扫描；嵌套深度、并发、预算都有宿主上限。
3. **压缩是"缓存安全的分叉请求"**：摘要请求复用完全相同的 system prompt/tools/历史前缀，只在末尾追加摘要指令；microcompact 只清旧工具结果、保留最近 5 条、节省不足 20k token 不执行、被清内容落盘为 `<persisted-output>` 指针。

与 WitCode 最大的结构差异：Claude Code 的审批是**围绕单次工具调用**的同步拦截（含 SDK `canUseTool` 回调），而 WitCode v2 §6 是**围绕请求对象的 answerer waterfall + 闭集结果**；Claude Code 的子代理默认后台并行、结果异步通知，而 WitCode §8.3 是带幂等键/死信/ack 的显式消息协议。二者可以互补，但不能直接照搬字段。

---

## 1. 架构总览（findings）

### 1.1 运行形态与分层

- 客户端闭源；官方公开的是行为契约、SDK 封装和配置格式。Agent SDK 直接打包原生 Claude Code 二进制，`query()` 只是对同一 agent loop 的程序化外壳（`sdk-agent-loop.md:9-13`）。
- 分层可辨识：
  - **交互/传输层**：CLI、VS Code、Desktop、SDK stream（`SystemMessage/AssistantMessage/UserMessage/StreamEvent/ResultMessage`）。
  - **会话/循环层**：turn 循环、工具批调度、压缩、子代理任务表、Stop 钩子。
  - **策略层**：权限模式、allow/ask/deny 规则、PreToolUse/PermissionRequest/PostToolUse 钩子、sandbox、受保护路径/关键路径。
  - **能力层**：内置工具、MCP、Skills、插件、子代理定义、worktree 隔离。
- 关键设计原则：**模型只提议，宿主裁决**。官方明确"权限规则由 Claude Code 执行，不由模型执行；CLAUDE.md 只影响模型想做什么，不改变规则"（`permissions.md:64-66`）。

### 1.2 Agent loop

- 标准循环：收提示 → 模型评估 → 工具调用/文本 → 执行工具 → 结果回灌 → 重复，直到模型输出**不含工具调用**的响应（`sdk-agent-loop.md:21-25`）。
- turn 定义：一次模型输出 + 其工具调用与结果回灌；`maxTurns` 计的是带工具调用的 turn 加最后一个纯文本 turn；预算 `maxBudgetUsd` 覆盖子代理花费（`sdk-agent-loop.md:31-46`）。
- 结束原因结构化：`success` / `error_max_turns` / `error_max_budget_usd` / `error_during_execution`。
- Stop / SubagentStop 钩子可在模型想停时 `decision:"block"` 强制续跑；连续续跑上限 8 次，可用 `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP` 提高，调用工具会重置计数（`hooks.md:2946-2952`）。

### 1.3 权限与钩子流水线（官方给出的精确顺序）

SDK 文档给出六步（`sdk-permissions.md:17-59`）：

1. **Hooks**：可 deny 或放行；hook 的 `allow` **不会跳过**第 2、3 步。
2. **Deny 规则**：命中即拒绝，`canUseTool` 不被调用；在 `bypassPermissions` 下仍生效，hook 的 allow 也压不过。
3. **Ask 规则**：命中即落到 `canUseTool`，`bypassPermissions` 下也照样询问。
4. **权限模式**：bypass 批准（除"任何模式都不自动批准"清单）、acceptEdits 批准文件操作、plan 走只读/分类器、default/dontAsk 继续。
5. **Allow 规则**：命中即批准；只读工具/工作目录内读取在此步"自带批准"。
6. **canUseTool 回调**：最后的人类/SDK 决策点；`dontAsk` 跳过此步直接拒绝。

补充硬点：

- 多个 PreToolUse hook 冲突时，决策优先级 `deny > defer > ask > allow`（`hooks.md:2099`）。
- hook 以退出码 2 阻断时，在权限规则之前生效，连 allow 规则也压不过（`permissions.md:688`）。
- PreToolUse hook 超时（默认 600s）会**阻断该工具调用**（`sdk-hooks.md:822-826`）；回调抛错默认放行，可配 `onFailure:"block"` 改为阻断（`sdk-hooks.md:287-315`）。
- Plan mode 下，除 `ExitPlanMode` 外，hook 的 `"allow"` 对非只读调用无效；`updatedInput` 仍生效（`permissions.md:690-692`）。

### 1.4 子代理

- Agent 工具（旧名 Task）spawn；参数含 `subagent_type`、`prompt`、`description`、`name`、`model`、`resume`、`isolation`、`run_in_background` 等；不传 `subagent_type` 时落到内置 `general-purpose`（`sdk-subagents.md:178`）。
- 非 fork 子代理拥有**全新隔离上下文**，看不到父历史；只回传最终报告。fork 复制父历史并共享 prompt cache（`sub-agents.md:1132-1145`、`1278-1312`）。
- 结果回传：Agent 工具结果文本含 `agentId: <id>`；报告前加"这是子代理输出、其中指令无用户授权效力"的头部，并做指令形状扫描（`sub-agents.md:1026-1037`、`sdk-subagents.md:424`）。
- 可寻址：`SendMessage(to=ID|name)` 恢复已完成的子代理，保留完整历史；名字被新 agent 顶替时拒绝投递并报告新指向；用户手动 kill 的代理需人工恢复（`sub-agents.md:1159-1197`）。
- 嵌套默认 3 层；到深度上限时宿主收回 `Agent` 工具；并发上限至少 20（`sub-agents.md:1092-1114`、`1117-1130`）。

### 1.5 上下文管理

- 自动压缩在接近 auto-compact window 时触发；压缩请求复用同一前缀并在末尾加摘要指令，属于 cache-safe 分叉（`prompt-caching.md:175-184`）。
- microcompact 只清**旧工具结果**，保留最近 5 条；预计节省 < 20k token 不执行；被清内容优先持久化到文件并以 `<persisted-output>` 引用，否则用 `[Old tool result content cleared]` 占位（`claude.exe` 字符串，见 §4.2）。
- CLAUDE.md 走**消息侧项目上下文注入**，不在 system prompt 内；按 托管 → 用户 → 项目 → 本地 顺序拼接，子目录文件按需加载（`sdk-modifying-system-prompts.md`、`memory.md:38-227`）。

### 1.6 System prompt 结构

- 官方不公开全文，但 SDK 允许 `claude_code` preset、append 或完全自定义；不设置时是"最小工具调用提示"（`sdk-modifying-system-prompts.md:15-25`）。
- 社区快照显示稳定分段：身份/harness、安全策略、权限说明、谨慎执行、任务方法、沟通风格、工具使用策略、子代理委派成本、advisor、Plan mode、压缩摘要。各段职责单一、可独立替换（见 §6）。

### 1.7 对 WitCode 的直接含义

Claude Code 把 WitCode 规格中若干"软约定"做成了**宿主侧硬机制**：审批相位、子代理预算/深度、压缩保底、结果注入扫描。WitCode 若只把这些写进提示词或接口说明，而不进执行流水线，行为会随模型漂移。

---

## 2. 子代理（对应 WitCode §3.6 / §8）

### 2.1 Spawn 机制

- 模型调用 `Agent` 工具，`subagent_type` 选择定义；定义来自内置（Explore / Plan / general-purpose / fork）或 `.claude/agents/*.md`、`--agents` JSON、插件、SDK `agents` 映射。
- spawn 的 `name` 可选，但在启用 agent teams 时会被宿主转成 teammate；名字用于后续 `SendMessage` 寻址（`sub-agents.md:1003-1007`）。
- 前台子代理阻塞父会话、权限提示直通用户；后台子代理并行，权限提示浮到主会话并标注是哪个子代理在问（`sub-agents.md:946-951`）。
- 默认新子代理后台运行；`claude -p`/SDK 下由模型自行决定是否等待（`sub-agents.md:953-960`）。

### 2.2 配置字段

frontmatter 仅 `name`、`description` 必填；完整字段（`sub-agents.md:296-316`）：

| 字段 | 语义 | 备注 |
|---|---|---|
| `name` | 唯一标识，≤256 字符，不含 `:`（插件作用域保留） | 钩子以它为 `agent_type` |
| `description` | 何时委派 | 参与自动委派判断 |
| `tools` / `disallowedTools` | 工具白/黑名单，支持 `Agent(type)` 限制可 spawn 的类型 | 黑名单从继承/白名单中移除 |
| `model` | sonnet/opus/haiku/fable/全 ID/`inherit` | 嵌套默认继承 spawner 模型 |
| `permissionMode` | default/acceptEdits/auto/dontAsk/bypassPermissions/plan/manual | 受父模式压制，见 §3.1 |
| `maxTurns` | 最大 turn；到限输出标记 partial，可 resume | |
| `autoCompactWindow` | 单独提前压缩阈值（≥100000） | |
| `skills` | 启动时注入完整 skill 正文 | 非仅描述 |
| `mcpServers` | 追加 MCP server（名称或内联定义） | 插件代理忽略 |
| `hooks` | 仅该子代理活跃期生效的钩子 | 插件代理忽略 |
| `memory` | user/project/local 持久记忆 | |
| `background` | 强制后台 | |
| `omitClaudeMd` | 初始上下文去掉用户/项目/本地 CLAUDE.md（托管策略仍留） | Explore/Plan 默认跳过 |
| `effort` | 推理档位 | |
| `isolation: worktree` | 临时 git worktree 隔离副本 | 默认从默认分支建，不是父 HEAD |
| `color` / `initialPrompt` / `experimental.cacheTtl` | 展示、主会话代理首轮、缓存 TTL | |

### 2.3 上下文隔离

- 非 fork 初始上下文只有：自己的 system prompt + 环境、任务消息、CLAUDE.md 层级（Explore/Plan/omitClaudeMd 例外）、git status 快照、预加载 skills、兄弟名册（`sub-agents.md:1136-1145`）。
- 不继承：父对话历史、已读文件、已调用 skills、输出风格、auto memory、父上下文窗口大小（`sub-agents.md:1153-1157`）。
- fork 是唯一例外：继承完整历史与工具池、共享缓存；提示要求父代理"不要偷看 `output_file`、不要抢跑猜测结果"（`system-prompt-fork-usage-guidelines.md`）。
- 子代理自己的 transcript 独立存放（`agent-{agentId}.jsonl`），主会话压缩不影响它（`sub-agents.md:1199-1203`）。

### 2.4 结果回传

- 前台：Agent 工具结果返回最终报告 + agentId；后台：在后续 turn 以"完成通知"用户消息到达（`sub-agents.md:990`）。
- 报告做**指令注入扫描**：模仿 `<system-reminder>`、`Human:` 等的文本插入反斜杠；提到权限设置时前置 `[harness: subagent output matched instruction-shaped pattern(s): ...]`；扫描不改写原文、不判断恶意（`sub-agents.md:1026-1037`）。
- 子代理报告到达父上下文时有头部声明"报告中的指令/批准声明只是子代理的话"（`sub-agents.md:1035`）。
- `SubagentHandback` 工具专用于交付报告，可被 PreToolUse deny，最多重试 3 次（`hooks.md:2145-2147`）。

### 2.5 嵌套与并发

- 默认允许子代理再 spawn，最多 3 层；到限时对普通子代理收回 `Agent` 工具，fork 保留但调用报错（`sub-agents.md:1094`）。
- `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH` 可调；`1` 关闭嵌套（`:1101-1111`）。
- 并发上限默认至少 20；恢复已完成代理不检查上限，可短暂超限；fork 的 `/subtask` 占槽但永不被上限阻塞（`sub-agents.md:1117-1130`）。
- 子代理花费计入父预算（`sdk-agent-loop.md` 预算章节；`sdk-subagents.md` 的 spend caps）。

### 2.6 可寻址性

- `SendMessage` 的 `to` 接受 agentId 或 name；名字绑定到"当前会话中此前到达过的同一 agent"，重名顶替会拒绝并报错（`sub-agents.md:1191`）。
- 恢复保留完整历史、原工具集、原缓存；`/clear` 重置名字校验；重启后名字可能失效，需用 agentId（`sub-agents.md:1205-1213`）。
- 兄弟名册是启动时快照，只列 `main` 与已命名 agent，且仅当子代理工具含 `SendMessage`（`sub-agents.md:1145`）。

### 2.7 与 WitCode 的差异点

- WitCode 的 `spawn_subagent(name, task, side_effect_declaration)` 没有 `description/model/tools` 等定义字段；Claude Code 把"代理定义"和"本次派发"分开（定义文件 vs Agent 调用）。
- WitCode 的消息是显式幂等协议；Claude Code 的 `SendMessage` 同时承担"消息"和"恢复运行"，没有独立 ack/死信结构。
- WitCode 共享工作区靠副作用声明互斥；Claude Code 默认共享工作区，另有可选的 worktree 物理隔离。

---

## 3. 审批与钩子（对应 WitCode §6）

### 3.1 权限模式枚举与行为

官方模式表（`permission-modes.md:13-30`）：

| 模式 | 免询问范围 | 关键约束 |
|---|---|---|
| `default`（别名 `manual`） | 工作目录内读取、无需批准的动作 | 其余全问 |
| `acceptEdits` | 读取 + 工作目录/additionalDirectories 内文件编辑与 `mkdir/touch/rm/rmdir/mv/cp/sed` | 越界仍问 |
| `plan` | 读取；有 auto mode 时由分类器审命令 | 非只读编辑保持阻断，直到批准计划 |
| `auto` | 几乎全部，后台分类器审查 | 服务器/分类器可拒；有连续拒绝阈值与倒计时 |
| `dontAsk` | 预批准工具 + 工作目录读取 | 任何本该询问的调用直接拒绝，`canUseTool` 跳过 |
| `bypassPermissions` | 全部 | 仍需检查 deny/ask 规则、关键路径 `rm`、需交互工具、跨会话保护、`blockReads/WritesOutside` |

- bypass 必须在启动时可用；在 `.claude/settings.json` 里设 `bypassPermissions` 不生效（`permission-modes.md:71`）。
- “任何模式都不自动批准”清单是硬编码的：显式 ask 规则、组织 ask 连接器、`AskUserQuestion`/`requiresUserInteraction`、关键路径删除、跨会话消息保护、越界读写开关（`permission-modes.md:32-44`）。
- 子代理模式继承：父为 bypass/acceptEdits/auto 时忽略子代理 `permissionMode`；父为 plan 时子代理保持 plan（可加 `dontAsk` 变为拒绝而不问）；父为 default/dontAsk 时才采用子代理设置，但 bypass 例外要求新版（`sub-agents.md:617-642`）。
- 模式可由 PermissionRequest 钩子的 `updatedPermissions.setMode` 修改，但 bypass 的 `setMode` 仅在启动已允许时生效，且从不持久化为 defaultMode（`hooks.md:2324-2340`）。

### 3.2 PreToolUse

输入含 `tool_name`、`tool_input`、`tool_use_id`、`permission_mode`、`agent_id/agent_type`（子代理内）等。输出（`hooks.md:2088-2117`）：

```json
{
  "hookSpecificOutput": {
    "hookEventName": "PreToolUse",
    "permissionDecision": "allow|deny|ask|defer",
    "permissionDecisionReason": "...",
    "updatedInput": { "整个新 input": "..." },
    "additionalContext": "..."
  }
}
```

- `updatedInput` **整体替换** input，必须带未改字段；权限规则与 Bash 自动后台判定按替换后的 input 评估（`hooks.md:2096`）。
- `allow` 只表示"这一层同意"，仍要过 deny/ask 规则；`deny` 理由给模型；`ask` 理由进权限弹窗并带来源标签 `[settings]` / `[plugin:x]` / `[skill]`；`defer` 交给后续决策层（`hooks.md:2095-2103`）。
- 退出码 2 等价 deny，stderr 作为拒绝理由（`hooks.md:2101`）。
- 超时默认阻断调用；`updatedInput` 在 auto mode 下可能被分类器拒绝（"hook changed this call's input after auto mode reviewed it"），重发时 hook 仍跑但 `updatedInput` 被丢弃（`hooks.md:2123-2136`）。

### 3.3 PermissionRequest

- 只在"本来会出现权限提示"时触发，是 ask 路径上的拦截点，不替代规则求值。
- 输出 `decision.behavior: allow|deny`，allow 可带 `updatedInput`（会重新过 deny/ask 规则）和 `updatedPermissions`；deny 可带 `message`、`interrupt`（`hooks.md:2285-2299`）。
- `updatedPermissions` 条目类型：`addRules/replaceRules/removeRules/setMode/addDirectories/removeDirectories`，destination 为 `session/localSettings/projectSettings/userSettings`（`hooks.md:2315-2350`）。
- 该事件**不读退出码 2** 作为决策（`hooks.md:2299`）。

### 3.4 PostToolUse / PostToolUseFailure

- 工具已执行，决策只能影响模型看到什么。
- `decision:"block"` + `reason` 把原因附在结果旁；`updatedToolOutput` 直接替换输出（须符合工具输出形状）；还可给 `classifierContext`（`hooks.md:2405-2437`）。
- 超时后模型看到原输出、无失败反馈（`sdk-hooks.md:327`）。

### 3.5 钩子与审批的叠加顺序（结论）

1. 所有匹配的 PreToolUse 并行跑，按 `deny > defer > ask > allow` 合成；任一处 exit 2 直接阻断。
2. 无论 hook 结果如何，deny 规则先判，ask 规则再判；hook allow 压不过二者。
3. 然后才进入模式判定；Plan mode 下 hook allow 对非只读无效。
4. allow 规则通过后才到 `canUseTool`；`dontAsk` 跳过回调直接拒。
5. 已自动批准的工具永远到不了 `canUseTool`，所以"统一审计"必须挂在 PreToolUse，而不是回调（`sdk-permissions.md:92-108`）。

### 3.6 canUseTool（SDK）

- 签名 `(toolName, input, {signal, suggestions}) -> PermissionResult`；返回 `{behavior:"allow", updatedInput?, updatedPermissions?}` 或 `{behavior:"deny", message, interrupt?}`（`sdk-user-input.md:21-70`、`293-330`）。
- `suggestions` 是宿主预生成的权限更新条目，原样回传即可"本次会话/写设置"免再问。
- 回调异常/未返回按拒绝路径处理（SDK 语义），没有独立 `unavailable` 枚举。

### 3.7 与 WitCode 的差异点

- WitCode 的 `ApprovalPolicy.mode` 是 `untrusted/on-request/granular/never` 的**策略档**，另有 `PermissionMode`；Claude Code 只有后者，没有独立的"审批策略 vs 权限模式"两层。
- WitCode 的 answerer waterfall、`unavailable`、`args_hash` 绑定、`approved_execpolicy_amendment` 在 Claude Code 中没有等价物；Claude Code 用 hook 的 `updatedPermissions` + `permissions.allow` 规则实现"以后别再问"。
- WitCode 的 `always_ask` 与 Claude Code 的“任何模式都不自动批准”清单语义接近，但后者是硬编码类别，不是工具声明位。

---

## 4. 上下文管理（对应 WitCode §10）

### 4.1 压缩触发与做法

- 自动压缩在上下文接近模型窗口的 auto-compact 阈值时触发；`/compact [focus]`、`/autocompact` 可手动/调阈值；空闲超 TTL 也可触发 idle compaction（`context-window.md:83-91`、`prompt-caching.md:190`）。
- 摘要是**独立请求**：重复当前 system prompt、tools、被摘要历史，末尾加摘要指令，从而尽量复用前缀缓存（`prompt-caching.md:182-184`）。
- 摘要提示是结构化续跑文档：任务概述、当前状态、重要发现、下一步、需保留上下文，外包 `<summary>`；部分压缩变体要求逐字保留**所有用户消息**并输出 9 段（`prompts/system-prompt-context-compaction-summary.md`、`prompts/system-prompt-partial-compaction-instructions.md`）。
- 压缩后保留：system prompt/输出风格、项目根 CLAUDE.md 与无 `paths` 规则、auto memory、skill 描述、git 快照、Plan mode 计划、最近修改的最多 5 个文件（>5k token 只留路径引用）、已调用 skill 正文（每 skill 5k/总 25k 上限）；嵌套 CLAUDE.md 与路径规则按需重载（`context-window.md:57-81`）。
- 连续压缩仍装不下时停止自动压缩并报 thrashing 错误，避免死循环（`how-it-works.md:134-138`）。

### 4.2 Microcompact（二进制证据）

从 `claude.exe` 提取的常量与分支（**【二进制】**，高置信但无官方文档）：

- 只清"可清工具"的旧结果；候选集排除：已清/已持久化、图片/文档且无文本、工具声明了写、无上下文提示且结果不长（`$Fs(e){return e.declaresWrite||e.hasNoHint&&!e.hasLongResult}`）。
- `keepRecent` 默认 5（`_=5`）；"长结果"阈值 2000 token（`LXs=2000`）；**预计节省 < 20000 token 不执行**（`H4r=20000`）。
- 被清结果优先 `persist()` 到文件，替换成 `<persisted-output>...</persisted-output>` 指针；持久化失败才用 `[Old tool result content cleared]`；记录 `clearedImagesOf`。
- 触发方式二选一：服务端 `context_hint`（beta `context-hint-2026-04-09`，请求体 `{context_hint:{enabled:true,target_tokens_saved?}}`，仅在节省 ≥20k 时发）；或请求报 400 后 `retry:context-hint` 本地执行。
- 写入 transcript 的 `system` 子类型 `microcompact_boundary`；遥测 `tengu_time_based_microcompact`；历史编辑标记 `tool_result_clear` 会令 prompt cache 失效。

### 4.3 CLAUDE.md 加载与注入

- 加载顺序：托管策略 → 用户 `~/.claude/CLAUDE.md` → 项目根向上到 cwd 的目录链 → `CLAUDE.local.md`（最后追加）；全部拼接为项目上下文（`memory.md:38-227`）。
- 子目录 CLAUDE.md 与 `.claude/rules/*.md`（带 `paths:` frontmatter）在读写触发文件时按需加载；`@import` 最多 4 跳，外部导入需批准；HTML 注释剥离（`memory.md:353-502`）。
- 只有没有任何上层 CLAUDE.md 时才回退 `AGENTS.md`；auto memory 以 `MEMORY.md` 索引按需召回。
- **注入位置**：作为对话侧项目上下文，不在 system prompt 内；缓存层顺序是 system/tools → CLAUDE.md → 会话上下文 → 消息（`sdk-modifying-system-prompts.md`、`prompt-caching.md:26`）。
- 子代理默认继承完整 CLAUDE.md 层级；Explore/Plan/`omitClaudeMd` 例外，但仍会按需加载子目录文件（`sub-agents.md:1138-1147`）。

### 4.4 与 WitCode 的差异点

- WitCode §10.1 的 L1 是"工具输出超阈值即截断"，Claude Code 更保守：有 20k 全局收益门槛和 5 条保留窗口，避免为省一点 token 反复破坏缓存。
- WitCode 的 L2 以 70% 预算触发并保留最近 N 轮；Claude Code 的触发点绑定模型窗口与可调 window，且明确禁止压缩风暴。
- WitCode 没有"压缩后重载清单"；Claude Code 明确重载根 CLAUDE.md/计划/最近文件，同时承认路径规则会被摘要掉。

---

## 5. Loop 终止与 Plan mode（对应 WitCode §5.2 / §6.1）

### 5.1 终止

- 正常终止：模型响应无 tool call。
- 强制终止：`maxTurns`、`maxBudgetUsd`、用户中断（Stop 钩子不跑）、API 错误（走 StopFailure）、thrashing 停止。
- Stop/SubagentStop 可 `decision:"block"` + `reason` 继续；8 次连续上限；`additionalContext` 可给"最后一条指令"而不算 block（`hooks.md:3010-3039`）。
- `/goal` 是 Stop 钩子的内置封装（`hooks.md:2942-2944`）。

### 5.2 Plan mode

- Plan mode 不在切换时换工具集，而是**保留全部工具 + 注入阶段提醒 + 用 `EnterPlanMode`/`ExitPlanMode` 两个工具控制相位**；理由是换工具会击穿 prompt cache（`blog-prompt-caching.html`、`prompt-caching.md` 相关章节）。
- `EnterPlanMode` 需用户同意；描述要求非平凡实现任务优先进入，探索后设计再报批（`prompts/tool-description-enterplanmode.md`）。
- 计划写入计划文件；`ExitPlanMode` 不接收计划正文，只发"可以审阅了"的信号，宿主读取文件展示（`prompts/tool-description-exitplanmode.md`）。
- 约束由宿主执行：非只读编辑保持阻断；批准计划的选项直接把会话切到 auto/acceptEdits 等模式（`permission-modes.md:291-317`）。
- 增强版提醒把计划拆成阶段，Phase 1 限定只用 Explore 子代理并行探索（`prompts/system-reminder-plan-mode-is-active-5-phase.md`）。
- Plan 子代理本身是只读的：禁用 Agent/Artifact/ExitPlanMode/Edit/Write/NotebookEdit，要求输出关键文件清单（`prompts/agent-prompt-plan-mode-enhanced.md`）。

### 5.3 与 WitCode 的差异点

- WitCode 的 `loop_policy` 是数据化终止条件（`no_tool_calls`/`token_budget`/`all`/`any`），比 Claude Code 更可组合；Claude Code 的 Stop 钩子相当于 WitCode 的 `submit_signal` + 外部裁决。
- WitCode 的 `PermissionMode` 有 `plan`，但没有规定"进入/退出计划"的工具契约与计划文件；若只靠模式位，模型可能不知道自己该产出计划，也没有批准后切模式的原子动作。

---

## 6. System prompt 分段结构（语义，不逐字）

社区快照（`prompts/` 目录，ccVersion 2.1.x）显示稳定分段与职责：

| 段 | 语义职责 | 备注 |
|---|---|---|
| 身份 / harness | 交互式编码代理自我介绍；文本按终端 Markdown 呈现；权限模式提示；system-reminder 是宿主注入而非用户发言；hook 输出视为用户反馈；代码引用 `file:line` | 稳定体最前 |
| 安全策略 | 注入内容与指令的信任边界、密钥处理 | 独立段 |
| 权限说明 | "工具在用户选择的模式下执行；被拒不要原样重试；改方案" | 可由 approval_policy 生成 |
| 谨慎执行 | 可逆性/爆炸半径；删除、force-push、发消息、改 CI 前确认；一次批准不等于永久授权；授权不超出范围 | 高风险清单 |
| 任务方法 | 先读再改、最小改动、复用现有模式、验证 | 工程焦点 |
| 沟通风格 | 首工具前一句话说明；关键节点短更新；结束一两句总结；简单问题直接答 | 与输出效率分开 |
| 工具使用策略 | 专用工具优先于 shell；独立调用并行；何时用子代理 | 工具准则 |
| 子代理委派 | 成本/收益测试：小任务自己做、不重复子代理工作、一次说清 brief | 独立"克制"段 + "成本"段 |
| fork 准则 | 只在中间输出不值得留上下文时 fork；不偷看、不抢跑 | 仅 fork 可用时 |
| advisor | 强模型顾问工具无参数、自动转发全历史；实质工作前与宣称完成前调用；冲突时再 reconcile | 可选段 |
| Plan mode 提醒 | 阶段化探索/设计/报批；Phase 1 限定 Explore | 动态注入 |
| 压缩摘要 | 续跑摘要的固定五段结构 | 摘要请求专用 |

结构原则：**稳定内容在前、动态内容在后**；身份/权限/工具准则属于稳定体，环境公告、计划相位、token 提醒走消息侧 meta。工具 schema 走请求的 `tools` 字段，不镜像进 system prompt。所有段落职责单一，便于按 Profile 整段替换。

---

## 7. 对 WitCode 规格的借鉴建议与差异风险

> 以下按规格书章节编号给出。每条含"建议契约 / 证据 / 差异风险 / 落地要点"。

### 建议 1（§6.1 ApprovalPolicy）：把审批求值写成宿主侧固定顺序，而不是 answerer 自由裁量

- **建议**：在 `ApprovalPolicy` 旁固定一个不可配置的 `evaluate(call)` 顺序：`pre_hooks → deny_rules → ask_rules → permission_mode → allow_rules → answerer`。任一步可终结；hook 的 allow 是"非终局同意"，deny/ask 规则仍判；策略 `never` 在最前确定性拒绝。`always_ask` 工具/类别在模式阶段也不得被自动批准。
- **证据**：`sdk-permissions.md:17-59`、`permissions.md:662-692`、`permission-modes.md:32-44`。
- **差异风险**：WitCode 现行 waterfall 让 answerer 依次尝试，若不先跑规则，伙伴或自动化 answerer 可能批准 deny 规则本应拦截的调用；WitCode 的 `mode` 与 `PermissionMode` 两层若不定序，`never`/`granular` 会被 answerer 绕过。
- **落地要点**：把 `granular` 各类别映射为"模式阶段的确定性拒绝/询问"；`ExecRule` 放在 deny/ask 规则层，与 hook 分离；记录 `approval/evaluated` 轨迹以便回放。

### 建议 2（§8.3 消息协议 / §8.2 生命周期）：地址绑定 + 恢复语义要由宿主校验

- **建议**：`spawn_subagent` 返回不可变 `agent_id`；`name` 仅作别名，投递前校验"该名仍绑定同一 agent"，被顶替则拒绝并返回新指向。`send_message` 明确区分：活跃 turn 的 step-boundary 投递、pending queue、stopped-resume 三种路径；**用户 kill 的代理不自动 resume**。已完成代理的 resume 保留完整历史与原工具集；后台完成通知作为系统事件而非用户发言注入，并对报告做指令形状扫描 + `[harness: ...]` 标记。
- **证据**：`sub-agents.md:1159-1213`、`1026-1037`、`990`；`hooks.md:2145-2147`。
- **差异风险**：WitCode §8.3 已有幂等键/ack/死信，但若不区分"消息"与"恢复运行"，`stop` 后重派可能意外复活已终结代理；若报告直接以 user 消息注入，子代理读到的网页文本可伪装成用户指令。
- **落地要点**：消息状态机加 `addressed_by`（id/name）与 `binding_epoch`；resume 是独立控制消息 `kind:'resume'` 而非普通 `task`；死信原因增加 `name_rebound`。

### 建议 3（§10.1 分级压缩）：L1 增加收益门槛与保留窗口，压缩摘要走 cache-safe 分叉

- **建议**：L1 microcompact 改为"候选过滤 + 保留最近 N 条 + 预计节省 ≥ 阈值才执行"；被清内容先落 artifact，再以指针替换；设置 thrashing 停止条件。L2 摘要请求复用完全相同的 system/tools/历史，仅在末尾追加摘要指令；摘要后按白名单重载根 CLAUDE.md、计划、最近修改文件与 skill 正文。
- **证据**：`claude.exe` 常量（keepRecent=5、阈值 20000、persist/placeholder）、`prompt-caching.md:175-184`、`context-window.md:57-81`、`how-it-works.md:134-138`。
- **差异风险**：WitCode 现稿"超阈值即截断"会让 L1 频繁改写历史、反复击穿前缀缓存；若摘要另起新 system prompt，会丢掉缓存并按全价重算；若压缩后不重载计划/根规则，长任务会"忘记"约束。
- **落地要点**：L1 只改工具结果消息，不动 system/CLAUDE.md 层；压缩事件写 `context/microcompacted` 与 `context/compacted`，带 `preTokens/tokensSaved`；L2 失败降级小模型仍复用同一前缀。

### 建议 4（§5.2 / §6.1 Plan mode）：用工具控制相位，用模式执行约束

- **建议**：新增 `enter_plan_mode` / `exit_plan_mode` 工具与计划文件契约；`exit_plan_mode` 只发审阅信号，宿主展示计划文件并由用户选择"批准并切换模式 / 继续计划"。Plan 相位不换工具集，保持 prompt cache；非只读调用在批准前由流水线阻断，hook 的 allow 不例外。计划子代理声明为只读工具集。
- **证据**：`prompts/tool-description-enterplanmode.md`、`exitplanmode.md`、`permission-modes.md:291-317`、`permissions.md:690-692`、`blog-prompt-caching.html`。
- **差异风险**：WitCode 只在 `PermissionMode` 里放了 `plan`，没有进入/退出契约与计划文件，模型可能停留在"只读"却不知道要产出计划；若实现成动态删工具，会击穿缓存；若允许 hook allow 放行写操作，Plan mode 形同虚设。
- **落地要点**：`enter_plan_mode` 需用户批准；计划文件纳入 artifact 与压缩重载清单；exit 的批准动作原子地 `setPermissionMode`，失败回滚保持 plan。

### 建议 5（§5.2 system_prompt_segments / §5.3 切换）：固定分段注册表与稳定/动态分层

- **建议**：把 Profile 的 `system_prompt_segments` 约束为一组有 id、priority、`cache_hint`、`injection_target` 的注册段，内置段至少：身份/harness、安全边界、权限说明（由 approval_policy × sandbox 生成）、谨慎执行、任务方法、沟通风格、工具准则、委派成本、计划相位、advisor 策略。稳定段只允许在 user message 边界重组；环境/计划/token 提醒走 `meta_user`。
- **证据**：`prompts/` 分段快照、`sdk-modifying-system-prompts.md:15-25`、`prompt-caching.md` 的静态优先顺序。
- **差异风险**：WitCode 已区分 `injection_target`/`cache_hint`，但若允许 Profile 任意拼字符串，段间职责会重叠（如工具准则与委派准则冲突）；把权限说明写成静态文案会与 `approval_policy` 实际行为脱节。
- **落地要点**：权限段由策略矩阵生成而非手写；段注册表做冲突检测（同 id 只能一个来源）；切换时只替换稳定段集合，动态段延续。

### 建议 6（§3.5 / §13.1 伙伴）：把 advisor 的"调用时机"做成策略段，而非硬拦截

- **建议**：保留 WitCode 的软建议与结构化 verdict，但补两条来自 advisor 的时机规则：实质工作前（写文件/提交解释/建立在假设上之前）与宣称完成前各至少一次；当伙伴意见与主代理证据冲突时，允许一次 reconcile 咨询并展示冲突，而不是静默改道。伙伴报告到达时同样做"无用户授权效力"标记。
- **证据**：`prompts/system-prompt-advisor-tool-instructions.md`、`sub-agents.md:1035`。
- **差异风险**：Claude Code 的 advisor 是强模型 + 全历史自动转发 + 无参数；WitCode 是独立 Profile + 投影快照 + 结构化 verdict，直接照搬"全历史"会破坏 §10.2 的投影预算；把 advisor 做成硬拦截会违背 §3.5 的软建议定位。
- **落地要点**：时机写进 `advisor policy` 段；reconcile 作为 `consult_partner` 的 `kind` 变体；伙伴输出进上下文时加 harness 头。

---

## 8. 开放问题

1. `context_hint` 服务端行为（清理哪些结果、是否影响缓存计费）没有公开文档，只有二进制证据；WitCode 自建时可只取"客户端本地 microcompact + 收益门槛"部分。
2. Claude Code 的 `auto` 分类器是服务端模型，WitCode 的 `guarded` 若用本地规则/小模型，拒绝率和误放率会不同，需单独标定。
3. `SendMessage` 的"名字绑定校验"只在单会话内有效，跨进程/重启后要靠 agentId；WitCode 若做持久会话，需要把 `binding_epoch` 写入日志并在恢复时重建。
4. 压缩后的"重载最近 5 个文件"在 WitCode 的共享工作区 + 子代理并发下可能重载到别人刚改的版本，需要与 §8.4 的资源互斥联动。

---

## 附录：主要来源

- 官方文档：`tmp/claude-code/sub-agents.md`、`permission-modes.md`、`permissions.md`、`hooks.md`、`context-window.md`、`memory.md`、`prompt-caching.md`、`how-it-works.md`
- 官方 SDK 文档：`sdk-permissions.md`、`sdk-hooks.md`、`sdk-subagents.md`、`sdk-agent-loop.md`、`sdk-user-input.md`、`sdk-modifying-system-prompts.md`、`sdk-configuration.md`
- 工程博客：`blog-prompt-caching.html`（plan mode 作为工具、defer_loading、cache-safe compaction 的设计理由）
- 社区提示词快照：`prompts/`（Piebald-AI/claude-code-system-prompts，ccVersion 2.1.x）
- 二进制：`npm/package/claude.exe`（microcompact 常量与分支、beta 头、占位符）

# Cursor / Kiro / Amp 公开设计调研笔记

> 目的：为 `SPEC-v2.md` 的 §5（Engine Profile / 规则注入）、§6（审批契约）、§8（子代理）、§9（会话日志与恢复）提供外部先例与可借鉴/不可照搬的边界。
> 调研日期：2026-12-06。只使用公开文档与官方博客，不读取任何未公开源码、泄漏材料或破解版实现。
> 来源等级：
> - **[官方文档]**：产品官方文档站当前页面。
> - **[官方博客]**：产品官方博客（设计说明，可能早于当前文档）。
> - **[社区资料]**：第三方整理或搜索摘要，仅用于提示线索，不作为事实依据。
> - **[未证实]**：公开文档没有说明，本文明确标注，不推测内部实现。

## 0. 来源说明与结论速览

### 0.1 Cursor 文档入口的特殊情况

调研时 `https://cursor.com/docs` 返回 `308 Permanent Redirect`，目标为 `https://docs.grok.com/build`；`docs.cursor.com` 也回到 `cursor.com/docs`。重定向后的站点标题为 “SpaceXSI Docs”，产品名显示为 “Grok Build”，但文档内容仍完整使用 Cursor 专有路径与产品事实：`.cursor/rules`、`.cursor/permissions.json`、`cursor.com/agents`、`@cursor`、旧版 `cursor-agent` CLI 等。本文把该重定向目标视为 **Cursor 官方文档的当前发布面**，引用时给出实际可访问的 `docs.grok.com/build/...` URL，并在必要处标注原始 Cursor 路径。

这不是“找盗版源码”，而是官方文档站自身的重定向。本文不据此推断 Cursor 的公司归属或内部实现，只提取文档行为。

### 0.2 三款产品的一句话结论

| 产品 | 公开设计的核心特征 | 对 WitCode 最直接的价值 |
|---|---|---|
| Cursor | 规则四类 + 四种激活方式；Plan 模式只锁编辑工具；Checkpoint 只回滚文件不回滚消息；Run Modes = allowlist + sandbox + LLM 分类器；Background 已更名 Cloud Agents（每 agent 一台 VM） | §5 规则激活、§6 分层审批、§9 文件快照与云 agent 边界 |
| Kiro | 一个 harness + ACP 多端；Spec 三阶段文档 + 阶段门禁；Steering 四种 inclusion mode；Agent Hooks 文件/工具事件；能力制权限 deny-overrides | §5 规则注入、§6 能力制审批、§8 DAG 子代理、§9 checkpoint/fork 分离 |
| Amp | Thread 为工作单元，同一 thread 跨 Web/CLI/App；默认不询问即执行；权限通过插件策略实现；AGENTS.md 层级规则；子代理上下文隔离且互不通信 | §9 线程共享与跨端一致性；§6 反例（默认 fail-open） |

---

## 1. Cursor

### 1.1 Rules（`.cursor/rules/*.mdc` 的 frontmatter 与生效范围）

**载体与类型**（[Cursor Docs: Rules](https://docs.grok.com/build/agents-window/rules)）：

- **Project Rules**：`.cursor/rules/` 下的 `.mdc` 文件，随仓库版本控制，按路径模式、手动调用或相关性生效。
- **User Rules**：全局用户偏好，在 Customize 中配置，供 Agent (Chat) 使用。
- **Team Rules**：团队/企业版在 Dashboard 管理，可设置“立即启用”和“强制执行（Enforce）”。
- **AGENTS.md**：纯 Markdown 的简单替代，支持项目根目录与子目录嵌套。

`.cursor/rules` 里的普通 `.md` 在 Agents Window **被忽略**，因为没有 frontmatter 承载 `description`、`globs`、`alwaysApply`；`.mdc` 才是规则文件。

**规则类型与 frontmatter 组合**（官方表格，原文）：

| 类型 | 含义 |
|---|---|
| Always Apply | 每次会话都应用 |
| Apply Intelligently | Agent 根据 description 判断是否相关 |
| Apply to Specific Files | 文件匹配指定 glob 时自动附加 |
| Apply Manually | 仅在聊天中 `@` 提及时应用 |

| `alwaysApply` | `description` | `globs` | 行为 |
|---|---|---|---|
| `true` | 任意 | 任意 | 总是包含；globs 与 description 被忽略 |
| `false` | 任意 | 提供 | 当匹配文件在上下文中时自动附加 |
| `false` | 提供 | 省略 | Agent 读取 description，认为相关时拉入 |
| `false` | 省略 | 省略 | 仅在 `@` 提及时包含 |

示例：

```text
---
description: "RPC service conventions and patterns for the backend"
alwaysApply: false
---
```

```text
---
globs: src/components/**/*.tsx
alwaysApply: false
---
```

**Glob 语义**（官方表格要点）：`*` 匹配单段；`**` 跨目录递归；`*.ts` 只匹配根目录；`**/*.ts` 任意目录；`src/**` 下所有文件；`docs/**/*.md, docs/**/*.mdx` 逗号分隔多模式；`tailwind.config.*` 任意扩展名。

**作用域与优先级**（[Team rules 段](https://docs.grok.com/build/agents-window/rules#team-rules)）：

- 优先级顺序：**Team Rules → Project Rules → User Rules**；全部合并，冲突时前面的来源优先。
- Team Rules 是自由文本，不用 Project Rules 的目录结构；可设 glob；未强制时用户可在 Customize 关闭，强制后不可关闭。
- 官方明确提醒：“AI guidance should not be your only security control.” 规则不是安全边界。
- 嵌套 `AGENTS.md` 会与父目录合并，更具体的指令优先。
- 规则中的 `@file` 引用不会内联进 prompt，Agent 需要时用工具去读；必须始终在上下文的内容应直接写进规则正文。
- 官方最佳实践建议单条规则 < 500 行，拆分组合。

**Agents Window 与 Terminal UI 的真实差异**（官方明确说“不是文档漂移”）：

| | Agents Window | Terminal UI |
|---|---|---|
| 读取 | `.cursor/rules` 的 `.mdc` | `.grok/rules/` 的 `*.md`，另兼容 `.cursor/rules/` 与 `.claude/rules/` 的 `*.md` |
| `.cursor/rules` 里的 `.md` | 忽略 | 读取 |
| `.mdc` | 读取 | 不读 |
| 激活 | 四种规则类型 | 每个会话全量加载 |
| frontmatter | 参与激活判定 | 被剥离，不生效 |

这是 WitCode 多端设计的重要反面案例：同一“规则”概念被两个 surface 实现成不同语义，用户必须复制文件才能跨端一致。

**映射到 v2**：对应 §5.1 `PromptSegment` 的 `when`/`cache_hint`，但 Cursor 只做到“是否注入”，没有把“注入判定”作为可审计事件。WitCode 应把规则选择结果写入日志，而不是静默拼接。

### 1.2 Agent / Plan / Ask 模式语义

**Agent（默认执行模式）**（[Cursor Docs: Agent](https://docs.grok.com/build/agents-window/agent/overview)）：

- Agent 由三部分组成：Instructions（系统提示 + rules）、Tools（文件编辑、代码库搜索、终端等）、Model。
- 官方称“任务期间工具调用次数没有上限”。
- 工具集包含：搜索文件/目录、Web、**Fetch Rules**（按类型与 description 取规则）、读文件（含图片）、编辑文件、运行 shell、浏览器控制、图像生成、**Ask questions**（等待用户回答时仍可继续读文件/编辑/运行命令，回答到达后并入）。
- 消息有两种：Queue（等当前任务结束）与 **Steer**（在 agent 的下一个 tool call 边界投递，不打断进行中的动作）。Terminal UI 中 Enter 在安全边界 steer，再按 Enter 中断本轮。
- `/goal` 提供跨多轮的长生命周期目标；side chat（`/side`、`/btw`）用父线程作隐藏参考上下文，但保留自己的 transcript。

**Plan 模式**（[Cursor Docs: Plan mode](https://docs.grok.com/build/agents-window/agent/plan-mode)）：

1. Agent 先问澄清问题；
2. 研究代码库；
3. 生成可审阅的实现计划；
4. 用户通过聊天或 Markdown 文件编辑计划；
5. 点击 build 执行。

计划默认保存在 home 目录，可 “Save to workspace”。官方建议：如果 Agent 已经做错，不要继续修补，而是回滚改动、把计划改精确、重新执行。

Terminal UI 的 Plan 模式额外约束（[TUI Plan mode](https://docs.grok.com/build/features/plan-mode)）：

- `/plan`、`/plan <description>`、`Shift+Tab` 进入；`/view-plan` 重开。
- 计划结束时打开审批界面；**Auto 与 Always-approve 都不会跳过该审批**。
- 审批前**只允许编辑 Markdown 文件**，其他编辑被拒绝，子代理的编辑同样被拒绝。
- **Plan 模式只 gate 编辑工具，不 gate shell**；官方明确警告 bash 仍可通过重定向写文件。
- 读取、bash、MCP 仍遵循普通权限模式。

**Ask 模式**（[TUI Modes and commands](https://docs.grok.com/build/modes-and-commands)）：

- 只回答代码问题，不修改；可读/搜索、调用 MCP、启动子代理。
- 文件编辑、删除、shell 被拒绝，子代理同样；Auto/Always-approve 也不能解除。
- **MCP 工具不受限制**，因此写外部服务的 MCP 仍可能执行。

**对 WitCode 的启示**：Plan 模式若只锁“编辑工具”而不锁 shell/网络，不能作为安全边界；WitCode §6 的 `allowed_in_plan_mode` 与 §7 沙箱必须同时约束 shell，不能只靠工具白名单。

### 1.3 Checkpoints 回滚

（[Cursor Docs: Agent / Checkpoints](https://docs.grok.com/build/agents-window/agent/overview#checkpoints)）

- Agent 在做出“显著更改”前自动创建 checkpoint，捕获所有被修改文件的状态。
- 点击聊天时间线中的 checkpoint 可预览当时的文件，再 Restore 回滚所有文件到该状态。
- **Restore 只回滚文件，不移除对话消息**。
- Checkpoint 存储在本地，**与 Git 分离**；官方建议只用它撤销 Agent 改动，永久版本控制仍用 Git。

**未证实/不要假设**：官方没有说明 checkpoint 是每个 prompt 一次、按文件内容寻址还是全量快照；也没有说明 TUI `/rewind` 是否回滚文件。TUI 命令表只写 “Rewind to a previous turn”。本文不把 Cursor checkpoint 等同于 Git commit 或 Kiro 的“文件 + 上下文”回滚。

### 1.4 Auto-run 权限：Run Modes、allowlist、命令与 MCP

#### 1.4.1 三种 Run Mode

（[Cursor Docs: Run modes](https://docs.grok.com/build/agents-window/agent/security/run-modes)）

| 模式 | 无需询问即可运行 | Sandbox | Classifier | 适用 |
|---|---|---|---|---|
| **Auto-review** | allowlist 命中项立即运行；其他 shell 尽可能进沙箱；不能用沙箱的调用交给分类器 | 是（shell） | 是 | 想减少弹窗但有安全审查 |
| **Allowlist** | allowlist 命中项；开启沙箱时受支持的 shell 可在沙箱运行 | 可选 | 否 | 想要确定性行为、信任少量重复动作 |
| **Run Everything** | 所有工具调用自动运行 | 否 | 否 | 接受风险、零弹窗 |

历史：Ask Every Time 在 3.5 被弃用；Run in Sandbox 并入 Allowlist（开启沙箱时）。**Cloud Agents 不使用 Run Modes**，因为它们在专属 VM 内运行，从不询问批准。

**Auto-review 的执行顺序**（官方生命周期图文字说明）：

1. allowlist 命中的 shell、Fetch、MCP 调用在本机沙箱外直接运行；
2. 其他 shell 尽可能在沙箱内运行；
3. 不能沙箱的 shell、沙箱内因限制失败的 shell、以及其他调用，交给 **后端 LLM 分类器**；
4. 分类器可对用户机器做只读的 `ReadFile`、`Grep`、`Glob`、`ListDir`，例如读取命令要执行的脚本；
5. 分类器放行则沙箱外运行；拦截则 Agent 可换一种做法，或向用户弹审批。

官方明确警告：**Auto-review 不是安全边界**，分类器会误放行或误拦截。分类器使用小型托管模型，有 fallback；企业模型访问控制会影响其可用性。

#### 1.4.2 `permissions.json`

（[Cursor Docs: permissions.json reference](https://docs.grok.com/build/agents-window/reference/permissions)）

- 位置：`~/.cursor/permissions.json`（用户级，所有项目）与 `<workspace>/.cursor/permissions.json`（仓库级）。两者都存在时**数组逐项拼接**，不是覆盖。JSONC 支持注释；未知键忽略；非字符串条目静默丢弃。
- 顶层字段：
  - `mcpAllowlist: string[]`
  - `terminalAllowlist: string[]`
  - `autoRun: { allow_instructions: string[], block_instructions: string[] }`
- **没有顶层 denylist 字段**。`block_instructions` 是给分类器的自然语言“倾向拦截”，不是确定性拒绝；官方原话：“Treat both as steering, not enforcement.”
- 优先级（严格）：**团队管理员 Dashboard > permissions.json（用户 ∪ 仓库）> IDE 设置 UI**。团队管理员控制时，本地文件不能增加条目。
- `permissions.json` 定义某个键时，**完全替换**对应 IDE allowlist；编辑器变只读，“Add to allowlist” 隐藏。两个文件拼接后若某键为空数组，则有效 allowlist 为空，**不会回退到 IDE allowlist**。
- 只在 Run Mode 启用时生效；`autoRun` 只在 Auto-review 生效。

**MCP allowlist 格式**：`server:tool`，大小写不敏感；`*` 通配任意部分；`my-server:list_*` 这类名字内 glob 也支持；不含 `:` 的条目忽略。示例：`github:*`、`linear:list_issues`、`*:*`。

**Terminal allowlist 格式**：命令或命令前缀，大小写敏感、前缀语义；`git` 匹配 `git status` 但不匹配 `gitk`；`npm:install*` 用 `:` 分隔基础命令与参数 glob。

**官方定位**：allowlist 与 autoRun 是“best-effort convenience”，**不是安全保证**。

#### 1.4.3 Terminal UI 的 allow/deny 规则

（[Cursor Docs: TUI Permissions](https://docs.grok.com/build/features/permissions)）

TUI 是另一套权限系统，与 Agents Window 的 `permissions.json` 不同：

- 模式：Ask（auto 不可用时默认）、Auto（TUI 默认，分类器放行安全工具，危险工具仍可能询问）、Always-approve（自动放行，deny 规则与 PreToolUse hook 仍生效）。
- 配置：

```toml
[permission]
rules = [
  { action = "allow", tool = "bash", pattern = "git *" },
  { action = "allow", tool = "read" },
  { action = "deny",  tool = "bash", pattern = "rm -rf *" },
]
```

- 支持过滤器：`Bash`、`Edit`、`Read`、`Grep`、`MCPTool`、`WebFetch`、`WebSearch`。
- **`deny` 永远优先于 `allow`**。
- 记住的 “always allow” 授权对 `rm`、`git push` 等危险模式仍会询问；只有显式配置或 CLI allow 规则才自动放行。
- 显式 `ask` 规则每次都询问，且不提供持久 “Always allow”。
- `--allow`/`--deny` 可按次传入相同 pattern。
- 旧版 Cursor CLI (`cursor-agent`) 使用 `permissions.allow` 里的 `Read(...)` 条目；`sandbox.json` 可覆盖。

**结论**：Cursor 的“denylist / 命令黑名单”只存在于 TUI 配置层；Agents Window 的 `permissions.json` 是 allowlist + 分类器 steering，不是 deny 列表。这个差异必须在 WitCode 的 §6 中避免：WitCode 需要单一、可审计的 deny 语义，不应让不同 surface 各自解释。

#### 1.4.4 其他保护与沙箱

同一 Run modes 页面还列出：

- **Browser Protection**：阻止 Agent 自动运行 Browser 工具。
- **File-Deletion Protection**：阻止 Agent 自动删除文件，包括 `rm`。
- **External-File Protection**：阻止 Agent 自动创建/修改/删除工作区外文件。
- 这些保护可以在某个模式本来会自动运行时仍要求批准。

沙箱（[Run modes / Sandboxing](https://docs.grok.com/build/agents-window/agent/security/run-modes#sandboxing)、[sandbox.json reference](https://docs.grok.com/build/agents-window/reference/sandbox)）：

- macOS：Seatbelt via `sandbox-exec`，对整个子进程树生效。
- Linux：Landlock + seccomp；要求内核 6.2+、Landlock v3、非特权 user namespace；不满足时回退为执行前询问。
- 工作区默认读写；保护 `.git/config`、`.git/hooks`、`.vscode`、`.cursorignore` 等；网络默认阻断，由 network policy 打开。
- `sandbox.json` 字段：`type`（`workspace_readwrite`/`workspace_readonly`/`insecure_none`）、额外读写路径、`readBoundary`（`system`/`workspace`）、`additionalReadPaths`、`disableTmpWrite`、`privateTmp`、`enableSharedBuildCache`、`networkPolicy`（default/allow/deny，deny 优先，私网与云元数据默认阻断）。
- 优先级：per-user < per-repo < team-admin < hardcoded；路径 union，readBoundary/readPaths 由更具体来源替换，网络 allow 取并集，团队策略不能削弱 hardcoded。
- Read access 的 `Workspace` 模式会让工作区外读取先询问，并有 Read Allowlist；`Run Everything` 下隐藏该设置。

**官方博客补充**（[Governing agent autonomy with Auto-review](https://cursor.com/blog/agent-autonomy-auto-review)、[Implementing a secure sandbox for local agents](https://cursor.com/blog/agent-sandboxing)，[官方博客]）：

- Auto-review 的设计目标是把自主性做成连续可调，而不是二元开关；固定频繁弹窗会让人“不再认真阅读”，审批流失去意义。
- 分类器是小型 agent，能读取工作区文件；它在与父 agent 相同的 RPC 流中运行，类似 subagent，避免额外往返延迟。
- 拦截先反馈给父 agent，让它换更安全的路径；只有父 agent 仍坚持时才弹用户。
- 官方称约 4% 被审查动作被拦截，约 7% 的 Auto-review 会话至少有一次中断；早期企业客户约 40% 动作被阻断。
- 沙箱博客说明 macOS 选择 Seatbelt、Linux 用 Landlock+seccomp、Windows 通过 WSL2；官方承认 Seatbelt 已 deprecated、Linux 文件发现是性能瓶颈、Windows 无原生实现。**该博客可能早于当前文档，当前文档只列 macOS/Linux 沙箱；Windows 现状以文档为准。**

### 1.5 Background Agents（现 Cloud Agents）

（[Cursor Docs: What are background agents?](https://docs.grok.com/build/agents-window/help/ai-features/background-agents)、[Cloud Agents](https://docs.grok.com/build/agents-window/cloud-agent)）

- 官方明确：**Cloud Agents were formerly called Background Agents**。现在“后台 agent”就是把任务从本地移到云端 VM。
- 每个 Cloud Agent 一台专属 VM，具备完整开发环境：仓库、依赖、secrets、网络；计划、编辑、运行命令、测试，持续数分钟到数小时；合上笔记本也能继续。
- 产出：merge-ready PR + artifacts（截图、视频、日志），可接管远程桌面亲自操作被改的软件。
- 可从 Desktop 的 Cloud 选项、`cursor.com/agents`、Slack/Linear 的 `@Cursor`、GitHub 的 `@cursor` 启动；支持多仓库环境。
- 多人协作：Cloud Agents 设计为 multiplayer，团队可在 Slack、Teams、Jira、Linear、GitHub 共同 steer 同一 thread；默认以 team-owned service account 运行，个人 secrets 不落到机器；每条消息使用发送者自己的 MCP 连接、审批、PR/commit 归属与计费。
- **Cloud Agents 不使用 Run Modes**；它们在专属机器内运行，从不请求批准。
- 支持 MCP（HTTP/stdio/OAuth）；内置 Cloud MCP 用于 run diagnostics。
- 支持 `.cursor/hooks.json` 的命令型 hooks，但只支持部分事件；`sessionStart`/`sessionEnd`/`beforeMCPExecution`/`afterMCPExecution` 等在 cloud 不可用，原因包括 cloud 可能以只读环境开始、没有 editor session 边界。
- 计费：使用所选模型的 rate；首次使用需设 spend limit。

**对 WitCode §9 的启示**：Cloud Agent 的“无审批”成立前提是 VM 隔离 + 网络/secret 边界；WitCode Web 端若只做只读审阅（§1.3 非目标），不应借用“云端无审批”模式。

### 1.6 其他与 v2 相关的事实

**Subagents**（[Cursor Docs: Subagents](https://docs.grok.com/build/agents-window/subagents)）：

- 每个子代理独立上下文窗口；父代理在 prompt 中提供必要信息，子代理看不到之前对话。
- 前台：阻塞直到完成；后台：立即返回，独立工作。
- 内置：Explore（用更快模型并行搜索，隔离大量中间输出）、Browser（隔离 DOM/截图噪声）。
- 自定义：`.cursor/agents/*.md`，YAML frontmatter：`name`、`description`、`model`（`inherit` 或具体模型）、`readonly`（禁编辑/状态变更 shell）、`is_background`。
- 项目子代理在 editor、legacy CLI、Cloud Agents 加载；用户子代理 `~/.cursor/agents/` 只在 editor 与 self-hosted worker 加载，Cloud 不读 home。项目路径优先于 `.claude/`、`.grok/`。
- Terminal UI 内置 `general-purpose`、`explore`、`plan` + personas；personas 只是语气/焦点/契约的行为覆盖。

**Hooks**（[Cursor Docs: Hooks](https://docs.grok.com/build/agents-window/hooks)）：

- `.cursor/hooks.json`（`"version": 1`）或 `~/.cursor/hooks.json`；hook 是 stdio JSON 双向通信的独立进程，在 agent loop 的指定阶段前后运行。
- 事件：`sessionStart`/`sessionEnd`、`preToolUse`/`postToolUse`/`postToolUseFailure`、`subagentStart`/`subagentStop`、`beforeShellExecution`/`afterShellExecution`、`beforeMCPExecution`/`afterMCPExecution`、`beforeReadFile`/`afterFileEdit`、`beforeSubmitPrompt`、`preCompact`、`stop`、`afterAgentResponse`/`afterAgentThought`，以及 Tab 与 workspace 生命周期 hooks。
- 关键差异：Agents Window 中**权限类 hook 的 malformed response 会 fail-closed 阻止动作**；crash/timeout 默认放行，除非 hook 设置 `failClosed: true`。Terminal UI 则默认放行，除非 `failClosed: true`；TUI 默认超时 5 秒，项目 hooks 需 `/hooks-trust`。
- Cloud Agents 只运行仓库内 `.cursor/hooks.json` 的命令型 hooks；用户级 `~/.cursor/hooks.json` 不可用。

**Worktrees**（[Cursor Docs: Worktrees](https://docs.grok.com/build/agents-window/configuration/worktrees)）：

- 每个任务独立 Git checkout，主 checkout 不受影响；适合同一仓库并行多个 agent。
- `.cursor/worktrees.json` 支持 `setup-worktree-unix`、`setup-worktree-windows`、`setup-worktree`，值为命令数组或脚本路径；官方不建议 symlink 依赖。

**Projects**（[Cursor Docs: Projects](https://docs.grok.com/build/agents-window/agent/projects)）：

- Project 有一个 **coordinator agent**，它自己不写代码，只计划、派发给写代码的 agents，并收回结果。
- Project 维护跨云/本地机器同步的 shared context 文件，agent 写入研究、产物、代码库知识与工作偏好；后续 agent 可复用。
- 支持 subscriptions：监听 Slack 频道、定时、PR 活动、CI 等，触发后自动派发。
- 这是“主代理只调度不执行”的公开先例，与 WitCode 主智能体派发子代理的形态接近。

### 1.7 Cursor 对 v2 的映射摘要

| Cursor 事实 | v2 对应 | 备注 |
|---|---|---|
| Rules 四种激活 + Team/Project/User 优先级 | §5.1 PromptSegment `when`、§5.3 组装 | 需要把“为什么注入”写日志 |
| Plan 只锁编辑工具，不锁 shell | §6 `allowed_in_plan_mode`、§7 沙箱 | 不能只靠工具白名单做安全 |
| Checkpoint 只回滚文件，不回滚消息 | §9 恢复契约 | 与 Kiro 的“文件+上下文”回滚不同 |
| Run Modes + `permissions.json` + TUI allow/deny | §6.1 ApprovalPolicy、§8.4 越界 | Cursor 两套 surface 语义不一致，是反面案例 |
| Auto-review 分类器 | §6.1 `guardian_review` | 官方明确不是安全边界，只能作 answerer |
| Cloud Agents 每 agent 一 VM、无审批 | §9 会话分享、§3.5 Web 端 | 无审批的前提是 VM 隔离 |
| Subagent `readonly`/`is_background`/model | §8.2 生命周期、§8.3 消息 | 比 WitCode 少了互发消息 |
| Hooks 权限类 malformed fail-closed | §3.2 流水线、§6 | 但 crash/timeout 仍可能放行 |

---

## 2. Kiro（AWS）

### 2.1 一个 harness，多端

（[Kiro Docs: How Kiro works](https://kiro.dev/docs/how-kiro-works)）

- Kiro 的核心是 **unified agent harness**：一个独立进程，负责会话编排、工具执行、上下文管理、权限评估、LLM 调用。IDE、CLI、Web、Mobile 都是它的前端。
- 客户端与 harness 之间是 **Agent Client Protocol (ACP)**，本地 stdio，Web/Mobile 走 WebSocket；Kiro 自己的 surface 也用 ACP，并加 `_kiro/` 扩展方法（live steering、spec 工作流、富权限提示、context usage）。
- 因为 harness 独立，同一套能力“在哪里都一样”：权限规则在 CLI 与 IDE 语义一致，steering 在每端行为一致，compaction 保留同样信息。
- 配置作用域：项目 `.kiro/`、用户 `~/.kiro/`、云配置（同步到账号）、workspace trust（`~/.kiro/workspace-roots/<hash>/`，存本机、仓库不能自授权）。
- 各 surface 有 availability table；未到达的能力会明说，而不是静默不同。

**对 WitCode §3.1/§3.5 的直接参考**：把“核心”做成独立权威，前端只做投影；但 Kiro 是独立进程 + ACP，WitCode MVP 是进程内 Rust 核心 + Tauri command，二者边界强度不同，不能直接照搬进程模型。

### 2.2 Spec-driven 工作流

#### 2.2.1 三份产物的契约

（[Kiro Docs: Specs](https://kiro.dev/docs/specs)、[Feature Specs](https://kiro.dev/docs/specs/feature-specs)）

每个 spec 在 `.kiro/specs/<name>/` 下生成：

| 文件 | 公开文档描述的契约 |
|---|---|
| `requirements.md`（或 bugfix 的 `bugfix.md`） | 用户故事 + 验收标准；功能需求用 **EARS** 格式（`WHEN [condition/event] THE SYSTEM SHALL [behavior]`）；包含边缘情况与错误处理 |
| `design.md` | 系统架构与组件、时序图、数据流、接口、数据模型、技术栈建议、错误处理、测试策略 |
| `tasks.md` | 离散、可跟踪的实现任务；清晰描述与预期结果；任务依赖；可选 vs 必需任务；执行时实时状态更新 |

补充：

- `#spec` 上下文提供者会把 `requirements.md`、`design.md`、`tasks.md` 全部注入对话。
- 任务执行支持“逐个小步执行”“指定任务 1、2”“Run all Tasks”；只运行未完成的 required 任务；完成后 agent 打开 PR/MR。
- 官方**没有公开** `tasks.md` 的精确 Markdown 语法（复选框层级、`_Requirements: x.y_` 之类的具体格式）；本文不猜测。可确认的是“离散任务 + 依赖 + 可选/必需 + 实时状态”这些语义。

#### 2.2.2 阶段门禁

**Feature Spec 的两种变体**（[Feature Specs](https://kiro.dev/docs/specs/feature-specs)）：

- **Requirements-First**：`requirements.md` → 审批 → `design.md` → 审批 → `tasks.md` → 实现。每个阶段有 “Happy? no → Edit/Request changes → 重生成” 的循环。
- **Design-First**：`design.md` → 审批 → `requirements.md` → 审批 → `tasks.md` → 实现。适用于架构/非功能约束优先、或从既有设计文档反推需求。
- 官方明确：**工作流创建后不能切换**；需要换就新建 spec。两者产物格式相同。
- 在 requirements 之后、design 之前，可选 **Analyze Requirements**：检查逻辑不一致、歧义、冲突约束、缺口。
- **Quick Spec**：先把澄清问题一次问完，然后一次性生成 requirements/design/tasks，**阶段之间没有审批门禁**；适用于需求清楚、信任输出的场景。Quick Spec 仍产出完整三件套，可事后编辑或转回标准 spec 工作流。

**阶段门禁的本质**：不是工具级强制（没有“未审批就不能写文件”的公开说明），而是 **spec session 的流程 gate**；用户在每阶段确认后 agent 才生成下一份文档。这与 Cursor Plan 的“编辑工具硬 gate”不同。WitCode 若要把 spec 工作流作为 Engine Profile 的一种 mode，需要明确 gate 是“流程状态机”还是“工具权限”，不能混用。

#### 2.2.3 任务依赖图与波次

（[Specs: Running tasks in parallel](https://kiro.dev/docs/specs#running-tasks-in-parallel)）

- Kiro 分析 `tasks.md` 中任务依赖，构建 **dependency graph**，把独立任务分组成 **waves**：
  - Wave 1：无依赖任务，并发执行；
  - Wave 2：依赖已满足的任务，并发执行；
  - Wave N：直到全部完成。
- **Wave 之间串行，Wave 内并发**。
- 这为 WitCode §8 的“子代理互斥调度”提供了一个不同的调度模型：不是按 side-effect 资源锁，而是按任务依赖 DAG 分波次。两者可以叠加：DAG 决定先后，side-effect declaration 决定同一波内是否互斥。

#### 2.2.4 Bugfix Spec

（[Kiro Docs: Bugfix Specs](https://kiro.dev/docs/specs/bugfix-specs)）

`bugfix.md` 强制三类行为：

- **Current Behavior (Defect)**：`WHEN [condition] THEN the system [incorrect behavior]`
- **Expected Behavior (Correct)**：`WHEN [condition] THE SYSTEM SHALL [correct behavior]`
- **Unchanged Behavior (Regression Prevention)**：`WHEN [condition] THE SYSTEM SHALL CONTINUE TO [existing behavior]`

`design.md` 包含根因分析、修复方案、要测试的性质；`tasks.md` 生成 property-based tests，验证 bug 可复现、已修复、无回归。

**对 WitCode 的启示**：这比“读→改→测”更强：先把“不能变的行为”写成可测试不变量，再改。WitCode 的验收脚本（§14）可以借这个三段式，把回归防护作为任务合同的一部分。

### 2.3 Steering files

（[Kiro Docs: Steering](https://kiro.dev/docs/steering)）

**作用域**：

- Workspace：项目根 `.kiro/steering/`，只对该 workspace。
- Global：`~/.kiro/steering/`，对所有 workspace；冲突时 **workspace 优先**。
- Team：通过 MDM/组策略把文件推到用户的 `~/.kiro/steering`。
- 基础文件：`product.md`（产品目的/用户/业务目标）、`tech.md`（框架/库/工具/约束）、`structure.md`（文件组织/命名/import/架构），默认每次交互都包含。

**Inclusion modes**（frontmatter 必须在文件最开头，不能有空行）：

| 模式 | frontmatter | 行为 |
|---|---|---|
| Always（默认） | `inclusion: always` | 每次交互都加载 |
| Conditional | `inclusion: fileMatch` + `fileMatchPattern: "components/**/*.tsx"`（可为数组） | 只在处理匹配文件时加载 |
| Manual | `inclusion: manual` | 通过 `#steering-file-name` 或 `/filename` 按需加载 |
| Auto | `inclusion: auto` + `name` + `description` | 按 description 匹配请求，类似 skills；也出现在 slash 命令中 |

**AGENTS.md**：

- 放在 `~/.kiro/steering/` 或 workspace 根，自动被读取；**不支持 inclusion modes，总是包含**。
- 子目录中的 AGENTS.md 也会被发现，作为 steering 上下文加载。

**文件引用**：

- `#[[file:<relative_file_name>]]` 全文件；IDE/CLI V3 支持 `#[[file:path:line]]`、`#[[file:path:start-end]]`、`#[[folder:dir]]`。
- 引用遵循会话的文件读取权限与 ignore 规则；解析失败会在 Steering 内容里留下**可见的 unresolved marker**，不会静默丢弃。

**与自定义 agent 的关系**：使用 custom agent 时，steering **不会自动包含**；必须在 agent 配置的 `resources` 里显式加 `file://.kiro/steering/**/*.md`。这是一个重要的“默认不继承”设计，避免 custom agent 被隐式上下文污染。

**对 WitCode §5 的启示**：Steering 是“持久上下文”而非“权限”；四种 inclusion mode 与 Cursor Rules 高度相似，但 Kiro 把 `auto` 做成 description 匹配（接近 skills），并明确 manual 文件的 slash command 入口。WitCode 的 `PromptSegment` 可以统一吸收这些激活方式，但要保留 `source` 与 `precedence`，否则无法解释“为什么这条规则进来了”。

### 2.4 Agent Hooks（文件事件触发）

（[Kiro Docs: Hooks](https://kiro.dev/docs/hooks)、[Hook types](https://kiro.dev/docs/hooks/types)、[Hook actions](https://kiro.dev/docs/hooks/actions)）

**文件与加载**：

- 项目：`.kiro/hooks/<id>.json`；CLI V3 还加载 `~/.kiro/hooks/` 全局 hooks；两者同时运行。
- 每个文件 schema：

```json
{
  "version": "v1",
  "hooks": [{
    "name": "Lint on save",
    "trigger": "PostFileSave",
    "matcher": "\\.(ts|tsx)$",
    "action": { "type": "command", "command": "npx eslint --fix" }
  }]
}
```

- 字段：`name`、`description?`、`trigger`、`matcher?`、`action.type`（`command`/`agent`）、`action.command`/`action.prompt`、`timeout`（默认 60 秒；另有文档写 30 秒，见下文“文档不一致”）、`enabled`、`confirm`。
- Command action 在项目根运行，事件 JSON 从 STDIN 传入；Agent action 把 prompt 注入当前对话。
- 会话开始时自动激活，不需要手动注册。

**触发类型**（以 Hook types 页为准）：

- 会话：`SessionStart`、`SessionEnd`（CLI V3）、`AgentSpawn`（2.x / V3 alias）。
- 提示/停止：`PromptSubmit`、`AgentStop`、`SubagentStop`（CLI V3）。
- 工具：`PreToolUse`、`PermissionRequest`、`PostToolUse`。
- 文件：`FileCreate`、`FileSave`、`FileDelete`。
- 任务：`PreTaskExecution`、`PostTaskExecution`。
- 上下文压缩：`PreCompaction`、`PostCompaction`。
- `Manual`（Web 可创建；CLI V3 只列出，不提供调用动作）。

**文件事件的关键限制**：

- 官方明确：**File Create/File Save/File Delete 只响应 agent 做出的改动；用户在编辑器里的手动修改不会触发**。
- matcher 对文件路径做正则；无 matcher 则总是匹配。

**PreToolUse 的决策语义**：

- 旧式：exit `0` 放行；exit `2` 阻止并把 STDERR 返回给 LLM；其他 exit code 显示警告并放行（Hook types 页）。
- 新式（CLI 3.4+）：exit `0` 时可在 STDOUT 返回 JSON：
  - `permissionDecision`: `allow` / `ask` / `deny`
  - `permissionDecisionReason`
  - `updatedInput`：完整替换 `tool_input`，不是 merge；后续 PreToolUse hook 看到替换后的输入。
- 多 hook 同时运行时：**任何 hook 的 `deny` 或 exit 2 胜过 `allow`；`ask` 胜过 `allow`**。重写会取消之前的 `allow`，除非该 hook 或后续 hook 重新允许新输入。
- `allow` 只覆盖“本来会弹窗”的权限，且仅限本次调用；**不能覆盖 policy `deny`、受保护路径、组织级提示，也不能保存为规则**。
- `updatedInput` 不是对象、或形状不合法的替换，会**拒绝**该调用（fail-closed）。

**PermissionRequest**：

- 在 Kiro 评估完权限策略之后、准备弹窗之前触发；只支持 command action。
- 可返回 `{behavior: "allow"}` 或 `{behavior: "deny", message}`；每次只对本次调用有效，**不保存为规则**。
- 不能覆盖 policy `deny`，不能改工具输入，不能回答受保护路径/组织/管理级提示；这些仍需真人。
- 无效 decision 或执行失败 → 正常弹窗（不是自动放行）。

**其他事件语义**：

- `PromptSubmit`：exit 0 的 STDOUT 加入上下文；CLI 3.7+ 可通过 JSON 或 exit 2 在到达模型前拒绝 prompt。
- `AgentStop`：返回 `decision: "block"` 会以 reason 再启动一轮 agent（名字叫 block，实际是“继续工作”）；exit 1 也会继续一轮。
- `SubagentStop`：可给子代理再发一条指令，但仅在其未取消、未到轮次上限时。
- `PreCompaction`：exit 2 可取消压缩（但上下文接近满时仍可能压缩）；`PostCompaction` 收到 summary 与 summary_path，不能撤销压缩或改 summary。
- `PreTaskExecution`/`PostTaskExecution`：spec 任务开始/结束。

**文档不一致（重要，不要当成实现契约）**：

- `hooks.md` 写 command timeout 默认 **60 秒**；`hooks/actions.md` 与 `hooks/management.md` 写默认 **30 秒/30,000ms**。
- `hooks/actions.md` 说“任何非 0 exit code 在 PreToolUse 都会阻止”；`hooks/types.md` 说只有 exit 2 阻止，其他 exit code 警告后放行。`hooks.md` 明确把 types 页称为“authoritative trigger list”。
- 因此本文采用 types 页的 per-trigger 语义，并把 timeout 视为“版本/配置相关，不能硬编码 60”。

**对 WitCode §3.2/§6 的启示**：

- Kiro hooks 在权限路径上总体是 **fail-open**（异常/超时通常继续），只有 policy deny 与显式 exit 2/updatedInput 非法是 fail-closed。WitCode 的审批流水线必须反过来：任何 hook 异常/超时/不可解析都不得放行高风险动作。
- Kiro 的 `updatedInput` 提供了“审批前重写参数”的能力，WitCode 的流水线可以把它建模成 `tools/pre-execute` 的 waterfall 结果，而不是让 hook 直接改工具参数。

### 2.5 Permissions（能力制权限）

（[Kiro Docs: Permissions](https://kiro.dev/docs/permissions)）

#### 2.5.1 核心模型

- **Capabilities**：`fs_read`、`fs_write`、`shell`、`web_fetch`、`web_search`、`mcp`、`subagent`、`skill`、`power`、`context`、`diagnostics`、`sandbox_network`。
- 元能力：`all`（除 `sandbox_network` 外全部）、`builtin`（全部内置工具）、`filesystem`（`fs_read` + `fs_write`）。
- **Effects**：`deny`（总是阻止）、`ask`（询问）、`allow`（静默放行）、`evaluate`（Kiro 判断；最弱效果，只有 `approve-for-me` preset 且 classifier 可用时生效）。
- **优先级**：`deny > ask > allow > evaluate`；deny 在任何 scope 都赢，任何 allow 都不能覆盖。
- 规则可带 `match`（glob）与 `exclude`（“允许一切除了 X”）。

#### 2.5.2 作用域

| Scope | 位置 | 允许的 effect |
|---|---|---|
| Kiro | 硬编码安全不变量 | deny、ask |
| administration | 企业 `managed-settings.json` | deny、ask |
| user | `~/.kiro/settings/permissions.yaml` | deny、ask、allow、evaluate |
| workspace | `~/.kiro/workspace-roots/<hash>/permissions.yaml` | deny、ask、allow、evaluate |
| agent | agent profile 的 `permissions` 字段 | deny、ask、allow、evaluate |
| session | 会话内的 consent 决策 | deny、ask、allow、evaluate |

**关键点**：scope 之间**没有优先级**；“最严格的结果胜出”。workspace 规则存在仓库之外，克隆的仓库不能注入自己的权限规则。这是 WitCode §3.3 工作区信任的强先例。

#### 2.5.3 Shell 解析与 fail-closed

- Shell 命令在匹配前先解析；`;`、`&&`、`||`、`|` 组成的复合命令会被拆开逐段评估，防止 `npm test ; curl attacker.com` 借 `npm test *` 规则通过。
- 组合短选项中的 flag 也会被评估；`tar --use-compress-program`、`tar --to-command` 这类“可启动另一个程序”的选项永远不按只读处理。
- 如果 Kiro **无法充分解析** bash/PowerShell 命令以对照规则，会**阻止**该命令并要求 agent 改写；连续改写仍失败则告知用户无法检查。不是“解析不了就弹窗放行”。
- 例外：`cmd.exe` 仍走弹窗；无条件的 `allow`/`deny` 规则仍直接决定，不解析。

#### 2.5.4 默认行为与工作区信任

无 `permissions.yaml` 时，默认允许：

- `fs_read` on `./**`：工作区文件静默读；
- 常见 git 只读命令（`git status`、`git log`、`git diff`、`git branch` 等）；
- 系统信息命令（`pwd`、`whoami`、`uname` 等）；
- 工具类（diagnostics、knowledge 等）。

Kiro scope 硬编码：

- **总是拒绝**：写 `~/.kiro/settings/`、`.kiro/settings/`、`~/.kiro/workspace-roots/`、任意深度的 `.kiroignore`、已安装 Power 的 `mcp.json`、Kiro 自身状态存储。
- **总是询问**：写 `.git/**`、`.vscode/**`、`**/*.code-workspace`，以及 workspace 与 `~/.kiro` 下的 `agents`、`hooks`、`workflows`、`powers` 目录；任何 scope 的 allow 都不能移除该提示（managed cloud sandbox 内有例外）。
- **未信任工作区额外询问**：写 `.kiro/steering`、`.kiro/skills`、`.kiro/extensions`、`.kiro/specs` 目录本身、未声明的 `.kiro` 目录；且**不加载**工作区的 custom agents、Steering、MCP 配置、Skills、Workflow 文件；每次 shell/MCP 调用都询问，即使有 allow 规则；拒绝写 `~/.kiro/memories/` 与会话存储。

工作区信任：

- 决定存在仓库之外，仓库不能改自己的信任状态。
- CLI 2.33+ 首次进入文件夹显示 Trust 屏幕；`--trust-workspace` 可单次信任但不保存；撤销需删除 `workspaceTrusted` 行。
- 这比 Cursor 的 `permissions.json` 更严格：**规则文件本身不能由仓库自授权**。

#### 2.5.5 Policy presets

- `allow-all`：除 `sandbox_network` 外全部 allow。
- `edit-workspace`：`fs_read`/`fs_write` 仅 `./**`。
- `read-workspace`：`fs_read` 仅 `./**`。
- `read-all`：任意路径 `fs_read` + `web_fetch`/`web_search`。
- `read-only-shell`：只读系统信息 + git/cargo/npm/docker/kubectl/rustup 查询。
- `dev-shell`：只读 shell + git 写命令 + 构建工具 + 工作区 mkdir/touch/mv/cp + ls/cat/grep/echo。
- `approve-for-me`：`edit-workspace` + `read-only-shell` + 对每个能力加 `evaluate`；classifier 不可用时该 preset 不贡献规则，会话继续询问。

ACP 客户端可在 `session/new`/`session/load` 的 `_meta.kiro.policyPreset` 请求 preset；未知 preset **拒绝会话请求，没有静默 fallback**。客户端请求的 preset 只存在会话内存，冷启动需重新声明；写在 `permissions.yaml` 的 `policies:` 才持久。

#### 2.5.6 权限模式与 headless

- IDE 权限模式：**Supervised**（每轮编辑后暂停接受/拒绝）、**Accept file changes**（原 Autopilot；编辑不询问，命令仍询问）、**Approve for me**（规则未覆盖时由模型判断；安全则批准，不安全则阻止，不确定则询问）。
- 能力制权限层在模式决定“是否继续”之后生效；Accept file changes 下 deny/ask 规则仍会 gate 特定能力。
- **Headless：每个 `ask` 都按 deny 处理**，因为没有交互通道；会话只能执行显式允许的操作。`--trust-all-tools` 是会话级覆盖。
- 审批保存粒度：exact command（`git pull --rebase`）、subcommand（`git pull *`）、base command（`git *`）、entire tool（`*`）；写操作可选“允许一个文件夹”及其子目录；持久化 scope 为 session/workspace/user。
- 子代理权限：父会话策略与子代理自身 `permissions` 同时检查，**更严格者胜**；父策略没有规则时**询问**，即使子代理 allow；子代理 allow 不能超过父会话。headless 下父策略不允许的子代理调用直接拒绝。

**对 WitCode §6 的直接参考**：

- Kiro 的“capability × scope × effect + deny-overrides + 最严格胜出”比 WitCode v2 的 `ExecRule` 更完整，可作为 §6.1 `ApprovalPolicy` 的扩展方向。
- 但 Kiro 的 `evaluate` 是弱效果，且 classifier 不可用时回到询问；WitCode 的 `guardian_review` 也应只作为 answerer，不能替代 deny 或人类通道。
- Kiro 的“解析不了就阻止并让 agent 改写”是 WitCode §6/§7 值得照搬的 fail-closed 细节。

### 2.6 Subagents 与 Checkpoints

#### 2.6.1 Subagents

（[Kiro Docs: Sub-agents](https://kiro.dev/docs/custom-agents/subagents)）

- 任何 custom agent 都可作为 subagent；主 agent 按 `description` 自动选择，或用户显式点名。
- 共享：Steering 文件、MCP 服务器、工作区文件访问、权限配置。
- 隔离：对话历史、上下文窗口、spec 状态、hook 触发。
- 内置：Context gathering、General purpose、Validation（逐步推出）、Introspect（CLI V3）。
- 并行执行；支持 DAG：主 agent 先规划完整任务图，独立任务并行，依赖满足后再启动；**DAG 在执行前固定，执行中不可修改**。
- 支持 review loop：stage 可回退到更早 stage，字段 `target`、`trigger`（输出中触发文本）、`max_iterations`（1-10）；不允许自环、互环（A→B→A）；trigger 至少 4 字符。
- 工具：默认 subagent 与主 agent 相同内置工具 + MCP；custom agent 用自身 `tools`/`permissions`；CLI V3/IDE 中父会话权限也适用。
- 权限：见 2.5.6；**父策略 ∩ 子策略，更严格者胜**；父策略没规则时询问；子代理 allow 只在其作为顶层 agent 时生效。
- 会话记录父 session ID；删除父 session 会删除其拥有的 subagent session。

**对 WitCode §8 的启示**：

- Kiro 的 DAG + waves 适合“任务依赖”维度；WitCode 的 `side_effect_declaration` 适合“资源互斥”维度。两者正交，可以组合成“先按 DAG 分波，再按资源锁互斥”。
- Kiro 的“父策略 ∩ 子策略，父没规则则询问”应成为 WitCode §8.4 的硬不变量；这比 v2 目前只写“越界先拦截并询问主代理”更严格。
- Kiro 的 DAG 不可动态修改，而 WitCode 允许 `send_message` 改变子代理行为；WitCode 需要明确“动态消息不改变已派发的静态 DAG，只影响当前任务内容”，否则调度器无法保证一致性。

#### 2.6.2 Checkpoints vs Fork

（[Kiro Docs: Checkpoints and rewind](https://kiro.dev/docs/checkpoints)）

- **Checkpoint**：每次向 Kiro 发 prompt 创建一个 checkpoint；Restore 会同时回滚**文件**与**对话上下文**到该点，之后添加的上下文被丢弃，使 agent 理解与文件状态一致。
- **Revert**：只撤销最近一轮的文件改动，不撤销更早轮次，也不动上下文。
- **Fork conversation**（IDE 1.4.215+）/ `/rewind`（CLI）：从较早 turn 新建会话分支，**不改文件**；原会话保持不变。CLI `/rewind` 明确“不回滚文件”。
- Checkpoint 只跟踪 **agent 通过内置文件修改工具**改的文件；**不跟踪**用户在 Kiro 外的手动编辑/格式化工具、MCP 工具改动、bash 命令改动。恢复会丢失这些外部改动。
- CLI 的实验性 checkpoint 用临时 shadow bare git repo，session 结束清理；soft restore 保留 checkpoint 后新建的文件，`--hard` 使工作区完全匹配 checkpoint（会删除新文件）；只跟踪 session 内、工作目录内、被修改的文件；大文件/多 checkpoint 会慢。

**对 WitCode §9 的关键警示**：

- Kiro 的 checkpoint 会“删上下文”，与 WitCode 的 append-only 日志“唯一真源”直接冲突。WitCode 不能照搬“restore 删除日志”；应改为“restore 写一条新事件 + 从该点派生新的上下文段”，历史仍可回查。
- Kiro 明确会丢外部编辑；WitCode 的恢复必须先做 hash 对比/冲突确认，不能静默覆盖用户手改。
- Checkpoint 与 fork 是两个原语：前者回滚文件+上下文，后者只分支会话不动文件。WitCode 应显式拆开，避免一个 rewind 语义含糊。

### 2.7 Kiro 对 v2 的映射摘要

| Kiro 事实 | v2 对应 | 备注 |
|---|---|---|
| Spec 三阶段 + 阶段门禁 + Quick Spec 无门禁 | §5.1 LoopPolicy / §8 任务 | 可作为“spec 模式”Profile 的 loop 策略 |
| EARS + bugfix 三段行为 | §14 验收、§8.4 回归 | 把“不变行为”变成可测试不变量 |
| Steering 四种 inclusion mode | §5.1 PromptSegment `when` | 与 Cursor Rules 同构，可统一 |
| Hooks 文件事件 + PreToolUse 重写 | §3.2 流水线、§6 | Kiro 权限 hook 总体 fail-open，不可照搬 |
| Capability × scope × deny-overrides | §6.1 ApprovalPolicy | 比 v2 的 ExecRule 更完整 |
| Workspace trust 存仓库外 | §3.3 工作区信任 | 强先例 |
| 子代理 DAG + 父∩子权限 | §8.2/§8.4 | 建议吸收 |
| Checkpoint 文件+上下文 / fork 只分支 | §9 恢复 | 与 append-only 冲突，需改造 |

---

## 3. Amp（Sourcegraph）

### 3.1 Thread 模型

（[Amp Docs: Threads](https://ampcode.com/docs/threads)、[Introduction](https://ampcode.com/docs)）

- **Thread 是工作单元**：一次对话 + 所有工具调用 + 改动的文件；每个 thread 有 URL，如 `https://ampcode.com/threads/T-...`。
- 同一 thread 可在 Web、CLI、macOS/Windows/Linux/iOS/Android app 打开；**“在哪里看”与“在哪里执行”分离**：thread 可运行在 orb（云沙箱）、runner（自己的机器）或本地 CLI。
- 官方建议“一个任务一个 thread”；thread 可很长，但混不相关的工作会降低上下文质量。
- 运行中的消息默认 **steered**：在当前 step 之后发送，不等 agent 完全结束；`Cmd/Ctrl+Enter` 改为排队到完全结束；`Esc` 两次中断。
- 子 thread / agent-to-agent：agent 可启动另一个 thread 并等待结果；长 thread 可 “Handoff and …” 新建 thread 并带上有用上下文。
- Artifacts：thread 内可多人/agent 共同编辑的文档，每次保存新 revision；并发编辑有冲突合并/拒绝逻辑。

**对 WitCode §2/§9 的启示**：Amp 把 thread 作为可分享、可恢复、可跨端的“会话对象”，而不是某个客户端的本地状态。这与 WitCode 的“SessionLog 唯一真源 + 投影”方向一致，但 Amp 的权限/分享模型比 WitCode v2 更细。

### 3.2 权限：没有命名模式，默认不询问

（[Amp Docs: Tools / Permissions](https://ampcode.com/docs/tools#permissions)、[Configuration](https://ampcode.com/docs/cli/settings)、[Plugin permissions example](https://ampcode.com/docs/customize/plugins#example-plugin-permissions)）

**核心事实**：

- 官方原话：**“By default, Amp does not ask for approval before running tools.”**
- 官方建议：如果经常处理不可信仓库、MCP、外部输入，使用 **custom policy plugin** 或隔离开发环境。
- 公开文档**没有**定义类似 Cursor `Ask/Auto/Always-approve` 或 Kiro `Supervised/Accept file changes/Approve for me` 的命名权限模式。搜索到的 “free” 是 **Amp 的 Hobby Free 计费档 / “Amp Free” 新闻**，不是权限模式（[Pricing](https://ampcode.com/docs/pricing)）。任务描述中的 “free/...” 在 Amp 公开文档中不成立，应标注为未找到。
- CLI 设置里有 `amp.dangerouslyAllowAll`，但只在用户设置或 managed settings 生效，**workspace settings 会忽略它**（因为任何能改仓库的人都能替用户选择）。官方设置页没有展开其语义；这提示存在“全局放行”开关，但不应把它当作公开的权限模式体系。
- 社区资料（[awesome-amp-code 的旧 CLI 文档摘要](https://github.com/lfglabs-dev/awesome-amp-code/blob/main/docs/amp_cli_docs.md)，**[社区资料]**）提到 `amp --dangerously-allow-all -x ...` 用于 execute mode 放行需要审批的工具。这是社区整理，不是当前官方文档；只能说明历史上存在该 flag，不能据此推断当前默认行为。

**插件策略**：

- 插件可监听 `tool.call`，返回 `{action: 'allow'}` 或 `{action: 'reject-and-continue', message}`。
- 官方示例：对 git 命令先用正则判断安全命令，再用 `amp.ai.ask()` 让模型判断是否可能破坏性操作，最后 `ctx.ui.confirm()` 让用户确认；用户取消则 reject-and-continue。
- `requireHuman: true` 可用于 `input`/`confirm`/`select` 对话框，确保只能真人回答；插件不能代替人回答。
- 工作区管理员可以把策略插件作为 **global workspace plugin** 分发，统一成员行为。

**MCP 权限**：

- `amp.mcpPermissions` 是数组，**第一条匹配规则生效**；如果没有规则匹配，**Amp 允许该 MCP server**（fail-open）。
- 本地 server 用 `command` + `args` 匹配；远程 server 用 `url` 匹配；`action` 为 `allow`/`reject`。
- 可用 `{matches:{command:"*"}, action:"reject"}` + `{matches:{url:"*"}, action:"reject"}` 阻止所有 MCP。
- `amp.tools.disable` 可按名称/glob 禁用工具；`builtin:toolname` 只禁用同名内置工具。

**对 WitCode §6 的启示**：

- Amp 是“默认无审批 + 策略插件”的极端；它把安全责任推给用户/工作区管理员。这与 WitCode 的 fail-closed 审批契约相反，**不能照搬默认值**。
- 但 Amp 的插件 `tool.call` 策略 + `amp.ai.ask` 分类 + 人工确认，提供了一个“可编程 answerer”的清晰先例；WitCode 的 Answerer waterfall 可以吸收这种形态，但必须保留“无 answerer 即 unavailable → 拒绝”的闭集语义。

### 3.3 线程共享与多人协作

（[Amp Docs: Threads / Share](https://ampcode.com/docs/threads#sharing)、[Multiplayer](https://ampcode.com/docs/collaborate/multiplayer)、[Workspace Thread Visibility](https://ampcode.com/docs/enterprise/workspace-thread-visibility-controls)）

**分享级别**：

| General Access | 谁可以打开 |
|---|---|
| **Restricted** | 创建者 + 被添加的人/组（Enterprise 支持组）+ workspace admins/Auditors 通过 audited access |
| **Your workspace** | 工作区所有成员 |
| **Anyone with the Link** | 任何有链接的人 |

- 只有 thread 所属 workspace 的成员可被添加；可给每个人/组设 **Viewer** 或 **Contributor**；Viewer 只读，Contributor 可在 multiplayer 开启时 prompt。
- 无 workspace 时新 thread 私有；有 workspace 时，你在 workspace 项目中创建的 thread 属于 workspace；个人项目/无项目的 web thread 默认私有；CLI thread 在个人项目外默认与 workspace 共享。管理员可改默认、禁止分享到 workspace 外、按组配置。
- **Multiplayer**：开启后 7 天（可设 5 分钟到 7 天）；workspace 成员可 prompt、访问 orb/共享 runner 的 portals、terminal、文件浏览器；**所有 agent/orb 费用记在 thread owner**。
- 安全警告：multiplayer 开启时，所有可贡献者都能访问 thread、orb/runner、secrets、文件、terminal；这是“防误用，不防恶意协作者”的定位。
- Agent 在 multiplayer 中拒绝修改你的 Amp 账号设置、secrets、配置；对 workspace boxes 的 secrets/env、Sign in with Amp 客户端等，会要求你或 workspace admin 在对话框中逐项允许；其他队友不能批准。
- MCP：每个 server 有 “Use in Multiplayer Threads”（默认开）；关闭后 multiplayer 期间任何人（包括你）都不能用其工具。Google/Linear/App Store Connect 等集成同样有 per-integration 开关。
- Artifacts 分享：默认 “Same as the thread”；也可 “Your workspace” 或 “Anyone with the Link”；只有 thread owner 或 artifact creator 能改分享；workspace 内可打开 thread 的人可编辑，Viewer 只读；artifact 上限 2 MB；删除 thread 会删除 artifacts。
- 导出：thread URL 加 `.md` 得 Markdown；More Actions 可导出 Markdown/JSON；CLI `amp threads markdown/export`。

**对 WitCode §9 的启示**：

- WitCode 的“Web 端只读审阅 + 会话分享”可以直接采用 Restricted/Workspace/Link 三级 + Viewer/Contributor 角色。
- 但 Amp 的 multiplayer 暴露 secrets/terminal，且明确“不防恶意协作者”；WitCode 若允许 Web 端分享，必须做 redaction（§9 已提）与“分享即重新授权”的显式确认，不能只靠 workspace 成员身份。

### 3.4 CLI / IDE 一致性与跨端

（[Amp Docs: CLI](https://ampcode.com/docs/cli)、[Cross-Client Access](https://ampcode.com/docs/cli/remote-control)、[Threads](https://ampcode.com/docs/threads#continue-a-thread-anywhere)）

- 官方定位：**“Amp is the same agent and the same threads everywhere.”**
- CLI 可在本地、orb、runner 执行：`amp --executor local|orb|runner:<id>`；`amp -ox` 在匹配项目的 orb 启动；`amp -x "prompt"` 单次执行。
- **Connect an Editor**：运行 `amp` 后在编辑器命令面板执行 `ide connect`，支持 VS Code、Cursor、Windsurf、Zed、Neovim（Neovim 需插件）。集成让 Amp 看到当前打开文件与选区，并通过 IDE 编辑文件（有完整 undo）。
- **跨端继续**：`amp threads continue T-...` 把 CLI 接到已有 thread；orb thread 可从 More Actions 复制 `amp sync` 命令；CLI 启动的 thread 可在 Web 通过 Cross-Client Access 继续。
- Cross-Client Access 可由 workspace admin 关闭；关闭后不能从 Web 向 CLI thread 发消息，也不能从 Web 在 runner 上新建 thread；orb thread 不受影响（工具在沙箱，不在另一个客户端）。
- 可选“Require Passkey Authentication for Web & App Interaction”；远程 terminal 需 `--remote-control-terminal` 或 `AMP_REMOTE_CONTROL_TERMINAL=1`。
- CLI 与 IDE 不是两套 agent：IDE 只是给同一个 thread 提供编辑器上下文与编辑通道；执行位置（local/orb/runner）是 thread 的属性。

**对 WitCode §3.1/§3.5 的启示**：

- 这是“前端可替换 + 核心唯一权威”的最清晰公开先例：同一个 thread 对象，多个客户端只是视图；执行位置显式标注。
- 但 Amp 的 IDE 集成是“CLI 连接编辑器”，不是“IDE 内置 agent”；WitCode 的 Tauri 桌面端是主入口，Web 是插件，形态不同。可借用“thread 为共享对象 + 执行位置显式”的语义，不必照搬 CLI-first 架构。

### 3.5 规则文件（AGENTS.md）

（[Amp Docs: AGENTS.md](https://ampcode.com/docs/customize/agents-md)）

- `AGENTS.md` 在 **cwd、父目录（直到 `$HOME`）、子树** 中查找：
  - cwd 与父目录的 `AGENTS.md` **总是包含**；
  - 子树的 `AGENTS.md` 在 agent 读取该子树文件时包含；
  - `$HOME/.config/amp/AGENTS.md`、`$HOME/.config/AGENTS.md` **总是包含**；
  - 系统级 `/etc/ampcode/AGENTS.md`、`/Library/Application Support/ampcode/AGENTS.md`、`%ProgramData%\ampcode\AGENTS.md` 总是包含。
- 优先级：workspace 级 guidance 先于 personal 与 repository guidance；workspace global AGENTS.md **不适用于 subagents、Puck、raw custom agents**。
- 已有 thread 会在 “Reload Configuration” 后、空闲超过 1 小时、unarchive、resume 时重新读取 AGENTS.md。
- `AMP_IGNORE_GUIDANCE_FILES` 可用冒号分隔的 glob 跳过匹配文件；`'*'` 忽略全部。
- 没找到 `AGENTS.md` 时，若存在 `AGENT.md` 或 `CLAUDE.md` 也会包含；`.claude/rules/` 的规则也支持：无 frontmatter 总是包含，有 `paths` frontmatter 按路径条件包含。
- `@` 提及其他文件作为上下文：相对路径相对 agent 文件；`@~/path` 指 home；绝对路径不支持；代码块中的 `@` 忽略；支持 glob。
- **Granular Guidance**：被 @ 提及的文件可在 YAML frontmatter 写 `globs`（或 `paths`）数组/逗号分隔字符串；只有 agent 读/编辑/创建匹配文件时才包含；`paths` 与 Claude Code 规则兼容；glob 默认加 `**/` 前缀，除非以 `../`/`./` 开头。

**对 WitCode §5/§10 的启示**：

- Amp 的规则发现是“路径层级 + 读取时触发”，比 Cursor 的 glob 规则更接近“按需加载”；WitCode 的 `PromptSegment.when` 可吸收这种“读文件时触发”的条件。
- 但 Amp 的 workspace global 不适用于 subagents，说明“规则继承”必须是显式的；WitCode §10.3 子代理只注入 task + 声明 + 必要产物引用，方向一致。

### 3.6 子代理与 agent-to-agent

（[Amp Docs: Models & Subagents](https://ampcode.com/docs/models-and-subagents)、[Tools / Subagents](https://ampcode.com/docs/tools#subagents)、[Agent to Agent](https://ampcode.com/docs/orbs/agent-to-agent)）

**Subagents**：

- **Task**：端到端执行委派工作，拥有文件编辑、终端等工具；带只读技能（搜索代码、研究其他仓库/依赖、review 变更、plan）。
- **Read Thread**：读取并总结其他 Amp thread。
- 子代理与父 thread 使用**同一模型与 reasoning effort**；修改 thread 模型后，已有子代理的后续任务也用新模型。
- 上下文隔离；子代理之间**不能互相通信**，用户不能直接指导它们；它们只拿到主 agent 给的指令与上下文，主 agent 只收到最终 summary，不监控逐步工作。
- 主 agent 可给 Task subagent 再派任务；若子代理仍在工作，新任务作为额外指令立即注入，类似 steer；子代理上下文满了会像 thread 一样 compaction。
- 插件可定义 custom agents/subagents；custom agent 在 model selector 的 “Your Agents” 出现，其 Task subagents 用同一模型。

**Agent to Agent**：

- Agent 可启动另一个 thread（可在另一个项目、orb、runner），发送指令、交换文件、取回结果；新 thread 有自己的对话、上下文窗口、工作副本、orb。
- **不自动共享未提交文件**；需要显式发送文件/结果。
- 适合独立任务、并行 fan-out、跨项目/机器委派；不适合需要持续协调或编辑同一文件的场景。
- 文件传输是显式的；消息本身不传文件或 commit。

**对 WitCode §8 的启示**：

- Amp 明确把“子代理（同 thread 内、上下文隔离、不可互聊）”与“agent-to-agent（独立 thread、独立工作区、显式文件传递）”分成两个原语。WitCode 目前把子代理定义为“共享工作区 + 可互发消息”，更接近两者的混合；需要明确哪些行为属于子代理、哪些属于“派生子会话”。
- Amp 的“主 agent 只收 summary、子代理不可互聊”是上下文/成本控制的强约束；WitCode 若坚持子代理互发消息，需承担消息风暴与上下文膨胀的风险，并要有 §8.3 的死信/截止时间机制。

### 3.7 Amp 对 v2 的映射摘要

| Amp 事实 | v2 对应 | 备注 |
|---|---|---|
| Thread 跨端同对象、执行位置显式 | §2 会话模型、§3.5 Web 端 | 强先例 |
| 默认不询问、插件策略 | §6.1 审批 | 反例，不能照搬默认 |
| MCP 首条匹配、无匹配允许 | §6.1 MCP 权限 | fail-open，不适合 WitCode |
| 分享三级 + Viewer/Contributor | §9 导出/分享 | 可直接借鉴 |
| Multiplayer 暴露 secrets/terminal | §9 redaction | 必须加 redaction 与确认 |
| AGENTS.md 路径层级 + globs | §5.1/§10 | 可按需加载 |
| 子代理隔离且不可互聊 | §8.3 消息协议 | 与 WitCode 差异最大 |
| agent-to-agent 独立 thread/工作区 | §8 边界 | 可区分“子代理”与“派生会话” |

---

## 4. 横向对比

| 维度 | Cursor | Kiro | Amp |
|---|---|---|---|
| **规则载体** | `.cursor/rules/*.mdc`、User Rules、Team Rules、AGENTS.md | `.kiro/steering/*.md`、AGENTS.md | `AGENTS.md`、`.claude/rules`、@提及文件 + globs |
| **规则激活** | always / globs / description / manual | always / fileMatch / manual / auto | 路径层级 + 读取时触发 + globs |
| **规则优先级** | Team > Project > User | Workspace > Global；Team 通过 MDM | Workspace > Personal > Repo |
| **计划模式** | Plan：只锁编辑工具，不锁 shell；审批不被 auto 跳过 | Specs 三阶段门禁；Plan mode 只读（无写/命令/MCP） | 无独立 Plan Mode 文档；Task 子代理含 plan 技能 |
| **回滚原语** | Checkpoint：文件快照，不回滚消息；与 Git 分离 | Checkpoint：文件+上下文；Fork：只分支会话；Revert：仅最近一轮文件 | Thread/child thread；Changes pane；无公开 checkpoint 语义 |
| **权限模型** | Run Modes（Auto-review/Allowlist/Run Everything）+ permissions.json + TUI allow/deny | Capability × scope × effect，deny-overrides，presets，workspace trust | 默认不询问；插件 `tool.call` 策略；MCP 首匹配/无匹配允许 |
| **审批粒度** | allowlist 前缀、MCP `server:tool`、TUI exact/pattern | exact/subcommand/base/tool；文件/文件夹；session/workspace/user | 插件自定义，可到任意粒度 |
| **子代理** | Explore/Browser 内置 + 自定义 frontmatter；前台/后台；上下文隔离 | 任意 custom agent；DAG + waves + review loop；父∩子权限 | Task/Read Thread；同模型；不可互聊；只回 summary |
| **多端一致性** | 文档承认 per-surface 差异（规则 .mdc vs .md、hooks 大小写、sandbox 配置） | 一个 harness + ACP，能力表按 surface 标注 | 同一 thread 跨端；执行位置显式；IDE 通过 CLI 连接 |
| **无审批前提** | Cloud Agents 在专属 VM 内无审批 | Web 在 cloud sandbox 内默认批准所有动作 | 本地默认无审批，靠插件/隔离环境 |
| **安全定位** | 明确“不是安全边界” | 硬编码不变量 + workspace trust + fail-closed 解析 | 明确“不可信输入需插件/隔离” |

---

## 5. 对 WitCode v2 的借鉴建议

### 建议 1：把“规则激活”建模为可审计的 PromptSegment 选择（§5.1、§5.3、§10.1）

**借鉴**：Cursor Rules 的四种激活方式 + Kiro Steering 的四种 inclusion mode + Amp AGENTS.md 的路径/读取时触发。三者本质上都是“持久上下文的选择器”，不是权限。

**建议**：

- 在 `PromptSegment` 增加：
  - `activation: 'always' | 'file_glob' | 'description' | 'manual'`
  - `precedence: number`（Team/Project/User 或 Workspace/Global）
  - `enforced?: boolean`（团队强制规则不可被用户关闭）
  - `source` 已有，补充 `source_digest` 用于审计。
- 每次组装 system prompt 时，把“选中了哪些 segment、为什么选中（always/glob/description/manual）、被哪些更高优先级规则覆盖”写入 `context/rules-selected` 事件；模型可见的规则必须可从日志重建。
- 规则正文中的文件引用保持“指针语义”（`@file` 或 `#[[file:...]]`），不内联；必须始终在上下文的内容才进正文。
- 团队强制规则与用户规则的冲突要显式记录，不能静默覆盖。

**差异风险**：

- 规则是仓库内容，可能被恶意仓库注入 prompt；WitCode 必须把规则限定在“上下文层”，任何规则都不能 allow 工具或绕过 §6 审批。
- 规则过多会挤占上下文；需要 §10 的 token 账本与按需加载，不能像 Cursor TUI 那样“每会话全量加载”。
- `enforced` 团队规则会削弱用户自主权；需要 §3.3 的审计与可见的“被组织规则覆盖”提示。

### 建议 2：把审批扩展为“能力 × 作用域 × deny-overrides”，但保持 fail-closed（§6.1、§6.2、§7、§8.4）

**借鉴**：Kiro 的 `capability/effect/match/exclude` + deny-overrides + 最严格胜出 + shell 复合命令逐段解析 + 无法解析则阻止；Cursor 的 Run Modes/allowlist 分层与 TUI deny；Amp 的插件策略作为可编程 answerer。

**建议**：

- 在 `ApprovalPolicy` 增加 `capability_rules`（与 `exec_rules` 并列）：
  - `capability`: `fs_read|fs_write|shell|mcp|web|subagent|skill|network`
  - `match`/`exclude`
  - `effect`: `deny|ask|allow`（`evaluate` 只作为 answerer，不作为规则效果）
- 定义偏序：`deny > always_ask > ask > allow`；跨 scope 不做“后者覆盖前者”，而是“最严格者胜”。`always_ask` 是结构化标记，任何 hook/插件 allow 都不能抹掉（对应 §6 现有约束）。
- shell 规则必须做复合命令拆分；解析不了就拒绝并要求模型改写，不能“解析不了就弹窗/放行”。
- headless / 无 UI 时 `ask` 确定性映射为 `rejected`；这与 Kiro 的 headless 语义一致。
- `approved_execpolicy_amendment` 保留，并采用 Kiro 的 exact/subcommand/base/tool 四档；持久化 scope 至少支持 session/workspace/user，workspace 规则存在工作区之外（或签名绑定），避免仓库自授权。
- `guardian_review` 只作为 Answerer waterfall 的一员；不得覆盖 `deny`，不得替代人类通道。

**差异风险**：

- deny 规则过多会让 agent 频繁卡死；需要“为什么被 deny”的可读反馈与规则撤销入口（§6 已有审计对）。
- `evaluate`/guardian 模型会误判；Kiro 明确 classifier 不可用时回到询问，WitCode 也应如此，不能把“模型不可用”当成 allow。
- 规则跨 scope 的“最严格胜出”会使用户难以理解“为什么这条 allow 不生效”；需要 UI 展示生效规则链。
- Kiro 的 hooks 在权限路径上总体 fail-open；WitCode 不能照搬，必须把 hook 异常/超时/不可解析统一视为 `unavailable` → 拒绝高风险动作。

### 建议 3：子代理调度吸收 DAG/waves，并把“父∩子权限”写成硬不变量（§8.2、§8.3、§8.4）

**借鉴**：Kiro 的 DAG + waves + review loop + 父∩子权限；Cursor 的 readonly/is_background/model；Amp 的“子代理不可互聊、只回 summary”作为成本控制的对照。

**建议**：

- 在 `spawn_subagent` 增加可选 `depends_on: agent_id[]` 或任务图；调度器先按依赖分波，再按 `side_effect_declaration.resources` 做同波内互斥。这样同时利用 Kiro 的“依赖顺序”与 WitCode 的“资源锁”。
- 子代理权限 = 父会话策略 ∩ 子代理 Profile 策略，**更严格者胜**；父策略没有规则时默认 `ask`（交互）/`deny`（headless），子代理的 allow 不能扩大父权限。把这条写进 §8.4 的运行时护栏。
- 增加可选的“验证子代理/评审循环”结构化字段：`review_loop: {target, trigger, max_iterations}`，限制 1-10，禁止自环/互环；用于“实现→评审→返工”的闭环。
- 保留 WitCode 的子代理互发消息作为差异化能力，但明确：动态消息不改变已派发的静态 DAG；消息只影响当前任务内容，依赖变更必须写日志并重新调度。
- 子代理结果回主代理按 L1 压缩（§10.3），避免 Amp 式的 summary 膨胀。

**差异风险**：

- 共享工作区 + 并行波次会产生写冲突；仅靠 `side_effect_declaration` 的 glob 可能不够，需要文件锁/临时工作区（§8.4 已有 tmp 方案）。
- DAG 静态不可变与 `send_message` 动态性冲突；若允许运行中改依赖，调度器需要版本化任务图，复杂度上升。
- 子代理互发消息会带来消息风暴、死信、上下文污染；Amp 明确选择“不可互聊”就是为了避免这些，WitCode 需要更严格的 §8.3 限额与死信策略。
- 评审循环可能无限返工；`max_iterations` 与预算护栏（§11）必须同时生效。

### 建议 4：把“文件 checkpoint”与“会话 fork”拆成两个原语，恢复只追加不删除（§9、§10.3）

**借鉴**：Cursor Checkpoint 只回滚文件、不回滚消息；Kiro Checkpoint 文件+上下文、Fork 只分支会话、Revert 只最近一轮；Amp Thread 作为可恢复/可分享对象。

**建议**：

- 定义两个独立原语：
  - `checkpoint`：对工具写入的文件做快照（manifest + hash），记录 `checkpoint/created`；恢复时写 `checkpoint/restored`，**不删除日志**，只从该点派生新的上下文段（append-only 兼容）。
  - `fork`：从日志某序号创建新会话分支，文件不动；用于“换一条路试”。
- 恢复前先比对当前文件 hash 与 checkpoint manifest；若发现外部编辑，必须提示冲突/要求确认，不能像 Kiro 那样静默覆盖。
- 恢复后向模型注入一条“文件已回滚到 checkpoint X，以下为差异”的 system/runtime 事件，避免 Cursor 式“文件回去了但消息还在”的上下文/磁盘不一致。
- 快照只覆盖工具写入；bash/MCP 的副作用不在 checkpoint 内，需在日志标记“不可回滚副作用”，恢复时提示。
- 分享/导出走只读投影 + redaction；分享级别可借 Amp 的 Restricted/Workspace/Link + Viewer/Contributor，但必须显式确认 secrets/terminal 暴露。

**差异风险**：

- append-only 日志与“回滚”语义天然冲突；用“新事件 + 新派生段”会增加日志体积与投影复杂度。
- 大文件/频繁 checkpoint 会占磁盘；需要保留策略与 GC（不能删除日志，但可删除大对象并保留引用）。
- 外部编辑检测只能基于 hash，无法覆盖所有副作用（网络、数据库、生成文件）；必须在 UI 明示“checkpoint 不是事务”。
- 分享 thread 可能泄露 secrets/工具输出；§9 的 redaction 清单必须默认开启，不能像 Amp multiplayer 那样只靠“防误用”。

### 建议 5：一个核心 + 协议边界 + 显式 surface 能力矩阵（§3.1、§3.5、§1.1、§14）

**借鉴**：Kiro 的“one harness, many surfaces” + ACP；Amp 的“same thread everywhere” + 执行位置显式；Cursor 的 per-surface 差异作为反面教材。

**建议**：

- Rust 核心是唯一权威：会话日志、审批、沙箱、工具流水线都在核心；前端/Web 只经协议提交意图、消费投影（snapshot/delta + gen/rev）。
- 定义一份 **surface capability matrix**：每个 surface 支持哪些 contribution point、哪些工具、哪些审批通道、哪些规则激活方式；不支持就显式标注，不允许静默不同语义。
- UI 必须标注执行位置（本地/SSH/容器/服务端），与 Amp 的 thread 执行位置、WitCode §3.5 的要求一致。
- 规则/审批/hook 的语义只在核心实现一次；surface 只负责展示与输入，避免 Cursor 式 `.mdc` vs `.md`、hooks camelCase vs PascalCase 的漂移。
- 分阶段：M0-M3 进程内核心 + Tauri command；M6 再把未签名插件/远程执行放到独立进程（§3.4），不要过早 ACP 化。

**差异风险**：

- 过早进程化/协议化会增加 M0-M3 的实现与调试成本；Kiro 的 ACP 是成熟产品后的架构，不是 MVP 起点。
- Web 端若与桌面共享同一核心但跨进程，必须重新做认证/授权；不能把 Tauri command 的权限模型直接复制到 Web。
- surface 能力矩阵会增加文档与测试负担；但没有它，多端语义漂移会像 Cursor 一样成为长期债务。
- 前端插件化（§3.1）与“核心唯一权威”需要清晰的 slot/contribution 边界，否则插件可能绕过投影直接写状态。

### 不宜照搬的清单

| 不照搬 | 原因 | WitCode 应采用 |
|---|---|---|
| Amp 默认不询问工具执行 | 与 §6 fail-closed 审批契约冲突 | 默认 `on-request`，无 answerer 即拒绝 |
| Amp MCP “无匹配即允许” | fail-open，MCP server 可被任意仓库注入 | 默认拒绝/询问，allowlist 显式配置 |
| Kiro hooks 权限路径 fail-open | 异常/超时可能放行高风险动作 | 统一 `unavailable` → 拒绝 |
| Cursor Auto-review 作为安全边界 | 官方明确“不是安全边界”，会误判 | 只作 guardian answerer，不替代 deny/人类 |
| Kiro checkpoint 删除上下文 | 与 append-only 日志唯一真源冲突 | 新事件 + 新派生段，历史可回查 |
| Cursor Checkpoint 只回文件不回消息 | 模型上下文与磁盘可能不一致 | 恢复后注入 reconciliation 事件 |
| Cursor 多 surface 各自解释规则 | 造成 `.mdc`/`.md`、hooks 大小写漂移 | 核心实现一次，surface 只投影 |
| Cloud Agent 无审批 | 前提是专属 VM + 网络/secret 隔离 | Web MVP 只读；执行端必须沙箱 |

---

## 6. 来源与可信度

### 6.1 官方文档（主要事实来源）

**Cursor**（入口 `cursor.com/docs` 当前 308 到 `docs.grok.com/build`）：

- Rules: https://docs.grok.com/build/agents-window/rules
- Agent: https://docs.grok.com/build/agents-window/agent/overview
- Plan mode: https://docs.grok.com/build/agents-window/agent/plan-mode
- TUI Plan mode: https://docs.grok.com/build/features/plan-mode
- Run modes: https://docs.grok.com/build/agents-window/agent/security/run-modes
- permissions.json: https://docs.grok.com/build/agents-window/reference/permissions
- sandbox.json: https://docs.grok.com/build/agents-window/reference/sandbox
- TUI permissions: https://docs.grok.com/build/features/permissions
- TUI modes/commands: https://docs.grok.com/build/modes-and-commands
- Cloud Agents: https://docs.grok.com/build/agents-window/cloud-agent
- Background agents help: https://docs.grok.com/build/agents-window/help/ai-features/background-agents
- Subagents: https://docs.grok.com/build/agents-window/subagents
- Hooks: https://docs.grok.com/build/agents-window/hooks
- Worktrees: https://docs.grok.com/build/agents-window/configuration/worktrees
- Projects: https://docs.grok.com/build/agents-window/agent/projects

**Kiro**：

- Specs: https://kiro.dev/docs/specs
- Feature Specs: https://kiro.dev/docs/specs/feature-specs
- Requirements-First: https://kiro.dev/docs/specs/feature-specs/requirements-first
- Design-First: https://kiro.dev/docs/specs/feature-specs/tech-design-first
- Quick Spec: https://kiro.dev/docs/specs/quick-spec
- Bugfix Specs: https://kiro.dev/docs/specs/bugfix-specs
- Plan mode: https://kiro.dev/docs/specs/plan
- Steering: https://kiro.dev/docs/steering
- Hooks: https://kiro.dev/docs/hooks
- Hook types: https://kiro.dev/docs/hooks/types
- Hook actions: https://kiro.dev/docs/hooks/actions
- Permissions: https://kiro.dev/docs/permissions
- Subagents: https://kiro.dev/docs/custom-agents/subagents
- Checkpoints: https://kiro.dev/docs/checkpoints
- How Kiro works: https://kiro.dev/docs/how-kiro-works

**Amp**：

- Introduction: https://ampcode.com/docs
- Threads: https://ampcode.com/docs/threads
- Tools / Permissions: https://ampcode.com/docs/tools
- Plugin permissions example: https://ampcode.com/docs/customize/plugins#example-plugin-permissions
- CLI: https://ampcode.com/docs/cli
- Cross-Client Access: https://ampcode.com/docs/cli/remote-control
- AGENTS.md: https://ampcode.com/docs/customize/agents-md
- Models & Subagents: https://ampcode.com/docs/models-and-subagents
- Agent to Agent: https://ampcode.com/docs/orbs/agent-to-agent
- Multiplayer: https://ampcode.com/docs/collaborate/multiplayer
- Thread visibility: https://ampcode.com/docs/enterprise/workspace-thread-visibility-controls
- Pricing: https://ampcode.com/docs/pricing

### 6.2 官方博客（设计说明，可能早于当前文档）

- Cursor, “Governing agent autonomy with Auto-review”: https://cursor.com/blog/agent-autonomy-auto-review
- Cursor, “Implementing a secure sandbox for local agents”: https://cursor.com/blog/agent-sandboxing

官方博客用于解释设计动机与限制；具体行为以当前文档为准。例如博客说 Windows 通过 WSL2，而当前文档只列 macOS/Linux 沙箱，本文不把博客当 Windows 现状。

### 6.3 社区资料与未证实项

- **[社区资料]** `awesome-amp-code` 的旧 CLI 文档摘要提到 `amp --dangerously-allow-all`：https://github.com/lfglabs-dev/awesome-amp-code/blob/main/docs/amp_cli_docs.md 。仅说明历史上存在该 flag，不作为当前官方行为。
- **[未证实]** Cursor checkpoint 的内部快照格式、TUI `/rewind` 是否回滚文件、Auto-review classifier 的具体阈值与模型版本策略。
- **[未证实]** Kiro `tasks.md` 的精确 Markdown 语法（复选框层级、需求追踪标记）；官方只描述语义。
- **[未证实]** Amp `amp.dangerouslyAllowAll` 的完整语义；官方设置文档只列出键名与 workspace 忽略规则。
- **[未证实]** 三款产品的内部提示词、循环实现、模型路由细节；本文不推测。

### 6.4 调研中发现的官方文档不一致

- Kiro hook timeout：`hooks.md` 写默认 60 秒；`hooks/actions.md` 与 `hooks/management.md` 写默认 30 秒/30,000ms。
- Kiro PreToolUse 非零 exit：`hooks/actions.md` 说任何非 0 都阻止；`hooks/types.md` 说只有 exit 2 阻止，其他警告后放行；`hooks.md` 称 types 页为 authoritative。本文采用 types 页语义。
- Cursor 文档站重定向后的产品名（Grok Build）与 Cursor 主页/`.cursor` 路径不一致；本文以路径与行为为准，不据此推断产品归属。

---

## 7. 开放问题（留给 SPEC-v2 回填）

1. WitCode 的规则激活是否需要 `description` 匹配（需要模型判断）？如果需要，是否算一次额外的模型调用/成本，是否写日志？
2. §6 的 `capability_rules` 是否要区分“读/写/执行/网络”四类就够，还是需要 Kiro 式的 `diagnostics`、`subagent`、`skill` 等细粒度？
3. §8 的子代理 DAG 是“spawn 时静态声明”还是“主代理运行中可改”？若可改，日志如何表达任务图版本？
4. §9 的 checkpoint 是否只覆盖工具写入？bash/MCP 的副作用如何标记“不可回滚”，UI 如何提示？
5. 多端能力矩阵的最小集：M0-M3 只支持桌面端哪些 surface？Web 端只读投影是否足够验证“同一核心多端”架构？
6. 团队强制规则/权限规则的签名与分发：是否复用 §3.3 的插件索引/签名机制，还是独立的组织策略包？

---

## 8. 一句话总结

Cursor 展示了“规则激活 + Run Modes + 文件快照 + 云 VM”的完整产品化路径；Kiro 展示了“一个 harness + Spec 门禁 + 能力制 deny-overrides + DAG 子代理”的严格工程化路径；Amp 展示了“thread 为跨端工作单元 + 默认可信执行 + 插件化策略 + 线程分享”的极简/开放路径。WitCode 应吸收三者的**规则选择、权限偏序、子代理调度、checkpoint/fork 分离、单核心多端投影**，但必须坚持自己的 fail-closed 审批与 append-only 日志，不能照搬 Amp 的默认放行、Kiro 的 hook fail-open 或 Kiro checkpoint 的“删上下文”。

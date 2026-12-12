# Gemini CLI 架构调研笔记（策略引擎 / 扩展系统 / 审批模式）

- 调研日期：2026-12-06
- 来源：`github.com/google-gemini/gemini-cli`（浅克隆 commit `8ba1fdb`，本地路径 `tmp/gemini-cli-proxy/`；只读源码，未执行仓库内任何代码）
- 目标：为 WitCode 的 `approval_policy` 结构化契约与插件系统补齐设计输入
- 注意：仓库迭代极快，以下行号以该 commit 为准；Gemini CLI 的 "extension" 是**配置包**而非可执行插件宿主，与 WitCode 的插件模型只部分同构

---

## 0. 总览：三层控制面

Gemini CLI 把"工具能不能跑"拆成三个互相正交的层：

1. **Policy Engine**（`packages/core/src/policy/`）：声明式规则 + 优先级分带，输出 `allow | deny | ask_user`。规则可来自内置 TOML、扩展 TOML、工作区、用户、管理员五级。
2. **ApprovalMode**（`packages/core/src/policy/types.ts:49-66`）：`plan / default / autoEdit / yolo` 四档"运行环境"，作为规则过滤器而非独立代码路径。
3. **确认总线**（`packages/core/src/confirmation-bus/`）：策略判 `ask_user` 后，把结构化确认请求经 MessageBus 发给 UI/IDE/ACP，等待带 `correlationId` 的响应。

另有独立于策略的 **Safety Checker**（`packages/core/src/safety/`），在策略之后追加校验（路径白名单、Conseca LLM 策略检查、外置进程检查器），失败即 deny。

WitCode 的 Profile 挂载点 `approval_policy` 若要吸收这套设计，应映射为"策略文档 + 模式档位 + 确认载荷契约"三件套，而不是只抄规则表。

---

## 1. Policy Engine

### 1.1 策略文件 schema

TOML 文件结构（`packages/core/src/policy/toml-loader.ts:59-128`，Zod 严格校验）：

```toml
[[rule]]
toolName = "run_shell_command"   # 必填；string 或 string[]；"*" 通配；支持 mcp_server_* / mcp_*_tool
subagent = "codebase_investigator"  # 可选，仅对该子代理发起的调用生效
mcpName = "my-server"            # 可选，MCP 服务器身份；与 toolName 组合生成 FQN
toolAnnotations = { readOnlyHint = true }  # 可选，工具注解全等匹配
argsPattern = '\x00"command":"git '       # 可选，RE2，匹配 stableStringify(args)（\x00 分隔顶层键）
commandPrefix = "git"            # shell 简写，等价 toolName=run_shell_command + 前缀
commandRegex = "git (commit|push)"        # shell 简写，与 commandPrefix 互斥
decision = "ask_user"            # allow | deny | ask_user，必填
priority = 10                    # 必填，整数 0..999（>=1000 会跨 tier）
modes = ["default", "autoEdit"]  # 可选，空=全模式
interactive = true               # 可选，true 仅交互 / false 仅 headless / 省略=两者
allowRedirection = true          # 可选，放行 > >> < << 等重定向
allowCommandSubstitution = true  # 可选，放行 $()、反引号、<()、PowerShell @()
denyMessage = "..."              # 可选，拒绝时回给模型/用户
```

另有 `[[safety_checker]]` 段（toolName/mcpName/argsPattern/modes/toolAnnotations/priority + `checker { type, name, required_context, config }`），`checker.type` 只允许 `in-process`（白名单 `allowed-path`、`conseca`）或 `external`（`packages/core/src/safety/checker-runner.ts:88-96`，默认 5s 超时，异常即 deny）。

校验要点：
- 工具名做 Levenshtein 距离 typo 警告（距离 ≤3 才警告，避免误报动态工具），`mcp_server__tool` 双下划线形式已废弃（`toml-loader.ts:291-318`）。
- 模式编译到 RE2 线性引擎，拒绝 lookaround/backreference，重复上限 1000，编译后指令上限 2000；失败只跳过该规则并报错，不阻塞启动（`toml-loader.ts:526-575`；`docs/reference/policy-engine.md:101-123`）。
- `commandPrefix`/`commandRegex` 只能配 `run_shell_command`，且不能与 `argsPattern` 合用（`toml-loader.ts:246-284`）。

### 1.2 决策与优先级

- 规则在构造时按 `priority` 降序排序，**第一条命中即返回**（`policy-engine.ts:286-295, 957-1026`）。不是"deny 优先"，也不是多数表决。同 tier 同 priority 时依赖 JS 稳定排序，实际由插入/文件顺序决定，文件名字典序会影响结果。
- 优先级 = tier 基数 + 规则 priority/1000（`toml-loader.ts:328-330`）：Default 1、Extension 2、Workspace 3、User 4、Admin 5。因此 Admin 永远压过 User，User 压过 Workspace/Extension/Default；同 tier 内再用 0..999 细分。
- Settings 生成的规则占据 User tier 的小数位：MCP 排除 4.9 > CLI `--exclude-tools` 4.4 > `--allowed-tools` 4.3 > MCP trust 4.2 > MCP allowed 4.1（`policy/config.ts:98-104`）。
- 交互式 "Always allow" 的小数位固定为 0.95：会话内默认落 Workspace 3.95（`ALWAYS_ALLOW_PRIORITY`，`policy/config.ts:108-109`），持久化到用户层时落 User 4.95（`policy/config.ts:811-815`），仍可被 Admin(5.x) 压过；`disableAlwaysAllow` 可整体忽略这类规则（`policy-engine.ts:957-960`）。
- 无规则命中时：YOLO → ALLOW；其他模式 → `defaultDecision`（交互 ASK_USER / 非交互 DENY）（`policy-engine.ts:1029-1075`）。
- `deny` 且无 `argsPattern` 的全局规则会把工具从模型工具列表中整体剔除（`policy-engine.ts:1324-1412` `getExcludedTools`；`docs/reference/policy-engine.md:144-158`）。

**默认策略**（`packages/core/src/policy/policies/`）：
- `read-only.toml`：读文件/搜索/glob/MCP resource 等 `allow`（priority 50）。
- `write.toml`：`replace`/`write_file`/`run_shell_command`/`activate_skill` 交互下 `ask_user`（10）；`autoEdit` 下 `replace`/`write_file` `allow`（15）+ `allowed-path` 校验器。
- `plan.toml`：`*` deny（40）的全量封禁；`enter_plan_mode`/`exit_plan_mode` 状态机规则（50/70）。
- `yolo.toml`：`*` allow（998）且放行重定向/命令替换；`ask_user` 工具仍 ask（999）；plan 进出工具 deny（999，YOLO 下不允许切 plan）。
- `non-interactive.toml`：`ask_user` 工具 deny（999，`interactive=false`）。
- `discovered.toml`：`toolDiscoveryCommand` 发现的外挂脚本默认 ask（交互）/deny（非交互）。
- `agents.toml`：`invoke_agent` 在 default/autoEdit/yolo 下 allow（子代理内部再各自确认）。
- `sandbox-default.toml`：按模式给沙箱的 network/readonly/approvedTools 配置与凭据文件 deny 规则。

### 1.3 非交互 / headless 差异

- `interactive:false` 的规则只对 headless 生效；交互专属规则（如写工具 ask）在 headless 不会命中。
- 引擎尾部统一 `ASK_USER → DENY`（`policy-engine.ts:1214-1216`），`defaultDecision` 也改为 DENY。
- CLI 额外把 `ask_user` 工具加入 `excludeTools`，即使用户写高优先级 allow 也永远不可用；ACP 模式同样排除，因为 IDE 会拦截确认、破坏对话流（`packages/cli/src/config/config.ts:876-887`）。
- `settings.mcp.autoAllowInHeadless` 可在 headless 下自动 allow 全部已配置 MCP（`policy/config.ts:630-660`）。
- headless 不加载工作区策略的新哈希会直接接受并打印 stderr 警告（`packages/cli/src/config/policy.ts:141-158`）。

### 1.4 策略之外的启发式（全部只会收紧）

命中规则后、返回前还会跑：
- 命令含重定向 / 命令替换 → ALLOW 降为 ASK。对无 `argsPattern` 的宽规则，AUTO_EDIT/YOLO 豁免重定向、仅 YOLO 豁免替换；带 `argsPattern` 的窄规则两种情况下都收紧，须显式 `allowRedirection`/`allowCommandSubstitution` 才放行（`policy-engine.ts:371-422, 600-628`）。
- 工作目录在 workspace 外 → ASK（YOLO 除外）；`dir_path` 越界同理（`policy-engine.ts:448-457, 822-832`）。
- 未信任文件夹里的 `git` 命令 → ASK（`policy-engine.ts:459-464, 828-829`）。
- 危险命令（沙箱后端分类）→ ASK，YOLO 保留原决策（`policy-engine.ts:466-478`）。
- 解析失败：YOLO 下带 `argsPattern` 的规则直接 DENY（无法验证参数就失败关闭），无参数限制才 ALLOW；其他模式回落 default（`policy-engine.ts:560-586`）。
- 复合命令逐个子命令递归检查，嵌套 shell wrapper 最多 5 层，超深失败关闭；任一子命令 ASK → 整体 ASK，任一 DENY → 整体 DENY（`policy-engine.ts:542-552, 697-858`）。
- 工具带 `additional_permissions` 且路径在 workspace 外 → ASK（`policy-engine.ts:1078-1105`）。
- 编辑构建文件（package.json、Cargo.toml 等）→ 无条件 ASK，headless 下 DENY（`policy-engine.ts:1106-1160`）。
- 安全校验器 DENY → 整体 DENY；校验器 ASK → 提为 ASK；校验器异常 → DENY（`policy-engine.ts:1163-1212`）。

### 1.5 策略来源的信任处理

- 扩展策略恒为 tier 2，且**扩展贡献的 `allow` 规则和任何 `yolo` 模式规则会被整体丢弃**——扩展只能收紧（deny/ask），不能自动放行（`policy/config.ts:250-307`；`docs/extensions/reference.md:299-304`）。
- Admin 系统目录做属主/权限检查（Linux/macOS 必须 root 所有且组/其他不可写；Windows 必须在 `C:\ProgramData` 且普通用户不可写），不通过就整体忽略；系统目录已存在 TOML 时忽略 `--admin-policy` 补充路径（`policy/config.ts:216-244, 319-337`）。
- 工作区策略用本地 HMAC 完整性库绑定 `sha256(相对路径+内容)`，新/变更时交互式弹确认，headless 自动接受（`packages/core/src/policy/integrity.ts:40-60`）。
- 注意：文档标注 **Workspace tier 当前被 `disableWorkspacePolicies = true` 关闭**（`packages/cli/src/config/policy.ts:42`；`docs/reference/policy-engine.md:162-166`）。

### 1.6 动态策略与持久化

用户点 "Always allow / Always allow and save" 时，Scheduler 发 `UPDATE_POLICY` 消息（`scheduler/policy.ts:114-293`）：
- 会话内规则立即插入，小数位固定 0.95：`persistScope` 为 workspace 时优先级 3.95，否则 User 4.95；`persist=true` 时原子写 `~/.gemini/policies/auto-saved.toml` 或工作区对应文件（`policy/config.ts:744-980`）。
- 授权范围按模式单调扩展：`MODES_BY_PERMISSIVENESS = [plan, default, autoEdit, yolo]`，从当前模式起 `slice`，即 default 下授权同时覆盖 default/autoEdit/yolo，plan 下覆盖全部（`scheduler/policy.ts:133-145`；`docs/reference/policy-engine.md:219-235`）。
- shell 授权收敛为 `commandPrefix`（取 `rootCommands`），文件编辑收敛为路径 `argsPattern`；对 `TOOLS_REQUIRING_NARROWING` 的工具缺窄化参数会跳过不写（`policy/config.ts:757-835`）。

---

## 2. 审批模式与确认载荷

### 2.1 模式枚举

```ts
enum ApprovalMode { DEFAULT='default', AUTO_EDIT='autoEdit', YOLO='yolo', PLAN='plan' }
const MODES_BY_PERMISSIVENESS = [PLAN, DEFAULT, AUTO_EDIT, YOLO]
```
（`packages/core/src/policy/types.ts:49-66`）

| 模式 | 行为 |
|---|---|
| `plan` | 只读研究。`*` 全 deny，读工具 allow，允许 `enter_plan_mode`/`exit_plan_mode` 状态机；退出计划时展示计划文件并询问"自动/手动接受编辑" |
| `default` | 读 allow、写/命令 ask |
| `autoEdit` | 写工具 allow + 路径校验器，`ProceedAlways` 批准编辑工具会自动切到本模式（`scheduler/policy.ts:125-127, 178-191`） |
| `yolo` | 全 allow，重定向/替换放行；`ask_user` 工具和 plan 切换仍受限；危险命令不降级；参数解析失败且规则带 `argsPattern` 时 DENY |

进入方式：`--approval-mode=<yolo|auto_edit|plan|default>`、`--yolo`（与 `--approval-mode` 互斥）、`settings.general.defaultApprovalMode`（`packages/cli/src/config/config.ts:778-815`）。`Shift+Tab` 循环 default→autoEdit→(plan)→default，`Ctrl+Y`/YOLO 快捷键在 yolo↔default 切换（`packages/cli/src/ui/hooks/useApprovalModeIndicator.ts:41-93`）。`/plan` 命令与 `enter_plan_mode` 工具也可切 plan（`packages/cli/src/ui/commands/planCommand.ts:62-63`）。

约束：
- 管理员 `security.disableYoloMode` 或 `admin.secureModeEnabled` 下不得使用 YOLO（`config.ts:815-831`）。
- 未信任文件夹强制降回 `default`（`config.ts:838-844`）。
- plan 可在 settings 关闭；ACP 只在开启时列出 plan 模式（`packages/cli/src/acp/acpUtils.ts:268-296`）。

### 2.2 确认请求载荷

MessageBus 上的请求（`packages/core/src/confirmation-bus/types.ts:37-58`）：

```ts
interface ToolConfirmationRequest {
  type: 'tool-confirmation-request'
  toolCall: { name: string; args?: Record<string, unknown> }
  correlationId: string
  serverName?: string
  toolAnnotations?: Record<string, unknown>
  subagent?: string
  details?: SerializableConfirmationDetails   // UI 富信息
  forcedDecision?: 'allow' | 'deny' | 'ask_user'  // 仅受信总线生效
}
```

`details` 是可序列化判别联合（`types.ts:84-147`）：`sandbox_expansion`（命令 + 追加权限）、`info`、`edit`（文件路径 + diff + 原文/新文 + diffStat + isBuildFile）、`exec`（command、rootCommand(s)、redirection、untrustedFlags、modifiedBuildFiles）、`mcp`（server/tool/displayName/schema）、`ask_user`（问题数组）、`exit_plan_mode`（planPath）。

响应（`types.ts:60-79`）：`confirmed`、`outcome`、`payload`（`modify_with_editor` 回传修改后内容）、`requiresUserConfirmation`。`outcome` 枚举：`proceed_once / proceed_always / proceed_always_and_save / proceed_always_server / proceed_always_tool / modify_with_editor / cancel`（`packages/core/src/tools/tools.ts:1110-1118`）。

总线语义（`packages/core/src/confirmation-bus/message-bus.ts:100-184`）：
- 请求发布时先跑策略：ALLOW 立即回 `confirmed:true`；DENY 同时发 `tool-policy-rejection` 和 `confirmed:false`；ASK 且无监听者（headless/ACP）立即回 `requiresUserConfirmation:true`，避免长超时。
- `request()` 生成 UUID、订阅响应、60s 超时、按 `correlationId` 配对（`message-bus.ts:245-297`）。
- `derive(subagentName)` 给子代理派生**不受信**总线：剥掉 `forcedDecision` 与可伪造的 `serverName/toolAnnotations/details`，并强制把 `subagent` 前缀改写为 `parent/child`（`message-bus.ts:53-98`）。
- 客户端发起的调用（slash command）在 ASK 时视为隐式确认，直接 ALLOW（`scheduler/policy.ts:74-88`）。
- `cancel` 默认取消整批排队调用（`scheduler/scheduler.ts:796-807`，`cancelAllQueuedOnCancel` 可关）。

---

## 3. 扩展系统

### 3.1 manifest 字段

`gemini-extension.json`（`packages/cli/src/config/extension.ts:24-49`；文档 `docs/extensions/reference.md:128-201`）：

```json
{
  "name": "my-extension",            // 必填，小写/数字/短横线，须等于目录名
  "version": "1.0.0",                // 必填
  "description": "...",
  "mcpServers": { "srv": { "command": "node", "args": ["${extensionPath}/s.js"], "cwd": "${extensionPath}" } },
  "contextFileName": "GEMINI.md",    // string | string[]，缺省自动找 GEMINI.md
  "excludeTools": ["run_shell_command(rm -rf)"],
  "settings": [{ "name": "API Key", "description": "...", "envVar": "MY_API_KEY", "sensitive": true }],
  "themes": [ ... ],
  "plan": { "directory": ".gemini/plans" },
  "migratedTo": "https://github.com/new/repo"
}
```

变量替换：`${extensionPath}`、`${workspacePath}`、`${/}`（`reference.md:376-385`）。MCP 配置里的 `trust` 被剥离（`extension-manager.ts:1343-1347`），扩展无法自封受信 MCP。

### 3.2 目录贡献点（不写进 manifest）

| 目录/文件 | 贡献物 | 装载点 |
|---|---|---|
| `commands/*.toml` | 自定义 slash 命令，子目录变 `:` 命名空间；冲突时降级为 `/ext.cmd` | 扩展扫描 |
| `hooks/hooks.json` | 生命周期 hook | `extension-manager.ts:1152-1200` |
| `skills/<name>/SKILL.md` | Agent Skill | `:1008-1015` |
| `agents/*.md` | 子代理定义（YAML frontmatter + 提示词） | `:1033-1041` |
| `policies/*.toml` | 策略与安全校验器（仅收紧） | `:1021-1027` |
| `contextFileName` / `GEMINI.md` | 上下文注入 | `memoryDiscovery.getExtensionMemoryPaths` |
| `themes` | UI 主题 | `loadExtensions:727-731` |

没有可执行代码贡献点：扩展的全部行为靠 MCP 进程、hook 命令、声明式配置实现。所谓 "extension" 更接近 WitCode 的 **Engine Profile 资源包**，不是宿主内插件。

### 3.3 信任与启用流程

1. 来源：`git`、`github-release`、`local`、`link`（软链，改动即时生效）。远程安装先下载到临时目录，`local` 安装先复制快照再重新读配置——**批准的和最终安装的是同一份副本**（`extension-manager.ts:296-329`）。
2. 安装/更新前强制 consent（`maybeRequestConsentOrFail`，`extensions/consent.ts:1140-1197`）：列出新增/变更的 hooks、上下文、skills、子代理、命令、策略、MCP、settings、其他文件，逐项 diff；仅 version 变化不重复询问；拒绝则保留旧版。
3. 安装/更新时建立本地完整性：存储 `name → {sha256(installMetadata), HMAC(该 hash)}` 到 `~/.gemini/`，整个存储再以同一密钥签名；更新前校验，哈希不符则拒绝更新并要求重装（`packages/core/src/config/extensions/integrity.ts:43-290`、`extensions/update.ts:58-71`）。密钥优先系统钥匙串，否则 0600 本地文件。它绑定的是**安装来源元数据**（source/type/ref/releaseTag），不是文件内容；属于防本机篡改，不是发布者签名。
4. `security.allowedExtensions`（源 URL 正则白名单，安装与加载两处都校验）与 `security.blockGitExtensions` 可进一步限制加载；`admin.extensions.enabled=false` 关停全部扩展（`extension-manager.ts:208-232, 703-705, 811-850`）。
5. 启用状态按 user/workspace 两个 scope 持久化；`--extensions` 可覆盖为只启用白名单（`extensions/extensionEnablement.ts`、`extension-manager.ts:75-80`、`config.ts:750`）。只有 `isActive` 的扩展会在 `startExtension` 时把策略/校验器注册进引擎、启动其 MCP 服务器；禁用时按 `source` 移除规则并停服（`packages/core/src/utils/extensionLoader.ts:71-103, 171-209`）。
6. 扩展设置值只注入白名单环境变量，不继承完整 shell 环境；敏感值进钥匙串并在 UI 打码（`reference.md:237-251`）。
7. 发现走中心索引 `https://geminicli.com/extensions.json`（仅记录 metadata，安装仍回源 Git），客户端做 fzf 搜索与分页（`extensionRegistryClient.ts:22-60`）。

---

## 4. Agent Loop

### 4.1 主循环（LegacyAgentSession）

`packages/core/src/agent/legacy-agent-session.ts:174-357`：

```
while (true):
  turnCount++; 超过 maxTurns 则 finish('max_turns', MAX_TURNS_EXCEEDED)
  调 client.sendMessageStream(parts)
  for await event: 收集 ToolCallRequest；转发事件；Error/InvalidStream/ContextWindowWillOverflow → failed
  无 toolCall：
    若上一轮刚执行过工具且无可见文本 → 注入 nudge 消息再继续
    否则按 finishReason / completed 结束
  scheduler.schedule(toolCalls) → 把 functionResponse 组装为下一轮 parts
  STOP_EXECUTION / fatal tool error → 结束
```

终止条件：正常完成、`max_turns`（`getMaxSessionTurns()`，默认 `-1` 不限，`packages/core/src/config/config.ts:1258`）、abort（AbortController，CLI 退出码 53 对应超限）、致命错误、`STOP_EXECUTION`。每轮最多一个 `send`，流进行中再 `send` 直接抛错（`:116-123`）。

### 4.2 工具批次调度

`Scheduler`（`packages/core/src/scheduler/scheduler.ts`）不是 agent loop，只负责一批 tool call 的生命周期：`validating → scheduled → executing → terminal`。相邻只读/可并行工具成组并发（`:141-159, 545-555`）；所有活动调用都到达 ready 才执行；等待确认/执行时每 10ms yield 给事件循环（`:615-627`）。工具可返回 `tailToolCallRequest` 追加尾调用（`:864-889`）。

### 4.3 子代理循环

`LocalAgentExecutor.runInternal`（`packages/core/src/agents/local-executor.ts:583-760`）是独立 while 循环：
- `checkTermination` 先查 `maxTurns`（默认 30，`agents/types.ts:51`）→ `MAX_TURNS`；
- 组合信号 = 外部 abort + `DeadlineTimer`（默认 10 分钟，`agents/types.ts:56`）；等待用户确认期间计时暂停（`:604-611`）；
- 终止枚举：`ERROR / TIMEOUT / GOAL / MAX_TURNS / ABORTED / ERROR_NO_COMPLETE_TASK_CALL`（`agents/types.ts:24-31`），通过 `complete_task` 工具正常收尾；
- 轮间注入用户引导与后台完成消息（`:724-755`）。

### 4.4 重试

`packages/core/src/utils/retry.ts:42-47`：`DEFAULT_MAX_ATTEMPTS = 10`，初始 5s，上限 30s，指数退避 ±30% 抖动，按网络错误码分类（ECONNRESET/ETIMEDOUT/UND_ERR_* 等可重试；证书/权限/ENETUNREACH 等不重试），支持 `Retry-After` 风格 `retryDelayMs`。流中断额外有 mid-stream 重试预算（`geminiChat.ts:809-816`）。持续 429 走 `handleFallback`：按模型可用性策略链选下一个候选模型，保留同一会话（`fallback/handler.ts:26-80`）。

### 4.5 死循环检测

`loopDetectionService`：同一工具调用 5 次、内容重复 10 次触发判定；30 轮后才启用 LLM 二次判定（置信度 0.9，间隔 5-15 轮自适应），命中后向用户提供"关闭/继续"（`packages/core/src/services/loopDetectionService.ts:30-67`）。

---

## 5. 上下文管理

### 5.1 GEMINI.md 注入（分层）

- **Tier 1（系统指令）**：`~/.gemini/GEMINI.md` 等全局文件 + 用户私有项目记忆 `MEMORY.md`，拼进 system instruction，可随会话中保存即时更新（`packages/core/src/config/config.ts:2603-2630`）。
- **Tier 2（首条 user 消息）**：扩展上下文 + 工作区记忆，包在 `<loaded_context><extension_context>…</extension_context><project_context>…</project_context></loaded_context>`（`config.ts:2632-2662`）。
- **Tier 3（JIT）**：工具访问某路径时向上扫描到可信根，只注入尚未加载的目录级文件（`memoryContextManager.ts:141-172`）。
- 未信任文件夹不加载项目/环境记忆（`memoryContextManager.ts:132-135`）。
- 发现用 `.git` 等边界标记；大小写不敏感去重；支持 import 与多文件名；全局路径 `~/.gemini/<name>`（`utils/memoryDiscovery.ts:317-403`）。
- 扩展记忆只取 `isActive` 扩展的 `contextFiles`（`memoryDiscovery.ts:383-403`）。
- MCP server 的 instructions 并入 project memory（`memoryContextManager.ts:123-130`）。

### 5.2 压缩策略

`chatCompressionService`（`packages/core/src/context/chatCompressionService.ts`）：
- 触发阈值默认模型 token 上限的 **0.5**，可 `model.compressionThreshold` 覆盖（`:42-44, 655-661`）。
- 压缩前发 `PreCompress` hook；用专用压缩模型别名生成摘要。
- 只保留最近 **30%** 历史（`COMPRESSION_PRESERVE_THRESHOLD = 0.3`），切分点必须是干净 user 轮（`:365-420`）。
- 始终全保真保留最近 **3** 个工具响应轮（`RECENT_TURNS_PROTECTED`），检索类工具输出优先豁免折叠。
- 保留段内 function response token 预算 50k，超出从旧到新截断为末 30 行并落盘，回填"完整输出已保存到 X"（`:449-520`）。
- 结果状态：`NOOP / CONTENT_TRUNCATED / COMPRESSION_FAILED_*` 等，压缩失败降级为截断而不是崩溃。
- 工具输出掩码独立一层：保护最近 50k token，可剪枝量超过 30k 才批量把旧输出替换为指针；`activate_skill`、`ask_user`、plan 进出工具永不掩码（`toolOutputMaskingService.ts:23-66`）。
- 大字符串统一经 `normalizeFunctionResponse` 按头 20%/尾 80% 截断并保留 JSON 结构（`context/truncation.ts:64-120`）。

---

## 6. 子代理 / 委派

- **统一入口**：所有子代理折叠为一个 `invoke_agent` 工具，参数 `agent_name` + `prompt`，`Kind.Agent`；注册表按名字查定义，按目标 agent 的 inputSchema 做参数映射（`packages/core/src/agents/agent-tool.ts:39-120`）。
- **定义格式**：`agents/*.md` 的 YAML frontmatter，Zod `.strict()`：`name`(slug)、`description`、`display_name`、`tools`(允许通配的 allowlist)、`mcp_servers`(每代理私有，含 trust/timeout/auth)、`model`、`temperature`、`max_turns`、`timeout_mins`；正文为 system prompt（`agents/agentLoader.ts:46-120`）。
- **隔离**：独立 GeminiChat/上下文/工具注册表；派生不受信 MessageBus（剥 `forcedDecision` 与元数据、强制身份前缀）；子代理确认的等待时间不计入自身超时。
- **策略**：`invoke_agent` 默认 allow（`policies/agents.toml`）；按目标子代理治理有两种手段：①`toolName = "<agent名>"`（引擎把 `agent_name` 注入为虚拟工具别名，`policy-engine.ts:942-950`）②规则的 `subagent` 字段区分调用者。子代理未知工具默认按 tier 1.03 处理，被 Plan Mode 的 40 压制。
- **内置子代理**：`codebase_investigator`(50 轮)、`cli_help`(10)、`generalist`(20，继承主代理全部工具)、`browser_agent`、`skill_extraction`(30)；`agents.overrides` 可改 model/maxTurns。
- **不支持**：子代理间点对点消息（只有 `invoke_agent` 一问一答）、副作用声明/写互斥、伙伴/顾问角色、Profile 切换。

---

## 7. 可直接映射为 WitCode `ApprovalPolicy` 的 TS 草案

设计原则：策略是 **Engine Profile 的声明式组成**，由宿主编译成不可变 `ResolvedApprovalPolicy` 后交给执行流水线；插件只能贡献受限片段；规则匹配用结构化字段 + 可选 RE2，不把整个 args 塞进 JSON 正则。与 Gemini 的映射写在各字段注释里。

```ts
// ---------- 授权文档（Profile / 插件作者书写，JSON 或 TOML 同构） ----------

export type ApprovalDecision = 'allow' | 'deny' | 'ask_user'

export type ApprovalMode = 'plan' | 'default' | 'auto_edit' | 'yolo'

/** 与 Gemini 的 MODES_BY_PERMISSIVENESS 同义：越靠右越宽松 */
export const MODE_PERMISSIVENESS: readonly ApprovalMode[] = [
  'plan', 'default', 'auto_edit', 'yolo',
]

export type PolicyTier = 'builtin' | 'plugin' | 'workspace' | 'user' | 'admin'

/** Gemini PolicyRule.toolName/mcpName/toolAnnotations/subagent 的合并版 */
export interface ToolSelector {
  /** 工具名；支持 `*`；禁止空串 */
  tool: string | string[]
  /** 可选 MCP 服务器名；与 tool 分离，避免 FQN 下划线解析歧义 */
  mcp_server?: string
  /** 工具注解必须全部全等命中（如 read_only_hint=true） */
  annotations?: Record<string, unknown>
  /** 仅约束该子代理发起的调用（Gemini rule.subagent） */
  subagent?: string
}

/** Gemini argsPattern / commandPrefix / commandRegex 的结构化替代 */
export interface ArgSelector {
  /** 匹配 stable-JSON 顶层键，键名 → RE2 片段；比整串正则稳 */
  match?: Record<string, { re2: string }>
  /** shell 专用：命令前缀（string 或 argv 数组） */
  command_prefix?: string | string[]
  /** shell 专用：命令正则（RE2） */
  command_regex?: string
}

export interface ApprovalRule extends ToolSelector, ArgSelector {
  id?: string
  decision: ApprovalDecision
  /** 0..999；effective = tierBase * 1000 + priority */
  priority: number
  /** 省略 = 所有模式；空数组同为全模式 */
  modes?: ApprovalMode[]
  /** true 仅交互；false 仅 headless；省略两者皆可（Gemini rule.interactive） */
  interactive?: boolean
  allow_redirection?: boolean
  allow_command_substitution?: boolean
  deny_message?: string
  /** 来源标记；插件规则由加载器强制填写，供 UI 解释与按 tier 卸载 */
  origin?: { tier: PolicyTier; plugin_id?: string; file?: string }
}

export interface SafetyCheckerRule extends ToolSelector, ArgSelector {
  priority: number
  modes?: ApprovalMode[]
  checker:
    | { type: 'in_process'; name: 'allowed_path' | 'conseca'; config?: unknown; required_context?: string[] }
    | { type: 'external'; name: string; config?: unknown; required_context?: string[] }
}

export interface ApprovalPolicyDoc {
  version: 1
  /**
   * 无规则命中时的决策。交互默认 ask_user，headless 默认 deny。
   * Gemini PolicyEngineConfig.defaultDecision 同义。
   */
  default_decision?: ApprovalDecision
  /** 模式基线：把 Gemini 的默认 TOML 显式化为数据 */
  modes?: Partial<Record<ApprovalMode, {
    /** 该模式的 catch-all 决策（plan=deny；yolo=allow） */
    catch_all?: ApprovalDecision
    /** 该模式的工具决策覆盖，先于通用规则求值 */
    overrides?: ApprovalRule[]
    /** 沙箱权限（对应 sandbox-default.toml） */
    sandbox?: { network?: boolean; readonly?: boolean; approved_tools?: string[] }
  }>>
  rules?: ApprovalRule[]
  checkers?: SafetyCheckerRule[]
  non_interactive?: {
    /** true 时 ASK_USER 在求值末尾改写为 DENY */
    ask_becomes: 'deny'
    /** 是否从工具表剔除 ask_user 类工具（Gemini 强制行为） */
    exclude_ask_user_tool: boolean
    /** headless 自动放行的 MCP 服务器名 */
    auto_allow_mcp_servers?: string[]
  }
  always_allow?: {
    enabled: boolean
    /** 授权落盘范围；分数固定 0.95，随 scope 落 workspace 3.95 / user 4.95 */
    persist_scope: 'workspace' | 'user'
    /** 授权自动覆盖"当前模式 + 更宽松模式" */
    widen_by_mode: boolean
  }
  /**
   * 全局护栏；任一触发都把 allow 收紧为 ask。yolo 仅豁免其中标注的部分
   * （Gemini：危险命令/越界路径/替换豁免；构建文件与窄规则重定向不豁免）
   */
  guards?: {
    outside_workspace?: 'ask' | 'deny' | 'ignore_in_yolo'
    untrusted_git?: 'ask' | 'deny' | 'ignore_in_yolo'
    dangerous_command?: 'ask' | 'deny' | 'ignore_in_yolo'
    build_file_edit?: 'ask' | 'deny'
    redirection?: 'ask' | 'deny'
    command_substitution?: 'ask' | 'deny' | 'ignore_in_yolo'
    /** shell 解析失败：存在参数窄化规则的 allow 直接 deny */
    parse_failure?: 'deny'
    max_wrapper_depth?: number
  }
  /** 扩展/第三方来源的收紧策略 */
  extension_rules?: {
    /** 丢弃第三方贡献的 allow（Gemini 行为，可被 builtin 覆盖） */
    drop_allow: boolean
    /** 丢弃 modes 命中这些值的规则（Gemini 对 yolo 的处理） */
    drop_rules_with_mode: ApprovalMode[]
  }
}

// ---------- 编译产物（宿主生成，插件不可改） ----------

export interface CompiledApprovalRule extends ApprovalRule {
  /** tierBase*1000 + priority，加载时一次性算好并降序 */
  effective_priority: number
}

export interface ResolvedApprovalPolicy {
  readonly version: 1
  readonly default_decision: ApprovalDecision
  readonly non_interactive: ApprovalPolicyDoc['non_interactive']
  readonly always_allow: ApprovalPolicyDoc['always_allow']
  readonly guards: Required<NonNullable<ApprovalPolicyDoc['guards']>>
  readonly rules: readonly CompiledApprovalRule[]
  readonly checkers: readonly SafetyCheckerRule[]
  readonly fingerprint: string
}

// ---------- 确认载荷契约（UI / Web / ACP 共用） ----------

export interface ApprovalRequest {
  type: 'approval_request'
  correlation_id: string
  call_id: string
  tool: string
  args: Record<string, unknown>
  server_name?: string
  subagent?: string
  annotations?: Record<string, unknown>
  /** 判别联合，可直接渲染；不含函数句柄 */
  details:
    | { kind: 'exec'; command: string; root_commands: string[]; has_redirection?: boolean; untrusted_flags?: string[]; modified_build_files?: string[] }
    | { kind: 'edit'; file_path: string; file_diff: string; is_build_file?: boolean; diff_stat?: { added: number; removed: number } }
    | { kind: 'mcp'; server_name: string; tool_name: string; tool_display_name: string; tool_schema?: unknown }
    | { kind: 'sandbox_expansion'; command: string; additional_permissions: unknown }
    | { kind: 'info'; title: string; prompt: string; urls?: string[] }
    | { kind: 'ask_user'; questions: unknown[] }
    | { kind: 'exit_plan_mode'; plan_path: string }
}

export type ApprovalOutcome =
  | 'proceed_once'
  | 'proceed_always'
  | 'proceed_always_and_save'
  | 'proceed_always_tool'
  | 'proceed_always_server'
  | 'modify_with_editor'
  | 'cancel'

export interface ApprovalResponse {
  type: 'approval_response'
  correlation_id: string
  confirmed: boolean
  outcome?: ApprovalOutcome
  payload?: { modified_content?: string }
  /** 无监听者时回给调用方的降级信号（Gemini requiresUserConfirmation） */
  requires_user_confirmation?: boolean
}

/** 插件侧的编译入口：只能追加，不能改写宿主已有规则 */
export interface ApprovalPolicyContribution {
  plugin_id: string
  trusted: boolean
  rules: ApprovalRule[]
  checkers?: SafetyCheckerRule[]
}
```

**映射/求值约定**（供实现阶段直接落代码）：

1. `compileApprovalPolicy(profile, contributions, settings, mode, interactive)`：按 `builtin(1) < plugin(2) < workspace(3) < user(4) < admin(5)` 打 `effective_priority`，稳定排序；`trusted=false` 的贡献应用 `extension_rules.drop_allow`（把 `allow` 改写为 `ask_user`，或整条丢弃——建议丢弃并记 warning，保留规则语义更容易解释）。
2. `evaluate(call, mode, interactive)`：模式过滤 → 按 `effective_priority` 首条命中 → 跑 `guards` 收紧 → 跑 checkers → 非交互末尾 `ask_user→deny` → 返回 `{ decision, ruleId }`。
3. `ask_user` 走 `ApprovalRequest`/`ApprovalResponse`，超时默认 deny；`cancel` 默认清空同批队列。
4. `proceed_always*`：只允许收敛为 `command_prefix`（shell 的 root commands）或路径匹配；`widen_by_mode` 时把 `modes` 设为当前模式起的宽松后缀；`*_and_save` 原子写用户/工作区策略文件，文件带内容哈希。宿主在下次加载时校验哈希，变更则重新征得同意（headless 自动接受并告警）。

---

## 8. 借鉴建议（对应章节）

1. **优先级分带而非布尔叠加（§1.2）**：`builtin < plugin < workspace < user < admin` 的 tier 基数 + 同层 0..999 小数位，保证管理员/用户永远能覆盖插件，同时层内可精细排序；首条命中即返回，行为可预测、可解释。WitCode 的 `plugin` 贡献点直接复用该分带，并在 UI 显示命中的 `origin`。
2. **插件/第三方策略只能收紧（§1.5）**：Gemini 丢弃扩展贡献的 `allow` 和 YOLO 规则，与 WitCode "未签名社区插件低信任"高度契合；建议 trusted 插件可贡献 allow，未签名插件仅 deny/ask，签名校验失败同样降级。
3. **模式作为规则过滤维度而非 if 分支（§1.1/§2.1）**：`modes` 字段 + 每模式的 catch-all/override 把 plan/yolo 行为数据化，新增 Profile 无需改引擎；`MODE_PERMISSIVENESS` 让"总是允许"按模式单调扩散，避免 plan 下永久授权污染更严格环境。
4. **确认载荷判别联合 + 关联请求/响应（§2.2）**：`ApprovalRequest.details` 的 kind 化结构把 diff、命令、MCP schema 一次性传给任何前端（桌面/Web/ACP），响应只回 outcome/payload；`correlation_id`、超时、无监听者降级信号让 headless 与远程 UI 共用同一契约。WitCode 可直接采用为 `approval_policy` 的运行时接口，并把 `forcedDecision` 限定在受信总线。
5. **非交互的失败关闭矩阵（§1.3/§1.4）**：`ASK→DENY`、默认 DENY、剔除 ask_user 工具、危险命令/越界路径/未信任 git/解析失败全部收紧、YOLO 下带窄化规则解析失败直接 DENY。WitCode 的 Web 远程执行和无人值守场景应原样继承，并把策略写进 Profile 的 `non_interactive` 段而非散落代码。

---

## 9. 差异与风险

| # | Gemini 事实 | 对 WitCode 的风险 / 处理 |
|---|---|---|
| 1 | 扩展是配置包，无可执行代码、无宿主内贡献点、无沙箱分级 | WitCode 插件要跑任意代码并贡献 `agent_loop_override` 等，Gemini 只能借"声明式清单 + 安装期 consent + 内容完整性"的流程，不能直接借运行时隔离 |
| 2 | 无发布者签名；完整性是**本机 HMAC** 且只绑定安装来源元数据，只能防本机篡改/换源，重装或换机即失效 | WitCode 的三级信任（内置/签名/未签名）需要真正的签名链与公钥分发，Gemini 的 integrity store 只能作补充 |
| 3 | 扩展策略恒为 tier 2，且丢弃 allow；但内置 Profile 的读取规则也是 allow | 若 WitCode 把 Engine Profile 当插件挂载，"丢弃 allow"会把 Profile 的读工具允许也丢掉。必须区分 builtin profile（tier 1）与第三方 profile 扩展（tier 2），或给 Profile 增加 `trusted` 标志 |
| 4 | `argsPattern` 匹配整个 stable-JSON 字符串，需 `\x00` 前缀、RE2 子集，RE2 还限 2000 指令 | 易写错且不可静态校验；WitCode 用键级 `match` 结构，RE2 仅作叶子片段，并在编译期报错而非静默跳过规则 |
| 5 | Workspace 策略文档标注已实现但代码里 `disableWorkspacePolicies = true` 默认关闭 | 直接照搬会得到一个"写了不生效"的 tier；WitCode 应默认启用工作区层并把哈希确认做成可配置，而不是复制此缺陷 |
| 6 | 大量启发式（危险命令、构建文件、越界路径）是硬编码在引擎里的例外，且 build file 保护在 YOLO 下仍会 ask | 与"策略即数据"冲突，Profile 无法表达；WitCode 应把每条都搬进 `guards` 字段并可被 profile 覆盖 |
| 7 | 命令前缀授权 + `TOOLS_REQUIRING_NARROWING` 白名单是防"`git` 前缀放行任意子命令"的补丁 | WitCode 若支持 shell，需要同样的窄化规则，否则 `proceed_always` 授权面过大 |
| 8 | 子代理只有一问一答 `invoke_agent`，没有消息总线、副作用声明、写互斥 | WitCode §3.6 的 `spawn_subagent/send_message`、`side_effect_declaration` 需自研；Gemini 的"派生不受信总线 + 剥元数据"可作安全基线 |
| 9 | 主循环 `max_turns` 默认 `-1` 无限，只靠死循环检测兜底；子代理才有 30 轮/10 分钟硬限 | WitCode 的 `loop_policy.max_rounds` 必须对所有循环（含主代理）有默认值，不能沿用无限 |
| 10 | 伙伴/顾问角色缺失，Profile 切换也为单一全局配置 | WitCode 的 Partner 咨询与 Profile 原子切换无对应物；可借鉴的只有 "ask_user 载荷结构化"，咨询结果仍需按 §3.5 自定义 |
| 11 | 策略更新由 UI outcome 触发并改写用户策略文件，优先级借 0.95 小数位（workspace 3.95 / user 4.95） | 版本化 Profile 下，"总是允许"到底写进 profile 还是用户覆盖层需要明确；建议只写用户层，profile 保持只读 |
| 12 | 压缩阈值 0.5、保留 30%、掩码 50k/30k 均为常量 | 数值可借，但 WitCode 多 Agent 共享工作区，压缩还需保留跨代理消息与 side-effect 声明，不能只按角色/token 切 |
| 13 | 同 tier 同 priority 的规则靠稳定排序 + 文件顺序隐式决胜，无显式 tie-break | 多个插件贡献同优先级规则时结果依赖加载顺序；WitCode 应在编译期排序键里加入 `origin.tier → plugin_id → file → 行号` 并暴露冲突告警 |

---

## 10. 关键源码索引

| 主题 | 路径 |
|---|---|
| 策略类型/模式 | `packages/core/src/policy/types.ts` |
| 求值引擎 | `packages/core/src/policy/policy-engine.ts` |
| TOML 装载/校验 | `packages/core/src/policy/toml-loader.ts` |
| 策略配置/分层/扩展过滤 | `packages/core/src/policy/config.ts` |
| 默认策略 | `packages/core/src/policy/policies/*.toml` |
| 工作区策略完整性 | `packages/core/src/policy/integrity.ts`、`packages/cli/src/config/policy.ts` |
| 确认总线 | `packages/core/src/confirmation-bus/{types,message-bus}.ts` |
| 调度与确认 | `packages/core/src/scheduler/{scheduler,policy,confirmation}.ts` |
| 审批模式解析 | `packages/cli/src/config/config.ts:776-844`、`packages/cli/src/ui/hooks/useApprovalModeIndicator.ts` |
| 扩展清单/管理 | `packages/cli/src/config/extension.ts`、`packages/cli/src/config/extension-manager.ts` |
| 扩展 consent/完整性 | `packages/cli/src/config/extensions/consent.ts`、`packages/core/src/config/extensions/integrity.ts` |
| 主循环 | `packages/core/src/agent/legacy-agent-session.ts` |
| 子代理循环/定义 | `packages/core/src/agents/{local-executor,agent-tool,agentLoader}.ts` |
| 重试/回退 | `packages/core/src/utils/retry.ts`、`packages/core/src/fallback/handler.ts` |
| 记忆注入 | `packages/core/src/utils/memoryDiscovery.ts`、`packages/core/src/context/memoryContextManager.ts`、`packages/core/src/config/config.ts:2580-2665` |
| 压缩/掩码 | `packages/core/src/context/{chatCompressionService,toolOutputMaskingService,truncation}.ts` |
| 文档 | `docs/reference/policy-engine.md`、`docs/extensions/reference.md`、`docs/core/subagents.md`、`docs/cli/headless.md` |

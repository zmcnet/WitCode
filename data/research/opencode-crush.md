# OpenCode 与 Crush 架构调研（面向 WitCode v2）

- 调研对象：
  - OpenCode `github.com/sst/opencode`，commit `70d9ee5f7a5d24dce63e8126c127a82f396f268a`（2026-12-06），克隆于 `tmp/opencode/`。
  - Crush `github.com/charmbracelet/crush`，commit `53032942c48d498a3cfd108183b2b47ed3d20092`（2026-12-04），克隆于 `tmp/crush/`。
- 方法：只读源码（Read/grep/find/git），未执行、未构建、未在克隆目录内运行解释器。
- 版本提示：两者都是高速演进项目，本报告结论以上述 commit 为准；OpenCode 当前源码已是 V2 架构（Effect + SQLite + 事件日志），与旧版 OpenCode 的 `plugin` hook 形态差异很大。

---

## 1. OpenCode

### 1.1 总体架构

OpenCode 是 TypeScript/Bun monorepo，运行时基于 Effect。分层与依赖方向写在根 `AGENTS.md` 和 `specs/v2/README.md` 中：

- `packages/schema`：公共领域形状、持久事件 payload。
- `packages/core`：运行时与持久化（Session、Tool、Provider、Permission、Config、Plugin）。
- `packages/protocol`：HTTP 操作与错误。
- `packages/server`：把 Core 暴露成 HTTP/SSE。
- `packages/plugin`：插件作者接口（Promise API 与 Effect API 双份）。
- `packages/cli`、`packages/tui`、`packages/app`、`packages/desktop`：前端。
- 原则：`Schema -> Core/Protocol -> Server`，Client 不得依赖 Core/Server。

会话执行的关键事实（`specs/v2/session.md`）：

- 执行是进程内、按 Session ID 键控；不同 Session 并发，同一 Session 的显式 resume 会加入已有执行。
- Prompt 先写持久 `session.inbox.enqueued`，再调度执行；`steer` 在下一个 Safe Step Boundary 投递，`queue` 在 idle 边界投递。
- Step 内可以有多次 Physical Attempt（重试、续写、overflow 压缩）。
- 工具调用先持久化再执行；终止结果串行发布。
- 进程崩溃后靠 write-ahead execution claim 恢复，启动时只恢复带 claim 的 Session；不保证 provider 请求或工具副作用的 exactly-once。

### 1.2 插件/扩展机制（对应 §3.3）

OpenCode 的“核心极小”程度很高：内置工具、配置加载、Agent、命令、Provider、MCP、Skill、VCS 本身都通过同一套插件 API 注册（`packages/core/src/plugin/internal.ts` 的 `pre/post` 列表）。

#### 作者 API

Promise 版（`packages/plugin/src/README.md`）：

```ts
export default Plugin.define({
  id: "example",
  setup: async (ctx) => {
    await ctx.tool.transform((tools) => {
      tools.add({ name: "echo", input, output, execute })
    })
    await ctx.session.hook("context", (event) => {
      delete event.tools.write
    })
    return () => cleanup()
  },
})
```

Effect 版为 `Plugin.define({ id, effect })`。两版共享同一组能力：

- `ctx.options`：配置项传入的插件选项。
- `transform`：对状态化域做声明式编辑；注册顺序执行，后注册者看到前者修改。
- `reload()`：源数据变化后重跑该域所有 transform。
- 注册由插件 Scope 拥有，关闭自动回收；也可 `dispose()` 提前移除。
- 同一有效名的后注册覆盖先注册；`update/remove` 只作用于已存在项；dispose 后回退到前一个定义。
- 每次 model request 捕获当时的工具定义与执行器快照。

#### 可贡献的域（transform）

`ctx.agent`、`ctx.command`、`ctx.integration`、`ctx.mcp`、`ctx.model`、`ctx.provider`、`ctx.reference`、`ctx.skill`、`ctx.tool`、`ctx.vcs`、`ctx.websearch`。

工具 transform 的 editor 支持 `add/update/remove/list/get/namespace`；`Info` 是完整可执行工具对象（name、description、input/output schema、execute、options）。`options.codemode` 决定工具是否进入 Code Mode 的 JS 运行时；`options.permission` 只影响“整工具可见性”，不代替执行授权。

#### 运行时 hook（拦截）

- Session：`fork`、`prompt`、`context`、`compaction`、`generate`、`title`、`experimental.model.resolve`、`model.request`、`http.request`、`http.response`、`experimental.ws.handshake/send/receive`、`retry`、`experimental.idle`。
- Tool：`execute.before`、`execute.after`。
- Permission：`evaluate`（可改 `effect`、`message`）。
- AISDK：`sdk`、`language`（决定 provider SDK 与语言模型实现）。
- Shell：`create.before`。
- Push：`send`。

`PluginHooks.trigger` 顺序执行，后一个 hook 能看到前一个对 event 的修改；Session 的 `context/compaction/generate/title` 在每次触发后会把 messages 重新规范化为 hook 形态。`experimental.idle` 允许插件在 Session 即将 idle 时注入 synthetic input，在同一执行内继续跑（必须自限循环）。

#### 加载与发现

`packages/core/src/plugin/supervisor.ts` + `config/plugin/source.ts`：

- 配置 `plugins: (string | { package, options })[]`；`"-pkg"` 表示 remove。
- 自动发现配置根下 `plugin/`、`plugins/` 目录中的 `.ts/.js` 文件或目录。
- 本地插件必须是目录；`package.json` 的 `exports` 决定入口；没有 exports 时使用约定入口。
- 入口分 `server`、`tui`、`rpc`、`gui-experimental`（桌面 GUI bundle）四类（`packages/plugin/src/host.ts`）。
- 还支持 SDK 注入的 instance plugins 和宿主预置 plugins。
- 重复 plugin ID 是致命错误；新 revision 加载失败时保留旧 revision；transform 失败后插件被禁用并记录 failure inventory。
- 配置/文件变化触发 100ms debounce 的重新激活；包插件可按 `@latest`/range 自动更新。
- 没有进程隔离：插件在宿主进程内运行，与 Core 共享 Effect runtime。所谓“安全”主要靠能力域划分、Scope 回收和审计，而非沙箱。

#### 对 WitCode 的启示

- `transform + reload + hook` 两层 API 很适合 WitCode 的贡献点：声明式资源（工具、Profile、UI slot）用 transform，运行时拦截用 hook。
- “注册即 effect、卸载自动回卷”正好对应 §3.3 的可逆加载要求。
- 但 OpenCode 的插件可直接改 `event.tools`、`permission.evaluate.effect`、model request；WitCode 必须把这类能力限制在 §3.2 流水线内，不能照搬“插件可改一切”的信任模型。

### 1.3 Provider/模型抽象与故障转移（对应 §12）

#### Provider

- `Provider.Info`：`id`、`name`、`activation(auto|enabled|disabled)`、`package`、`compatibility`、`settings/headers/body` overlays。
- 内置大量 provider package（`packages/core/src/provider.ts` 的 `builtins` map），也可通过 npm 包或本地模块加载。
- 自定义 provider 配置在 `packages/schema/src/config/provider.ts`：

```jsonc
{
  "providers": {
    "acme": {
      "name": "Acme",
      "package": "@acme/opencode-provider",
      "env": ["ACME_API_KEY"],
      "models": {
        "acme-large": {
          "name": "Acme Large",
          "capabilities": { "tools": true, "input": ["text","image"], "output": ["text"] },
          "cost": { "input": 3, "output": 15, "cache": { "read": 0.3, "write": 3.75 } },
          "limit": { "context": 200000, "output": 32000 },
          "variants": [{ "id": "fast", "settings": {} }]
        }
      }
    }
  }
}
```

#### 模型能力与成本

`packages/schema/src/model.ts` 的 `Model.Info`：

- `capabilities`：`tools`、`freeform`（freeform 工具格式列表）、`input`、`output`、`temperature`。
- `cost`：数组，可带 context tier；input/output/cache read/write 每百万 token 美元价。
- `limit`：`context`、`input`、`output`。
- `status`、`enabled`、`variants`、`experimental.speed`。
- Provider 级 `compatibility` 可被模型级覆盖。

模型目录主要来自 models.dev；配置只做局部覆盖。`Model.mergeCapabilities` 把配置 capabilities 合并到基础模型并补默认值。

#### 解析与切换

- `ModelResolver.resolve` 负责把 `Model.Ref` 解析成具体 provider package + 语言模型 + capabilities/cost/limit。
- `experimental.model.resolve` hook 可在每次请求解析模型时改 `model`，用于 router 模型（如 Copilot Auto）或按请求换模型；Session 自身选择不变。
- `session.switchModel` / per-agent `model` 是显式切换。
- 没有跨 provider 的 failover chain。

#### 重试（`packages/core/src/model-retry.ts`）

- 通用重试：10 次，指数 2s 起、单 gap 上限 10s、带 jitter；provider 给的 `retry-after` 取较大值，上限 15 分钟。
- 主机不可达（ENOTFOUND/EAI_AGAIN/ENETUNREACH/EHOSTUNREACH/ENETDOWN）：独立预算，2s 起、30s 上限、最长 1 小时。
- 超时重试最多 3 次（因为单次超时本身已等待很久）。
- 一次性调用（标题、决策、图片等）只对“provider 明确未执行”的错误重试 3 次，避免重复计费。
- `ctx.session.hook("retry")` 可改 `decision`，覆盖重试。
- `session.retry.scheduled` 事件记录退避；终态事件清掉重试状态。

#### 压缩

`packages/schema/src/config/compaction.ts`：`auto`、`background`（接近压缩阈值时后台预写摘要）、`keep.tokens`、`buffer`（窗口百分比或 token 数）。Provider 可声明 `compaction: summary|native`；native 窗口只在该模型上可重放。

#### 评价

OpenCode 的强项是“能力声明 + 成本表 + 统一重试 + 请求级模型 hook”，弱项是缺少 WitCode §12 想要的“按 Profile 配置的 failover 链”。WitCode 可以把 OpenCode 的 retry 策略和 `model.resolve` hook 作为 §12 的基础设施，但 failover 链要自己实现并写入日志。

### 1.4 权限与审批（对应 §6）

#### 规则模型

`packages/schema/src/permission.ts`：

```ts
type Effect = "allow" | "deny" | "ask"
type Rule = { action: string; resource: string; effect: Effect }
type Ruleset = Rule[]
```

- action 如 `read`、`edit`、`shell`、`grep`、`glob`、`webfetch`、`websearch`、`subagent`、`question`、`external_directory`、`provider.use`。
- resource 对文件类 action 是路径，对 bash 是命令文本/模式，对 subagent 是 agent id。
- `PermissionPolicy`（`packages/core/src/permission/policy.ts`）区分两种组合语义：
  - `override`：有序 last-match-wins 分层（defaults -> agent -> session）。
  - `fallback`：只决定 `ask` 的归宿（如 saved approvals），不覆盖 `deny`/`allow`。
- 多资源按 `deny > ask > allow` 合并。
- 默认 agent 规则是 `*/* allow`，但读 `*.env` / `*.env.*` 为 `ask`；无 agent 配置时默认 `*/* deny`（fail-closed）。
- 路径 action 在 macOS/Windows 默认忽略大小写；`external_directory` 单独审批，先于 edit 审批。

#### 审批流

`packages/core/src/permission.ts`：

- `ask` 创建 pending request，发布 `permission.asked` 事件；回复 `once | always | reject`。
- `always` 写入项目级 `PermissionSaved`（SQLite 表），不是只限当前会话；后续作为 `fallback` 层生效。
- `reject` 可带 feedback；`BlockedError` / `CorrectedError` 转成模型可见错误。
- 插件 `permission.evaluate` hook 可把 `allow` 降为 `ask`、改 message；但不能把 deny 改掉。
- `metadata.required` 用于标记“不可自动批准”的请求（如 plan 模式的 question）；非交互 auto 模式也会跳过它。
- 嵌套工具调用（Code Mode 内）通过 `Permission.nested(call, parent)` 把请求显示在父调用行上。
- 审计：`permission.asked` / `permission.replied` 是 ephemeral 事件（不进模型转录），持久化另有 session event。

#### 非交互模式

`packages/cli/src/run/noninteractive.ts`：

- `--auto` / `--yolo` / `--dangerously-skip-permissions` 时，对普通请求回 `once`；`metadata.required === true` 仍然拒绝。
- 否则打印警告并 `reject`，feedback 明确说“本次非交互运行无法询问用户，请求被拒绝，请继续”。
- question/form 被取消，并告诉模型“无法提问，请做合理假设并说明”。
- 自动化（schedule）用 `Permission.Unattended` 规则集：无人可问时，未被规则明确 allow 的 ask 一律 deny。

#### 会话级与项目级

- Session 有 `permissions` 规则集，叠加在 agent 规则之后。
- `always` 是项目级持久授权（`PermissionSaved`），不是会话级；没有过期时间，只能手动删除/编辑。
- 子代理/子会话沿用其 agent 的规则，另有 `subagent` action 控制“能派发哪个 agent”。

#### 评价

OpenCode 是三个项目里最接近 WitCode §6 的：闭集 effect、last-match-wins、fallback 分离、插件 answerer、非交互 fail-closed、按 action×resource 而不是按工具名。但它的 `always` 作用域是项目而非会话，且没有 TTL/撤销 UI 以外的治理；WitCode 应保留 `approved_for_session`，并把项目级沉淀显式做成“exec policy amendment”。

### 1.5 配置分层与 AGENTS.md（对应 §5）

#### 配置发现

`packages/core/src/config/discovery.ts`，优先级从低到高：

1. 平台 system 目录：`/Library/Application Support/opencode`、`/etc/opencode`、`%ProgramData%\opencode`。
2. macOS MDM managed preferences（`ai.opencode.managed.plist`）。
3. 全局配置目录（`~/.config/opencode` 等）的 `opencode.json/jsonc`；全局 `~/.claude`、`~/.agents` 主要作为 agents/commands/skills 的兼容根。
4. well-known / integration 文档（远程下发的 provider、policy）。
5. `--config` 显式文件。
6. 从 cwd 向项目根逐级的 `.opencode`、`.claude`、`.agents` 目录与 `opencode.json/jsonc` 文件。
7. `OPENCODE_CONFIG_CONTENT` 内联内容。
8. managed settings（系统目录 + MDM preferences）最后加载，覆盖一切；其中 `policies` 字段会单独提前加载，保证策略最终权威（settings 与 policy 的加载方向相反）。

合并语义：`Config.latest(entries, key)` 对每个顶层键取“最后一个定义该键的文档”，不是全局深合并；数组类字段（如 agent permissions）在配置插件里显式拼接。配置为 JSONC，支持 `${VAR}`、`{file:...}` 变量替换，支持热重载（watcher + 100ms debounce）。

#### AGENTS.md

`packages/core/src/config/plugin/instruction.ts` + `instruction-discovery.ts`：

- 全局：`~/.config/opencode/AGENTS.md`；若缺失且允许 Claude 兼容，则用 `~/.claude/CLAUDE.md`。
- 项目：从 cwd 向上走到项目根，每个目录优先 `AGENTS.md`，没有则 `CLAUDE.md`；顺序是“全局 → 最近目录 → 更远目录”。
- 也支持配置 `instructions: string[]`，可以是 glob、绝对路径或 URL；相对 glob 从 cwd 向上匹配到项目根。
- 所有指令文件被 watcher 监听；内容以 `Instructions from: <path>` 渲染。
- 指令不是每轮全量重发：`session.instructions.updated` 以内容哈希做 delta，首次全量、后续只发变化（新增/删除/带 diff 的更新）；压缩后进入新 epoch，当前值成为新基线。
- 内置 `core/date` 和 `core/environment` 作为独立指令源；环境块包含 cwd、workspace root、是否 git、平台、临时目录。
- `AGENTS.md` 可用 `/init` 命令生成/改进。

#### 评价

OpenCode 把“项目约定”做成可增量、可缓存、可观测的指令源，而不是简单拼进 system prompt。这对 WitCode §5.1 的 `PromptSegment{priority, source, injection_target, cache_hint, when}` 和 §10 的缓存策略很有参考价值，尤其是“稳定体 vs 动态 delta”的划分。

### 1.6 工具集与编辑格式（对应 §5.2）

内置工具在 `packages/core/src/tool/plugin/`。核心工具与语义：

| 工具 | 语义要点 |
|---|---|
| `read` | 读文件/目录；文本行带 `1: ` 行号前缀；offset/limit（默认/上限 2000 行）；支持图片/PDF；单页有字节上限并返回 `next`；目录按条目分页；外部路径单独审批；支持 `skill://` 虚拟文件。 |
| `write` | 整文件写入，自动建父目录；保留 BOM；写后跑 formatter；权限 action `edit`；变更前有 diff 预览。 |
| `edit` | `path/oldString/newString/replaceAll`；默认要求唯一匹配；空 oldString 或 oldString==newString 直接报错；匹配分三层：精确 → Unicode 引号/破折号/空格归一 → 逐行 trailing-whitespace 归一；CRLF/LF 保留，只有 old/new 仅差 `\r` 时才改行尾；miss 时给“最接近的行”提示，并检测 newString 是否已存在（可能已应用）。 |
| `patch` | freeform V4A 风格补丁（`*** Begin Patch` / Add/Delete/Update/Move + `@@` hunk），lark grammar；多文件；权限 action `edit`；按路径加锁。 |
| `shell` | `command/workdir/timeout/background`；默认 2 分钟；超时后前台命令转后台并返回 shellID；后台完成会通知；完整输出落文件、模型只看截断尾部；`OPENCODE_SESSION_ID` 环境变量；权限 action `shell`。 |
| `glob` | ripgrep 或原生 glob；`hidden`、`limit`；默认不隐藏；外部路径审批；结果截断提示。 |
| `grep` | regex 或 literal；`include` glob；大小写；limit；尊重 gitignore；按字节预算截断；结果按文件分组。 |
| `patch`/`edit`/`write` | 都走 `FileWrite` / `FileMutation`，统一 `formatter`、BOM、文件锁、外部目录审批。 |

其他：`ls` 由 `read` 目录模式承担；`cd`、`todo`、`question`、`subagent`、`webfetch`、`websearch`、MCP resource/event、image/video generate、session search/interrupt、artifact/automation。

几个值得注意的设计：

- `Tool.Info` 把 schema、描述、执行器、`freeform` 格式放在一个对象里；注册后类型安全结束，运行时校验输入/输出。
- `options.codemode`：工具可以被放进 JS Code Mode，由模型写程序调用；`pinned`、`idempotent`、`durable({start,wait,cancel})` 控制挂起/恢复语义。`durable` 工具可在进程重启后通过 JSON 数据重连。
- `tool/model-policy.ts` 按模型决定哪些工具隐藏、哪些保留为原生直调；这是“模型能力适配”的一部分。
- `Tool.Calls` 允许工具内部调用其他工具，走同一套 input 校验、`execute` hook、权限规则，权限请求显示在父调用上。

### 1.7 会话存储/分享/恢复（对应 §9）

#### 存储

- SQLite（drizzle，WAL）：`session`、`session_message`、`session_part`、`session_inbox`、`instruction_entry/blob/state`、`blob/blob_ref`、`permission`、`event/event_sequence` 等表（`packages/core/src/session/sql.ts`、`event/sql.ts`）。
- 大对象（媒体、工具大输出）走 `blob` 表 / blob store；消息里保留引用。
- 事件表按 aggregate 单调 `seq`，`sessions.log({sessionID, after, follow})` 可重放；`EventFeed` 对 SSE 做一次编码、每连接有界队列（`specs/v2/event-stream-architecture.md`）。
- 模型历史由 `deriveMessages(log)` / `SessionHistory` 投影，禁止旁路 append；“model-visible means logged”。

#### 恢复

- 每个执行周期开始写 durable execution claim；正常结束释放，崩溃保留。
- 启动时恢复带 claim 的 Session，追加 continuation 指令，并计数恢复次数；有界，不保证 exactly-once。
- 启动时把仍处于 streaming/running 的孤儿工具调用结算为失败，保留原 assistant 归属，不重放不确定副作用。
- 恢复时先 reload Session History、解析 agent/model、准备 instructions、materialize tools，再发下一次请求。

#### 分享/导出

当前 commit **没有** 旧的 share-link 功能。最接近的是 `packages/core/src/session/transfer.ts`：

- `export({sessionID, sanitize?})`：导出 info + 已结算消息。
- `import({data, location})`：检查 Session ID / message ID 冲突，重建 project/path，媒体只导入内联部分。
- `sanitize` 用于脱敏导出；没有内置 hosted share URL。
- 另有 `fork`（复制到边界，采用父会话最新指令值）、`revert`（快照恢复 + 文件恢复）、`move`（会话迁移）。

#### 评价

OpenCode 的 claim + orphan settlement + durable event replay 是 WitCode §9 最值得直接借鉴的部分。注意它的“分享”是导出/导入，不是在线链接；WitCode 若要做会话分享，应把它定义成 §9 的只读投影 + redaction，而不是另建一套状态。

### 1.8 子代理（对应 §8）

`packages/core/src/tool/plugin/subagent.ts`：

- 工具参数：`agent`（必须是 mode 为 `subagent` 或 `all` 的 agent）、`description`、`prompt`、可选 `model`、可选 `sessionID`。
- 新子代理 = 新建 child Session（`parentID` 指向父）；已有 `sessionID` = 继续该 child，可切换 agent/model。
- 子代理始终后台运行：调用立即返回 `{sessionID, status:"running"}`；child 每次 idle 时父会话收到 `<background-result kind="subagent">`，包含输出。
- 父代理可再次调用 `subagent` 并带 `sessionID` 发送后续指令；运行中的 child 会 join 当前 run。
- 深度限制：`experimental.subagent_depth`，默认 1（根可派子，子不能再派）。
- 权限：`subagent` action，resource 是 agent id，可用 `save` 记住。
- 工具描述会按当前 agent 的权限动态注入“可用子代理”列表（`session.hook("context"/"compaction"/"generate")`）。
- 子代理有独立 job 记录，参与崩溃恢复；父会话删除会释放 orphan claim。
- 没有子代理之间的直接点对点消息；父代理通过重复调用带 `sessionID` 中转。没有伙伴/advisor 概念。

#### 评价

OpenCode 的子代理模型是“child session + 后台 job + 父级报告”，与 WitCode §8 的“进程内子执行上下文、可寻址、可互发消息”部分吻合，但它没有 side-effect 声明、没有写冲突调度、没有 pending queue/dead letter，也没有伙伴系统。WitCode 需要在它的 child-session 模型上补 §8.3/§8.4。

---

## 2. Crush

### 2.1 总体架构

Crush 是 Go 项目，TUI 用 Bubble Tea v2，LLM 抽象用 `charm.land/fantasy`，模型目录用 `charm.land/catwalk`，SQLite + sqlc + goose。

- `internal/app/app.go`：顶层装配 DB、config、agents、LSP、MCP、events。
- `internal/agent/coordinator.go`：管理 coder/plan/task 三个 SessionAgent、模型构建、主会话运行、子代理注册表。
- `internal/agent/agent.go`：`sessionAgent` 包 fantasy agent loop，负责消息、工具、权限、压缩、标题、hooks。
- `internal/backend` + `internal/server` + `internal/client`：workspace 级别的 client/server 模式（HTTP/SSE），TUI 可本地也可连远端 server；另有 ACP。
- `internal/agent/tools/`：所有内置工具，每个工具有 `.go` + `.md` 描述，描述是 Go template，可随配置/可用性渲染。

Crush 没有 OpenCode 那种“核心极小、一切皆插件”的设计；它是“内置 agent + 配置/脚本扩展”。

### 2.2 扩展机制（对应 §3.3）

Crush 没有通用的进程内插件 API。扩展面有四类：

#### 1) GitHub 插件脚本

`internal/plugins/`：

- 插件是 GitHub 仓库中的 Bash 脚本；安装到 `.crush/plugins/<owner>__<repo>/`（项目级）或全局插件目录。
- 安装记录 `.plugin.json`：源、commit SHA、文件列表、安装时间；commit 必须 pin，更新时比较 SHA。
- 下载 tarball 有单文件 4MiB、总 64MiB 限制；拒绝符号链接、设备文件、路径穿越、绝对路径；只解压普通文件。
- 加载时，配置加载器把插件目录中的每个非隐藏 `*.sh` 当 `crushrc` 执行：脚本在 Bash 中运行并输出 JSON 配置（providers、custom_tools、options、hooks 等）。
- 这意味着插件是**任意可执行代码**，不是声明式 manifest；信任模型是“安装即信任”。

#### 2) custom_tools

`internal/config/config.go` 的 `CustomToolConfig`：

- `description`、`command`（shell 源）、`schema` 或 `params/required`、`timeout`、`env`、`disabled`、`skip_permission`、`title/summary` 模板、`actions`。
- 调用时 JSON 输入从 stdin 传入，参数同时作为 shell 变量；在嵌入式 shell 中执行。
- 通常由插件脚本声明；`skip_permission` 表示该工具调用不问权限（因为插件已被信任）。
- 自定义工具只加入 coder agent，task/plan 的固定只读工具集不包含它们。

#### 3) hooks

`internal/hooks/`：

- 事件：`PreToolUse`、`PostToolUse`、`PostToolUseFailure`、`PermissionRequest`、`PermissionResult`、`SessionStart`、`SessionEnd`、`TurnStart`、`TurnEnd`、`StopFailure`、`Interrupt`、`PreCompact`、`PostCompact`。
- 配置：`{name, matcher, command, timeout}`；matcher 是 tool name 正则；默认 30s。
- 并行执行所有匹配 hook；stdin 是 JSON（字段兼容 Claude Code：`hook_event_name`、`session_id`、`cwd`、`tool_name`、`tool_input`、`tool_use_id`、`tool_response` 等），并加 `CRUSH_*` 环境变量。
- stdout JSON 支持：`decision: allow|deny`、`halt`、`reason`、`context`、`updated_input`（浅合并）、`updated_output`（整体替换）、`continue:false` + `stopReason`、`hookSpecificOutput`（Claude Code 兼容）。
- 聚合规则：deny 优先于 allow，halt 粘性，context 拼接，updated_input 依次浅合并，updated_output 最后者胜；执行失败按“无意见”处理。
- `PreToolUse` 的 allow 可通过 context 标记预批准，让权限服务跳过弹窗；`HaltExitCode=49` 用于 halt 整个 turn。

#### 4) Skills 与 MCP/LSP

- Skills：Agent Skills 开放标准，`SKILL.md` + YAML frontmatter（`name`、`description`、`user-invocable`、`disable-model-invocation`、`license`、`compatibility`、`metadata`）；全局/项目目录；`view` 工具按 `<available_skills>` 加载；可被 config/repo 禁用。
- MCP：stdio/SSE/HTTP，支持 OAuth、工具级 enabled/disabled、sessionless 检测。
- LSP：自动发现/按需启动，暴露 diagnostics/references/symbols/definition/call hierarchy/rename/replace symbol。

#### 评价

Crush 的扩展能力“实用但危险”：插件 = 可执行 Bash，hooks = 任意 shell，custom tool = 任意 shell。它没有贡献点、没有权限边界、没有卸载回卷。WitCode §3.3/§3.4 不能采用这种模型；但它的 hooks 事件词汇和 JSON I/O 兼容 Claude Code 的做法，适合作为 WitCode hook 协议的外部兼容层。

### 2.3 Provider/模型抽象与故障转移（对应 §12）

#### Provider

`internal/config/config.go` 的 `ProviderConfig`：

- `id`、`name`、`base_url`、`type`（openai/anthropic/google/bedrock/azure/... 或自定义）、`api_key`（支持 `$VAR` 模板）、OAuth `auth`、`gateway`（jq 重写请求/响应）、`catalog`（jq 读取模型目录）、`extra_headers`、`extra_body`、`provider_options`、`models[]`、`discover_models`、`flat_rate`、`system_prompt_prefix`、`disable`。
- `models[]` 是 `catwalk.Model`：模型 ID、名称、context window、pricing、capabilities（vision/audio）、reasoning 配置等。
- 默认 provider 目录来自 catwalk（远程/embedded/缓存）；`disable_default_providers` 时只使用配置中完整声明的 provider。
- `servingProvider` 按 provider ID 或 catwalk endpoint type 选择 fantasy 的具体 SDK（bedrock/azure/google/openrouter/vercel/hyper，其余按 responses/messages/completions 走 openai/anthropic/openaicompat）。

#### 模型选择

- 配置 `models.large` / `models.small`：`SelectedModel{model, provider, reasoning_effort, think, max_tokens, temperature, top_p, top_k, penalties, provider_options}`。
- 每个 agent 有 `model: large|small`；内置 coder/task/plan 都用 large；小模型用于标题、摘要等。
- Session 可 pin 模型：`SetSessionModel`；恢复会话时优先用“最后一次回复的模型”，若该模型已不可用则回到默认。
- 子代理可覆盖 model/provider/reasoning，覆盖只在子代理会话生效。
- 没有跨 provider 的自动 failover 链；只有“配置选择无效 → 回退到默认并持久化修正”的启动回退。

#### 重试与超时

- fantasy 自带 `OnRetry`；Crush 记录日志并重置流式消息。
- 401：`retryAfterUnauthorized` 刷新 OAuth token 或重新解析 API key 模板后重试；AWS Bedrock SSO 过期会刷新后重试。
- `requestGuardModel`：非流式请求整体超时；流式请求分别有 first-part（至少 5 分钟）、idle（`request_timeout`，默认 60s）、keepalive-only（10x）预算；超时错误可重试。
- `refusalRetryModel`：provider safety classifier 拒绝时每 turn 重试 1 次。
- 自动压缩：当 `context_window - (prompt+completion tokens) <= threshold` 时触发；窗口 >200k 用 20k buffer，否则用 20%；`disable_auto_summarize` 可关。

#### 成本

- catwalk pricing + usage 累计到 session 的 `cost`；子代理成本按增量 roll up 到父会话。
- 没有硬预算护栏；没有 per-agent 预算；`flat_rate` 只影响成本累计。

#### 评价

Crush 的 provider 配置很“SDK 化”：自定义 endpoint、extra headers/body、OAuth、jq gateway/catalog 都很实用，适合 WitCode §12 的 adapter 声明。但它没有 failover 链、没有预算硬顶，也没有 Provider policy（OpenCode 有 `provider.use` 策略）。

### 2.4 权限与审批（对应 §6）

`internal/permission/permission.go` + `internal/agent/tools/safe.go` + `internal/agent/tools/bash.go`。

#### 模式

```go
PermissionModeNormal   // 非安全命令都询问
PermissionModeYolo     // 从不询问，但拒绝危险命令
PermissionModeSysadmin // 从不询问，也不拒绝任何命令
```

- 配置 `options.default_mode: normal|yolo|sysadmin|plan`；`plan` 以 plan agent 启动但权限仍是 normal。
- CLI `-y` / `-yy` / `--normal` 覆盖配置；`crush run` 忽略 default_mode。

#### 规则

- `permissions.allowed_tools`：不需要弹窗的工具/动作（`tool` 或 `tool:action`）。
- `permissions.blocked_commands`：追加危险命令名单。
- `permissions.allowed_commands`：从危险名单移除。
- `permissions.safe_commands`：精确命令行跳过弹窗（如 `go build`、`cargo check`）；必须完全匹配，不能带额外参数/flag。
- 没有 OpenCode 式 `allow/ask/deny` 规则集；粒度是“工具名 + 动作 + 路径/命令”。
- agent 有 `allowed_tools`（工具白名单），task/plan 用固定只读集。

#### 命令分类

`internal/agent/tools/safe.go` 是 Crush 最有价值的安全设计：

- 用 `mvdan.cc/sh/v3/syntax` 解析命令 AST，按 argv 精确 token 序列匹配 safe command，而不是字符串前缀。
- 每个 safe command 可限制允许/拒绝的 flag、是否允许 operand、是否要求某个 flag。
- 默认危险命令名单 + 参数级 blocker（如 `apt install`、`npm install --global`、`go test -exec`、`cargo install` 等）。
- `git` 只读子命令有 flag 黑名单（`--ext-diff`、`--textconv`、`--output` 等），并检查仓库 config 是否可被不可信仓库利用。
- 重定向被拒绝，因为 `echo x > file` 会变成任意写。
- 危险命令在 normal 模式弹窗，yolo 模式直接拒绝，sysadmin 放行。
- 审批通过后只豁免“提示里展示的那条命令”，不会把同一条命令行上的其他命令一起放行。

#### 会话授权

- `PermissionKey{sessionID, toolName, action, path, grant}`；`GrantPersistent` 写入 session 级 map。
- `GrantKey` 用于缩小授权范围：bash 的 path 只是工作目录，所以 grant key 是命令或程序名，避免“允许 ls”变成“允许该目录下所有命令（含 sudo）”。
- `AutoApproveSession(sessionID)`：整个会话自动批准；子会话可 `InheritAutoApproval(parent, child)`。
- `PreToolUse` hook 的 allow 通过 `WithHookApproval(ctx, toolCallID)` 预批准。
- 权限请求是 pubsub 事件，UI 订阅；`PromptObserver` 记录“展示/结果”用于审计/遥测。
- 非交互 `crush run` 直接 `AutoApproveSession`，整个 run 不再询问。

#### 评价

Crush 的 AST 命令分类 + grant key 是 WitCode §6 最值得借鉴的“命令级”实现；但它的模式（yolo/sysadmin）过于粗放，`run` 直接全自动批准也不符合 WitCode 的 fail-closed 要求。WitCode 应保留 `normal` 的 ask 语义，把 yolo/sysadmin 只作为显式的、可审计的高危模式。

### 2.5 配置分层与 AGENTS.md（对应 §5）

#### 配置加载

`internal/config/load.go`：

- 配置格式：`crush.json`（JSON）或 `crushrc` / `.crushrc`（Bash 脚本，执行后输出 JSON）；两者同目录可共存，后者优先级更高；冲突的顶层键会警告。
- 加载顺序（后者覆盖前者）：
  1. 系统级配置。
  2. 全局用户配置：`crush.json` + `crushrc` + 全局 data JSON。
  3. 插件脚本（全局 → 项目）。
  4. 项目配置：从 cwd 向上查找，止于 git 工作树根；每个目录优先级 `.crushrc` > `crushrc` > `.crush.json` > `crush.json`。
  5. workspace 覆盖：`<data_dir>/crush.json` 最后加载，优先级最高。
- 合并用 `go-jsons` 深合并，后者覆盖前者；插件脚本的 custom_tools 有特殊重放逻辑，保证全局配置能关掉插件工具。
- 支持变量解析（`$VAR`、`${VAR}`）、shell 展开、相对路径锚定到声明它的配置文件目录。
- 配置是 Service，可热重载；`ConfigStore` 维护 loadedPaths / staleness。

#### 上下文文件 / AGENTS.md

`internal/config/config.go` 的 `defaultContextPaths`：

```
.github/copilot-instructions.md
.cursorrules
.cursor/rules/
CLAUDE.md
CLAUDE.local.md
GEMINI.md
gemini.md
crush.md / crush.local.md / Crush.md / Crush.local.md
CRUSH.md / CRUSH.local.md
AGENTS.md / agents.md / Agents.md
```

- 全局上下文：`options.global_context_paths`，默认 `~/.config/crush/CRUSH.md`、`~/.config/AGENTS.md`。
- 项目上下文：`options.context_paths` 覆盖默认列表；每个 agent 可再覆盖 `ContextPaths`。
- 这些文件在 prompt 构建时读入 `PromptDat.ContextFiles` / `GlobalContextFiles`，由模板插入 system prompt。
- TUI 的 `/init` 命令使用 initialize prompt 生成/更新项目上下文文件，默认写入 `AGENTS.md`（`defaultInitializeAs`）。
- Skills 目录：全局 `~/.config/crush/skills`、`~/.config/agents/skills`、`~/.agents/skills`、`~/.claude/skills`，项目 `.crush/skills`；`options.skills_paths` / `global_skills_paths` 可覆盖。
- Prompt 是 Go template，`options.prompts` 可按名字整体替换内置 prompt（coder/task/plan/initialize/title/summary）；替换是“逐字使用”，内置注入的 skills/context/LSP 状态会丢失，除非替换文件自己请求。

#### 评价

Crush 的 `crushrc`（Bash→JSON）是“配置即代码”的极端；灵活但不可审计、不可静态校验，且启动即执行。WitCode §5 的四级来源（built-in/project/user/plugin）不应采用执行式配置。AGENTS.md 的多文件名兼容和全局/项目分层值得借鉴，但 Crush 是“全量拼进 prompt”，没有 OpenCode 的增量指令机制。

### 2.6 工具集与编辑格式（对应 §5.2）

| 工具 | 语义要点 |
|---|---|
| `view` | 读文件/图片；offset 从 0 开始；默认 200 行；单文件内容上限 200KB；行号；目录请用 `ls`；工作区外路径单独审批；支持 `crush://skills/...` 内置 skill 文件。 |
| `write` | 整文件创建/覆盖，自动建父目录；覆盖已存在文件前要求“本会话读过”，且 mtime 不能晚于 lastRead；写后 LSP 诊断；保存文件历史版本。 |
| `edit` | `file_path/old_string/new_string/replace_all`；默认要求唯一匹配；old_string 空 = 创建文件，new_string 空 = 删除内容；精确匹配失败后做“逐行空白归一”匹配，并把 new_string 重排为文件缩进风格，返回 note 要求验证；read-before-edit + mtime guard；写后 LSP 诊断；文件历史版本。 |
| `multiedit` | 同一文件多次 find-replace，顺序执行；同样的精确/空白规则。 |
| `bash` | 用 mvdan/sh 解释器（跨平台，Windows 也可），不是系统原生 bash；工作目录、超时、`run_in_background`；超过 1 分钟自动转后台；完整输出落文件、返回截断；危险命令分类；权限 action `execute`；会话 ID 环境变量。 |
| `glob` | glob 语法；按 mtime 排序；最多 100 条；跳过隐藏文件；工作区外审批。 |
| `grep` | regex 或 literal；尊重 `.gitignore`；按 mtime 排序；最多结果数；工作区外审批。 |
| `ls` | 目录树；跳过隐藏和常见系统目录；最大文件数。 |
| LSP 工具 | `lsp_diagnostics`、`lsp_references`、`lsp_symbols`、`lsp_definition`、`lsp_call_hierarchy`、`lsp_rename`、`lsp_replace_symbol`、`lsp_restart`；仅在配置 LSP 或 auto_lsp 时挂载。 |
| 其他 | `fetch`/`web_fetch`/`web_search`、`sourcegraph`、`todos`、`question`、`job_output/job_kill/job_list`、`download`、MCP tools、`crush_info`/`crush_logs`。 |

关键差异：

- Crush 强制“先读后写/改”，并用 mtime 检测外部修改；OpenCode 没有这个强制（write 可直接覆盖，edit 只做匹配）。
- Crush 的 edit 模糊匹配只有“空白归一 + 重缩进”，OpenCode 还有 Unicode 引号/破折号/空格归一，并给 miss hint。
- Crush 写后附 LSP 诊断；OpenCode 写后跑 formatter，LSP 诊断标注为 TODO。
- Crush 的 bash 是解释器（mvdan/sh），不是真正 PTY；OpenCode 的 shell 是真实进程，支持后台和 full output file。
- Crush 给每个文件保存版本历史（`files` 表），但没有面向用户的 revert；OpenCode 有 snapshot + revert 工具/命令。

### 2.7 会话存储/分享/恢复（对应 §9）

#### 存储

- 每个项目一个 `crush.db`（默认 `.crush/crush.db`），SQLite WAL，`foreign_keys=ON`、`synchronous=NORMAL`、`busy_timeout=30s` 等；goose 管理迁移。
- 表：`sessions`（id、parent_session_id、title、message_count、tokens、cost、todos、channel、时间）、`messages`（role、parts JSON、model、model_name、provider、prism 字段）、`files`（per-session 文件版本）、`read_files`（filetracker）、`skill_overrides` 等。
- 消息流式更新有 33ms debounce，终态更新同步 flush；读前需要 `Flush/FlushAll` 才能看到最新状态。
- Session 有 `SummaryMessageID`；压缩摘要是一条 `IsSummaryMessage` 的 assistant 消息，之后 `ListFromSummary` 只取摘要点之后的消息。

#### 恢复

- `crush --continue` 继续最近会话；`crush -s <id>` 指定会话。
- `session list/show/last/delete/rename --json` 提供机器可读管理。
- 恢复会话时，若最后回复的模型仍可用则继续用它，否则回默认模型。
- `ListSettledMessages` 会先结算“上一个进程留下的、没有回复的工具调用”：按 turn 结束原因写入 `canceled/failed/truncated/refused/abandoned/interrupted` 等明确文案，保证下一次模型请求的工具调用/结果配对合法。
- 子代理 dispatch 在重启后 `reconcileDispatches`：未完成且未报告的 dispatch 会被标记为 interrupted 并告知父会话。
- 没有 OpenCode 式 execution claim / 事件重放；恢复主要靠“消息表 + 结算孤儿调用”。

#### 分享

- 没有内置 share link、导出/导入命令；`session show --json` 可把会话详情输出给外部工具。
- client/server 模式通过 SSE 让多个客户端看同一 workspace；不是“会话分享”，更像远程工作区。
- 文件历史有版本，但没有“回滚到某条消息”的用户命令。

#### 评价

Crush 的“settle 孤儿工具调用”是 WitCode §9 必须吸收的：恢复不是简单重放，而是先把不确定的调用显式结算成模型可理解的失败原因。它的 SQLite 单库 + 文件版本表简单直接；但没有 WitCode 要求的“日志为唯一真源、投影派生”的严格性。

### 2.8 子代理（对应 §8）

`internal/agent/agent_dispatch.go` + `agent_tool.go` + `coordinator.go`：

- 工具：
  - `agent`：同步/可自动转后台的旧式子代理调用。
  - `agent_dispatch`：分离式子代理，参数 `prompt`、`label`、`access: read|write`、可选 `model/provider/reasoning`；返回 `label` 作为地址。
  - `agent_send`：向已有 label 发送消息；子代理空闲时可切模型后继续。
  - `agent_status`：查看 running/stopping/finished/failed/stopped/interrupted。
  - `agent_stop`：停止并记录原因。
  - `agentic_fetch`：搜索型子代理。
- 子代理是独立 child Session（`parent_session_id`），有独立 SessionAgent 实例和消息队列。
- `access` 选择 task agent 的 read/write 变体；write 变体有编辑/写入工具，read 变体只有只读工具 + bash（用于 git diff/测试/rg）。
- plan 父代理只能派 read 子代理。
- 交互模式下，阻塞子代理超过 60s 自动转后台，返回 notice；完成后通过 `<agent-report>`/notify 唤醒父会话。headless `crush run` 没有后续 turn，所以始终阻塞。
- 子代理成本按增量 roll up 到父会话。
- 子代理不能再派子代理（`effectiveToolNames` 对 subagent 移除 agent 工具），即固定一层。
- 没有 side-effect 声明、没有资源级互斥、没有子代理间直接消息、没有共享 tmp 区、没有伙伴/advisor。
- `disable_subagents` 可一次性移除 agent/agent_dispatch/agent_send/agent_status/agent_stop/agentic_fetch。
- 崩溃恢复：dispatch 记录在消息 metadata 中，重启后 reconcile；未完成的标记 interrupted。

#### 评价

Crush 的 label 寻址 + access(read/write) + 后台报告 + 成本 rollup 很适合 WitCode §8 的 MVP；但它的“access”只有粗粒度读写，无法表达 §8.4 的 glob 资源声明和互斥调度。WitCode 需要在其上增加 SideEffectDeclaration 调度器。

---

## 3. 对 WitCode 的借鉴建议（5 条）

### R1（§3.3 插件系统）采用 OpenCode 的“transform + runtime hook + Scope 回卷”，拒绝 Crush 的“插件即可执行脚本”

- OpenCode 把插件能力分成两类：`transform` 修改状态化域（tool/agent/provider/model/skill/...），`hook` 拦截运行时（session/tool/permission/aisdk）；注册由 Scope 拥有，卸载自动回卷，`reload()` 可重建。这正好映射 WitCode 的贡献点：工具注册表/Engine Profile/审批策略/UI slot 用 transform，执行流水线环节用 hook。
- 清单仍按 WitCode §3.3 的双层 `plugin.json` + `extension`，不要学 OpenCode 的 npm 包入口作为唯一发现方式；OpenCode 的 `package.json exports`（server/tui/rpc/gui）可作为“一个包多端入口”的参考。
- 明确拒绝 Crush 的模型：插件是 GitHub Bash 脚本、启动即执行、`skip_permission` 绕过权限。WitCode 的插件即使声明 `skip_permission` 也必须经过 §3.2 流水线和 §3.4 信任分层。
- 差异风险：OpenCode 插件在进程内可改 `event.tools`、`permission.evaluate.effect`、model request；WitCode 若照搬，会破坏“插件不能绕过审批/沙箱”的硬约束。必须把 hook 的写权限限制在声明过的贡献点内，敏感 hook（permission.evaluate、tool.execute.before）只允许“收紧”不允许“放宽”。

### R2（§6 审批 + §7 沙箱输入）采用“规则格 + 会话级 grant + 结构化命令分类”，不要只做模式开关

- 规则模型采用 OpenCode 的 `{action, resource, effect}` 三元组和 last-match-wins，`deny > ask > allow` 合并；`fallback` 层专门处理 saved approvals，不能覆盖 deny/allow。WitCode §6.1 的 `ExecRule` 可作为命令维度的规则，但要补上 `always_ask` 结构化标记和“deny 先行”求值顺序。
- 会话级授权采用 Crush 的 `PermissionKey{session, tool, action, path, grant}`：bash 的 grant 必须绑定命令/程序，而不是仅绑定工作目录；`approved_for_session` 只影响当前会话，项目级沉淀必须走显式 `approved_execpolicy_amendment` 并写日志（§6.1 已有）。
- 命令分类采用 Crush 的 AST 思路：解析 argv/token，按精确 token 序列匹配只读命令，flag/operand 级白名单，参数级危险 blocker（安装类、`-exec`、重定向），git 仓库 config 加固；审批只豁免“展示过的那条命令”。这比纯正则 `ExecRule` 更抗绕过。
- 非交互模式必须 fail-closed：OpenCode 的 `--auto` 仍拒绝 `metadata.required`，问句被取消并告诉模型做合理假设；Crush 的 `crush run` 直接 `AutoApproveSession` 不可接受。WitCode 应默认拒绝 ask，除非配置了 `Unattended` 规则或显式 `--auto`。
- 差异风险：AST 分类器要跨平台（bash/PowerShell/cmd），Crush 用 mvdan/sh 解释器不等于真实 shell；WitCode 若在 Windows 用受限令牌 + 真实进程，分类器必须按实际 shell 方言解析，否则会出现“分类器认为安全、实际执行不安全”的缺口。

### R3（§5.2 工具语义）把 edit 做成“分层匹配 + 可验证副作用”，并强制读前写/改

- 采用 OpenCode 的三层匹配：精确 → 排版归一（Unicode 引号/破折号/空格）→ 逐行 trailing-whitespace；CRLF/LF 按文件保留，只有 old/new 仅差 `\r` 才改行尾；miss 时返回“最接近的行”和“newString 已存在”的提示，减少模型反复重读。Crush 的“空白归一 + 重缩进 + note 要求验证”可作为补充。
- 采用 Crush 的 read-before-edit/write：本会话必须读过目标文件，且文件 mtime 不能晚于 lastRead；否则拒绝并要求重新读。这个约束能显著降低“基于过期内容编辑”的事故，WitCode 应在 §5.2 的 ToolDeclaration 里把它作为 `write/edit` 的默认语义，而不是可选插件行为。
- 写入路径统一走 `FileWrite/FileMutation` 等价物：BOM 保留、formatter、文件锁、外部目录审批、diff 预览、写后诊断。OpenCode 的 `patch` freeform V4A 和 `edit` 的多层匹配可以共存：`patch` 用于多文件/结构化改动，`edit` 用于精确小改。
- 差异风险：模糊匹配可能“成功但改错位置”，必须返回 `corrected` 标志并要求模型验证；Unicode 归一在非英文代码/注释中可能误匹配；CRLF 处理要与 Git autocrlf 协同，否则会产生整文件 diff。

### R4（§9 会话日志与恢复）采用“claim + 孤儿结算 + 投影”，分享用“脱敏导出”而不是第二套状态

- 采用 OpenCode 的 write-ahead execution claim：每个 turn 开始写 claim，正常结束释放，崩溃保留；启动时只恢复带 claim 的 Session，追加 continuation 指令并计数，明确不保证 exactly-once。WitCode §9 的“未闭合 step 标记 interrupted”可以与之合并。
- 采用 Crush 的孤儿工具调用结算：按 turn 结束原因写入明确文案（canceled/failed/truncated/refused/abandoned/interrupted），保证工具调用与结果配对合法；不要把“没有结果”留给模型猜。OpenCode 的 orphan reconciliation 也做同样的事，可作为交叉验证。
- 会话导出/分享采用 OpenCode `SessionTransfer.export({sanitize})` 的语义：只导出已结算消息 + 可选脱敏，不导出未完成工具调用、不导出凭证；WitCode §9 的“只读投影 + redaction 清单”应以此为实现基线，不要新增“分享会话”第二状态。
- 日志仍是唯一真源：OpenCode 的 `event` 表 + `sessions.log(after/follow)` + `deriveMessages(log)` 是可落地的实现；Crush 的“消息表 + summary message”只是投影，不足以满足 §9 的“model-visible means logged”。
- 差异风险：claim 恢复不能证明外部副作用是否已发生（OpenCode 自己承认），WitCode 的 §8/§9 必须在文档和 UI 上明确“可能重复执行”的边界；导出脱敏要覆盖工具原始输出中的 token/环境变量，不能只扫消息正文。

### R5（§12 模型路由 + §8 子代理）采用“能力/成本声明 + 统一重试 + 请求级模型 hook”，子代理采用“child session + 地址 + 后台报告”，但 failover 链和写冲突调度必须自研

- Provider/模型：采用 OpenCode 的 `capabilities`（tools/freeform/input/output/temperature）、`cost`（含 context tier）、`limit`（context/input/output）和 `ModelResolver` 分层；采用 Crush 的 provider 配置面（base_url/type/api_key/OAuth/extra_headers/body/gateway/catalog）作为自定义 provider 的声明能力。WitCode §12 的 `ctx.llm` adapter 注册表应要求每个 adapter 声明 capabilities + cost_table。
- 重试：采用 OpenCode 的 jittered exponential + retry-after 上限 + 不可达独立预算 + 超时重试上限，并允许 `retry` hook 覆盖；把 §12 的默认参数（request 4 次/stream 5 次/空闲 300s/401 刷新重试）配置化。不要假装这两个框架有 failover 链：它们都没有，WitCode 的 `failover_chains` 必须自己实现并写 `model/failover` 日志。
- 子代理：采用 OpenCode 的 child Session + `subagent` action(resource=agent id) + 深度限制 + 父级 background-result 报告；采用 Crush 的 label 寻址、`agent_send/status/stop`、read/write access 变体、60s 自动后台、成本 rollup。这些可以直接映射到 §8.2/§8.3 的 MVP。
- 但 §8.4 的 SideEffectDeclaration、glob 资源互斥、越界先询问主代理、子代理间由主代理中转，两个框架都没有；WitCode 必须在 child session 之上自研调度器，不能假设“access=write”就够。
- 差异风险：Crush 的固定一层子代理（子代理不能派子代理）与 WitCode 可能需要的嵌套不同；OpenCode 的默认深度 1 也是同样限制。若 WitCode 允许嵌套，需要额外的深度/预算/循环检测。两者都没有 per-agent 硬预算，WitCode §11 的预算护栏要独立实现。

---

## 4. 差异与风险清单

1. **failover 无先例**：OpenCode 只有重试 + 请求级 `model.resolve` hook；Crush 只有启动回退 + 401 刷新。WitCode §12 的 `failover_chains` 是新增能力，必须定义“何时算链耗尽、伙伴超时是否走链、切链后上下文/缓存如何处理”，并写日志。
2. **插件信任模型冲突**：OpenCode 明确是进程内受信插件；Crush 插件是任意 Bash。WitCode §3.4 的“同进程插件不防恶意插件”与 §3.3 的“不能绕过流水线”需要靠能力表 + 流水线 + 安装审批共同保证，不能只靠插件声明。
3. **权限粒度差异**：OpenCode 是 action×resource 规则，Crush 是模式 + 工具白名单 + 命令名单。WitCode 的 `ApprovalPolicy` 若只做 mode 会退化为 Crush；若只做规则会缺少“命令分类”的易用性。建议规则为底、模式为预设、AST 分类器为 answerer。
4. **会话真源差异**：OpenCode 有 durable event log + claim；Crush 是消息表 + summary。WitCode §9 的“日志唯一真源、投影派生”更接近 OpenCode，但 OpenCode 仍保留消息表作为投影；WitCode 要避免“日志 + 消息表双写”导致的不一致。
5. **工作区/子代理冲突**：两者都共享工作区，但只有粗粒度 read/write access，没有 §8.4 的 glob 资源声明与互斥调度；WitCode 的调度器没有可直接复用的实现。
6. **Shell 语义差异**：Crush 用 mvdan/sh 解释器，OpenCode 用真实进程；WitCode 若做沙箱/PTY，必须明确“模型看到的 shell”与“实际执行的 shell”一致，否则危险命令分类器会失效。
7. **预算缺失**：两者都没有 per-agent 硬预算；OpenCode 有成本表和 usage 记录，Crush 有 rollup，但都不阻止超支。WitCode §11 的硬顶/降级/拒绝 spawn 需要自研。
8. **分享语义**：两者都没有在线 share link；OpenCode 是 export/import(sanitize)，Crush 是 `session show --json`。WitCode 的 Web 分享应定义为“只读投影 + 脱敏快照”，不要引入可写远端会话，否则与 §3.5 的“Web 端不拥有会话逻辑”冲突。
9. **配置即代码风险**：Crush 的 `crushrc` 启动即执行 Bash，OpenCode 的配置是 JSONC + 受控变量替换。WitCode §5 应选择 OpenCode 式声明式配置；若需要脚本化，放到插件/工具层并走沙箱与审批。
10. **版本漂移**：两者都在快速重构（OpenCode 已 V2、Crush 的 catwalk v3/fantasy 仍在演进）。WitCode 只应借鉴语义与契约，不应复制具体类型/字段名；调研结论需标注 commit。

---

## 5. 关键源码索引

OpenCode：

- 插件 API：`packages/plugin/src/README.md`、`packages/plugin/src/effect/README.md`、`packages/plugin/src/promise/plugin.ts`、`packages/plugin/src/effect/session.ts`、`packages/plugin/src/effect/tool.ts`、`packages/plugin/src/effect/permission.ts`。
- 插件加载：`packages/core/src/plugin/supervisor.ts`、`packages/core/src/plugin/service.ts`、`packages/core/src/plugin/hooks.ts`、`packages/core/src/config/plugin/source.ts`、`packages/plugin/src/host.ts`。
- 权限：`packages/core/src/permission.ts`、`packages/core/src/permission/policy.ts`、`packages/core/src/permission/saved.ts`、`packages/schema/src/permission.ts`。
- Provider/模型：`packages/core/src/provider.ts`、`packages/core/src/model.ts`、`packages/core/src/model-resolver.ts`、`packages/core/src/model-retry.ts`、`packages/schema/src/provider.ts`、`packages/schema/src/model.ts`、`packages/schema/src/config/provider.ts`。
- 配置/指令：`packages/core/src/config.ts`、`packages/core/src/config/discovery.ts`、`packages/core/src/config/plugin/instruction.ts`、`packages/core/src/instruction-discovery.ts`、`packages/core/src/session/instructions.ts`。
- 工具：`packages/core/src/tool/AGENTS.md`、`packages/core/src/tool/plugin/{read,write,edit,patch,shell,glob,grep}.ts`、`packages/core/src/tool/runtime.ts`、`packages/core/src/tool/model-policy.ts`。
- 会话：`specs/v2/session.md`、`packages/core/src/session/{store,history,revert,transfer,compaction,subagent-job,subagent-depth}.ts`、`packages/core/src/session/sql.ts`、`packages/core/src/event/sql.ts`。
- 子代理：`packages/core/src/tool/plugin/subagent.ts`。

Crush：

- 扩展：`internal/plugins/{plugins,install,manifest,archive}.go`、`internal/config/load.go`、`internal/hooks/{hooks,runner,input,events,config}.go`、`internal/skills/*.go`。
- 权限：`internal/permission/permission.go`、`internal/agent/tools/safe.go`、`internal/agent/tools/bash.go`、`internal/agent/tools/pathcheck.go`。
- Provider/模型：`internal/config/config.go`、`internal/config/provider.go`、`internal/agent/coordinator.go`、`internal/agent/shared_models.go`、`internal/agent/request_guard.go`、`internal/agent/refusal_retry.go`。
- 配置/上下文：`internal/config/load.go`、`internal/config/config.go`、`internal/agent/prompt/prompt.go`、`internal/agent/prompts.go`。
- 工具：`internal/agent/tools/{view,write,edit,multiedit,bash,glob,grep,ls}.go` 及同名 `.md/.tpl`。
- 会话：`internal/session/session.go`、`internal/message/message.go`、`internal/db/{connect.go,migrations/*.sql}`、`internal/history/file.go`、`internal/agent/settle.go`。
- 子代理：`internal/agent/agent_dispatch.go`、`internal/agent/agent_dispatch_status.go`、`internal/agent/agent_tool.go`、`internal/agent/agent_background.go`。


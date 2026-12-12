# dsh（DeepSeek Harness）调研报告

调研日期：2026-12-06
调研方式：GitHub API / raw 文档直读（未克隆仓库、未执行任何下载代码）

---

## 1. dsh 是什么

**结论：dsh = DeepSeek Harness**，DeepSeek AI 开源的 agent harness（智能体运行框架/工作台）。

- 仓库：https://github.com/deepseek-ai/deepseek-harness
- 官方 slogan：**"DeepSeek Harness: Everything is a Plugin."**（万物皆插件）—— 与 WitCode 规格书 3.2 节"对齐 dsh 的万物皆插件粒度"完全对应
- 主语言 TypeScript；MIT 协议；约 291k stars / 36.6k forks（2026-12-06 数据）；创建于 2026-08-13，仍在快速迭代（developer preview，明示会有破坏性变更）
- 底层插件框架：**Cordis**（https://github.com/cordiverse/cordis，仓库内 vendored），设计论文《A Programming Paradigm for Spatiotemporal Composability》(arXiv:2608.25512)
- 文档站：https://deepseek-harness.github.io/deepseek-harness/ ；产品页 https://deepseek.com/harness
- 运行方式：`npx @deepseek-ai/dsh web`（默认 Web UI 于 127.0.0.1:3080）；Electron 桌面版在 `apps/desktop`；另有 headless / SDK / ACP 等形态
- 社区生态：GitHub topic `dsh-plugin`；已见第三方插件如 dsh-tavern（角色扮演）、dsh-context（上下文洞察）、DSH-better-sidebar、dsh-desktop（dataelement）、dsh-plugin-agent-workflow 等

### 歧义分析与选择理由

搜索 "dsh" 时出现的候选：

| 候选 | 说明 | 是否选中 |
|---|---|---|
| **deepseek-ai/deepseek-harness** | README 自称 "DeepSeek Harness (`dsh`)"，slogan 即 Everything is a Plugin | ✅ 选中 |
| deepseek-ai/dsh-superagent-prototype (25k★) | "More Autonomous Agent System" 原型 | 否（非本体，属同生态） |
| dataelement/dsh-desktop (19k★) | dsh 的桌面分发 | 否（下游） |
| NanmiCoder/dsh-agent-teams、bowenliang123/dsh-context、flizzywine/dsh-tavern、omdsh-dev/DSH-better-sidebar、whitelonng/dshcode 等 | 均自称"基于 DSH / DeepSeek Harness"的插件或衍生 | 否（下游生态，佐证 dsh 所指） |
| 无关同名词（如某些 shell/dotfile 项目） | GitHub 全站搜 "dsh" 有 8.9 万结果，但绝大多数无关 | 否 |

选择理由：唯一同时满足 ①名称缩写就是 dsh、②官方定位就是"万物皆插件"的 AI Agent 框架、③有完整插件贡献点体系 的项目。所有下游项目（desktop、插件、教程）都以它为锚点，无歧义。

---

## 2. 插件架构与 manifest 格式

### 2.1 Cordis 五个核心观念（docs/cordis-primer.md）

1. **插件 = 实现 Service 的对象**：一个带可选 `inject` 与 `apply(ctx)` 的函数，或 `Service` 子类；由 Cordis 挂载到当前 context。
2. **Context = 服务仓库**：服务占据稳定的 `ctx.<key>`（如 `ctx.tools`、`ctx.llm`、`ctx.sessions`）；其他插件按 key 查找服务，不 import 具体实现。
3. **依赖用 `inject` 声明**：插件点名所需服务，等服务存在才激活——加载顺序由服务需求表达，而非手工 boot 序列。
4. **类型化事件通信**：通过 TypeScript declaration merging 声明事件名；派发模式五选一：`emit`（观察）、`waterfall`（环绕中间件，可改写/短路）、`parallel`、`serial`、`bail`。派发模式是事件公共契约的一部分，用 `@mode` 标注并由代码生成器校验。
5. **注册即可逆 effect**：prompt 段、工具 schema、适配器、监听器都经 `ctx.effect()` / `ctx.on()` 安装，插件卸载时自动回卷（unwind）。

**无特权核心**："There is no privileged core to patch"。模型适配器、工具注册表、会话日志、甚至 Agent Loop 本身都是插件，全部可从配置替换。

### 2.2 组合层：Profile → Bundle → Patch 行

一个运行中的 dsh 是启动时按有序层组合出的插件树：

- **Profile**：Harness home 中的命名组合（`web`、`headless`、`sdk`、`sdk-minimal`、`acp` 为出厂模板），列出它堆叠的 bundles、保存已安装的外部插件、持有用户自己的 `cordis.patch.yml`。
- **Bundle**：Cordis 配置行 + 所挂载代码的分发格式（本质是一个 npm 包）。
- **Patch 层叠顺序**：空列表 → profile 的有序 bundles → profile 的 `cordis.patch.yml` → home patch → `--patch` 覆盖层。patch 按行 `id` 定位，**整体替换**该行 config（不合并），或插入新行。
- `dsh --profile web --dump-config` 可打印实际启动树；任何一行都可被上层 patch 替换。

### 2.3 Manifest 格式（没有独立 plugin.json）

dsh 的插件清单就是 **npm 包自身的 `package.json` + 一个 `dsh` 字段**：

```jsonc
// packages/bundle/base/package.json（节选）
{
  "name": "@deepseek-ai/dsh-base",
  "version": "0.2.3-alpha.4",
  "dsh": {
    "bundle": { "patch": "./cordis.patch.yml" }   // bundle 指向 patch 文件
  }
  // profile 包则用 "dsh": { "profile": { "bundles": [...] } }
}
```

配置行（cordis.patch.yml）格式实例（摘自 dsh-base）：

```yaml
- insert:
    - id: tool-plugin-manager          # 行 id：patch 按它定位/替换
      name: '@deepseek-ai/dsh-plugin-manager/tools'   # 包名(+子路径)
      disabled: true
    - id: plugin-manager
      name: '@deepseek-ai/dsh-plugin-manager'
      disabled: !!js "!ctx.get('profileContext')"     # 支持表达式（按上下文求值）
    - id: session-title
      name: '@deepseek-ai/dsh-session-title-first-prompt-llm'
      config:                          # 整块替换式配置
        targetWords: 5
        maxOutputTokens: 4096
```

要点：行序不携带加载语义（激活由服务可用性驱动）；`disabled`/`config` 支持 `!!js` 表达式；同一 id 后层覆盖前层。

### 2.4 插件安装与分发（packages/boot/plugin-manager）

- 安装源：npm registry spec、Git（**必须 pin 完整 40 位 commit**，可带 `path:` 子目录）、tarball、本地 `link:` 开发目录；统一走 pnpm。
- 安装前可 `inspect(spec)` 预检（不安装只看清单/来源/是否声明 bundle）。
- **依赖构建脚本（build scripts）需单独审批**（`approvedBuilds` 白名单），与运行审批分离。
- 卸载/更新：`updateBundle` 支持 registry 版本升级与 git commit 升级；平台声明（`engines.dsh`、Host platform）在启用前检查。
- 已安装 Host 代码**在进程内运行、位于工作区沙箱之外**（即第三方插件被视为受信代码；见 §5 差异分析）。
- 管理入口：Web 侧栏 Plugins 页、`plugin_manager` 工具（模型可调用，但每个动作要求 `danger-full-access` 或逐次审批）。

### 2.5 插件市场索引（与规格书 index_url 直接对应）

- **Plugin Market 读取"索引格式 1"**：单个 JSON 文件，可由任何静态 host 托管，也可放在 Git 仓库里（`git+https` 索引源）。**没有官方市场**，用户自行配置索引 URL——与规格书"插件发现通过自定义索引源（JSON 索引 URL），MVP 不内置默认市场"几乎逐字吻合。
- 校验器：`@deepseek-ai/dsh-plugin-market-index`（纯库，无 I/O）；格式设计文档：`.agents/notes/implemented/feature/2026-10-02-plugin-market-index-format.md`。
- 索引结构（简化）：

```jsonc
{
  "format": 1,
  "title": { "en": "Example Market", "zh": "示例市场" },
  "description": { "en": "...", "zh": "..." },
  "metadata": {
    "categories": { "productivity": { "title": {...} } },
    "labels": { "official": { "title": {...} } },
    "sortKeys": { "downloads": { "title": {...}, "order": "desc" } }
  },
  "plugins": [{
    "name": "@example/dsh-auto-review",       // npm 包名，索引内唯一
    "title": {...}, "description": {...},
    "icon": "icons/auto-review.svg",          // 相对索引 URL 解析；或 ≤32KiB base64 data URL
    "author": "...", "homepage": "...",
    "repository": { "url": "...", "directory": "auto-review" },  // 仅展示，不决定安装源
    "metadata": { "category": "...", "labels": [...], "keywords": [...],
                  "sortKeys": { "downloads": 12034, "rating": 4.6 } },
    "dist-tags": { "latest": "0.2.0-rc.1" },
    "versions": [{
      "version": "0.2.0-rc.1",
      "publishTimestamp": 1789872000,          // Unix 秒
      "source": { "type": "npm", "registry": "https://..." }
              // 或 { "type": "git", "url": "https://...", "commit": "<40hex>", "path": "packages/foo" }
      ,
      "engines": { "dsh": ">=0.2.0 <0.3.0" }  // 兼容性 = npm semver range
    }]
  }]
}
```

- 查询能力：`MarketQuery` 支持模糊文本、category、labels 全含、排序键、分页（offset/limit≤100）、强制刷新、续页 token。
- 安装目标推导：`marketInstallTarget(name, version)` → npm 用 `name@version`；git 用 `git+<url>.git#<commit>&path:/<path>`。registry 白名单策略防止私有 registry 静默回落到公共 registry 的同名包。
- 设计原则：索引携带列表页所需全部展示元数据（避免逐行回源）；市场自有数据（下载量/评分）作为不透明 sortKeys 发布；客户端必须保留发布者数组顺序，除非用户显式排序。

### 2.6 动态插件（模型运行时写插件，extensions 子系统）

`ctx.dynamicCordisRunner`：模型可通过工具调用 define/run 版本化 Cordis 包，分 **Host 半**与 **Client（浏览器）半**：

- 每次激活走审批（`ApprovalRequestId` 关联）；可"批准未来版本"（Plugin 级授权）。
- Client 代码需经浏览器端 guard 校验后才执行；渲染失败/越权失败有上报回路（`reportRenderFailure` / `reportClientGuardFailure`）。
- 有完整的检查面：`listPlugins` / `inspectPackage`（含源码）/ `inventory` / `snapshot`，供模型与用户审计。
- 这是 dsh 对"不可信代码"的真正隔离手段：**审批 + guard + 会话归属**，而非进程沙箱。

---

## 3. 贡献点清单与接口设计

### 3.1 Seam（接缝）三元组模型

docs/capability-seams.md：**seam = Service Definition（声明接口）+ Service Provider（实现）+ Consumer（使用，常为模型工具）**。一个包可兼任多角色，但只有单角色不构成 seam。加能力 = 同时设计三角色。seam 的威力：换一次 provider 改变整个产品——例如 fs 与 subprocess provider 共享同一"执行世界"，把它们指向远程沙箱，Bash/PTY/LSP 全部跟着走，无需 fork provider。

### 3.2 核心服务与主要贡献点（ctx key 一览）

| ctx key | 职责 | 对应 WitCode 贡献点 |
|---|---|---|
| `ctx.llm` | LLM 适配器注册表 + 消息/流词汇 | model adapter（tool_registry 之外的模型侧） |
| `ctx.tools` | 作用域工具注册表 + 受守卫执行流水线 | **tool_registry** |
| `ctx.sessions` / `ctx.sessionData` / `ctx.sessionPersistence` | 追加式会话日志、数据接缝、持久化接缝（create/open/stat/list/export） | 会话生命周期 |
| `ctx.systemPrompt` | prompt 段 + 工具 schema 组装 | engine profile 的提示词侧 |
| `ctx.agents` | Agent 接口、活跃注册表、initiator scope、`agent/*` 事件 | agent 管理 |
| `ctx.agentLoop` | 默认 driver（实现公共 Agent 契约） | **agent_loop_override** |
| `ctx.approval` | 审批派发服务 + `approval/request` waterfall + 审计对 | **approval_policy** |
| `ctx.sandbox` / `ctx.sandboxPolicy` | 沙箱执行接缝 / 策略解析服务 | **sandbox_backend** |
| `ctx.shell` / `ctx.terminals` / `ctx.subprocess` / `ctx.fs` | shell/终端/子进程/文件系统 provider 接缝 | 执行世界 |
| `ctx.commands` | 人类命令（不经模型回合派发） | 命令面板 |
| `ctx.jobs` / `ctx.webhookRuntime` | 后台作业 / webhook 规则 + provider 适配 | web_endpoint 近似 |
| `ctx.environments` / `ctx.toolEnvironments` | 执行环境（local/ssh）与工具调用宿主选择 | 远程执行 |
| `ctx.credentials` / `ctx.authorization` | 凭证接缝 / 授权流注册表 | 凭据 |
| `ctx.slots` | Web Client 类型化 React slot 注册表 | **ui_panel / 前端视图** |
| `ctx.pluginManager` / `ctx.pluginMarket` / `ctx.pluginRegistryProbe` | 插件/ bundle 管理、市场索引读取、注册表探活 | 插件系统自身 |
| `ctx.settings` / `ctx.configEditor` / `ctx.hmr` | 设置表单、配置编辑、热重载 | 配置 |
| `ctx.sessionProjections` | 会话事件折叠投影（UI/远端读取视图） | 前端数据 |
| `ctx.subagent`（providers）/ `ctx.agentTeam` | 子代理 provider 接缝（in-process fork/spawn 等）/ Agent Teams | 子代理系统 |

### 3.3 事件三域模型（docs/architecture.md "Events"）

1. **Session events**：持久事实，追加进日志并经 `session/event` 广播；需要跨 reload 存活时用。`turn/*`、`step/*`、`system/message`、`user/message`、`assistant/message`、`assistant/attempt`、`tool/*`、`approval/asked|decided` 都是持久事件。
2. **Agent events（`agent/*`）**：携带活跃 Agent 的实时事件——inbox、step、status、request、validation、continuation；用于观察/拦截进行中的工作。
3. **Capability events**：把策略与适配器挂到接缝（`fs/*`、`tools/*`、`telemetry/*`），不 import loop。

**Waterfall（环绕中间件）清单**：`agent/pre-step`、`agent/request`、`llm/stream`、`tools/pre-execute`、`tools/execute`、`tools/post-execute`——监听器必须调 `next()` 委托；`agent/turn-stopping` 是 serial 无 next。`tools/result` 是同步通知（不可变最终结果观察）。`approval/request` 也是 waterfall：返回结果即"占有"决策，或 `next()` 下传。

原则（cordis-primer）："Prefer events for interception and policy; prefer service methods for direct capability calls."

### 3.4 UI 贡献点：Slots 系统（docs/subsystems/slots.md）

- `dsh-client-ui-slots` 定义无 React 的注册表与类型代数；`dsh-client-ui-renderer` 负责渲染。**功能插件经 `ctx.slots.register()` 贡献 UI，永不 import 其他功能插件的组件**。
- 声明即授权：slot key、cardinality、scope、owner props 通过 TS declaration merging 编译期登记；向未声明 slot 注册在激活期失败。
- **Cardinality**：`single`（优先级胜者渲染）/ `list`（按 id+order）/ `keyed`（owner 派发 entryKey）/ `chain`（select 函数选举）/ `hoc`（层叠包裹）。
- **Scope**：`root` / `session-maybe` / `session`。
- 生命周期跟随 Cordis effect：卸载条目即收回贡献并递归坍缩其声明的子 slot；`ctx.slots.inject(key, cb)` 让贡献方响应 owner 的声明生命周期。
- 实例（头部按钮插件）：`export const inject = ['slots']; export function apply(ctx) { ctx.slots.inject('conversation.session.header.actions', () => ctx.slots.register({name, id:'review', order:100}, HeaderAction)) }`
- Chat 内容节点另有 `ConversationNodeDefinition` + keyed renderer 注册路径。
- 样式隔离按包名（`data-plugin` 属性标记内容供应方）。

### 3.5 "新行为放哪"对照表（docs/architecture.md 摘要）

加模型 provider → `ctx.llm` 注册适配器；加模型能力 → `ctx.tools` 注册；换某会话能力集 → agent preset + `isolate` realm；加 shell 执行 → `ctx.shell` backend；加持久终端 → `ctx.terminals` backend + tool-terminal；加人类命令 → `ctx.commands`；拦截请求/工具/回合 → 对应 `agent/*` 或 `tools/*` 事件；加模型可见上下文 → `agent.inject()`；加 UI → 驱动 `ctx.agents` + 从 `session/event` 渲染；加 Web Chat 节点 → ConversationNodeDefinition；加持久会话状态 → 扩展 `SessionEventMap`；新存储后端 → 实现 `SessionPersistence`；把注册限定到单 agent → 用该 agent 的 `agent.ctx`。**没有任何一行需要修改 loop。**

---

## 4. Agent Loop / 审批 / 沙箱的插件化方式

### 4.1 Agent Loop 插件化（packages/core/agent + agent-loop）

- `agent` 包只声明**公共契约**：`Agent` 接口、`AgentRegistry`（`ctx.agents`）、`agent/*` 事件词汇。`agent-loop` 包是**唯一的具体 driver**，经 `ctx.agents.setFactory()` 注册工厂。
- 关键纪律：**扩展插件只依赖 `agent`，从不依赖 `agent-loop`**——loop 因此可换。换 loop = 在 patch 里替换 `agent-loop` 行或提供自己的 factory，产品其余部分不动。
- `Agent` 句柄 API（所有插件/UI/hooks 面向它编程）：
  - `send(message, target, wakeup)` 统一入口；`followup()`（排队普通下一回合）、`steer()`（最近 step 边界注入转向）、`inject()`（不唤醒、下一 pre-step 认领的模型可见上下文）为固定预设别名。
  - `cancel(cause, options)`、`whenIdle()`、`runMaintenance(task)`、`status: 'idle'|'running'`、`agent.ctx`（agent 级作用域注册，卸载即回卷）。
- 创建/所有权：`ctx.agents.create()/resume()` 返回 `AgentHandle{agent, dispose()}`；disposer 是能力（只有持有者可 teardown）；factory provider 卸载会停掉并排空它造的所有活跃句柄。`setup(agentCtx, agent)` 回调在 `session/created` 后、`agent/created` 前完成作用域注册，失败则事务回卷。
- 回合流（turn flow）：`turn/start` → claim 输入 → 快照模型选择/组装 sections → `agent/pre-step`（waterfall：接受/改写/拒绝）→ `step/start` → `agent/request`（已弃用的调整钩子）→ `prepareCall()` 绑定适配器 → 流式 `llm/stream` → `agent/assistant-stream`（start/chunk*/end）→ `tool/call*` → `tools/pre-execute` → `tools/execute` → `tools/post-execute` → `tool/result*` → `step/end` →（欠请求或新输入则下一步）→ `agent/turn-stopping` → `turn/end`。
- **会话日志是唯一真源**："Model-visible means logged"——任何模型可见输入都必须能从日志重建；模型历史由 `deriveMessages()` 从日志投影；fork/resume/转录/遥测/持久化全部派生自持久结算事件。插件改消息内容用"纯消息投影"（`ctx.sessionProjections`）。

### 4.2 审批插件化（packages/interaction/user-approval）

- 服务：`ctx.approval`（`ApprovalService`）。**闭集、fail-closed** 的结果枚举：

```ts
type ApprovalOutcome = 'allowed-once' | 'rejected' | 'cancelled' | 'unavailable'
// 只有 allowed-once 是放行；missing/throwing/不合规 answerer → unavailable（关门）
```

- 请求对象 `ApprovalRequest`：agent、toolName、可选 `callId`（关联已流式呈现的工具调用，**不重复携带参数**）、`reason`（审计文本）、`signal`（abort 即撤回请求 → `cancelled`）。
- **策略先行**：per-session `ApprovalPolicy = 'ask' | 'never'`；`never` 在服务内部、waterfall 派发之前就确定性返回 `rejected`——**即使后来用 `prepend` 注册的 answerer 也绕不过**。有效策略 = 会话日志中最后一条 `approval/policy` 事件（可回放重建），fallback 到服务配置；唯一写路径 `setApprovalPolicy`。
- **Answerer waterfall**：`approval/request` 是 scope-filtered waterfall；UI 通道提供人类 answerer，ACP 自动化桥提供一次性机器决策。第一个返回结果的 answerer 占有唯一决策槽。
- **审计对**：每次 ask 追加 `approval/asked`，得到结果后追加 `approval/decided`（log-only，不进模型转录）；审计 append 失败则请求 reject（绝不返回未记录的决定）。
- 调用方（`ctx.tools`、`dsh-tool-bash` 等）消费闭集结果，除非 `allowed-once` 一律 fail closed。
- 策略变化对模型可见：经 runtime-context 快照 + 切换通告进入模型上下文。

### 4.3 沙箱插件化（packages/sandbox/*）

- **双服务拆分**：`ctx.sandboxPolicy`（策略解析：部署默认 mode、fallback workspace root、会话级目录授权、每次调用的策略段）与 `ctx.sandbox`（执行 provider，抽象接缝）。
- 接缝原语：`await ctx.sandbox.confine(argv, policy, signal) → ConfinedArgv`：

```ts
interface ConfinedArgv {
  argv: string[]                    // 替换调用方要 spawn 的 argv（runner+profile+分隔符+原argv）
  enforcement: 'full' | 'partial'   // 后端实际执行完整度（作为事实报告，老内核/Windows ACL 为 partial）
  denialSignatures: string[]        // 本后端的"拒绝方言" stderr 子串（bwrap=EROFS、Landlock=EACCES、Seatbelt=EPERM）
  runnerFailureRules: RunnerFailureRule[]  // "沙箱本身失败"的结构化证据规则（区别于"沙箱正常但拦了命令"）
}
```

- **策略逐次携带**（per-call，不固化在 provider 上）：`SandboxPolicy { mode, workspaceRoot, additionalWritableRoots?, sessionId? }`；同一时刻不同 consumer 可用不同策略（bash read-only 同时子代理状态目录可写）；获批的提权重试 = 用更宽策略的新调用。
- `SandboxMode = 'read-only' | 'workspace-write' | 'danger-full-access'`；只管文件效果（网络/进程可见性不在词汇表内）。`danger-full-access` 时 consumer 直接 spawn 原 argv，不调 `ctx.sandbox`。
- **禁止静默穿透**：confined 策略下"silent unconfined passthrough is never legal"；无可用后端 → `SandboxUnavailableError` fail closed。
- Provider 实现可换：`dsh-sandbox-local`（Linux bwrap/Landlock、macOS Seatbelt、Windows ACL 受限令牌）、`dsh-sandbox-ssh`（同一策略经远程后端执行，与 SSH fs/subprocess provider 配对）。consumer（bash-sandbox、pwsh-sandbox）只负责 spawn 与结果归因。
- 与审批的协作：工具流水线里 `tools/pre-execute`（hooks/权限/沙箱判定）→ 单调 guards → `ctx.approval` 询问 → `tools/execute` around（超时/重试/指标）→ 工具体 → `fs/write-intent|edit-intent` 门 → projectContent → `tools/post-execute` → finalizeContent → `tools/result` → 记录 `tool/result`。**审批与沙箱都是流水线上的可插拔环节，而不是 loop 的内建逻辑。**

### 4.4 信任模型的实态（重要）

- dsh **没有**"内置→签名→未签名"三级信任分层，也**没有**对第三方插件做进程沙箱：已安装 Host 代码在进程内运行（plugin-manager README 明示 "installed Host code executes in-process outside the workspace sandbox"）。
- 它的风险控制手段是：① 依赖构建脚本单独审批；② 动态（模型编写）插件的激活审批 + Client guard；③ `plugin_manager` 工具动作要求 danger-full-access 或逐次审批；④ SAFETY.md 免责声明（"未经安全审计，不得当作安全/生产就绪"，建议一次性 VM/容器运行）。
- 换句话说：**dsh 的"万物皆插件"是组合学意义上的（可替换、可回卷、可审计），不是安全隔离意义上的。**

---

## 5. 对 WitCode 插件系统（规格书 3.2）的借鉴建议与差异分析

### 5.1 总体结论：对齐是现实的

规格书 3.2 声称的粒度——"模型适配器、工具注册表、Agent Loop、审批策略、沙箱后端、前端视图、Web 服务端全部作为插件"——dsh 已经**在生产级项目中全部实现**（291k stars、多形态产品共用同一插件树）。"核心极小、无特权核心、注册即可逆 effect、行为挂接缝不改 loop"这套微内核主张在 dsh 中是被文档化且被工具链校验的（cordis catalog 生成校验、verify-application-entrypoints、feature→mechanism 对照表）。因此规格书的对齐目标现实可行，且 dsh 提供了大量可直接抄的接口设计。

### 5.2 逐项借鉴建议

| 规格书条目 | dsh 对应物 | 建议 |
|---|---|---|
| 核心极小（会话生命周期/事件总线/插件加载器/贡献点注册表） | Cordis context + session log + loader + slots 注册表 | 直接采纳。事件总线采用 dsh 五派发模式（emit/waterfall/parallel/serial/bail）并把 mode 写进事件契约；会话采用追加式事件日志作唯一真源（"model-visible means logged"），UI/投影/遥测全部从日志派生 |
| 贡献点 tool_registry | `ctx.tools`：作用域注册表 + 三段 waterfall（pre/execute/post）+ 单调 guards + `tools/result` 观察 | 采纳"waterfall 做可重排策略、guard 做不可重排的单调否决"双层设计；工具执行必须走统一流水线（含审批与沙箱环节），注册表只供条目 |
| 贡献点 agent_loop_override | `agent`（契约）与 `agent-loop`（默认 driver）分包；loop 经 `ctx.agents.setFactory()` 注册；扩展只依赖契约包 | **关键结构建议**：核心只放 Agent 接口 + 注册表 + 事件词汇，loop 作为插件注册 factory。这样"自定义 loop 插件"天然存在，且规格书 3.2 的安全约束（插件不能绕过审批/沙箱）可由"流水线在契约层固定、loop 只驱动"来保证 |
| 贡献点 approval_policy | `ctx.approval`：闭集 fail-closed 结果枚举、策略入会话日志（可回放）、answerer waterfall、asked/decided 审计对、策略在派发前强制执行 | 全盘借鉴。特别值得抄：①`ApprovalOutcome` 闭集 + 唯一放行值；②策略是日志中的数据而非代码开关（切换可审计、可回放）；③"服务先于 answerer 执行策略"防 bypass；④审计对 log-only 不进模型上下文 |
| 贡献点 sandbox_backend | `ctx.sandboxPolicy`（策略解析）与 `ctx.sandbox`（confine 接缝）双服务；per-call 策略；`ConfinedArgv` 携带 enforcement 完整度 + 拒绝方言 + runner 失败规则；禁止静默穿透 | 借鉴双服务拆分与 per-call 策略；`ConfinedArgv` 的"执行完整度作为事实报告 + 拒绝方言 per-backend"设计对多平台（WitCode 的 Tauri/Rust 核心）尤其有用。WitCode 的 Rust 核心可实现 confine 型后端（类似 bwrap/Seatbelt 的封装） |
| 贡献点 ui_panel / 前端可替换 | Slots 系统：类型化声明（cardinality × scope）、注册即 effect、跨插件禁止 import 组件、`data-plugin` 样式隔离；ConversationNodeDefinition 做 Chat 节点 | 借鉴 slot 代数（至少 single/list/keyed 三种基数 + root/session 作用域）；前端插件只经 slot 注册，核心不硬编码组件——与规格书 3.1"前端本身必须是可替换插件"一致 |
| 贡献点 web_endpoint / Web 端是插件 | protocol driver 模式：ACP/SDK JSON-RPC/headless 都是把 `ctx.agents` 适配到线上协议的 bundle；Web 端经 Remote API（typert gateway + `@Remote` 方法 + 访问控制 `ctx.remoteAccess`） | Web 服务端 = 一个协议驱动插件，消费 agents/sessions 服务而非拥有会话逻辑——正是规格书 3.3 想要的。建议抄 `@Remote` 装饰器 + 方法级访问控制的 host↔client RPC 模型 |
| plugin.json manifest（{id, version, contributes, permissions, index_url}） | dsh 无独立 manifest：npm package.json + `dsh` 字段（bundle.patch / profile.bundles）+ 配置行 {id, name, disabled, config} | 两种路线取舍见 5.3-a。建议：保留 plugin.json 作**发现/权限/商店元数据**（dsh 的市场索引承担类似角色），但能力接线用代码注册（dsh 式 apply(ctx)），不要试图用声明式 contributes 表达全部能力——dsh 证明了声明式只能覆盖"配置行"层面 |
| JSON 索引源发现、无默认市场 | Plugin Market index format 1（单 JSON、npm/git 双源、engines.dsh 兼容、本地化元数据、sortKeys、无官方市场） | **直接以 dsh 格式 1 为模板**设计 WitCode 索引 schema（可简化：去掉 dist-tags 可留、icon 限制 32KiB、registry 防回落策略都值得保留） |
| 信任分层（内置→签名→未签名，不同沙箱强度） | dsh **没有**此分层；第三方 Host 代码进程内受信运行；控制手段是构建脚本审批、动态插件审批+guard、工具动作审批 | 这是规格书**超出** dsh 的地方，见 5.3-b |
| 未编译代码一律沙箱运行 / 插件不能绕过审批与沙箱 | dsh 对模型动态插件用"审批+guard+会话归属"而非沙箱；对静态第三方插件无沙箱 | 规格书更严格。可行性建议见 5.3-c |
| Engine Profile 整体替换 | dsh 无完全同名概念，但有对应物：profile/bundle/patch 行整体替换、agent preset（含 `isolate` realm）、`approval/policy` 入日志、runtime-context 快照对模型可见 | Profile 切换建议学 dsh：切换动作本身写成会话事件（可审计），生效语义（下一个 user message 前）与规格书 3.4 一致；persona 归 system-prompt 段注册（dsh 原则"Persona belongs to system-prompt sections"） |
| 子代理/伙伴（规格书 3.5/3.6） | `ctx.subagent` provider 接缝（in-process fork/spawn 等多实现）、`agentTeam`（任务板+策略）、inbox/steer/inject 消息语义、`agent/created` 串行语义 | 子代理"进程内子执行上下文 + 独立 query loop"与 dsh subagent provider 完全同构；`send_message` 在"tool batch 结束后的合法轮次边界投递"正对应 dsh inbox 的 step-boundary claim 语义，可直接映射 |

### 5.3 差异与风险分析

**a) Manifest 哲学差异：声明式 vs 命令式。**
dsh 的插件元数据极少（npm 包 + dsh 字段），能力全部在 `apply(ctx)` 里命令式注册；权限不写在 manifest，而是运行时由服务边界与审批把关。规格书的 plugin.json 带 `contributes` 与 `permissions` 字段，是 VS Code 式声明路线。两者可共存：plugin.json 做**静态可检查的元数据**（发现、兼容、权限申报、UI 展示），运行时仍走代码注册。但要注意 dsh 的教训：声明式 contributes 若试图覆盖行为本身，会迅速膨胀成第二套配置语言——dsh 选择让 cordis.patch.yml 只承载"行的启停与配置"，行为归代码。

**b) 信任分层是规格书的增量，dsh 无先例。**
dsh 明确把第三方插件当受信代码（进程内），安全靠审批链与免责。规格书的"签名第三方/未签名社区插件不同沙箱强度"在 dsh 找不到对应实现，需要 WitCode 自建。现实路径：
- MVP 阶段跟随 dsh：插件进程内受信 + 安装时审批（构建脚本/入口）+ 动态能力审批；把"签名"作为索引层字段（市场可标注 official/verified，dsh 的 labels 机制可承载）而非安全机制。
- 后续阶段再做真隔离：未签名社区插件放独立进程（Rust 核心天然适合做 host，插件经 IPC 贡献能力），或 WASM 化贡献点接口。规格书 3.2"未编译进应用的代码一律在沙箱中运行"若指"配置/声明类代码"，dsh 的 `!!js` 表达式 + loader 求值边界是反例（表达式在宿主进程求值）——WitCode 若坚持此条，需明确"哪些代码算未编译代码"。
- 无论哪阶段，规格书的安全底线（插件不能绕过审批与沙箱触碰 fs/shell）在 dsh 中是靠**架构**保证的：审批与沙箱是流水线上的固定环节（tools/pre-execute → guards → approval → tools/execute），loop 与工具插件都在这条流水线之内；WitCode 应同样把"执行流水线"放在核心，插件只能挂瀑布环节，不能另开通道。

**c) dsh 的工程纪律值得照抄（与插件系统同等重要）。**
- 文档生成校验链：cordis API catalog、config catalog、capability graph 全部由脚本从源码生成并 CI 校验（verify-cordis-catalog）——贡献点接口文档不会漂移。
- 每个包 README 有固定结构（Summary / Use this package / Understand the implementation / Model Experience / Known Limitations / Failure behavior），且"Model Experience"（插件对模型上下文/KV cache 的影响）是强制栏目——对多 Agent token 成本治理（规格书 3.7）是现成范式。
- 决策记录制度：`.agents/notes/implemented/` 下每个架构决策有编号文档并被代码注释引用。
- 入口白名单校验（verify-application-entrypoints）防止绕过 profile 启动路径——对应 WitCode 应防止插件绕过 Tauri command 边界直连核心。

**d) 规模警示。**
dsh 是 ~90 个包的 monorepo、developer preview、明示破坏性变更。WitCode MVP 不必复制其包粒度；建议先落 6 个核心接缝（llm / tools / agent+loop / approval / sandbox / slots）+ 事件三域模型，其余接缝按需从 dsh 对应包"抄接口"。

### 5.4 关键来源清单

- 仓库根：https://github.com/deepseek-ai/deepseek-harness （README.md、SAFETY.md、CONTRIBUTING.md）
- 架构：docs/architecture.md、docs/capability-seams.md、docs/cordis-primer.md、docs/agent-lifecycle.md、docs/tool-execution-pipeline.md、docs/event-producer-consumer.md
- 子系统：docs/subsystems/{core,approval,sandbox,tools,session,slots,boot,extensions,web-client,subagent,agent-team,conversation}.md
- 插件管理/市场：packages/boot/plugin-manager/README.md、packages/boot/plugin-market/README.md、packages/util/plugin-market-index/README.md、.agents/notes/implemented/feature/2026-10-02-plugin-market-index-format.md
- 组合实例：packages/bundle/base/{package.json,cordis.patch.yml}、docs/cookbook/extension-cookbook.md
- 上游框架：https://github.com/cordiverse/cordis ；论文 arXiv:2608.25512
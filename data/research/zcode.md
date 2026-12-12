# ZCode 源码调研笔记（为 WitCode 提取架构模式）

调研日期：2026-12-06。
**开源仓库**：https://github.com/zai-org/ZCode （Z.ai 官方 Agent Harness，已 shallow clone 到 `C:\Data\work\agent\WitCode\tmp\zcode\ZCode\`，约 1.9 万文件，pnpm monorepo）。
调研方式：只读源码与文档，未执行仓库内任何代码。文末附本机安装态勘察的补充发现。

---

## 1. 发现的文件/目录布局

### 1.1 仓库顶层

```
ZCode/
├─ apps/zcode-cli/          # CLI 内核，自带一个子 monorepo（核心调研对象）
│  └─ packages/
│     ├─ core/              # Agent 核心：agent/ permission/ tool/ runtime/ subagent/
│     │                     #   skills/ mcp/ memory/ hooks/ context/ compact/ workflow/
│     ├─ contracts/         # 跨包契约类型（PluginManifest、session.port、model 等）
│     ├─ adapters/          # 实现适配：config/ plugins/ skills/ commands/ storage/ mcp/ mailbox/
│     ├─ bootstrap/         # 装配层：create-app、官方插件 seed、runtime-subagents
│     ├─ tui/               # 终端 UI
│     └─ *-plugin/          # 内置插件源码（browser-use、documents、pdf、superpowers 等 20+）
├─ packages/                # 桌面/Web 侧 monorepo 包
│  ├─ shared/               # 跨进程 schema（extension-host/、plugin-types、subagent-profile、zcode-protocol-v4）
│  ├─ rpc/ services/ client/ ui/ desktop/ web/   # 分层：契约→服务→代理→UI→平台壳
│  ├─ plugin-api/           # 发布给插件作者的纯类型包 @zcode-dev/plugin-api
│  └─ session-control/ server/ provider/ ...
├─ docs/                    # 设计文档海洋：architecture/、plugins/（extension-host.md 1722 行）、adr/
├─ specs/ scripts/ config/
├─ DESIGN.md                # 设计系统（UI token 规范；仅 Extension slots 一节与插件相关）
├─ CONTEXT.md               # 插件商店领域词汇表（术语唯一裁决来源）
├─ UI_PLUGIN.md             # UI 插件（MCP App）说明
└─ architecture-policy.yaml # 模块治理：managed 模块登记与依赖方向
```

### 1.2 关键源码落点（本次调研实际读过的）

| 主题 | 文件 |
|---|---|
| 插件清单契约 | `apps/zcode-cli/packages/contracts/src/plugins/index.ts` |
| 清单解析/发现 | `apps/zcode-cli/packages/adapters/src/plugins/`（index.ts、discovery/、marketplace.ts、mcp.ts） |
| 扩展进程协议 | `packages/shared/src/extension-host/`（manifest.ts、grants.ts、manifestSlots.ts、capabilities.ts） |
| 扩展进程设计 | `docs/plugins/extension-host.md`（P1–P4 已实现，含授权/审计/插槽全设计） |
| 子代理 Profile | `packages/shared/src/subagent-profile.ts`、`subagent-profile-parser.ts`、`subagents-types.ts` |
| 子代理运行时 | `apps/zcode-cli/packages/core/src/subagent/`（runner、profile、tool-policy、message-steering、definitions） |
| 工具注册表 | `apps/zcode-cli/packages/core/src/tool/registry.ts`、`tool/types.ts` |
| 权限 | `apps/zcode-cli/packages/core/src/permission/`（service.ts、broker.ts、rule-matching.ts、plan-mode-policy.ts） |
| 回合状态机 | `apps/zcode-cli/packages/core/src/agent/turn-machine.ts`、`turn-state.ts` |
| 系统提示词组装 | `apps/zcode-cli/packages/core/src/context/builder.ts` + `context/sections/` |
| 会话存储 | `apps/zcode-cli/packages/adapters/src/storage/session-data-files/`、`session-store/` |
| 配置分层 | `apps/zcode-cli/packages/adapters/src/config/config-factory.ts` |
| 进程/数据流总览 | `docs/architecture/zcode-code-architecture-overview.md`、`message-flow.md` |

### 1.3 总体进程模型（docs/architecture/zcode-code-architecture-overview.md）

```
Electron App
├─ Main Process        # 只管窗口/进程调度/日志，不持业务状态
└─ Workspace Window（每窗口一组）
   ├─ Renderer         # 只读 projection，经 service/protocol 边界发意图
   ├─ Window Host      # 每窗口唯一 PID：本地服务 + 远程连接注册表 + 投影
   │   └─ 按 workspaceKey ──stdio──► zcode-cli（每 workspace 最多一个）
   │                                # CLI 持有会话权威状态（reducer、queue、
   │                                #   permission、tool、模型运行态）
   └─ 扩展进程          # 全 App 唯一，所有插件扩展同进程运行
```

会话数据流：`UI command → Host transport → CLI command inbox → core events → ProductProjection → snapshot/delta → UI store`。桌面 continuous、手机 replayable 两种交付 profile，UI 永不维护第二份权威会话。

重要恒等式分离：`workspaceKey`（身份/隔离/持久化）≠ `workspacePath`（文件执行 cwd）。远程（SSH/WSL/Docker）必须传 workspaceIdentity；连接复用不等于身份合并。

---

## 2. 插件与扩展机制

### 2.1 双层清单：组件清单 + 版本化 extension 键

**组件清单** `plugin.json`（`contracts/src/plugins/index.ts` 的 `PluginManifest`）：

```ts
interface PluginManifest {
  name: string; version?: string; description?: string;
  author?; homepage?; repository?; license?; keywords?;
  // —— 贡献点全部是"资源声明"，多为 unknown 由 adapters 细解析 ——
  agents?; channels?; commands?; hooks?; lspServers?; mcpServers?;
  outputStyles?; settings?; skills?;
  ui?;                    // ui.surfaces[]：面板入口（MCP App 页面，ui:// URI）
  userConfig?;            // 类型化用户配置选项（含 sensitive 标记）
  dependencies?;
}
```

- 组件类型枚举：`"agent" | "command" | "skill" | "hook" | "mcp" | "lsp"`（+ ui surfaces）。
- **前向兼容策略**：CLI 解析清单时用 `{...parsed}` 展开，未知顶层键原样保留不报错——新增贡献点类型不破坏旧宿主。
- `ui.surfaces` 条目解析为 `{id, title(可 i18n), icon, server(命名空间化 MCP 名 plugin:<name>:<server>), resourceUri(ui://…), availability: "session"}`。
- `userConfig` 走 zod schema（`zcodePluginUserConfigOptionSchema`，strip 敏感字段），普通值存 `config.json` 的 `plugins.options`，敏感值存私有文件。
- **项目目录插件信任**：`plugins.dirs` 声明的工作区插件有 `workspaceTrust: {state: "pending"|"trusted", pluginRoot, declarationDigest}`——pending 时强制停用、不解析任何组件；trusted 表示用户域记录命中当前声明摘要。这是"未签名社区插件"信任分层的现成实现。

### 2.2 扩展（Extension）：清单 `extension` 键 + 顶层 `slots`

`docs/plugins/extension-host.md`（1722 行，P1–P4 已实现）定义了带运行时代码的插件：

```jsonc
{
  "name": "...",
  "extension": {
    "engines": { "zcode": "^1.4.0" },     // 扩展 API 版本（非 App 版本），主版本必须一致
    "main": "./dist/extension.js",        // 相对路径，禁止 ../ 跳出插件根
    "activationEvents": ["onAvailable" | "onCommand:<id>" | "onView:<id>"],
    "grants": ["sessions.read" | "sessions.write" | "sessions.fullAccess" | "notifications"],
    "protocols": { "sessions": 1, "rows": 4 },   // 读取会话投影的协议版本
    "contributes": { "commands": [{id, title}], "views": [{id, title, icon}] }
  },
  "slots": {                               // UI 插槽条目在清单顶层，不在 extension 里
    "composer.status": [{ id, icon, target: { command } }],
    "sidePane.launcher": [{ id, target: { view } }]
  }
}
```

关键设计（`packages/shared/src/extension-host/manifest.ts`）：
- **两步校验**：先只读 `engines.zcode`——缺失/格式错判 `invalid`，版本不兼容判 `incompatible`（不再看其余字段）；兼容后再按 strict object 全量校验，未知字段报字段路径。"新插件装旧宿主"得到的是版本不兼容而非清单非法。
- 激活事件自动推导：每个声明的 command/view 隐含 `onCommand:`/`onView:` 激活。
- id 规则：`^[a-z0-9._-]{1,64}$`，全局 id = `<pluginId>/<id>`；title 支持字符串或 locale 映射；icon 只渲染 Lucide 白名单。
- **插槽目录 `EXTENSION_SLOTS` 唯一定义**（协议包内）：每个插槽声明接受的 target 种类、作用域、每插件上限；已实现 `composer.status`、`sidePane.launcher`、`nav.primary`、`file.viewer`、`composer.mention`。壳层组件拥有全部样式，插件只提供数据（text/tooltip/visible），**不接受插件的 HTML/SVG/CSS**。
- 静态声明（插槽条目、命令、视图、清单状态）由 Window Host 校验并持静态表；动态值由扩展进程推送。两者用 `gen`（进程代际）/`rev`（修订号）的"快照整份替换 + 增量合入"协议同步，禁止轮询。

### 2.3 能力表：插件访问 App 的唯一边界

`ExtensionContext` 的全部能力来自能力表 `EXTENSION_CAPABILITIES`（协议包唯一定义），每行：

```ts
interface CapabilityDef {
  id: string;                    // "<命名空间>.<名字>"，如 context.get
  kind: "call" | "subscribe";
  input: ZodType; output: ZodType;
  backend: "service" | "pump" | "renderer";  // 调现有服务 / 数据泵 / 请 Renderer 执行
  grant: "none" | ExtensionGrant;            // 需要的授权档位
  protocol?: "sessions" | "rows";
}
```

- 跨进程频道只有两个通用入口 `call` / `subscribe`，**不为单个能力加方法**——加方法就绕过了查表、校验、授权、审计。
- 能力网关固定流水线：查表 → zod 校验入参 → 查授权 → 写审计 → 分派。handler 表用 `satisfies CapabilityHandlerMap` 钉死，少写一个编译失败。
- 新增能力只改两处：表加一行 + 网关加一个 handler；插件侧 `ctx` 类型自动推导。
- **明确的信任立场（§7.3）**：所有扩展同进程运行，按插件的授权与审计"用于归因和防误用，不防恶意插件"；真正的边界是能力表 + 用户授权。授权对话框原文向用户写明这一后果。→ WitCode 若做进程级隔离，这是可以超越 ZCode 的点，但 ZCode 的"边界=表+授权+审计"框架值得照搬。

### 2.4 授权（grants）生命周期

`packages/shared/src/extension-host/grants.ts` + extension-host.md §17.7：
- 档位是链：`sessions.fullAccess ⊇ sessions.write ⊇ sessions.read`；`notifications` 独立。
- 授权记录 `~/.zcode/v2/extensions/grants.json`（0600 原子私有写、串行）：`{version, plugins: {<pluginId>: {grants, consentedVersion, consentedAt, consentRevision?}}}`；无记录即拒绝。卸载删记录，禁用不删。
- **consentRevision**：会话档位"含义"的版本号。档位语义变宽（如 write 档新增"可回答审批"能力）时，旧同意记录低于当前 revision → 回到待授权重新确认；read/notifications 含义没变则不打扰用户。
- 插件更新：声明未超出已授予 → 不再询问；变多 → needs-consent；变少 → 自动收窄，在途调用中止。
- **激活确认**：安装后、激活前，若已有别的扩展持有会话权限，新扩展记 `pending`（不激活、静态表标记），用户确认或拒绝（`declined`，禁再启用可激活）；插件的 MCP/技能不受影响照常可用。
- 审计：`~/.zcode/v2/extensions/audit/<日期>.jsonl`，写操作每次一行（capability、grant、requestId、target、outcome、promptChars、durationMs），**不写提示词/正文/路径/错误原文**，保留 30 天；插件详情页展示"最近操作"。

### 2.5 市场与分发

- 三类市场源：官方 CDN（zip + sha256 校验）、GitHub repo、本地目录；内置插件随包分发、启动时播种进官方市场，被卸载后进入 `suppressedBuiltins`（可恢复内置，重启不自动重播种）。
- **Store Listing 与 Plugin Manifest 职责分离**（CONTEXT.md 词汇表裁决）：目录条目携带展示元数据（displayName_i18n、icon、category、examplePrompts、publisherType: official/community），清单携带功能定义。
- 已安装插件支持"孤立"状态：来源市场被删除后仍可用/可配置/可卸载，来源重加后恢复目录关联。
- 类型包 `@zcode-dev/plugin-api`：纯类型（`export type` only），版本号 = `EXTENSION_API_VERSION`，发布冻结；宿主按 `engines.zcode` 范围加载。
- Agent 主动发现插件（docs/plugins/agent-plugin-discovery.md）：`SearchPlugins`/`SuggestPluginInstall` 为 deferred 工具，BM25 检索官方目录，推荐卡片必须用户确认，安装后由 CLI 生命周期控制器做"安全重载"（等工具结果持久化、轮次收尾、无已接受队列后才 restart 同一 session）——"安装、会话重载、插件可用是三个独立事实"。

---

## 3. 工具声明与审批/权限模式

### 3.1 工具注册与声明

`core/src/tool/registry.ts`：`ToolRegistry` 接口 register/unregister/get/list/getMetadata/`toContracts()`；支持别名但 canonical 名始终优先（别名遮蔽会告警并清理）。工具说明由 model request 的 `tools` 字段承载，**不镜像进 system prompt**（builder.ts 中 `setToolRegistry` 已是空操作兼容入口）。

工具元数据（`tool/types.ts` + contracts）每个工具声明：

```ts
{
  sideEffectScope: ModelToolSideEffectScope,  // none|workspace|git|network|system|session|userInteraction
  riskLevel: RiskLevel,                       // low|medium|high|critical
  readOnly?, destructive?, alwaysAsk?,        // alwaysAsk = 不可被规则/hook 抹掉的确认
  allowedInPlanMode?, requiresUserInteraction?,
  permissionCapabilityGroup?, permission?: ToolPermissionSpec,
  resolvePermissionRulePolicy?                // 按调用现场动态解析规则策略
}
```

注意：`ModelToolSideEffectScope` 与 WitCode 规格书的 `SideEffectDeclaration.resource_types`（session/workspace/git/network/system）几乎同构，只多一个 `userInteraction`——可直接采纳。

### 3.2 权限判定

`core/src/permission/service.ts`（812 行）：
- 输入 `PermissionContext {toolName, input, riskLevel, mode: CollaborationMode, planEnabled, prePlanMode, workingDirectory}`。
- `CollaborationMode = "plan" | "build" | "edit" | "yolo" | "guarded" | "auto"`（会话协作模式）；子代理另有 `AgentPermissionMode = acceptEdits|auto|bypassPermissions|default|dontAsk|plan`。
- 输出 `PermissionDecisionResult`：`decision: allow|ask|deny`、`ruleId`、`escalated`、`modifiedInput`（可在批准时改写入参）、`optionsPolicy`（询问选项策略，可覆盖工具声明）、`alwaysAsk`（结构化标记：该 ask 来自工具声明而非规则推导，下游 PreToolUse hook 的 allow 覆盖**不能抹掉**它——靠结构化标记而不是匹配 ruleId 字符串）。
- 规则体系：会话级 allow 规则（"Always allow in this session"）+ 用户审批规则（rule-matching.ts）+ plan-mode 策略 + workflow 草稿路径特例（免确认仅限工作目录内）。
- 工作区 hook 信任：`workspace-hook-trust-store.ts` 绑定入口脚本内容摘要，配置文件 hooks 默认禁用。

### 3.3 审批协调（Broker）

`permission/broker.ts`：
- `ManualPermissionBroker`：pending map（requestId 键）、resolve/reject/relist、超时（PermissionTimeout 错误）、AbortSignal 取消；`onRequest` 回调把请求推给 UI。
- `DenyPermissionBroker`：**fail-closed**——没有审批客户端时 guarded 模式抛配置错误，其他模式返回 deny。拒绝文案专门写成"已请求、未授予"（而不是"没有配置审批客户端"），注释明原因：后者模型会当成环境故障反复重试。→ 对 WitCode 审批 UX 是可直接借鉴的细节。

### 3.4 子代理的权限收紧（硬约束样板）

`subagent-profile-parser.ts` 注释明说的两条不变量：
- **项目级** subagent markdown 属仓库输入，frontmatter 里的 `permissionMode` 若为 bypass/yolo 等提权值，解析时直接剥离（`source === "project"` → undefined）。
- **插件** profile 以 source: "user" 解析但不剥离，loader 标记 `permissionModeRestrictOnly`；派生子会话时 core 只取"比父会话更严格"的模式。且 `permissionModeRestrictOnly` 不进跨进程 strict schema——被跨边界发送会直接被拒。
→ 这正是 WitCode 规格书 §3.2"插件不能绕过审批与沙箱"的可实现形态：声明可以宽，执行取严，且收紧标记本身受协议保护。

### 3.5 工具曝光控制

- **deferred 工具 + ToolSearch**：大工具集默认只公告名字，模型按需检索加载完整 schema（插件发现工具即如此）；设置开关在"可信 Host 输入边界"控制工具是否进入候选集，"不靠提示词劝模型遵守"。
- 子代理工具过滤：`subagent/tool-policy.ts` 按父会话 allowlist 过滤子代理工具；MCP 访问单独解析（可借用父会话 MCP，需校验具体工具名/服务器选择器合法性）。

---

## 4. Agent Loop 与系统提示词组织

### 4.1 回合状态机（Agent Loop 骨架）

`core/src/agent/turn-machine.ts` + `turn-state.ts`：显式相位 + 合法迁移表（`canTransitionTo`）：

```
idle → processing_input → awaiting_model_response → streaming
     → scheduling_tools → executing_tools → aggregating_results
     → (awaiting_permission ⇄ 决议) → completing → error/terminal
```

- 方法即事件：`startModelRequest / receiveModelResponse / addStreamingContent / scheduleTools / completeTool / requestPermission / resolvePermission / aggregateResults / complete / fail`。
- **`queuePendingInput` / `drainPendingInputs`**：回合执行中到达的用户输入进 pending 队列，在合法边界排出——与 WitCode §3.6"消息在 tool batch 结束后的合法轮次边界投递"完全同型。
- 权限等待是回合的一等相位（awaiting_permission），不是工具执行的旁路。

### 4.2 系统提示词分段（ContextBuilder）

`core/src/context/builder.ts`（356 行）——WitCode `system_prompt_segments` 的直接参照：

每个 section 是 `{name, source, injectionTarget: "system"|"meta_user", cacheHint: "stable"|"dynamic", content, chars, tokens, preview}`。组装顺序：

1. **cli_prefix**（产品前缀，独立 system 消息）；
2. **稳定体**（三选一，互斥且"大声失败"）：默认 identity 段 / `customSystemPrompt` 原样替换 / `workflowActor` 身份段——注释明说 custom prompt 与 workflowActor 同现只可能是接线错误，直接 throw 而不是默默二选一；
3. **动态 system 段**：desktop 上下文、动态行为、session guidance（含可用工具名/技能数）、memory、环境、context 管理、收尾工作、memory notes、token 预算、git 上下文；
4. **meta_user 附件**：工作区指令（AGENTS.md 类）、项目记忆索引、当前日期——以"运行时公告"身份走 user 侧附件，不进 system。

发射形态：最多三条 system 消息（cli prefix；stable body 带 `cacheControl: ephemeral`；dynamic block 带统一左边界 + cacheControl），加 meta_user 附件。**custom prompt 的语义 = 替换稳定体 + 跳过全部动态 system 段**（但环境公告照发）——这就是"换脑子"的现成实现：Profile 切换只需换 stable body 并决定动态段开关。

- `addSection()` 是对外扩展点（插件/上层可注入自定义段）。
- 技能列表不在此渲染：由 runtime 的 live catalog 收集器按实时目录**增量**追加（避免会话开始时冻结一份过期全量）。
- 每段计 chars/tokens，总量进 context 预算与用量快照（`buildContextUsageSnapshot`，扩展可订阅 `context.get`）。

### 4.3 子代理系统

- 内置 profile：`general-purpose`（默认）与 `Explore`（只读检索型，代码内构造 profile：固定工具白名单 Bash/Glob/Grep/Read/WebFetch/WebSearch/TodoWrite、描述里写明适用/不适用边界与搜索广度参数）。
- **AgentProfile**（`shared/subagent-profile.ts`）——事实上就是 ZCode 版"Engine Profile"：

```ts
{ name, description, source: "built-in"|"project"|"user",
  systemPrompt, modelSelection?, color?, background?,
  permissionMode?, memory?: "user"|"project"|"local",
  maxTurns?, tools?, disallowedTools?, skills?, mcpServers?,
  injectAgentsMd?, path? }
```

  从 markdown frontmatter 解析（项目级落点 `<project>/.zcode/agents/*.md`，另有用户级与插件来源 `pluginId`）；解析失败产出结构化 diagnostics（code/message/path）而不是崩溃。
- 运行时（`core/src/subagent/runner.ts` 等）：子代理是独立 runtime 实例，有自己的 context builder、工具策略、MCP 解析、持久记忆选项；输出根默认 `tmpdir/zcode-agents`。
- **消息投递**（`message-steering.ts`）：向运行中的子代理发消息走 `steerTurn`，有显式拒绝原因枚举（no_active_turn / expected_turn_mismatch / turn_not_steerable / empty_input…）；只投递 message 本体，UI 预览用 summary 不混入正文（注释记录了曾把 summary 拼进正文的 bug）。另有 mailbox 适配器与 runtime-task registry 支撑后台/可 join 的子代理（docs/agent-background-subagent-join.md）。
- 父事件回传：`emitParentEvent`、子会话 ready 通知、模型工厂可继承父会话或按 profile 覆盖。

---

## 5. 会话模型与配置组织

### 5.1 会话存储（三轨）

`adapters/src/storage/session-data-files/`：CLI 存储根下——
- 每会话四个目录：`artifacts/<sid>/`、`exec/<sid>/`、`agents/<sid>/`、`sessions/<sid>/`（sid 必须是安全文件名单段，正则校验）；
- 模型 IO 轨迹：`debug/model-io-<sid>.jsonl`、`rollout/model-io-<sid>.jsonl`（append-only 审计/重放流）；
- 项目记忆：`memories/projects/<slug>-<hash>/memory/`；
- 全局索引：`~/.zcode/cli/db/db.sqlite`（WAL）。
→ "文件系统承载大对象 + SQLite 承载查询 + jsonl 承载审计流"三轨制。

### 5.2 配置分层

`adapters/src/config/config-factory.ts` 优先级（低→高）：

```
系统默认 → 用户配置(~/.zcode/cli/config.json)
        → 项目配置(仓库根到 cwd 逐层 + 显式 projectConfigPath)
        → 环境变量(ZCODE_*) → CLI 覆盖参数
```

- 独立适配器：file / project / env / plugin-secrets（敏感 userConfig 私有文件）；config-merger 合并；hook 配置带来源标记与脚本信任状态。
- 插件配置面：`PluginConfig {dirs, enabled, enabledPlugins, extraKnownMarketplaces, options, suppressedBuiltins}`；用户级与工作区级启用分离（工作区启用不激活扩展代码、不触发确认）。
- 桌面端另有一层 `~/.zcode/v2/`（extensions/grants.json、audit/、bot-config 等），与 CLI 配置分域。

### 5.3 协议与投影

- V4 协议（`packages/shared/src/zcode-protocol-v4/`）：conversation rows、context composition、generation metrics、input intent（含来源标记 `{kind:"extension", pluginId}`——插件发起的操作全程标源）。
- 新增协议先改 shared schema，再同步 CLI、Host transport 与多端消费者；CLI 用 capability 声明（如 `extensionInputSource: true`），App 读取后不支持则报 unavailable，**不退化成不标**。

---

## 6. 对 WitCode 的借鉴建议（对应规格书章节）

1. **§2/§3.4 Engine Profile ←→ AgentProfile + ContextBuilder 分段模型**。
   ZCode 已验证的 Profile 字段集可直接扩进 WitCode 的 `EngineProfile`：`tools/disallowedTools`（白名单+黑名单双通道）、`skills`、`mcpServers`、`maxTurns`、`memory` 作用域、`modelSelection`、`permissionMode`、`source`（built-in/project/user/plugin 四级）+ 解析 diagnostics。系统提示词按 `{source, injectionTarget: system|meta_user, cacheHint: stable|dynamic, chars, tokens}` 组织段落实体；Profile 切换语义照抄 ZCode：**替换 stable body + 跳过动态段 + 环境公告照发**，互斥身份路径（自定义 prompt vs 内置 identity vs 特殊 actor）同现时 throw 而非静默取舍；每段 token 计量直接服务 §3.7 的预算护栏。

2. **§3.2 插件系统 ←→ 双层清单 + 能力表边界 + 授权链**。
   清单分两层：组件层（路径声明、未知键容忍以保前向兼容）+ `extension` 层（engines 版本范围、两步校验区分 invalid/incompatible、activationEvents 自动推导）。插件访问宿主一律走能力表（每行 zod 入参/出参 + backend 类别 + grant 档位），跨进程只留 `call`/`subscribe` 两个通用入口，网关固定"查表→校验→授权→审计→分派"流水线。授权用档位链（read⊂write⊂fullAccess）+ `consentRevision`（语义变宽才重新确认）+ 激活 pending/declined 流程 + 无内容审计 jsonl。WitCode 的三档信任分层可落在：工作区目录插件 pending/trusted（declarationDigest）→ 签名插件 grants → 社区插件沙箱强度，且照抄 ZCode 的诚实声明——同进程扩展间授权"用于归因防误用，不防恶意"，真正的隔离靠 WitCode 自己的沙箱后端贡献点。

3. **§3.6 子代理 ←→ TurnMachine + steerTurn + 权限收紧不变量**。
   消息投递照抄 ZCode：pending 队列在合法回合边界 drain（`queuePendingInput/drainPendingInputs`），运行中子代理收消息走 steer 并返回**结构化拒绝原因**（no_active_turn/turn_not_steerable/…）作为 `send_message` 的 ack；副作用范围枚举直接采用 `none|workspace|git|network|system|session|userInteraction`（比规格书多 userInteraction 一档）；权限收紧做成硬不变量：项目级 profile 剥离提权字段、插件 profile 标记 restrict-only、子代理实际模式 = 父会话与声明中更严者，且收紧标记不进跨进程 strict schema。

4. **§3.1/工具与审批 ←→ 风险元数据 + fail-closed broker + deferred 工具**。
   每个工具声明 `riskLevel + sideEffectScope + readOnly/destructive/alwaysAsk`；审批决策返回结构化 `alwaysAsk` 标记，使 hook/插件的 allow 覆盖无法抹掉不可豁免确认（靠标记不靠字符串匹配）；无审批客户端时 fail-closed，且拒绝文案对模型写成"已请求未授予"避免误导性重试；大工具集（尤其每 Profile 不同 tool_declarations）用 deferred 加载 + 按需取 schema，工具开关在可信输入边界控制而非提示词劝阻。

5. **§3.1/§3.3 客户端与 Web ←→ 权威状态归内核 + 身份/执行分离 + 模块治理**。
   会话权威状态只放 Rust 核心（对应 ZCode 的 CLI），前端与 Web 端都是只读 projection（snapshot/delta + gen/rev，禁止第二份权威状态）；`workspaceKey`（身份/隔离）与 `workspacePath`（执行位置）分离正是 Web 端"标注命令实际执行位置 + 运行时强制隔离"所需的模型；扩展/插件调用只经唯一能力网关，业务模块不出现插件分支。工程治理上可借鉴其 `architecture-policy.yaml` + 每模块 CONTRACT.md/contract.ts/contract.example.ts/module.ts 四件套与"禁止模式表"（把架构红线写成可检查清单），以及 docs 里"现状文档覆盖历史方案、词汇表做术语唯一裁决"（CONTEXT.md）的文档纪律。

---

## 附：本机安装态勘察补充（第一轮调研保留项）

与源码互相印证的安装态事实（详见本轮早先勘察，目录仍有效）：
- 插件安装缓存 `~\.zcode\cli\plugins\cache\<market>\<plugin>\<version>\` 按版本并列；`.zcode-plugin-seed.json` 记录 sha256 与来源（对应源码的官方 CDN zip+sha256 分发）。
- `installed_plugins.json`（登记）与 `config.json` 的 `plugins.enabledPlugins`（启用）分离；`known_marketplaces.json` 支持 url/github/directory 三种源。
- 实际清单字段与源码一致：`skills/commands` 指目录、`mcpServers` 内联（变量注入 `${ZCODE_PLUGIN_ROOT}`、`${user_config.*}`）、`hooks/hooks.json`、`userConfig` schema、`ui`/`extension`/`slots` 为演进中字段。
- 会话落盘印证 §5.1：`cli\agents\sess_*\agent_*\`、`cli\rollout\model-io-sess_*.jsonl`（子代理文件内嵌 `subagent` 标记）、`cli\db\db.sqlite`。
- SKILL.md frontmatter 实测：`name` + 长 `description`（触发语义 + 排除条件）+ 可选 `when_to_use`；正文分层（主文件薄、patterns/examples/references 按需加载）。
- 诊断技能文档证实：配置文件 hooks 默认禁用需显式 `enabled: true`；插件 hook 随插件启用自动激活；ZCode 当前对插件 hook 不做来源分级信任（WitCode 信任分层的改进空间）。
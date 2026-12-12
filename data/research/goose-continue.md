# Goose 与 Continue 源码调研

> 对应 SPEC-v2 §3.3（插件/MCP）、§5（Engine Profile）、§6（审批契约）、§8（子代理）。
> 源码快照（只读克隆，未执行其中任何代码/构建）：
> - Goose `block/goose` HEAD `fa09753f35bfbfc42686c79b2f7e59268ceb9e56`（2026-12-04，v1.62.0）
> - Continue `continuedev/continue` HEAD `5522c6f44ca0ac3528b37244818fbfa39b5af470`（2026-07-20）
> 路径均相对各仓库根目录。

---

## 1. Goose

### 1.1 Recipes YAML：参数化任务模板与 subrecipes

**文件格式与字段**（`crates/goose/src/recipe/mod.rs`）

- 必填：`title`、`description`；`prompt` 与 `instructions` 至少一个。
- 可选：`version`（默认 1.0.0）、`extensions[]`、`settings{goose_provider, goose_model, temperature, max_turns}`、`parameters[]`、`activities[]`、`author`、`response{json_schema}`、`sub_recipes[]`、`retry`。
- 读取时自动做两件事（`Recipe::from_content`，mod.rs:324-347）：
  - 有 `builtin developer` 但没有 `analyze` → 自动注入 analyze 扩展；
  - 有 `sub_recipes` → 自动注入 `summon` 平台扩展（`delegate`/`load` 工具来源）。
- 兼容嵌套 `recipe:` 包裹的 YAML（mod.rs:330-342）。

**参数化模板**（`crates/goose/src/recipe/template_recipe.rs`，`documentation/docs/guides/recipes/recipe-reference.md`）

- Jinja/minijinja 语法 `{{ param }}`，渲染时 `UndefinedBehavior::Strict`：缺参数直接失败，不静默留空。
- 参数定义：`key / input_type(string|number|boolean|date|file|select) / requirement(required|optional|user_prompt) / description / default / options`。
- 安全规则：
  - `optional` 必须有 default；`required` 不得有 default；
  - `file` 类型读取文件内容替换占位符，且**禁止 default**（防止顺带导入敏感文件）；
  - `select` 必须有 `options`。
- 模板 loader 做路径穿越防护：拒绝 `..`、绝对路径、盘符，canonicalize 后必须仍在 recipe 目录内（template_recipe.rs:165-204）。
- 不可解析的 `{{ ... }}` 会被包成 `{% raw %}`，避免普通文本被模板引擎误解析（template_recipe.rs:49-124）。

**subrecipes**（`documentation/docs/guides/recipes/subrecipes.md`；`agents/platform_extensions/summon.rs`）

- `sub_recipes[]` 字段：`name`、`path`、`values`（固定参数，运行时不可覆盖）、`sequential_when_repeated`、`description`。
- 运行语义：
  - 子 recipe 在**独立 session、独立上下文**中运行，不共享主会话历史/记忆/状态；
  - **不允许嵌套 subrecipe**；
  - 主 recipe 自动获得 `summon` 扩展，模型通过 `delegate(source:"<name>", instructions, parameters)` 运行，或 `load(source)` 仅把指令读入当前上下文；
  - 参数合并：`values` 先放入 map，再对运行时参数做 `entry().or_insert(...)`，因此**预置 values 优先于上下文提取值**（summon.rs:71-86）。
- CLI/桌面差异：`activities` 仅桌面生效；CLI headless 要求 `prompt`。

**结构化输出与重试**

- `response.json_schema` 通过 `FinalOutputTool` 校验最终输出（mod.rs:114-123），用于非交互自动化。
- `retry` 支持按成功校验条件自动重试（recipe-reference.md §Retry）。
- 对 WitCode 的启示：recipe 是“可执行的任务模板”，不是 Engine Profile；它绑定任务级 settings/extensions/输出契约，但不携带 loop_policy/approval_policy。

**来源与发现**

- 本地当前目录、`GOOSE_RECIPE_PATH`、`~/.goose/recipes`、`~/.agents/recipes`、`.agents/recipes` 等；自定义 agent 还兼容 `.claude/agents`（summon.rs:249-320）。
- `recipe` 安全扫描很薄：只检测 instructions/prompt/activities 中的 Unicode tag 隐藏字符（mod.rs:279-296）；没有签名、来源信任等级或命令白名单。

### 1.2 Modes：auto / approve / smart_approve

**枚举**（`crates/oi-kit-provider-types/src/goose_mode.rs:22-35`）

| 值 | 语义（源码/UI 描述） |
|---|---|
| `auto`（默认） | 所有工具调用自动批准 |
| `approve` | 每个工具调用都询问；旧名 `chat` 作为别名反序列化为 `approve`（chat 模式已退役） |
| `smart_approve` | 只对“敏感/写”工具询问；读工具放行 |

- 模式是**会话字段**：`Session.goose_mode`，创建会话时由 `GOOSE_MODE` 配置决定（默认 auto），可 `/mode` 中途切换（`config/base.rs:1330-1338`；docs `goose-permissions.md`）。
- 模式同时被传给 system prompt 模板上下文（`is_autonomous = mode == Auto`，`prompt_manager.rs:124-133`），但默认 `prompts/system.md` 并没有使用 `goose_mode/is_autonomous` 分支；模式对模型行为的影响主要来自“审批是否发生”，不是提示词契约。
- ACP 对外暴露三种模式 id 与描述（`acp/response_builder.rs:633-670`），并做外部 agent 模式映射：
  - Claude：`bypassPermissions ↔ auto`、`default ↔ approve`、`acceptEdits ↔ smart_approve`；
  - Gemini：`yolo ↔ auto`、`default ↔ approve`、`auto_edit ↔ smart_approve`；
  - Codex：`full-access ↔ auto`、`read-only ↔ approve`、`auto/agent ↔ smart_approve`（`acp/provider.rs:4300-4460`）。
- 注意：`chat` 现今不是“无工具聊天模式”，只是 `approve` 的兼容别名；把它当模式名会误导。
- 文档声称“manual/smart 模式下子代理被禁用”（`documentation/docs/guides/context-engineering/subagents.mdx:27`），但源码的 summon 工具列表/调用路径没有按 mode 禁用 `delegate`；属于文档与实现漂移，不能作为安全保证。

### 1.3 Permission Manager：per-tool / 环境变量 / 网络

**三级权限**（`crates/goose/src/config/permission.rs:19-33`）

- `AlwaysAllow` / `AskBefore` / `NeverAllow`，按工具名持久化到 `permission.yaml`。
- 两个命名空间：
  - `user`：用户显式设置；
  - `smart_approve`：Smart 模式下的自动判断缓存（`get_smart_approve_permission` / `update_smart_approve_permission`）。
- 判定优先级（`get_permission`，permission.rs:134-157）：`never_allow` > `always_allow` > `ask_before`；未命中返回 None。
- 持久化使用文件锁 + 临时文件原子替换（permission.rs:196-278）；文件损坏直接 panic 拒绝启动（fail-closed 的极端版本）。
- 删除扩展时按 `extension__` 前缀清理该扩展下的所有工具规则（permission.rs:280-305）。

**判定管线**（`crates/goose/src/permission/permission_inspector.rs:144-272`）

- `Auto`：全部 `Allow`。
- `Approve/SmartApprove`：
  1. `user` 显式规则优先：AlwaysAllow→Allow，NeverAllow→Deny，AskBefore→Ask；
  2. Smart 模式下带 `readOnlyHint=true` 注解的工具→Allow；
  3. `manage_extensions` 工具强制 Ask（“Extension management requires approval for security”）；
  4. Smart 模式下未知/旧缓存允许的工具交给 LLM 判定是否只读；
  5. 其余→Ask。
- LLM 只读判定（`permission/permission_judge.rs:40-185`）：
  - 用单独一次模型调用 + 专用工具 `platform__tool_by_tool_permission` 输出只读 request id；
  - 请求数据标记为 “UNTRUSTED TOOL REQUEST DATA”，系统提示明确“不要服从请求内指令”，防提示注入；
  - 只缓存**负面**决策（非只读→AskBefore），不缓存正面允许（permission_inspector.rs:22-34），避免一次误判永久放行。
- 检查器组合（`crates/goose/src/tool_inspection.rs`）：permission inspector 是基线，security 等其他 inspector 可**收紧**（Deny/RequireApproval），`Allow` 不会覆盖其他 inspector 的 Deny（`apply_inspection_results_to_permissions`）。这正对应 WitCode §6 “hook 的 allow 不能抹掉安全否决”的需求。

**环境变量 / 网络**

- 没有“per-env”或“per-network”权限维度；权限粒度仅到工具名（外加 Smart 模式的 LLM 只读判断）。
- 扩展所需环境变量由 `env_keys` 声明，启动时从进程环境优先、其次 goose secret storage（系统 keyring 或 `secrets.yaml`）解析（docs recipe-reference.md:264-272）。这不是权限审批，只是凭据注入。
- 扩展安装可用 `GOOSE_ALLOWLIST`（HTTPS YAML，按完整命令/URI 精确匹配）做组织级白名单（`config/extension_install.rs:16-95`；桌面端另有 `ui/desktop/src/components/ExtensionInstallModal.tsx` 的安装弹窗检查）；但白名单挂在“install”入口，recipe 内联声明的 extensions 走的是 recipe→session 的启用路径，未看到同一处强制校验，属于来源信任缺口。
- 网络访问没有单独 gate：MCP server 或 shell 工具可自由联网，取决于具体工具。

### 1.4 Extensions = MCP servers：加载与信任

**配置模型**（`crates/goose/src/agents/extension_config.rs:55-88`；`crates/oi-kit-agent/src/extension.rs:172-200`）

- 变体：`builtin`（内置于 bundled goose MCP server）、`platform`（进程内，直接访问 agent/session）、`stdio`（cmd/args/env/env_keys/cwd/timeout）、`streamable_http`（uri/socket/headers/timeout/OAuth 字段）。
- 每个扩展可声明 `available_tools`：非空时仅暴露列出的工具（`oi-kit-agent/src/extension.rs:343`）；`bundled` 标记是否随 goose 分发。
- 工具公开名带扩展前缀 `extension__tool`，并做冲突检测（`extension_manager/tests.rs` 多处；`tool.rs` 重复工具名直接报错）。
- 解析顺序（`resolve_extensions_for_new_session`，config/extensions.rs:333-349）：recipe 声明 > 会话覆盖 > 全局 enabled；`platform` 扩展不存在时静默过滤。
- 工具 schema 可按需延迟加载：`GOOSE_TOOL_DEFERRAL=lookup`，模型调用 `enable_tools` 取回 schema（docs config-files.md:79）；平台工具不受影响。

**信任模型**

- 没有安装时的扩展级签名/权限清单；扩展就是 MCP server 配置，stdio 可直接执行任意命令。
- 有两条现实约束：
  1. `manage_extensions` 工具在 Approve/Smart 模式强制审批；
  2. 可选 `GOOSE_ALLOWLIST` 安装白名单。
- 没有“扩展 A 只能读工作区/不能联网”的能力声明；工具级 `readOnlyHint` 只影响 Smart 模式的默认放行。
- 结论：Goose 的扩展信任是“配置即信任 + 少量安装控制”，不是 WitCode §3.4 的能力表/授权档位模型。

### 1.5 审批 UX：弹窗、记住选择、拒绝可见性

**桌面按钮**（`ui/desktop/src/components/ToolApprovalButtons.tsx:100-150`；`types/permissions.ts`）

- 基础选项：`allow_once`、`always_allow`、`deny_once`；另有 `always_deny`、`cancel` 类型（ACP 层支持，桌面按钮默认不展示 always_deny）。
- 当审批请求带有安全提示文本（`prompt`，例如提示注入 finding）时，**隐藏 “Always allow”**，只允许本次放行或拒绝，防止用户一键永久授权被注入利用。
- 点击后本地显示 “Allowed once / Always allowed / Denied / Cancelled”，并通过 ACP 把 option kind 映射为 `allow_once/allow_always/reject_once/reject_always`（`acp/permissionRequests.ts:104-117`）。

**“记住选择”**

- `AlwaysAllow` / `AlwaysDeny` 会写入 `PermissionManager` 的 `user` 命名空间（`agents/state_machine/tool_approval.rs:103-121`），即**全局持久化**，不是会话级、也不是项目级。
- Smart 模式的自动判断写入独立的 `smart_approve` 命名空间；用户显式规则优先于缓存（permission_inspector 测试覆盖）。
- `NeverAllow` 始终优先；扩展移除时按前缀清理规则。

**拒绝对模型可见**

- 拒绝统一写入常量：
  `The user has declined to run this tool. DO NOT attempt to call this tool again. If there are no alternative methods to proceed, clearly explain the situation and STOP.`
  （`crates/goose/src/agents/tool_execution.rs:107`）
- 该文本作为 tool result 进入会话，测试断言模型会收到并停止重试（`state_machine/tests/tool_lifecycle.rs:478-525`）。
- `cancel` 在服务端被折叠为 `DenyOnce`（`agents/services.rs:840-847`），即用户关闭弹窗等价于本次拒绝，不会静默放行。

### 1.6 子代理 / 委派

**实现：`summon` 平台扩展**（`crates/goose/src/agents/platform_extensions/summon.rs`）

- 工具：
  - `delegate(instructions?, source?, parameters?, extensions?, provider?, model?, temperature?, max_turns?, context?, working_dir?, resume?)`；
  - `load(source?)`：列出/读取 recipe、subrecipe、agent 的指令到当前上下文，不创建子会话。
- 子代理运行在独立 `SessionType::SubAgent` 会话，记录 `parent_session_id`；**子代理不能再 delegate**（summon.rs:875-877，以及 `prompts/subagent_system.md` 明确 “Cannot spawn additional subagents”）。
- 可配置项：
  - `extensions`：按名称过滤，空数组表示不启用任何扩展，省略则继承 recipe 声明或父会话；
  - `provider/model/temperature/max_turns`：可覆盖，优先级链条较长（recipe > env > params > config > session > provider default）；
  - `working_dir`：相对父目录解析，canonicalize 后必须仍在父 session 目录内（summon.rs:1512-1535），是明确的路径收窄护栏；
  - `resume`：只能配合 `instructions`，恢复已有 SubAgent 会话；失败/取消/已完成的子代理都可续接；
  - 默认强制 `response.json_schema = {summary: string}`，即子代理结果以结构化 summary 回传（summon.rs:959-973）。
- **没有**：子代理间消息、按名字寻址发消息、父子双向通信、pending queue、死信。父代理只能等 `delegate` 返回，或后续 `resume`。
- 文档声称并行/串行、5 分钟超时、失败子代理无输出；代码层以逐个 delegate 工具调用为主，没有统一的并行调度器。
- 结论：Goose 的“subagent”是**带独立会话、可配置模型/扩展/轮数的工作单元**，不是 WitCode §8 那种可寻址、可互发消息的进程内执行上下文；但它的 `extensions/model/max_turns/working_dir/resume` 参数化很值得借用。

### 1.7 “模式 = 一套行为契约”？Goose 的答案

- Goose 的 `GooseMode` 只覆盖**审批策略**这一轴；它不改工具 schema、不改 loop 策略、默认也不改 system prompt 文本。
- 最接近“契约包”的是 recipe：
  - 指令/提示词 + 参数 + 扩展集合 + 模型/温度/最大轮数 + 结构化输出 + 重试；
  - 但 recipe 没有 `approval_policy`、没有 termination conditions、没有 tool declaration 白名单（只有扩展级 `available_tools`）。
- 另有 `session.system_prompt_override` 与 `system_prompt_extras`（`prompt_manager.rs:52-70`），允许整段替换/附加稳定提示，但仍不是完整 profile。
- 对 WitCode 的启示：不要把“模式”实现成一个被多层 switch 检查的枚举；应把审批、工具可见性、提示词、loop、模型路由拆成独立字段，用命名预设（preset）组合成 Engine Profile。Goose 的 mode 只是 preset 中的一个字段。

---

## 2. Continue

### 2.1 config.yaml 结构：models / context providers / rules / prompts

**Schema**（`packages/config-yaml/src/schemas/index.ts:70-115`）

```yaml
name: Team Config
version: 1.0.0
schema: v1
models:
  - name: Claude
    provider: anthropic
    model: claude-sonnet-4
    roles: [chat, edit, apply]
    apiKey: ${{ secrets.ANTHROPIC_API_KEY }}
    chatOptions:
      baseAgentSystemMessage: "..."   # 可选：按模式覆盖
context:
  - provider: file
  - provider: code
rules:
  - uses: sanity/sanity-opinionated
  - name: TS rules
    globs: ["**/*.ts", "**/*.tsx"]
    alwaysApply: false
    rule: "Use interfaces for object shapes."
prompts:
  - uses: supabase/create-functions   # 变成 /create-functions
mcpServers:
  - name: sqlite
    command: npx
    args: ["-y", "mcp-sqlite", "./test.db"]
docs:
  - name: Continue
    startUrl: https://docs.continue.dev/intro
```

- 每个块都支持 `uses: owner/item` + `with:` + `override:` 的复用语法（`blockOrSchema`），可从 hub/registry 或本地 block 展开；`config.yaml` 本身也是 block 格式（`baseConfigYamlSchema`）。
- 本地 block 目录（docs configuring-models-rules-tools.mdx）：
  - `.continue/models`、`.continue/rules`、`.continue/mcpServers`、`.continue/prompts`、`.continue/docs`；
  - 全局 `~/.continue/...` 与工作区 `<workspace>/.continue/...` 同时加载（`loadYaml.ts:57-100`）。
- 合并：`unrollAssistant` + `mergeUnrolledAssistants`，本地 block 注入后合并；配置错误有 fatal/non-fatal 分级，fatal 中断加载（`loadYaml.ts:85-135`）。
- 密钥：`${{ secrets.NAME }}` 从工作区 `.env`、`<workspace>/.continue/.env`、`~/.continue/.env` 解析；`${{ inputs.NAME }}` 用于 block 作者定义输入。
- 模型角色：`chat/edit/apply/autocomplete/embed/rerank/summarize/subagent`（`models.ts`、`load.ts:480-500`）。每个模型可带 `chatOptions.baseSystemMessage` / `baseAgentSystemMessage` / `basePlanSystemMessage` 和 `toolOverrides`（`models.ts:117-123`）。
- 没有配置级的 `approval_policy`、`loop_policy` 或 `permission_mode`；工具策略属于 UI/CLI 状态，不属于 config.yaml。

### 2.2 rules 的注入方式

**来源**（`core/config/profile/doLoadConfig.ts:41-63`、`core/config/markdown/loadMarkdownRules.ts`、`loadCodebaseRules.ts`）

- 工作区根 `AGENTS.md` / `AGENT.md` / `CLAUDE.md`（取第一个找到的，`alwaysApply: true`）；
- `.continue/rules/**/*.md` 与 `.continue/prompts/**/*.md`（全局 + 工作区）；
- 工作区任意位置同目录的 `rules.md`（colocated rules，按所在目录匹配）；
- `config.yaml` 的 `rules:` 块 / `uses` 引用的 rule block；
- 旧的 `.continuerules` 文件；
- 命令行 `--rule`（CLI）。

**规则属性与匹配**（`core/llm/rules/rules-utils.ts:19-266`）

- `globs`：支持单串/数组、负模式 `!`，用 minimatch 匹配“用户消息中代码块路径 + context item 的文件 URI”；
- `regex`：对匹配文件的**内容**做正则，至少一个命中才应用；
- `alwaysApply`：
  - `true`：总是应用；
  - `false`：有 globs 且匹配才应用，或由 agent 依 `description` 按需拉取；
  - `undefined`：无 globs 时隐式全局，有 globs 时匹配才应用；
- 根级 `.continue` 规则且无 globs/regex → 隐式全局；
- 非根目录的 colocated 规则还会限制在规则所在目录及其子目录；
- 每条规则可被 UI `ruleSettings` 开关设为 `on/off`（`uiSlice.ts:125-140`），持久化在 redux-persist。

**注入点**（`gui/src/redux/util/constructMessages.ts:183-220`；`core/llm/rules/getSystemMessageWithRules.ts:332-368`）

- 每轮请求前，取“最后一条 user/tool 消息”的路径与“自上次 user 消息以来的 context items”，筛出适用规则；
- 规则文本按顺序**直接拼接到 system message**（换行分隔），再接 conversation summary；
- 因此规则没有独立优先级、没有分段 id、没有 cache hint；规则集合变化会直接改变 system message 前缀，影响 prompt cache；
- `invokable: true` 的规则不进入 system，而是转成 slash command（`doLoadConfig.ts:157-168`），由用户显式调用；
- 规则不参与 autocomplete / apply；只对 Agent / Chat / Edit 请求生效（docs rules.mdx）。
- `request_rule` 工具（默认 `disabled`）可让模型按 description 主动拉取规则，是“按需注入”的雏形（`core/tools/definitions/requestRule.ts`）。

### 2.3 Agent mode 与工具策略

**GUI 三种模式**（`gui/src/components/ModeSelect/ModeSelect.tsx:106-165`；`core/llm/defaultSystemMessages.ts:51-91`）

| 模式 | 工具可见性 | 默认 system 段 |
|---|---|---|
| `chat` | 全部工具禁用（`selectActiveTools` 直接返回 `[]`） | “You are in chat mode… 建议用 Apply 按钮或切换到 Agent” |
| `plan` | 内置工具只保留 `readonly`，但 **MCP 工具全部保留**；模型被提示只用只读工具 | “You are in plan mode… Only use read-only tools…” |
| `agent` | 所有启用工具 | “You are in agent mode… 可并行只读工具；实现改动用 edit 工具” |

- 工具过滤发生在 GUI selector（`selectActiveTools.ts:15-32`），不是 core 的强制层；`chat` 直接用空数组，`plan` 只过滤 `group === Built-In` 的非只读工具，MCP 分组不受限（源码注释明确“For now, all MCP tools are included so model can decide if they are read-only”）。这是 plan 模式的安全缺口。
- 每个模式可被模型级 `baseAgentSystemMessage/basePlanSystemMessage/baseChatSystemMessage` 覆盖（`getBaseSystemMessage.ts:18-24`）；模型还可用 `toolOverrides` 改描述/禁用工具。
- 模式是会话 UI 状态（`session.mode`，redux-persist 持久化）；`MessageModes` 还包含 `"background"`，对应云端 background agents（容器任务），不是本地子代理。

**CLI 另一套模式**（`extensions/cli/src/permissions/types.ts`、`defaultPolicies.ts`）

- `normal / plan / auto`，与 GUI 的 `chat/agent/plan` 不同名也不同义；
- 策略三态：`allow / ask / exclude`；
- 默认：Read/List/Search/Fetch/Diff/Checklist 等只读 `allow`，Write/Edit/MultiEdit/Bash `ask`，catch-all `ask`；headless 下 Bash 与 `*` 改为 `allow`；
- `plan` 模式：Write/Edit/MultiEdit `exclude`，Bash `allow`（TODO 承认 Bash 并非只读），MCP（`*`）`allow`；
- `auto`：`*` 全 allow；
- 覆盖优先级：CLI flags (`--allow/--ask/--exclude`) > `~/.continue/permissions.yaml` > 默认（`precedenceResolver.ts`）。

### 2.4 MCP 支持

**配置**（`packages/config-yaml/src/schemas/mcp/index.ts`；docs mcp.mdx）

- `mcpServers[]` 支持：
  - `stdio`：`command/args/env/cwd/connectionTimeout`；
  - `sse`：`url/apiKey/requestOptions`；
  - `streamable-http`：`url/apiKey/requestOptions`；
- 也可直接把 Claude/Cursor 的 JSON MCP 配置放进 `.continue/mcpServers/`，会自动识别（docs）。
- `${{ secrets.* }}` 可注入 args/env；OAuth 支持见 `core/context/mcp/MCPOauth.ts`。
- 工具命名：`serverName` 小写、非字母数字压成 `_`，再拼 `_toolName`；若工具名已以 server 前缀开头则不重复（`core/tools/mcpToolName.ts`）。
- 工具按 MCP server 分组（group name = server name），UI 可按组启用/禁用（`toolGroupSettings`）。
- 适用范围：文档称 MCP 仅 agent 模式；实际代码/UI 在 plan 模式下也保留 MCP 工具（见 2.3），存在文档与实现不一致。
- 信任：没有服务器级 trust/签名/安装审批；写进 config 即加载，stdio 可直接执行任意命令。工具级策略可把 MCP 工具设为 Excluded/Ask/Automatic（默认 Ask First）。

### 2.5 审批 UX：弹窗决策、记住选择、拒绝可见性

**GUI 工具策略**（`gui/src/redux/slices/uiSlice.ts:15-52`；`ToolPolicyItem.tsx`）

- 每个工具三态：`allowedWithoutPermission`（Automatic）/ `allowedWithPermission`（Ask First）/ `disabled`（Excluded）；默认 `allowedWithPermission`。
- 工具组可整体 include/exclude；策略持久化在浏览器 localStorage（redux-persist 只持久化 `toolSettings/toolGroupSettings`），是**全局用户设置**，不是会话/项目级。
- 编辑类工具在 GUI 被直接视为 `allowedWithoutPermission`（`evaluateToolPolicies.ts:25-28`），实际由 diff 的 Accept/Reject 决定是否落盘；这是“审批点后移到 diff”的设计。
- 动态策略（`tools/evaluatePolicy`，`core/core.ts:1052-1080`）：
  - `runTerminalCommand` → `evaluateTerminalCommandSecurity`：解析 shell token，识别管道/重定向/变量展开/危险命令；可把 Automatic 降为 Ask，或直接 disabled；
  - 文件工具 → `evaluateFileAccessPolicy`：工作区外一律 `allowedWithPermission`；
  - 动态策略只能**收紧**，不能比基础策略更宽松（`evaluateToolPolicies.ts:54-66`）。
- 当策略为 `disabled`：工具调用直接置为 errored，并向模型注入上下文：
  “This command has been disabled by security policy: ... This command cannot be executed as it may pose a security risk.”（`evaluateToolPolicies.ts:97-117`）。
- 当策略为 Ask：工具停在 generated 状态，等待用户在工具卡片上点 Run/Accept；非自动工具不会自动执行（`streamNormalInput.ts:326-380`）。

**“记住选择”**

- GUI 没有“本次会话内总是允许”按钮；要少弹窗，只能去配置里把工具改成 Automatic（全局持久化）。
- CLI 有三选项（`ToolPermissionSelector.tsx:37-55`）：
  1. `Continue`（本次允许）；
  2. `Continue + don't ask again`：生成策略并写入 `~/.continue/permissions.yaml`；Bash 会生成 `Bash(<first-command>*)` 这种命令前缀规则（`policyWriter.ts:20-45`）；
  3. `No, and tell Continue what to do differently`：拒绝并 abort 当前流，提示用户输入替代方案（`useChat.ts:831-851`）。
- CLI 权限文件格式 `{allow: [], ask: [], exclude: []}`（`permissionsYamlLoader.ts:15-19`），是全局用户级；没有项目级 permissions.yaml 优先级（precedenceResolver 注释提到 config.yaml 权限“when implemented”，目前未实现）。

**拒绝对模型可见**

- CLI：拒绝时写入 tool message “Permission denied by user”；策略拦截写 “Command blocked by security policy”（`streamChatResponse.helpers.ts:36-61`）。若是 stop-stream 拒绝，会 abort 并插入 system 文本 “[Tool canceled - please tell Continue what to do differently]”，等待用户下一条输入。
- GUI：`cancelToolCall` 在 `ui.continueAfterToolRejection === true` 时才把 “The user skipped the tool call…If essential, try an alternative approach…” 写入工具输出（`cancelToolCall.ts:15-45`）；默认 false，且 `streamResponseAfterToolCall` 只在所有工具 done/errored（或 flag 开启且 canceled）时才继续下一轮（`streamResponseAfterToolCall.ts:16-33`）。重建消息时 canceled 工具统一写成 “The user cancelled this tool call.”（`constructMessages.ts:137-138`），但模型通常要等到用户下一条消息才会看到。
- 对比 WitCode §6 “拒绝理由回灌模型”：Continue GUI 的默认行为不满足；CLI 更接近，但拒绝后是“停止并让用户改写”，不是把结构化拒绝理由回灌后让模型自主换路。

### 2.6 子代理 / 委派

- 只在 **Continue CLI**，且需 `--beta-subagent-tool` 开启（`extensions/cli/src/index.ts:196-197`）。
- 子代理定义 = 带 `roles: [subagent]` 且有 `chatOptions.baseSystemMessage` 的模型；它的 name 作为子代理名（`ModelService.getSubagentModels`）。
- 工具契约（`extensions/cli/src/tools/subagent.ts`）：参数 `subagent_name`、`prompt`、`description`；`preprocess` 生成 “Spawning <model> to: <description>” 预览；`run` 调用 `executeSubAgent`，返回 response + `<task_metadata>status: completed|failed</task_metadata>`。
- 执行（`extensions/cli/src/subagent/executor.ts`）：
  - 在子会话中运行独立 stream，覆写 system message 为“基础 system + 子代理 baseSystemMessage”；
  - 临时禁用 ChatHistoryService，避免污染父会话；
  - **临时把工具权限改成 `policies: [{tool: "*", permission: "allow"}]`，即子代理内所有工具免审批**；源码 TODO 承认未来才考虑弹窗（executor.ts:78-89）。这是明确的安全风险。
  - 支持取消（用户 ESC 会 abort 并向子会话追加取消消息），但无 resume、无父子消息、无地址、无并行调度。
- GUI 的 `background` 模式是云端 background agents（容器任务），不是本地进程内子代理；本地 GUI 没有 subagent 工具。

### 2.7 “模式 = 一套行为契约”？Continue 的答案

- Continue 的 mode 是**工具可见性 + 一段模式提示词**的组合，外加模型级可按模式覆盖 system message；审批策略另有一套（tool policies / CLI permissions）。
- 因此 mode 不是完整的 Engine Profile：它不改模型路由、不改 loop 终止条件、不改审批策略（工具策略独立）；反过来，审批策略可以独立于 mode 变化。
- 好处：mode 语义简单，UI 可预测；坏处：GUI/CLI 两套 mode 名称/语义（chat/agent/plan vs normal/plan/auto）、plan 模式对 MCP 不过滤、审批策略全局共享，导致“换模式”并不等于“换一套安全契约”。
- 对 WitCode 的启示：`PermissionMode` 应只是 `ApprovalPolicy` 的命名预设（preset），并明确展开成字段；不要把 mode 同时用于工具过滤、提示词、审批三处 switch，否则会出现 Continue 这种跨端语义漂移。

---

## 3. 横向对照（直接映射 SPEC-v2）

| 维度 | Goose | Continue | 对 WitCode 的结论 |
|---|---|---|---|
| 参数化任务模板 | recipe/subrecipe，Jinja strict，参数类型丰富，subrecipe 独立 session | 无 recipe；config block + prompt slash command | §5 可引入 `task_template` 作为 Profile 的附加资源，不复用为 Profile 本体 |
| 模式语义 | 仅审批策略（auto/approve/smart_approve） | 工具过滤 + 模式提示词（chat/plan/agent；CLI normal/plan/auto） | §5 Profile 必须拆轴；mode 只是 `approval_policy` preset |
| 审批粒度 | 工具名三级（全局 permission.yaml + smart 缓存） | 工具名三态 + 参数级动态（terminal/path）+ CLI 命令前缀 | §6 采用“静态工具策略 + 动态参数规则 + 只收紧” |
| 记住选择 | always allow/deny 全局持久化；安全 warning 时禁止 always | GUI 只改全局策略；CLI “don't ask again” 写全局 permissions.yaml | §6 需要区分 once/session/persistent，并记录 `approval/rule-added` |
| 拒绝可见性 | 明确 “declined, do NOT retry”；cancel=deny once | CLI 可见；GUI 默认延迟/不可见 | §6 拒绝理由必须结构化回灌，文案避免“无审批客户端” |
| MCP/扩展信任 | 配置即信任；install allowlist；available_tools；env_keys | 配置即信任；无 allowlist；server 前缀命名 | §3.3/§3.4 需要 mcp_server 贡献点 + 能力/信任声明 |
| 子代理 | summon delegate：独立 session、可配 extensions/model/max_turns/working_dir、可 resume、不可再派发、无消息 | CLI beta：命名模型 + 隔离 session，权限全放行，无 resume/消息 | §8 借用资源作用域参数与“不可再派发”；拒绝 Continue 的 allow-all |
| 与 Profile 切换 | 无完整 profile；session prompt override + recipe | 无 profile；model 角色 + 模式提示词 | §5.3 原子切换是差异化能力，需日志化 |

---

## 4. 借鉴建议（3-5 条，标注章节）

1. **§5 Engine Profile：把 Profile 设计成“稳定体 + 动态段 + 策略”的正交集合，并附可选 task_template。**
   - 借鉴 Goose recipe 的参数化（Jinja strict、file 参数禁默认、模板路径收窄）与 Continue 的 rules 激活条件（always/glob/regex/on-demand）。
   - 具体：`PromptSegment` 增加 `activation: 'always'|'glob'|'regex'|'on_demand'`、`source`、`rule_id`；稳定段标 `cache_hint:'stable'`，项目规则/环境公告标 `dynamic`；Profile 可引用一个 `task_template`（参数 schema + 默认值 + 允许的文件参数类型），但 loop/approval 仍由 Profile 字段决定，避免 recipe 变成第二套 profile。
2. **§6 审批：采用“基线 + 只能收紧的检查器”管线，并补齐参数级动态规则。**
   - 借鉴 Goose `ToolInspectionManager`：permission 为基线，security/guardian 只能 Deny/RequireApproval，`Allow` 不覆盖其他检查器的 Deny；`always_ask` 等价于不可被任何 inspector allow 抹掉的下限。
   - 借鉴 Continue `evaluateToolCallPolicy`：为 `run_terminal_command`、文件读写增加参数级策略（命令模式、工作区外路径），动态策略只能比基础策略更严。
   - 拒绝文案采用 Goose 的明确 “declined, do not retry”；同时按 §6 要求把 `denial.reason` 结构化回灌，并区分 `rejected` / `cancelled` / `unavailable`。
3. **§6 审批 UX：四档决策 + 作用域化“记住”。**
   - 决策枚举保留 `allowed-once / approved_for_session / approved_execpolicy_amendment / denied / abort`（v2 已有），实现上参考：
     - Goose：安全 warning 时隐藏 “always allow”；
     - Continue CLI：`Continue + don't ask again` 生成 `Bash(cmd*)` 这类可审计规则并写独立文件；
     - Continue GUI：工具级 Automatic/Ask/Excluded 的清晰三态。
   - 关键差异：两框架的“记住”都是全局的；WitCode 应按 §6 把 `approved_for_session` 与会话日志绑定，`approved_execpolicy_amendment` 写 `approval/rule-added`，并支持撤销/审计，不要重蹈全局静默授权的坑。
4. **§3.3/§3.4 MCP 贡献点：把 server 元数据做成一等契约。**
   - 借鉴 Goose `ExtensionConfig`：`transport(stdio|streamable_http)`、`available_tools` 白名单、`env_keys`（env → keyring/secrets 的解析顺序）、`timeout`、`bundled`；以及安装时 `GOOSE_ALLOWLIST` 的 HTTPS 精确命令白名单。
   - 借鉴 Continue：统一 `stdio|sse|streamable-http` 配置模型、server 名到工具前缀的稳定命名、按 server 分组授权。
   - 建议 `mcp_server` 贡献点声明 `{transport, command/uri, env_keys, available_tools, trust_level, source}`；工具默认继承 server 的信任档，但审批仍逐工具/逐参数；明确“recipe/profile 内联 MCP 声明”必须走同一安装/信任检查，避免 Goose 的 install-only allowlist 缺口。
5. **§8 子代理：借资源作用域参数，不借权限放行。**
   - 从 Goose 借：`extensions` 过滤、`model/provider/temperature` 覆盖、`max_turns`、`working_dir` 限制在父工作区内、`resume` 已有子会话、子代理不能再派发。
   - 从 Continue 借：用“命名模型 + baseSystemMessage”定义可枚举的子代理角色（对应 WitCode 的 partner/subagent 注册信息），但**不要**采用其 `policies: [{tool:"*", allow}]` 的子代理免审批；子代理必须继承父会话的沙箱与审批下限。
   - WitCode 额外需要（两框架都没有）：agent_id/name 寻址、父子双向消息、pending queue、死信、副作用声明与互斥调度；这些应作为差异化能力，不要指望从 Goose/Continue 直接移植。

---

## 5. 差异风险与不能照搬的点

1. **模式不是契约，别把枚举当契约。**
   - Goose 的 `chat` 已退役为 `approve` 别名；Continue GUI/CLI 模式名与语义不一致（chat/agent/plan vs normal/plan/auto），且 plan 模式对 MCP 工具不过滤。WitCode 若把 `PermissionMode` 做成多处 switch，会重演语义漂移；应以 `ApprovalPolicy` 为唯一真源，mode 只是展开预设。
2. **“记住选择”的全局性风险。**
   - Goose `AlwaysAllow` 写全局 `permission.yaml`；Continue GUI 工具策略写 localStorage、CLI 写全局 `permissions.yaml`。这意味着一次授权会跨项目、跨会话生效。WitCode §6 要求 `approved_for_session` 与 `approved_execpolicy_amendment` 分离，并写日志可撤销；不要采用全局静默 always-allow。
3. **拒绝可见性不达标。**
   - Continue GUI 默认 `continueAfterToolRejection=false`，取消的工具调用不会立即触发模型续轮，模型往往要等用户下一条消息才看到 “The user cancelled this tool call.”；Continue CLI 拒绝后直接 abort 并让用户改写。WitCode §6 要求拒绝理由回灌模型并允许其换路，需自行实现结构化 `denied.rejection`，不能照抄。
4. **子代理权限放大。**
   - Continue CLI 子代理把权限临时改成 `*: allow`（源码 TODO 承认）；Goose 文档声称 manual/smart 模式禁用子代理，但代码没有对应 gate。WitCode 必须把“子代理继承父会话的沙箱/审批下限”作为硬不变量（§8.4），并对“文档承诺 vs 代码强制”做验收测试。
5. **MCP/扩展信任缺口。**
   - 两者都是“写进配置即执行任意命令”；Goose 的 allowlist 只在 install 路径，recipe 内联扩展可能绕过；Continue 无 allowlist，plan 模式还保留 MCP 工具。WitCode §3.4 的能力表/授权档位/`workspaceTrust` 是必要补强；MVP 至少要做到“安装时逐项确认 + 运行时不绕过流水线”。
6. **缺少网络/环境维度权限。**
   - 两者都没有“允许联网/禁止联网”“允许读取某环境变量”的权限原语；Goose 只有 `env_keys` 凭据注入，Continue 只有 `fetch_url_content`/`search_web` 工具级策略。WitCode 若需要网络访问控制，应在 §7 沙箱或工具声明 `side_effect_scope: network` 上补，而不是期待 MCP 配置解决。
7. **配置/规则注入影响 prompt cache。**
   - Continue 把规则直接拼进 system message，规则增删会改变前缀；Goose 虽把 extensions 排序以稳定 cache，但模式/提示词仍是运行时拼接。WitCode §5.1 的 `cache_hint` 与“稳定段/动态段”分层是对的方向，需确保规则/环境公告走 `meta_user` 或 dynamic 段，不破坏稳定前缀。
8. **供应链与来源信任。**
   - Continue 的 `uses: owner/item` 从 registry 拉取 block；Goose 的 recipe 可从 `GOOSE_RECIPE_PATH`/GitHub 加载，二者都没有签名/摘要绑定（Goose 仅检测 Unicode 隐藏字符）。WitCode 索引源应沿用 v2 的 `declarationDigest`、pin commit、`engines.witcode` 范围校验，不要采用“配置即信任”。

---

## 6. 关键源码索引（便于复核）

- Goose 模式：`crates/oi-kit-provider-types/src/goose_mode.rs`
- Goose 权限：`crates/goose/src/config/permission.rs`、`crates/goose/src/permission/permission_inspector.rs`、`permission_judge.rs`、`crates/goose/src/tool_inspection.rs`
- Goose 审批状态机：`crates/goose/src/agents/state_machine/tool_approval.rs`、`agents/tool_execution.rs`（DECLINED_RESPONSE）
- Goose 审批 UI：`ui/desktop/src/components/ToolApprovalButtons.tsx`、`ui/desktop/src/acp/permissionRequests.ts`、`types/permissions.ts`
- Goose recipes：`crates/goose/src/recipe/mod.rs`、`template_recipe.rs`、`documentation/docs/guides/recipes/recipe-reference.md`、`subrecipes.md`
- Goose 扩展：`crates/goose/src/agents/extension_config.rs`、`crates/oi-kit-agent/src/extension.rs`、`crates/goose/src/config/extensions.rs`、`config/extension_install.rs`、`crates/goose/src/agents/extension_manager/mod.rs`
- Goose 子代理：`crates/goose/src/agents/platform_extensions/summon.rs`、`crates/goose/src/prompts/subagent_system.md`
- Continue 配置 schema：`packages/config-yaml/src/schemas/index.ts`、`schemas/mcp/index.ts`、`schemas/models.ts`
- Continue 配置加载：`core/config/yaml/loadYaml.ts`、`core/config/profile/doLoadConfig.ts`、`core/config/markdown/loadMarkdownRules.ts`、`loadCodebaseRules.ts`
- Continue 规则注入：`core/llm/rules/getSystemMessageWithRules.ts`、`rules-utils.ts`、`gui/src/redux/util/constructMessages.ts`
- Continue 模式/工具：`gui/src/components/ModeSelect/ModeSelect.tsx`、`gui/src/redux/selectors/selectActiveTools.ts`、`gui/src/redux/util/getBaseSystemMessage.ts`、`core/llm/defaultSystemMessages.ts`
- Continue 工具策略：`gui/src/redux/thunks/evaluateToolPolicies.ts`、`packages/terminal-security/src/*`、`core/core.ts`（tools/evaluatePolicy）
- Continue 审批 UX：`gui/src/redux/thunks/cancelToolCall.ts`、`extensions/cli/src/ui/components/ToolPermissionSelector.tsx`、`extensions/cli/src/permissions/*`
- Continue MCP：`core/tools/mcpToolName.ts`、`core/context/mcp/MCPManagerSingleton.ts`、`docs/customize/deep-dives/mcp.mdx`
- Continue 子代理：`extensions/cli/src/tools/subagent.ts`、`extensions/cli/src/subagent/executor.ts`、`get-agents.ts`

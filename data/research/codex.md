# OpenAI Codex CLI 架构调研笔记（为 WitCode "codex 风格 Engine Profile" 素材）

- 调研日期：2026-12-06
- 来源：github.com/openai/codex（main 分支浅克隆，本地路径 `tmp/codex/codex/`，只读未执行任何代码）+ developers.openai.com/codex 文档
- 注意：Codex 仓库迭代极快（monorepo，1 万+ 文件），以下结论以克隆时的 main 分支源码为准；部分能力由 feature flag 控制，默认不一定开启。

---

## 1. Codex CLI 架构概览

**仓库布局（monorepo）**
- `codex-rs/`：Rust 实现主体，约 150 个 crate。关键 crate：
  - `core`：agent 运行时（会话、turn loop、工具注册表、审批、压缩/compact、guardian 审查）
  - `protocol`：核心类型（AskForApproval、SandboxMode/SandboxPolicy、ReviewDecision、EventMsg 等）
  - `config` / `config-schema`：分层配置系统（config.toml + profiles）
  - `prompts`：提示词模板（compact、guardian、permissions、update_plan、multi_agent、realtime、review）
  - `tools`：工具规格抽象（ToolSpec、JSON Schema、tool search、dynamic tools）
  - `execpolicy` / `execpolicy-rules`：命令级策略规则（allow/prompt/prompt_user）
  - `linux-sandbox` / `windows-sandbox-rs` / `sandboxing`：各平台沙箱后端
  - `mcp` / `rmcp-client`：MCP 客户端与 MCP 工具暴露
  - `app-server` / `app-server-protocol`：给 IDE/桌面 App 的协议服务（v2 protocol）
  - `skills`、`hooks`、`plugin`、`plugin-host`：技能、钩子、插件体系
  - `tui`、`cli`、`exec`：交互式 TUI、命令行入口、非交互 exec 模式
- `codex-cli/`：npm 分发包（`@openai/codex`）
- `sdk/`：SDK；`docs/`：文档（大部分已迁至 developers.openai.com，仓库内多为存根链接）

**运行形态**
- `codex`（TUI 交互）、`codex exec`（非交互/脚本）、`codex app`（桌面）、`codex mcp-server`（作为 MCP 服务器）、`codex resume`、IDE 扩展经 app-server 接入。
- 会话模型：thread/session → turn（一条用户消息触发的完整执行）→ sampling step（每次模型请求）。

**核心执行链路**
1. 用户输入 → 组装上下文（base instructions + environment_context + AGENTS.md + 各类 fragment）
2. 调模型（OpenAI Responses API，流式；`model_provider` 可配置自定义 provider/端点）
3. 模型返回 function call → 工具注册表路由到 handler → 沙箱内执行（必要时先走审批）→ 输出回灌模型
4. 模型只回 assistant message（无 tool call）→ turn 结束
5. token 超限自动 compact（摘要压缩历史）；取消/中断经 CancellationToken + TurnAborted 事件

---

## 2. 工具语义清单（tool_declarations 素材）

工具按 turn 动态组装（`core/src/tools/spec_plan.rs`：build_core_tool_registry），依据 feature flags、模型能力（`model_info.experimental_supported_tools`）、环境数量决定暴露哪些。ToolSpec 有四种形态：`Function`（JSON Schema）、`Freeform`（纯文本参数，如 apply_patch）、`Namespace`、`ToolSearch`、`WebSearch`（hosted）。

**核心执行类**
| 工具 | 语义 | 关键参数 |
|---|---|---|
| `exec_command` | 在 PTY 中运行 shell 命令（unified exec），返回输出或 session_id 供后续交互 | `cmd`(必填), `workdir`, `tty`, `shell`, `login`, `yield_time_ms`(默认 10000ms), `max_output_tokens`(默认 10000), `environment_id`, 审批参数 |
| `write_stdin` | 向运行中的 exec 会话写 stdin / 轮询输出 | `session_id`(必填), `chars`, `yield_time_ms`, `max_output_tokens` |
| `apply_patch` | 文件编辑（V4A patch 格式：*** Begin Patch / Add File / Update File / Delete File）。**Freeform 工具，不包 JSON** | patch 文本；多环境时首行后加 `*** Environment ID: <id>` |
| `update_plan` | 维护任务清单（计划可见化） | `plan`: [{`step`, `status`: pending/in_progress/completed}] |
| `view_image` | 查看本地图片文件 | `path`(必填), 可选 original-detail 请求 |
| `web_search` | hosted（服务端）网页搜索 | `external_web_access` / indexed 模式 |

**权限/审批类**
| 工具 | 语义 |
|---|---|
| `request_permissions` | 向用户申请额外文件系统/网络权限（permission profile）；批准后当前 turn 或整个 session 的后续 shell 命令自动生效 |
| `request_user_input` / `send_message_to_user_async` | 向用户提问/异步消息（elicitation） |

**协作/多代理类（实验性，对应 WitCode 子代理）**
- `spawn_agent`（派生子代理，可指定 agent_type、model override、service tier）、`wait_agent`（等子代理结果，带超时选项）、`send_message`（代理间消息）、`list_agents`。父子结构，主代理唯一派发者——与 WitCode 子代理语义高度同构。

**MCP 类**
- `list_mcp_resources` / `list_mcp_resource_templates` / `read_mcp_resource`；外部 MCP server 的工具经 exposure policy 过滤后进入注册表。

**辅助/上下文类**
- `get_context_remaining`、`new_context_window`（token 预算管理）、`current_time`、`sleep`、`config`（list/update，code mode 下）、`tool_search`（工具太多时按需发现）、`request_plugin_install` / `list_available_plugins_to_install`、`test_sync`（测试用）。

**Code Mode**：新形态——工具可作为"代码单元/命名空间"暴露，模型写代码调用工具而非逐个 function call（`code_mode` crate、ToolMode::CodeMode/CodeModeOnly）。

**审批参数内嵌**：exec_command 等工具自带 approval 相关参数（如 `with_additional_permissions`、`require_escalated`），审批请求与工具调用耦合在同一 tool call 中。

---

## 3. 审批与沙箱模型（approval_policy / sandbox 素材）

### 审批策略 `AskForApproval`（protocol.rs）
| 值 | 行为 |
|---|---|
| `untrusted` (UnlessTrusted) | 未信任项目：命令默认需审批，除非 execpolicy 规则显式允许 |
| `on-request`（**默认**；`on-failure` 为废弃别名） | 模型自行决定何时请求审批 |
| `granular` | 细粒度开关：`sandbox_approval` / `rules` / `skill_approval` / `request_permissions` / `mcp_elicitations` 等，false = 自动拒绝而非弹窗 |
| `never` | 从不问用户；失败直接回给模型 |

- CLI 快捷方式：`--full-auto`（on-request + workspace-write）、`--dangerously-bypass-approvals-and-sandbox`（yolo）、`--ask-for-approval <mode>`。
- **审批决定 `ReviewDecision`**：`approved`、`approved_for_session`、`approved_execpolicy_amendment`（批准并沉淀为规则）、`approved_mcp_policy_amendment`、`denied{rejection}`（可带拒绝理由回灌模型）、`abort`。
- **execpolicy 规则引擎**：命令模式匹配 → 决定 `allow` / `prompt` / `prompt_user`；审批可"amend"（把一次性批准写成规则），形成越用越少的审批。
- **Guardian**：危险动作的二次审查层（guardian_review、approvals_reviewer、circuit breaker），独立模型/策略审查 agent 动作。

### 沙箱
**配置层 `SandboxMode`**：`read-only`（默认）/ `workspace-write` / `danger-full-access`。

**运行时 `SandboxPolicy`**：
- `DangerFullAccess`：无限制
- `ReadOnly { network_access: bool }`
- `WorkspaceWrite { writable_roots: [], network_access, exclude_tmpdir_env_var, exclude_slash_tmp, ... }`：cwd + 显式 roots 可写
- `ExternalSandbox { network_access }`：进程已在外部沙箱中（如容器），放行磁盘、按配置管网络
- `NetworkAccess`：`restricted`（默认，经托管代理）/ `enabled`

**平台后端**：
- macOS：Seatbelt（sandbox-exec 策略文件）
- Linux：`codex-linux-sandbox` 辅助进程 = bubblewrap（文件系统隔离）+ seccomp + no_new_privs + 托管 TCP 代理（网络管控，managed_tcp/proxy_routing）
- Windows：`windows-sandbox-rs` / `windows-sandbox-service`（windows_sandbox_mode/type 可配）
- 沙箱升级流：命令失败/被拒 → 模型可请求 escalated 权限 → 用户批准 → 重跑（on-failure 语义的现代表述）

---

## 4. Loop 与配置结构（loop_policy / 配置素材）

### Agent loop（`core/src/session/turn.rs::run_turn`）
- 结构：**无固定 max_rounds 的采样循环**——每步模型要么发 function call（执行后回灌继续），要么只发 assistant message（turn 完成）。终止条件：模型停发 tool call / 用户取消（CancellationToken → TurnAborted）/ 致命错误 / 审批 abort。
- 用户在模型运行时提交的新输入在 **step 边界** 排入（pending input queue，"steered user input"）——不打断进行中的工具，与 WitCode 消息投递时机设计一致。
- **自动 compact**：token 超 `model_auto_compact_token_limit` 触发历史摘要压缩（compact.rs，含远程/本地两版）；注释明确"压缩有效就不会无限循环"，即循环安全性靠上下文管理而非轮次上限。
- 计划模式：plan 未完成时 turn 不结束（unfinished_plan_id 跟踪）。

### 重试策略（与 WitCode 故障接力对应）
- provider 级：`request_max_retries`（默认 4，上限 100）、`stream_max_retries`（默认 5，上限 100）、`stream_idle_timeout`（默认 300s）。
- 认证失效自动刷新后重试（retry_after_unauthorized / PendingUnauthorizedRetry）。
- 模型回退：compact_model_fallback（压缩失败时降级模型）；远程 thread config 可下发 retries=8。
- 终端错误/重试耗尽才向上抛，中间态对会话透明。

### 配置系统
- 文件：`~/.codex/config.toml`（CODEX_HOME 可改），TOML，支持 `[profiles.<name>]` 多配置档。
- **分层合并**（ConfigLayerSource，低→高）：PackagedDefaults → MDM（企业托管）→ System → EnterpriseManaged → User(+profile) → Project（项目 `.codex/` 目录）→ SessionFlags（CLI 覆盖）。
- 关键字段：`model`、`approval_policy`、`sandbox_mode`、`model_provider`（base_url/wire_api/retries）、`base_instructions`（可整体替换系统提示词）、`developer_instructions`、`include_environment_context`、`project_doc_fallback_filenames`、`project_root_markers`、MCP servers、skills、hooks、plugins、notify 等。

### AGENTS.md 约定（`core/src/agents_md.rs`）
- 项目根判定：从 cwd 向上找 `project_root_markers`（默认 `.git`）；不越过项目根。
- 收集根→cwd 路径上所有 `AGENTS.md` 并按序拼接注入；`AGENTS.override.md` 为本地优先覆盖；用户级 `~/.codex/AGENTS.md` 亦支持；fallback 文件名可配。
- 注入为 user_instructions 上下文 fragment（不逐字进 system prompt 的场景下作为独立 user/developer 消息片段）。

### System prompt 组成（只述结构）
组装为多个 fragment（`core/src/context/` 目录即 fragment 清单）：
1. **base_instructions**：按模型选择的模板（如 `gpt-5.2-codex_prompt.md`），分段语义：General（工具偏好，如优先 rg）、Editing constraints（ASCII 优先、注释克制、apply_patch 优先、脏 worktree 保护、禁止破坏性 git 命令）、Plan tool 使用准则、Special user requests（review 心智）、Frontend tasks（反 AI-slop 设计准则）、Presenting work（最终回答结构）；另一模板含 How you work（Personality / AGENTS.md spec / Autonomy and Persistence / Responsiveness / Planning / Task execution / Validating your work / Ambition vs. precision）+ Tool Guidelines（Shell commands / apply_patch / update_plan 用法）。
2. **environment_context**：`<environment_context>` 块——cwd、沙箱模式、审批策略、文件系统可写范围、多环境列表、时间（可配）。
3. **user_instructions**：AGENTS.md 拼接内容。
4. **permissions instructions**：按 approval_policy × sandbox_mode 组合生成的权限说明模板（prompts/templates/permissions/approval_policy/ + sandbox_mode/）。
5. **developer_instructions**（可配）、skills instructions、multi-agent instructions、current_time_reminder、token budget context 等动态 fragment。
- 特征：**系统提示词 = 模型模板 + 环境事实 + 项目约定 + 权限说明** 四段正交组装，全部可单独开关/替换——非常适合映射为 WitCode 的 `system_prompt_segments[]`。

---

## 5. WitCode "codex 风格 Engine Profile" 字段草案

```ts
// codex 风格 Engine Profile 映射草案（基于 openai/codex main 分支公开语义）
interface CodexStyleEngineProfile extends EngineProfile {
  id: 'codex'
  display_name: 'Codex 风格'
  tags: ['cli', 'sandboxed', 'approval-driven', 'patch-based']

  // 四段正交组装，对应 Codex 的 fragment 体系
  system_prompt_segments: string[] // [
  //   'model_base_instructions',   // 模型模板：工作方式/编辑约束/呈现规范
  //   'environment_context',       // cwd、沙箱模式、审批策略、可写范围、环境列表
  //   'project_instructions',      // AGENTS.md（根→cwd 拼接，override 优先）
  //   'permissions_instructions',  // 由 approval_policy × sandbox_mode 生成的权限说明
  //   'tool_guidelines'            // shell / apply_patch / update_plan 使用准则
  // ]

  tool_declarations: ToolDeclaration[] // 核心集：
  // exec_command(cmd, workdir?, tty?, shell?, yield_time_ms?, max_output_tokens?, environment_id?)
  //   -> {output, exit_code?, session_id?, wall_time_seconds}  // PTY 命令，可续接
  // write_stdin(session_id, chars?, yield_time_ms?, max_output_tokens?)
  // apply_patch(patch)            // freeform V4A 补丁，多文件增删改
  // update_plan(plan[{step, status: pending|in_progress|completed}])
  // view_image(path)
  // web_search(query)             // hosted
  // request_permissions(permissions_profile, reason?)  // 运行时扩权
  // 扩展集（可选开关）：spawn_agent / wait_agent / send_message / list_agents（子代理）、
  //   get_context_remaining / new_context_window（token 预算）、mcp_*（MCP 资源）

  loop_policy: {
    max_rounds: Infinity            // Codex 无轮次上限
    termination_conditions: [
      'model_returns_assistant_message_without_tool_calls',
      'user_cancel (cancellation token -> TurnAborted)',
      'approval_abort',
      'fatal_error',
    ]
    // 循环安全性由 auto-compact 保障：token 超阈值即摘要压缩历史
    retry_policy: {
      request_max_retries: 4        // 默认值，上限 100
      stream_max_retries: 5
      stream_idle_timeout_ms: 300_000
      auth_refresh_retry: true      // 401 自动刷新令牌后重试
      model_fallback_on_compact_failure: true
      // 对应 WitCode 故障接力：重试耗尽 -> 会话级路由切换，不中断会话
    }
    // step 边界排入用户新输入（steered input），不打断执行中的工具
    pending_input_delivery: 'step_boundary'
    auto_compact: { enabled: true, trigger: 'token_limit' }
  }

  approval_policy: {
    mode: 'untrusted' | 'on-request' | 'granular' | 'never'  // 默认 on-request
    granular?: { sandbox_approval, rules, skill_approval, request_permissions, mcp_elicitations }
    decisions: ['approved', 'approved_for_session', 'approved_execpolicy_amendment',
                'denied(rejection_text)', 'abort']
    // 特色：审批可沉淀为 execpolicy 规则（allow/prompt/prompt_user），越用越少弹窗
    exec_policy_rules?: Rule[]      // 命令模式 -> allow/prompt/prompt_user
    guardian_review?: boolean       // 危险动作二次审查
    cli_presets: { 'full-auto': 'on-request + workspace-write',
                   'yolo': 'dangerously-bypass-approvals-and-sandbox' }
  }

  sandbox: {                         // 挂到 approval_policy 或 persona 扩展字段
    mode: 'read-only' | 'workspace-write' | 'danger-full-access'  // 默认 read-only
    policy: { writable_roots: string[], network_access: 'restricted'|'enabled',
              exclude_tmpdir?: boolean }
    backend: { macos: 'seatbelt', linux: 'bubblewrap+seccomp+no_new_privs+tcp-proxy',
               windows: 'windows-sandbox-rs', external: 'external-sandbox' }
    escalation: 'failed-or-denied -> request_permissions -> user approve -> retry'
  }

  persona: {
    name: 'Codex'
    tone: '直接、工程化、最小注释、反对 AI-slop 前端'
    editing_constraints: ['ASCII 优先', '不 revert 他人改动', '禁破坏性 git 命令除非明确要求']
    review_mindset: 'review 请求时以 findings-first（按严重度+文件行号）组织回答'
    planning_heuristic: '简单任务(约最容易的25%)跳过计划；禁止单步计划；每完成子步骤更新计划'
    config_conventions: {            // 供 WitCode 配置系统参考
      file: 'config.toml',
      layers: ['packaged-defaults','mdm','system','enterprise','user+profile','project(.codex/)','session-flags'],
      project_docs: 'AGENTS.md（根→cwd 拼接）+ AGENTS.override.md（本地覆盖）',
      project_root_markers: ['.git'],
    }
  }
}
```

### 对 WitCode 的三个最有价值的设计移植点
1. **审批沉淀（amendment）**：一次性批准 → 规则化，减少重复打断；granular 模式把"弹不弹窗"拆成按类别开关。
2. **权限说明由 (approval_policy × sandbox_mode) 矩阵生成**注入 prompt，而不是写死在人格里——Profile 切换时权限语义自动跟随。
3. **无轮次上限 + compact 保平安 + step 边界投递输入**：与 WitCode "消息在 tool batch 结束后的合法轮次边界投递" 完全同构，可直接引用为 codex 风格 loop_policy 的依据。
# 0008 Engine Profile 与切换契约（P8）

- 编号：0008
- 标题：EngineProfile/PromptSegment/ToolDeclaration、挂载期校验、Prompt 组装、原子切换
- 日期：2026-12-07
- 状态：已接受（P8 实施依据）
- 决策者：主代理

## 背景

P8 要“换脑子”：Profile 整体挂载/卸载，prompt 分段可替换，工具 schema 不镜像进 system prompt，切换在下一个 user message 前原子生效。P9 才实现审批求值、P15 才做第三方 Profile 与 dsh/zcode 风格，所以 P8 只做 schema/校验/组装/切换 + codex 风格示例。

## 决定

### 1. 范围

- 实现 `EngineProfile`/`PromptSegment`/`ToolDeclaration`/`LoopPolicy`/`ApprovalPolicy`（数据与最小校验）。
- 实现 Prompt 组装与 `rules-selected` 审计。
- 实现 `ProfileManager` 切换队列与失败回滚。
- 提供 codex 风格 Profile 示例（`test/profiles/codex/profile.json`）。
- 不做：审批求值（P9）、第三方 Profile/restrict-only（P15）、伙伴/子代理（P14）。

### 2. 数据契约（JSON，snake_case）

```ts
interface EngineProfile {
  id: string
  display_name: string
  tags: string[]
  description: string
  source: 'built-in' | 'project' | 'user' | 'plugin'
  system_prompt_segments: PromptSegment[]
  tool_declarations: ToolDeclaration[]
  tools?: string[]
  disallowed_tools?: string[]
  skills?: string[]
  mcp_servers?: string[]
  loop_policy: LoopPolicy
  approval_policy: ApprovalPolicy
  permission_mode?: PermissionMode
  max_turns?: number
  memory_policy?: Record<string, unknown>
  model_selection?: ModelRef
  persona: Record<string, unknown>
}
```

- `PromptSegment`：id/priority/content/source/source_digest/activation/precedence/enforced?/injection_target/cache_hint/when?。
- `activation`：`always|file_glob|description|manual`；P8 只求值 `always` 与 `manual=false`（未激活不选），file_glob/description 记录为 skipped 原因。
- `injection_target`：`system|meta_user`；`meta_user` 段组装为第一条 user 消息的附件（项目约定/环境公告）。
- `cache_hint`：`stable|dynamic`；dynamic 段只允许放在稳定前缀之后。
- `ToolDeclaration`：name/description/channel/signature/args/parser_ref/normalizer_ref/error_codes/terminating/requires/input_schema/side_effect_scope/risk_level/read_only/destructive/always_ask/allowed_in_plan_mode/deferred/output_safety。
- `LoopPolicy`：`max_rounds: number | 'infinite'`、`termination`（P5 TerminationPolicy）、`retry_policy`（LoopRetryPolicy，独立于 llm RetryPolicy）、`pending_input_delivery:'step_boundary'`、`loop_guard?`。
- `ApprovalPolicy` 按 SPEC §6.1 数据形状（mode/granular/exec_rules/capability_rules/guardian_review），P8 只解析与基本校验，不求值。
- 所有结构 serde，未知字段保留在 `extra`（前向兼容）。

### 3. 挂载期静态校验（fail-closed）

任一失败 → `ProfileError`，拒绝挂载：

1. id/display_name 非空；tool name 唯一；segment id 唯一；segment priority 有限。
2. `max_rounds`：默认必须有限；只有显式 `'infinite'` 才允许，且 `hard_guards.max_rounds` 必须有限。
3. 终止工具：`loop_policy.termination` 引用的 `submit_signal`/终止工具在 tool_declarations 中存在且 `terminating=true`；终止工具必须无副作用（`side_effect_scope='none'`）且幂等（声明 `read_only=true` 或显式 `terminating` 校验规则）。
4. Channel/parser：所有声明的 `channel` 被 parser 支持（P8 支持 `text|function_call|command`，parser_ref 非空）；`parse_contract_version` 与宿主兼容（P8 常量 1）。
5. Signature：占位符集合与 `args[].name` 完全一致；required 参数必须出现在 signature。
6. tools/disallowed_tools：交集为空；白名单/黑名单只含已声明 name；denylist 优先由 P9 执行，P8 只校验。
7. `injection_target=meta_user` 的段不得包含 `cache_hint=stable` 的工具 schema 内容；工具 schema 永远不进 system prompt。
8. `permission_mode`：项目来源 `source='project'` 不得含提权值（`yolo|bypass`）；插件来源只允许 `default|guarded|plan`（P8 先做 project 剥离，plugin 标记留 P15）。

### 4. Prompt 组装

```rust
pub struct PromptContext {
  pub workspace_path: String,
  pub workspace_key: String,
  pub now_rfc3339: String,
  pub budget_remaining: Option<String>,
  pub active_files: Vec<String>,
  pub project_instructions: Vec<String>, // AGENTS.md 等正文（user 侧）
}
pub struct AssembledPrompt {
  pub system: String,
  pub meta_user: Option<String>,
  pub tool_schemas: Vec<ToolDeclaration>,
  pub rules_selected: RulesSelected,
}
pub struct RulesSelected {
  pub profile_id: String,
  pub selected: Vec<SelectedSegment>,   // id, reason, precedence, priority
  pub skipped: Vec<SkippedSegment>,     // id, reason
  pub overridden: Vec<OverriddenSegment>, // id, by
}
```

- 稳定前缀：`injection_target=system` 且 `cache_hint=stable` 的段，按 `precedence` 降序、`priority` 降序，同 precedence 按 id 字典序；`enforced` 段不可被同 id 覆盖（同 id 只允许一条，校验拒绝重复）。
- 动态内容：时间、cwd、预算、active files 放稳定前缀之后；`meta_user` 段与项目指令合并为第一条 user 消息附件，不写 system。
- 工具 schema 只出现在 `tool_schemas`，不拼接进 system。
- `rules-selected` 事件 payload：`{profile_id, selected[], skipped[], overridden[]}`；每次组装必须产生（P8 返回结构，宿主写日志）。

### 5. 切换

```rust
pub enum SwitchRequest { Apply(EngineProfile) }
pub struct ProfileManager { current: EngineProfile, pending: Option<EngineProfile> }
impl ProfileManager {
  pub fn new(current: EngineProfile) -> Self;
  pub fn request_switch(&mut self, next: EngineProfile) -> Result<(), ProfileError>; // 校验通过才入队
  pub fn pending(&self) -> Option<&EngineProfile>;
  pub fn apply_before_user_message(&mut self) -> SwitchOutcome; // 生效点
}
pub enum SwitchOutcome {
  None,
  Switched { from: String, to: String, rules_selected: RulesSelected },
  Failed { from: String, to: String, diagnostics: Vec<String> },
}
```

- `request_switch` 先做完整静态校验；失败不入队，返回错误，当前 Profile 不变。
- 执行中（turn/running）不可立即切换；`request_switch` 只入队；宿主在下一个 user message 前调用 `apply_before_user_message`。
- 生效顺序：写 `profile/switching` → 组装新 prompt（产生 rules-selected）→ 替换 current → 写 `profile/switched`；组装失败写 `profile/switch_failed` 并保留旧 Profile。
- 已产生历史原样保留，不重写；工具 schema 由下一次模型请求的 tools 字段重新公告。
- 伙伴咨询进行中不切换该次咨询的 Profile；运行中子代理保持 spawn 快照（P14）。
- Agent 不得自行发起切换；API 只暴露给宿主/用户意图层。

### 6. codex 风格示例

`test/profiles/codex/profile.json`：

- id=`codex`、source=`built-in`、tags=[codex,default]；
- segments：identity（system/stable/enforced）、environment（system/dynamic）、tool-guidance（system/stable）、project-conventions（meta_user/stable）；
- tools：`exec_command`（command）、`write_stdin`（function_call）、`apply_patch`（text）、`update_plan`（function_call）、`view_image`（function_call）、`request_permissions`（function_call）；`apply_patch`/`update_plan` 为 terminating? 不，终止由 submit/exit；codex 风格无显式终止工具，`loop_policy.termination` 用 `no_tool_calls` + hard_guards（显式允许，因为 codex 风格无 submit 工具）。
- loop_policy：`max_rounds='infinite'`、hard_guards.max_rounds=200、termination=any(no_tool_calls, max_rounds hard)、retry_policy 默认；
- approval_policy：mode=`on-request`；
- persona：`{role:'coding-agent'}`（不复制外部提示词）。

### 7. 测试与验收

- 校验负例：缺终止工具/终止工具有副作用/signature 占位符不匹配/未知 channel/`max_rounds` 默认无限/project 提权。
- 组装：stable 顺序、dynamic 在稳定前缀后、meta_user 不写 system、tool schema 不在 system、rules-selected 记录 selected/skipped/overridden。
- 切换：入队/下一个 user message 生效/失败回滚/旧历史不变（用 P2 事件序列验证）/重复请求覆盖 pending。
- codex Profile 能挂载、组装出非空 system、tool_schemas 含 exec_command/apply_patch。
- 验收脚本 `data/acceptance/P8/accept.sh|ps1` → `P8 ACCEPTANCE PASSED`。

### 8. 文件归属

- A：`crates/core/src/profile/{mod,schema,validate}.rs`、`crates/core/src/lib.rs` 一行、`tmp/p8/schema/**`。
- B：`crates/core/src/profile/prompt.rs`、`tmp/p8/prompt/**`。
- C：`crates/core/src/profile/switch.rs`、`crates/core/tests/p8_switch.rs`。
- D：`test/profiles/codex/**`、`crates/core/tests/p8_profile.rs`、`data/acceptance/P8/**`。

## 后果

- 正面：Profile 可整体替换且切换可审计；工具 schema 与 system prompt 分离，便于 cache；校验 fail-closed。
- 负面/代价：P8 只支持 `always/manual` 激活；file_glob/description 留后续；LoopRetryPolicy 与 llm RetryPolicy 两套字段需在 P13 对齐。
- 后续需要关注：P9 审批求值必须消费本契约的 ApprovalPolicy；P15 插件 Profile 必须 restrict-only。

## 参考

- SPEC §5.1–§5.3
- DEVELOPMENT-PLAN P8

## P8 实施记录（2026-12-07）

- 契约裁决：允许 `meta_user + stable`（§6 project-conventions 即此组合）；仅拒绝 meta_user 段正文包含工具 schema 特征键。不强制必须存在 identity 段。
- `ToolDeclaration` 增加 `parse_contract_version`（默认 1），用于 parser 兼容校验。
- `MaxRounds` 缺失即解析失败，不隐式无限；显式 `"infinite"` 时 hard_guards.max_rounds 必须有限非零。
- `ProfileManager::apply_before_user_message(&PromptContext)` 返回 `ProfileSwitchTrace { outcome, events, assembled }`；成功时 `assembled` 直接供本次请求，避免重复组装。
- pending 在成功/失败后都消费；失败后需重新 `request_switch`。`inject_pending_unchecked` 为测试缝，仅用于回滚路径。
- 事件序列 `profile/switching` → `profile/switched|switch_failed` 只返回给宿主，不直接写 SessionLog；`context/rules-selected` 事件 kind 尚未进 P2 注册表，接入宿主时登记。
- `when` 条件 P8 不求值：带 when 的 always 段记 skipped（reason 明确），留 P12。
- core 不依赖 llm：ModelRef/RiskLevel/OutputSafety 等为镜像类型，P13 收敛。
- 验收：profile 35 lib、p8_profile 14、p8_switch 9；codex profile 可挂载/组装。

# 0009 审批契约与 UX（P9）

- 编号：0009
- 标题：审批闭集、六步求值顺序、规则 tier、always_ask、审计对、审批 UI 卡片
- 日期：2026-12-07
- 状态：已接受（P9 实施依据）
- 决策者：主代理

## 背景

P9 把审批做成宿主硬机制：插件/hook 只能收紧不能放宽，任何模式都不能自动批准显式 ask/always_ask，拒绝与取消分离，审计可回放。P9 先在 core 实现求值与状态机，UI 提供卡片组件；P10/P13 再把真实工具执行/审批等待接入 projection 与 Tauri。

## 决定

### 1. 闭集类型

```rust
pub enum ApprovalOutcome { AllowedOnce, Rejected, Cancelled, Unavailable }

pub enum ApprovalDecision {
  Approved,
  ApprovedForSession,
  ApprovedExecpolicyAmendment(ExecRule),
  Denied { rejection: String },
  Abort,
}

pub struct ApprovalRequest {
  pub agent_id: String,
  pub correlation_id: String,
  pub subject: ApprovalSubject,
  pub reason: String,
  pub args_hash: String,
  pub always_ask: bool,
}

pub enum ApprovalSubject {
  ToolCall { call_id: String, tool_name: String, args_summary: String },
  Command { argv: Vec<String>, cwd: String, call_id: Option<String> },
}

pub struct ApprovalResult {
  pub outcome: ApprovalOutcome,
  pub decision: Option<ApprovalDecision>,
  pub matched_rule: Option<RuleRef>,
  pub audit: ApprovalAudit,
}
```

- answerer 返回 `ApprovalDecision`；服务映射：`Approved→AllowedOnce`、`Denied→Rejected`、`Abort→Cancelled`、`ApprovedForSession/Amendment→AllowedOnce` + 记录 grant/rule；缺失、抛错、非闭集值 → `Unavailable` 并记 `approval/invalid-answer`。
- 未知绝不视为批准。

### 2. 策略与规则

```rust
pub struct ApprovalPolicy {
  pub mode: ApprovalMode,              // untrusted|on_request|granular|never
  pub granular: Option<GranularPermissions>,
  pub exec_rules: Vec<ExecRule>,       // pattern → allow|prompt|prompt_user
  pub capability_rules: Vec<CapabilityRule>,
  pub guardian_review: bool,
}
pub enum RuleEffect { Deny, Ask, Allow }
pub struct CapabilityRule { capability: Capability, match_pattern: Option<String>, exclude: Option<String>, effect: RuleEffect, tier: u8, priority: i32 }
pub struct ExecRule { pattern: String, decision: ExecDecision, tier: u8, priority: i32 }
```

- tier：admin 5 > team 4 > user 3 > workspace 2 > session 1；同 scope 内 tier 降序、层内 priority 降序**首条命中**；`deny` 全局优先，任何 allow 不能覆盖。
- 跨 scope 不做“后者覆盖前者”，而是最严格者胜（deny > always_ask > ask > allow）。
- `always_ask=true` 的请求：跳过 allow 规则与模式放行，直接进入 ask 通道；deny 仍然优先；任何 hook/插件 allow 不能清除该标记。
- `mode=never`：在 waterfall 之前确定性 `Rejected`；之后的 answerer 无法绕过。
- `mode=untrusted`：默认 ask；`granular` 关闭的类别 → 直接 `Rejected`（不进 answerer）。

### 3. 六步求值顺序（宿主固定）

1. **hooks**：`before(request, ctx) -> HookVerdict`；`Deny|Ask|None`，`Allow` 被忽略（只能收紧）。
2. **deny 规则**：任一命中 → `Rejected`（bypass 模式仍生效）。
3. **ask 规则**：任一命中 → 进入审批（bypass 下仍询问）。
4. **权限模式**：never/untrusted/granular/plan 等；plan 模式阻断非只读调用。
5. **allow 规则**：命中且未被前面收紧 → `AllowedOnce`。
6. **answerer waterfall**：UI 人类通道、伙伴、自动化桥；第一个有效返回者占有决策槽；全部 unavailable → `Unavailable`。

- hook 超时/panic/非法值 → 视为 Deny（fail-closed）。
- deny 规则不受 bypass 影响；ask 规则在 bypass 下仍询问；`dontAsk` 直接拒绝不进 answerer。
- 任何模式都不自动批准：显式 ask、always_ask、需交互工具、关键路径删除、跨会话消息、越界读写。
- **live-guard**：每次 evaluate 读取当前 policy 快照，不缓存 UI 的 allow/deny。

### 4. Answerer 与取消

```rust
pub trait ApprovalAnswerer: Send + Sync {
  fn id(&self) -> &str;
  fn answer(&self, request: &ApprovalRequest, deadline_ms: u64) -> AnswererResponse;
}
pub enum AnswererResponse {
  Decision(ApprovalDecision),
  Unavailable,
  Cancelled,
}
```

- waterfall 按注册顺序；第一个返回 `Decision` 的 answerer 生效；`Unavailable` 继续下一个；`Cancelled` 立即 `Cancelled`。
- 超时按 `Unavailable` 继续；全部耗尽 → `Unavailable`（不是 rejected）。
- `cancel(correlation_id)`：pending → `Cancelled`；会话 teardown/task switch 必须 `settle_all()` 显式取消所有 pending。
- `cancelled`（未决/关闭/超时/断线）与 `rejected`（明确拒绝，带理由回灌模型）在文案与审计上区分；取消后不得继续操作。
- 拒绝文案固定包含“已拒绝，不要重试”；编辑类必须明确“文件未修改”。
- 审批等待是 loop 的一等相位（`AwaitingPermission`），不是工具执行旁路。

### 5. 会话授权与 amendment

- `ApprovedForSession` 生成的 grant 由**核心**创建，必须绑定具体资源：shell 命令/程序（不是仅工作目录）、工具 name + args_hash 前缀、capability+match。
- grant 默认仅当前会话；跨会话记住必须显式选择 workspace/user scope 并二次确认；禁止全局默认记住。
- `ApprovedExecpolicyAmendment(rule)` 由核心写入 session/workspace/user scope；写 `approval/rule-added` 审计；可撤销。
- 任何 allow 规则不能覆盖受保护路径：`.git/**`、`.vscode/**`、AGENTS.md、规则/审批/插件配置本身；写审批/规则配置永远拒绝。
- 参数级动态策略只能收紧：动态检查器只能在基线结果上把 allow 收紧为 ask/deny。

### 6. 审计

```rust
pub struct ApprovalAudit {
  pub asked: ApprovalAuditEvent,
  pub decided: ApprovalAuditEvent,
}
pub trait AuditSink {
  fn write(&self, event: &ApprovalAuditEvent) -> Result<(), AuditError>;
}
```

- 每次询问追加 `approval/asked`，结论后追加 `approval/decided`（log-only，不进模型转录）。
- 审计写入失败 → 请求 `Rejected`（fail-closed），不得执行。
- 审计事件不写正文/密钥/绝对路径；只写 correlation_id、subject hash、args_hash、outcome、rule ref。
- 策略是日志数据（`approval/policy`），唯一写路径 `set_approval_policy`。

### 7. headless / plan / 进程边界

- `ApprovalContext { headless: bool, plan_mode: bool, interactive: bool }`。
- headless：任何需要 ask 的决定确定性映射 `Rejected`（无交互通道）。
- plan 模式：非只读工具调用直接拒绝/要求退出 plan；工具集保持不变（prompt cache）。
- 子代理审批：权限 = 父策略 ∩ 子策略，更严格者胜；子代理 allow 不能扩大父权限。

### 8. UI 契约（P9 组件级）

```ts
type ApprovalKind = 'command' | 'edit' | 'delete' | 'mcp'
interface ApprovalCardModel {
  itemId: string
  correlationId: string
  kind: ApprovalKind
  title: string
  reason: string
  riskLevel: 'low'|'medium'|'high'|'critical'
  command?: { argv: string[]; cwd: string }
  edit?: { path: string; diff: string }
  delete?: { paths: string[] }
  mcp?: { serverId: string; toolName: string; args: unknown }
  actions: ('approve'|'deny'|'abort'|'approve_for_session')[]
  argsHash: string
}
```

- 卡片展示：命令 argv/cwd、编辑 diff、删除路径、MCP server/tool/args；按钮 approve/deny/abort/approve_for_session；拒绝理由输入；批准作用域（session/workspace/user）二次确认。
- UI 只提交 intent（`{type:'approval_decision', correlationId, argsHash, decision}`），不本地改变审批状态；等待投影/回执。
- P9 只交付组件 + mock 演示；真实 pending 审批接入 projection/Tauri 留 P10/P13（工具执行尚未接审批）。

### 9. 测试与验收

- 绕过用例：hook allow 不能放行 deny/ask；deny 在 bypass 下仍生效；ask 在 bypass 下仍询问；参数变化（args_hash 不匹配）审批失效；always_ask 不可被 allow 抹掉；never 在 waterfall 前 rejected；headless ask → rejected；invalid answer → unavailable + invalid-answer；取消 vs 拒绝；tier/priority 首条命中；跨 scope 最严格者胜；live-guard 改策略立即生效；teardown 全部 cancelled；审计失败拒绝；plan 模式非只读拒绝。
- UI 组件测试：四种卡片渲染、diff、拒绝理由、作用域确认、intent 载荷、不本地改状态。
- 验收脚本 `data/acceptance/P9/accept.sh|ps1` → `P9 ACCEPTANCE PASSED`。

### 10. 文件归属

- A：`crates/core/src/approval/{mod,types,policy,rules,evaluate}.rs`、`crates/core/src/lib.rs`、`tmp/p9/policy/**`。
- B：`crates/core/src/approval/{service,grants,audit}.rs`、模块内测试、`tmp/p9/service/**`。
- C：`ui/src/approval/**`、`ui/src/lib/approvalIntent.ts`、`tmp/p9/ui/**`。
- D：`crates/core/tests/p9_bypass.rs`、`data/acceptance/P9/**`。

## 后果

- 正面：审批成为 fail-closed 硬机制；规则/审计/取消语义可测试；UI 卡片可复用。
- 负面/代价：P9 尚未把真实工具执行/审批等待接入 projection；`Guardian` 只留接口；plan 模式仅求值不切工具集。
- 后续需要关注：P10 工具执行必须在流水线中调用本服务；P13 预算/终止与 `AwaitingPermission` 联动。

## 参考

- SPEC §6.1–§6.3、§3.2、§8.4
- DEVELOPMENT-PLAN P9

## P9 实施记录（2026-12-07）

- `approval::types` 复用 P8 `ApprovalPolicy/ApprovalMode/PermissionMode/GranularPermissions/RuleEffect/ExecRule/ExecDecision/CapabilityRule/Capability`，不重复定义；新增 `ApprovalRequest.capability/read_only`（plan/granular 判定）。
- 求值顺序落地为 hooks → deny → ask → protected-path → mode → allow/grant → ask；`PreAnswer { AllowedOnce, Denied, Ask, Unavailable }`。
- **受保护路径**：`.git/.vscode/AGENTS.md` 等命中 deny/ask 后强制降级为 Ask，allow 规则/会话 grant/amendment 均不能自动放行；写审批/规则/插件配置直接 Denied。
- `ApprovalService`：live-guard、waterfall、每 answerer 线程级硬超时（`recv_timeout`，超时=Unavailable，worker detach）、pending/cancel/settle、grant、amendment、asked/decided 审计；审计失败→Rejected。
- 拒绝文案含“已拒绝，不要重试”；edit/delete 追加“文件未修改”。
- UI：ApprovalCard/DiffView/RejectionInput/ScopeConfirm + approvalIntent；49 个 UI 测试；不接 Tauri/投影，宿主回执前不改本地状态。
- 事件：`approval/asked|decided|policy` 已在 P2 registry；`invalid-answer`/`rule-added` 目前走 AuditSink 独立记录，未进 EventRegistry。
- 残余：ask 规则命中后 `ApprovalResult.matched_rule` 未带出（审计小缺口）；guardian 仅接口；plan 模式只求值不切工具集；exec pattern 不解析 shell 复合命令（P10）。
- P10/P13 必须把真实工具执行接到本服务，并把 pending 审批映射到 projection/inbox 与 Tauri intent。

# 0018 外部运行时契约（P16）

- 编号：0018
- 标题：外部 Agent 描述符、detect/launch/resume、状态仲裁、只读 PTY、发送文本审批、布局恢复
- 日期：2026-12-07
- 状态：已接受（P16 实施依据；用户要求继续并发开发）
- 决策者：主代理

## 背景

P15 交付插件生态与 Web 只读端。P16 把 Claude Code / Codex 等外部 agent 作为受控运行时接入：
只读聊天、结构化状态、审批后发送文本；不做自动写入、不做远程 relay。

## 决定

### 1. 描述符（`crates/core/src/agent_runtime/`）

严格按 SPEC §3.3 的 `AgentRuntimeDescriptor`（纯数据），字段：

```rust
pub struct AgentRuntimeDescriptor {
  pub id: String,                     // ^[a-z0-9][a-z0-9-]*$
  pub display_name: String,
  pub tags: Vec<String>,
  pub detect: DetectSpec { process_names: Vec<String>, env_hint: Option<String> },
  pub launch: LaunchSpec { argv: Vec<String>, cwd: "workspace" },
  pub resume: Option<ResumeSpec { kind: "id"|"path", argv_template: Vec<String> }>,
  pub state_sources: Vec<StateSource>, // 有序：hook|osc|screen|process
  pub screen_manifest: Option<ScreenManifest { version: String, rules: Vec<ScreenRule>, signature: Option<String> }>,
  pub transcript: Option<TranscriptSpec { adapter_id, format: "jsonl", locate: "session_path"|"derived" }>,
  pub capabilities: RuntimeCapabilities { can_prompt, can_approve, can_resume, can_stream_transcript },
}
```

- 校验：id、argv 非空、`cwd=workspace`、resume 模板必须含 `{session_ref}`、state_sources 非空且无重复、
  screen rules id 唯一/pattern 可编译、capabilities 与 resume/transcript 一致。
- `detect(descriptor, process_names: &[String], env: &BTreeMap<String,String>) -> bool` 纯函数：
  进程名大小写不敏感匹配；env_hint 存在即命中（只用于提示，不作为唯一依据）。
- 内置 3 份 `test/runtimes/{claude-code,codex,generic}/descriptor.json`（自写，不复制外部提示词）。

### 2. 状态仲裁

```rust
pub enum RuntimeStatus { Idle, Working, Blocked, Unknown }
pub enum StateSource { Hook, Osc, Screen, Process }
pub struct StateSignal { pub source: StateSource, pub status: RuntimeStatus,
                         pub rule_id: Option<String>, pub evidence: Option<String>, pub observed_at_ms: u64 }
pub struct RuntimeDecision { pub status: RuntimeStatus, pub source: StateSource,
                             pub rule_id: Option<String>, pub evidence: Option<String>,
                             pub fallback: bool }
```

- 优先级：`hook`/`osc` > `screen` > `process`；同优先级取最新。
- 可见审批框可把非 blocked 提升为 `Blocked`（source=Screen，rule_id=`visible-approval`）。
- 无任何信号：已知 agent 回退 `Idle` 且 `fallback=true`；未知 agent `Unknown`。
- `idle/unknown` 绝不等于可发送文本：发送必须再过审批。
- `explain() -> String` 输出 decisions 链（source/rule/evidence/timestamp）。
- 事件 `runtime/state-changed {runtimeId, from, to, source, ruleId, evidence}`。

### 3. 会话与恢复

- `RuntimeSessionMeta { runtime_id, native_session_ref: Option<String>, resume_argv: Vec<String>,
  cwd, workspace_key, pane_id: String, pinned: bool, started_at }`，存 `<data>/runtimes/sessions.json`（原子写）。
- 恢复：按 pane_id 重建；resume 模板替换 `{session_ref}`；ref 缺失/非法 → 保留空 pane 并标
  `resume_unavailable`（不删除 pane）；pinned 的 runtime 不被自动替换。
- 关闭：结束 PTY、保存 meta（除非用户显式遗忘）。

### 4. PTY 与只读聊天

- 宿主用 `portable-pty` 启动描述符 argv（cwd=会话工作区），输出按行追加到 runtime transcript（内存 ring + 可选 artifact）；
  不注入 stdin 自动文本。
- `runtime_launch(descriptor_id, workspace, pane_id) -> {runtimeId, paneId, pid}`；启动前审批
  `ApprovalSubject::Command{argv, cwd}`（capability Shell，always_ask）。
- `runtime_send_text(runtime_id, text)`：**默认拒绝自动发送**；必须经审批（同 Command 语义，
  args_hash 绑定 runtime+text），批准后写 stdin + 换行；未批准返回 `rejected` 并写审计。
- `runtime_output(since_seq)` 返回增量；`runtime_close`；`runtime_state` 返回 decision+explain。

### 5. UI

- 右侧面板新增“运行时”tab：描述符列表（detect 状态）、启动、状态徽章（idle/working/blocked/unknown + source）、
  只读 transcript（等宽、自动滚动、可暂停）、发送输入框（禁用直到审批通过；显示“需要审批”）、
  关闭/pin、resume 状态。
- 执行位置标注“外部运行时 · 只读聊天”；不提供“自动写入”。
- 窄屏保持可用；失败可重试。

### 6. 事件

新增 session Emit kinds：`runtime/started`、`runtime/exited`、`runtime/state-changed`、
`runtime/output`（截断摘要）、`runtime/send_blocked`、`runtime/resumed`、`runtime/resume_unavailable`；
registry 计数同步。

### 7. 测试与验收

- A：描述符校验/detect/screen 规则、仲裁优先级/审批提升/fallback/explain、三份内置描述符。
- B：PTY 启动/输出/关闭（fake agent 脚本：PowerShell 打印状态与回显）、发送文本审批拒绝/批准、
  resume 模板/ref 失效保留 pane、meta 原子写、事件。
- C：UI 运行时 tab 交互（启动/状态/只读输出/发送审批/pin/resume）、设置无新配置。
- D：`data/acceptance/P16/accept.sh|ps1` → `P16 ACCEPTANCE PASSED`；回归 P15/H1。
- 手工：用 test/runtimes 的 mock 脚本在 Windows 启动/发送/关闭；不真实调用 Claude/Codex。

### 8. 文件归属

- A：`crates/core/src/agent_runtime/**`、`crates/core/tests/p16_runtime.rs`、registry runtime kinds、`tmp/p16/a/**`。
- B：`src-tauri/src/runtime_host.rs`（新）+ state/commands/lib/build/capabilities、`crates/engine` 仅必要接线、`tmp/p16/b/**`。
- C：`ui/src/runtime/**`、`ui/src/panels/SidePanel.tsx`、`panels.css`、`tmp/p16/c/**`。
- D：`test/runtimes/**`、`data/acceptance/P16/**`、`tmp/p16/d/**`。

### 9. 风险

- 外部 agent 的真实状态不可靠：只做信号仲裁与 explain，不保证语义正确。
- 发送文本是显式审批的高风险动作；默认禁用自动发送。
- PTY 不隔离外部 agent（P17 再评估）；仅本机。

## P16 实施记录（2026-12-07）

- core `agent_runtime`：描述符/校验/detect、状态仲裁（hook/osc > screen > process、visible-approval 提升、fallback、explain）、ScreenManifest 编译/匹配、RuntimeSessionStore（原子 JSON、pinned、resume 规划、ref 缺失保留 pane）、runtime/* 事件（65→72）。
- 宿主：描述符内置+用户加载、tasklist detect、portable-pty 启动/输出/关闭、launch/send_text 均走 ApprovalService（Command/Shell/always_ask、args_hash 绑定）、runtime_pin/set_native_session_ref、resume、崩溃/退出、11 个 runtime 命令三处 ACL。
- UI：右面板“运行时”tab（描述符/detect/启动/状态徽章/explain/只读 transcript 增量/发送审批/pin/resume/close）。
- fixtures：`test/runtimes/{claude-code,codex,generic}` + mock-agent.ps1/.cmd。
- 验收：`data/acceptance/P16/accept.sh|ps1` → **P16 ACCEPTANCE PASSED**（core 628、p16_runtime 20、p16_integration 12、P15 回归、src-tauri 79、UI 223 tests + build/lint、p4_acl 3）。
- 残余：Windows PTY 发送用 `\r`；每个描述符同时一个活动 pane；重启后非活动 pane 状态 unknown；hook/osc 生产者未实现（仅 screen/process）；transcript 不持久化；runtime_sessions 全局不过滤会话。

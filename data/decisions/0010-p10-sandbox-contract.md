# 0010 沙箱与执行世界契约（P10）

- 编号：0010
- 标题：SandboxPolicy、ProviderCapabilities、confine(argv)、Windows 受限令牌/AppContainer + 能力 SID ACL、写入意图门
- 日期：2026-12-07
- 状态：已接受（P10 实施依据）
- 决策者：主代理

## 背景

P7 的 shell/文件工具目前直接运行在宿主环境；P10 必须让命令执行经过沙箱，且不可用时 fail-closed。Windows 没有 portable 的“目录级沙箱”原语，需要显式声明能力与降级理由，不能把宿主 shell 伪装成沙箱。

## 决定

### 1. 类型

```rust
pub enum SandboxMode { ReadOnly, WorkspaceWrite, DangerFullAccess }

pub struct SandboxPolicy {
  pub mode: SandboxMode,
  pub workspace_root: PathBuf,
  pub additional_writable_roots: Vec<PathBuf>,
  pub session_id: Option<String>,
}

pub struct SandboxProviderCapabilities {
  pub read_isolation: bool,
  pub write_isolation: bool,
  pub network_isolation: bool,
  pub requires_admin_setup: bool,
  pub enforcement: Enforcement,        // Full | Partial
  pub degraded_reasons: Vec<String>,
}

pub struct ConfinedArgv {
  pub argv: Vec<String>,
  pub enforcement: Enforcement,
  pub denial_signatures: Vec<String>,
  pub runner_failure_rules: Vec<String>,
}

pub trait SandboxProvider: Send + Sync {
  fn id(&self) -> &str;
  fn capabilities(&self) -> &SandboxProviderCapabilities;
  fn confine(&self, argv: &[String], policy: &SandboxPolicy, cwd: &Path) -> Result<ConfinedArgv, SandboxError>;
}
```

- `DangerFullAccess`：直接返回原 argv，`enforcement=Full`（不调用沙箱），仅允许显式选择。
- 无可用 provider / 能力不满足策略 → `SandboxError::Unavailable { policy, reasons }`，**不降级到宿主 shell**。
- 提权重试 = 用更宽策略的新调用，不得在旧调用内偷偷放宽。

### 2. 策略与能力匹配

- `ReadOnly`：要求 `write_isolation=true`；读隔离不强制，但 `read_isolation=false` 必须在 `degraded_reasons` 标注。
- `WorkspaceWrite`：要求 `write_isolation=true`；只允许 workspace_root 与 additional_writable_roots 可写。
- 任何策略要求网络隔离而 provider `network_isolation=false` → `Unavailable`（P10 不承诺网络隔离）。
- `requires_admin_setup=true` 且当前进程无所需权限 → `Unavailable`；不得静默提权。
- provider 必须如实声明 `enforcement`；`Partial` 时返回 `degraded_reasons`，调用方/UI 必须展示。

### 3. Windows provider（MVP）

优先实现 **AppContainer + 能力 SID ACL**；若当前环境不可用，退化为 **受限令牌 + 能力 SID ACL**；两者都不满足策略 → `Unavailable`。

- 每个 workspace 生成/复用一个 capability SID（AppContainer profile 或随机 SID）；ACL 只授予该 SID：
  - workspace_root：ReadOnly → 读/执行；WorkspaceWrite → 读/写/执行；
  - additional_writable_roots 同理；
  - 系统目录靠 Everyone/Users 只读访问（不得授予写）。
- 子进程用该 capability SID 的安全上下文启动（AppContainer `SECURITY_CAPABILITIES` 或 restricted token）；`cwd` 必须是 workspace_root 或允许目录。
- 拒绝 reparse point/junction 的 workspace_root 与 additional roots（canonicalize + `FILE_ATTRIBUTE_REPARSE_POINT` 检查）；执行目标路径不得穿越。
- ACL 持久副作用必须记录到 `<data>/sandbox/acl-<sid>.json`，提供 `cleanup_workspace_acl()`；卸载/删除 workspace 时清理。
- 无法创建 ACL/令牌/进程 → `Unavailable` 或 `SpawnFailed`，不得回退到 `std::process::Command`。
- 网络隔离不支持；`network_isolation=false`。
- `denial_signatures`：Windows access denied 文本/错误码；`runner_failure_rules`：启动失败分类。

### 4. confine 与执行

- `confine` 只做 argv/策略/能力校验并返回 `ConfinedArgv`；真正 spawn 由 `ExecutionWorld`：
  ```rust
  pub struct ExecutionWorld { provider: Arc<dyn SandboxProvider> }
  impl ExecutionWorld {
    pub fn run(&self, argv: &[String], policy: &SandboxPolicy, cwd: &Path, timeout: Duration) -> Result<ExecOutcome, SandboxError>;
  }
  ```
- `ExecOutcome { exit_code, stdout, stderr, truncated, enforcement, degraded_reasons }`。
- 工具 shell/exec 必须走 `ExecutionWorld`；`danger-full-access` 也要经过显式策略检查。
- 超时 kill 进程树；失败分类不 panic。

### 5. 写入意图门与外部目录

- `WriteIntent { call_id, paths, new_bytes, external: bool }` 由工具层在写入前记录（P9 遗留）。
- `fs_pipeline` 对外部路径（workspace 外）不再只返回 `ExternalPath`：
  - 有审批服务时构造 `ApprovalRequest { subject: ToolCall/Command, reason: "write outside workspace", ... }`；
  - 批准后仅对本次路径放行，并写 `approval/decided`；拒绝则不写；
  - 无审批服务（headless/测试）→ 直接拒绝（fail-closed）。
- 受保护路径（.git/AGENTS.md/审批配置）仍然永远拒绝，审批不能覆盖。
- 写入意图门必须在文件锁与写之前执行；失败不得留下半文件。

### 6. 测试与验收

- 纯策略测试：模式/能力匹配、DangerFullAccess、Unavailable、degraded reasons、admin 缺失。
- Fake provider：`confine` 返回受限 argv；`ExecutionWorld` 在 Unavailable 时不 spawn。
- Windows 实测（若环境支持）：
  - workspace 内写成功；workspace 外写被拒绝（access denied）；
  - junction/reparse workspace 拒绝；
  - `danger-full-access` 可写外部（显式）。
- 安全测试：路径穿越、`..`、绝对路径、symlink/junction、附加可写根越界、能力不满足 fail-closed。
- 写入意图门：外部路径无审批拒绝、有审批放行、受保护路径拒绝。
- 验收脚本 `data/acceptance/P10/accept.sh|ps1` → `P10 ACCEPTANCE PASSED`。

### 7. 文件归属

- A：`crates/sandbox/src/{lib,types,error,provider,execution}.rs`、`crates/sandbox/Cargo.toml`、根 Cargo.toml、`tmp/p10/core/**`。
- B：`crates/sandbox/src/windows/**`、`tmp/p10/windows/**`。
- C：`crates/sandbox/tests/p10_security.rs`、`crates/tools/tests/p10_write_gate.rs`、`data/acceptance/P10/**`。
- D：`crates/core/src/fs_pipeline/**` 的 WriteIntent/外部审批集成、`crates/tools/src/**` 的 ExecutionWorld 接线、`tmp/p10/integration/**`。

## 后果

- 正面：命令执行不再默认跑在宿主；能力不满足即拒绝；ACL 副作用可清理。
- 负面/代价：Windows 沙箱实现依赖 OS API，可能只能 `Partial`；网络隔离不承诺；danger-full-access 是显式逃生门。
- 后续需要关注：Linux/macOS provider 后续补；P13 预算/终止与沙箱超时联动；外部 agent PTY 仍按 `partial` 标注。

## 参考

- SPEC §7、§3.2、§15
- DEVELOPMENT-PLAN P10
- data/research/tauri-sandbox.md

## P10 实施记录（2026-12-07）

- `SandboxPolicy` 增加 `network: NetworkPolicy`（inherit/allow/deny）；非 danger 模式要求 write_isolation，NetworkPolicy::Deny 要求 network_isolation；`requires_admin_setup` 按 fail-closed 处理。
- Windows provider（非管理员实测）：
  - read-only：AppContainer（Low IL）+ package SID 读/执行 ACE；失败回退 WRITE_RESTRICTED token + capability SID 只读 ACE。
  - workspace-write：WRITE_RESTRICTED token（restricting SID = 每工作区 capability SID）+ workspace/additional roots 可继承写 ACE；AppContainer 不用于原地写普通 Medium IL 文件。
  - junction/reparse root 拒绝；cwd 必须在 workspace 内；ACL 记录到 `<data>/sandbox/acl-<sid>.json`，可 `cleanup_workspace_acl`。
  - 不提供读隔离与网络隔离；`enforcement` 如实 Full/Partial + degraded reasons。
- **安全门禁**：`SandboxProvider::execute_confined` 是唯一生产启动路径；`ExecutionWorld::run` 在 confine 后必须由 provider 实现启动，provider 返回 None（无执行后端）→ `Unavailable`，绝不回退 std::process::Command。FakeProvider 实现该方法仅供测试；danger-full-access 是唯一显式 host spawn。
- `fs_pipeline`：新增 WriteIntent + ExternalWriteGate；外部写无 gate → 拒绝，有审批 → 仅本次 intent 放行；受保护路径（含工作区内 `.git/AGENTS.md` 等）在 hook/gate 前拒绝；写失败不留半文件。
- tools：新增 `sandbox_exec` 并注册；`shell_exec` 在注入 ExecutionWorld 时改为受限非交互执行，无 sandbox 时仍走 P7 PTY（宿主必须显式注入才受限）。
- 测试：sandbox 51 lib + p10_security 17；p10_write_gate 11；Windows 实测 workspace 内写成功、外部写拒绝、additional root 边界、junction/cwd 逃逸拒绝、超时杀树。
- 残余：读/网络隔离不承诺；ACL 持久副作用需清理；cmd 下 additional-root 绝对路径有 verbatim 路径 quirk；PTY 无 sandbox 时为 partial。

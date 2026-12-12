# 0019 插件隔离契约（P17）

- 编号：0019
- 标题：可执行插件独立进程 + JSON-RPC 能力桥 + 沙箱启动 + 信任分档 + 崩溃隔离
- 日期：2026-12-07
- 状态：已接受（P17 实施依据）
- 决策者：主代理

## 背景

P15 的插件仍是声明式、进程内受信；P17 为**可执行插件**提供真隔离：
独立子进程 + 能力网关代理 + 沙箱启动 + 崩溃不影响会话。不做 WASM（后续）。

## 决定

### 1. 可执行插件声明

- 复用 `plugin.json`：`extension.main` 作为插件可执行入口（相对插件目录，禁止 `..`/绝对路径）；
  `extension.host.args`（可选字符串数组，保留在 extra）作为参数；无 `main` = 声明式插件，继续进程内加载。
- 校验新增：`main` 路径必须位于插件目录内、文件存在、可执行；`extension.host` 未知字段保留。
- 声明式插件与可执行插件可共存；同一 id 只能一种。

### 2. 协议（`core/plugin_host`）

JSON-RPC 2.0 over stdio（一行一条）：

Host → Plugin：
- `initialize {hostVersion, pluginId, grants}` → `{protocolVersion, capabilities}`
- `capability/call {requestId, capability, payload}` → `{requestId, ok, payload|error}`
- `capability/subscribe {requestId, capability, filter}` → `{requestId, subscriptionId}`
- `shutdown {}` → `{}`

Plugin → Host（通知）：
- `ready {protocolVersion}`
- `event {subscriptionId, payload}`
- `log {level, message}`（只进审计，不写正文）

- 严格 schema；未知 method/字段 → `InvalidProtocol`；requestId 必须回显；超时（默认 10s）→ `Timeout`。
- 插件不得直接调用 Tauri/fs/shell；所有宿主能力经 `capability/call`，宿主侧仍走 P15 `CapabilityGateway`（查表→schema→grant→audit）。
- 订阅事件由宿主投递；插件崩溃自动退订。

### 3. 启动与沙箱

- `PluginHost::launch(plugin, grants)`：
  - 必须经 `ExecutionWorld`/`SandboxProvider` 启动；无 sandbox → `HostError::Unavailable`，**绝不 host spawn**；
  - 工作目录 = 插件目录；env 只传白名单（PATH 最小化、`WITCODE_PLUGIN_ID`），不传 API key/密钥；
  - stdout/stdin 为协议专用；stderr 进 ring + 审计（截断）。
- 处理器：`HostState { Stopped, Starting, Ready, Crashed, Unavailable }`；同一插件单实例。
- 崩溃：子进程退出 → `Crashed`，在飞请求全部失败（`Crashed`），订阅清空，插件自动 disable（记录），不影响会话/turn；`restart` 需显式命令。
- 退出：`shutdown` 等待 2s，超时 kill；保存状态。

### 4. 信任分档

```rust
pub enum PluginTrustTier { DeclarativeInProcess, ExecutableSandboxed }
```

- 声明式插件：P15 进程内受信（审计标签）。
- 可执行插件：必须 `ExecutableSandboxed`；未签名为默认档，签名只是展示标签，不降低沙箱。
- UI 显示档位/隔离方式/最近崩溃；不允许把可执行插件标为进程内受信。

### 5. 事件

新增 session Emit kinds：`plugin/host_started`、`plugin/host_crashed`、`plugin/host_stopped`、
`plugin/host_unavailable`、`plugin/host_message`；registry 计数同步。

### 6. 命令/UI

- Tauri（三处 ACL）：`plugin_host_status(plugin_id)`、`plugin_host_start(plugin_id)`、
  `plugin_host_stop(plugin_id)`、`plugin_host_restart(plugin_id)`、`plugin_host_call(plugin_id, capability, payload)`。
- UI 插件面板增加“隔离”区：挡位、HostState、最近崩溃/退出码、启动/停止/重启、调用测试；
  错误可读、失败可重试；不新增依赖。

### 7. 迁移与兼容

- `data/PLUGIN-ISOLATION.md`：声明式→可执行插件迁移说明；协议/权限/沙箱/崩溃语义；
  哪些 P15 能力仍可用、哪些不再提供（fs/shell 代理永远不提供）。
- 兼容层：无 `main` 的插件保持 P15 行为；有 `main` 的插件不进入声明式 loader。

### 8. 测试与验收

- A：协议编解码/严格 schema/超时/requestId/订阅/崩溃（内存 duplex）、路径禁止 traversal、无 sandbox fail-closed、事件。
- B：Tauri 命令、沙箱启动接线、崩溃自动 disable、密钥不注入 env、ACL、单实例。
- C：UI 隔离区/状态/崩溃/重启/调用测试。
- D：`test/plugins/echo-host`（Node 脚本，JSON-RPC echo/crash）、`data/acceptance/P17/accept.sh|ps1` →
  `P17 ACCEPTANCE PASSED`；回归 P15/P16。
- 手工：`just dev` + echo host 启动/调用/崩溃/重启；沙箱无后端时确认 Unavailable 且不 spawn。

### 9. 文件归属

- A：`crates/core/src/plugin_host/**`、`crates/core/tests/p17_host.rs`、registry 事件、`tmp/p17/a/**`。
- B：`src-tauri/**`（plugin_host 管理/命令/ACL）、`crates/core/src/agent_runtime` 只读、`tmp/p17/b/**`。
- C：`ui/src/plugins/**`（隔离区）、`ui/src/panels/**` 仅必要、`tmp/p17/c/**`。
- D：`test/plugins/**`、`data/acceptance/P17/**`、`data/PLUGIN-ISOLATION.md`、`tmp/p17/d/**`。

### 10. 风险

- 沙箱后端当前仅 Windows provider；其他平台 launch 返回 Unavailable（不 host spawn）。
- 不做 WASM、不做签名验证/发布者信任链；签名只是标签。
- 插件协议是自定义 v1，不承诺跨版本兼容；迁移文档说明。

## P17 实施记录（2026-12-07）

- `core/plugin_host`：JSON-RPC stdio 协议 v1（initialize/ready/call/subscribe/shutdown/event/log）、严格 schema/requestId 双回显、超时、MemoryDuplexTransport、HostState/TrustTier、路径 traversal/绝对路径/越界拒绝、崩溃清在飞/订阅、显式 restart、事件 5 kinds（registry 72→77）。
- `crates/sandbox`：新增流式 `spawn_streaming` + `SandboxChild`（CreatePipe/受限令牌/AppContainer、stdin/stdout/stderr、wait/kill），真实子进程可达；无后端仍 Unavailable。
- 宿主：HostRuntime 管理可执行插件（trusted/enabled/consent 门禁）、沙箱 transport、env 白名单、stderr ring/审计、崩溃自动 disable、plugin_host_status/start/stop/restart/call 五命令 ACL；plugin_host_call 宿主能力走 CapabilityGateway。
- UI：插件卡片隔离区（tier/state/lastCrash/exitCode/沙箱说明/启动停止重启/调用测试/Unavailable 提示）；失败可重试。
- fixtures/文档：`test/plugins/echo-host`（Node JSON-RPC echo/crash）、`data/PLUGIN-ISOLATION.md`。
- 验收：`data/acceptance/P17/accept.sh|ps1` → **P17 ACCEPTANCE PASSED**（p17_host 11、p17_integration 7、sandbox streaming、P15/P16 回归、src-tauri 92、UI 237、p4_acl 3、fmt/clippy/workspace 全绿）。
- 残余：签名只是标签；无 WASM；沙箱仅 Windows provider；插件自定义能力不走 gateway closed table（宿主能力仍严格走）；真实 echo-host 手工启动待体验；Unix 可执行位不随 Windows git 跟踪。

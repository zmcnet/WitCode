# 插件隔离与迁移指南（P17）

- 契约来源：`data/decisions/0019-p17-plugin-isolation.md`
- 状态：P17 实施依据；协议为自定义 v1，不承诺跨版本兼容
- 适用对象：把 P15 声明式插件升级为可执行插件，或编写新的可执行插件

P17 为需要执行代码的插件提供**独立子进程 + JSON-RPC 能力桥 + 沙箱启动 + 崩溃隔离**。
声明式插件保持 P15 行为不变。本文说明两者的边界、协议、权限、沙箱、崩溃语义和迁移步骤。

---

## 1. 两种插件形态

| | 声明式插件 | 可执行插件 |
|---|---|---|
| 清单 | `plugin.json` 无 `extension.main` | `plugin.json` 有 `extension.main` |
| 运行位置 | 宿主进程内（P15 受信加载器） | 独立子进程（必须经沙箱启动） |
| 信任档位 | `DeclarativeInProcess` | `ExecutableSandboxed`（强制，不可降级） |
| 能力 | 清单声明工具/slot/hook，宿主注册 | 清单声明 + JSON-RPC `capability/call` 处理 |
| 崩溃影响 | 影响宿主 | 只影响插件实例；会话/turn 不受影响 |
| 签名 | 不涉及 | 只是展示标签，不降低沙箱 |

规则：

- 无 `main` = 声明式插件，继续走 P15 进程内 loader。
- 有 `main` = 可执行插件，**不进入**声明式 loader；同一 `id` 只能是其中一种。
- 不存在“可执行插件启动失败后回退为进程内受信”的路径。启动失败就是 `Unavailable`/`Crashed`。

---

## 2. 清单声明

可执行插件复用 `plugin.json`，只增加入口与参数：

```json
{
  "name": "echo-host",
  "version": "0.1.0",
  "description": "Executable plugin example",
  "extension": {
    "engines": { "witcode": "^0.1.0" },
    "main": "host.mjs",
    "activationEvents": ["onStartup"],
    "grants": ["sessions.read", "notifications"],
    "host": { "args": ["--fixture"] },
    "contributes": {}
  }
}
```

字段语义：

- `extension.main`：可执行入口，**相对插件目录**。禁止绝对路径、盘符和 `..`；文件必须存在且可执行。
- `extension.host.args`：可选字符串数组，启动时原样作为参数传入；未知 `extension.host`
  字段保留在清单 `extra` 中，不参与校验。
- `extension.grants`：权限申报，沿用 P15 闭集：`sessions.read`、`sessions.write`、
  `sessions.fullAccess`、`notifications`、`ui_slots`、`mcp`。未知 grant 一律拒绝。
- 插件目录名必须等于 `name`（P3 规则，`^[a-z0-9][a-z0-9-]{0,63}$`）。
- 声明式贡献点（tools/ui_slots/hooks）仍可声明；可执行代码负责处理宿主发来的能力调用。

入口必须是插件目录内的文件。Windows 上没有 POSIX 可执行位，宿主按清单校验文件存在性，
再通过沙箱后端启动；`.mjs`/`.js` 这类脚本入口由宿主按声明的解释器约定处理。
`test/plugins/echo-host` 是验收 fixture，不是产品插件，不应放进 `plugins/`。

---

## 3. 协议 v1

JSON-RPC 2.0 over stdio：**一行一个 JSON 对象**，UTF-8，不允许多行美化输出。
`stdout` 只承载协议；`stderr` 只承载诊断/日志。插件在 `stdout` 打印任何非协议内容都会被宿主视为
`InvalidProtocol`。

### 3.1 宿主 → 插件

| method | params | result |
|---|---|---|
| `initialize` | `{hostVersion, pluginId, grants}` | `{protocolVersion, capabilities}` |
| `capability/call` | `{requestId, capability, payload}` | `{requestId, ok, payload}` 或 `{requestId, ok:false, error}`（`error` 为字符串） |
| `capability/subscribe` | `{requestId, capability, filter}` | `{requestId, subscriptionId}` |
| `shutdown` | `{}` | `{}` |

### 3.2 插件 → 宿主（仅通知）

| method | params | 说明 |
|---|---|---|
| `ready` | `{protocolVersion}` | `initialize` 成功后发送，表示可接收调用 |
| `event` | `{subscriptionId, payload}` | 订阅事件；`subscriptionId` 必须原样回显 |
| `log` | `{level, message}` | 只进审计，不写会话正文 |

### 3.3 示例

初始化：

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"hostVersion":"0.1.0","pluginId":"echo-host","grants":["sessions.read","notifications"]}}
{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"1","capabilities":["echo","echo.events"]}}
{"jsonrpc":"2.0","method":"ready","params":{"protocolVersion":"1"}}
```

调用：

```json
{"jsonrpc":"2.0","id":2,"method":"capability/call","params":{"requestId":101,"capability":"echo","payload":{"hello":"world"}}}
{"jsonrpc":"2.0","id":2,"result":{"requestId":101,"ok":true,"payload":{"echo":{"hello":"world"}}}}
```

订阅：

```json
{"jsonrpc":"2.0","id":3,"method":"capability/subscribe","params":{"requestId":201,"capability":"echo.events","filter":{"intervalMs":100}}}
{"jsonrpc":"2.0","id":3,"result":{"requestId":201,"subscriptionId":1}}
{"jsonrpc":"2.0","method":"event","params":{"subscriptionId":1,"payload":{"seq":1}}}
```

关闭：

```json
{"jsonrpc":"2.0","id":4,"method":"shutdown","params":{}}
{"jsonrpc":"2.0","id":4,"result":{}}
```

### 3.4 严格性

- 未知 method、未知 params 字段、错误类型：`InvalidProtocol`（JSON-RPC 错误，code `-32600`/`-32601`/`-32602`）。
- JSON 解析失败：`-32700`；内部异常：`-32603`。
- `requestId` 必须回显；JSON-RPC `id` 必须与原请求一致。
- 单次调用默认 10s 超时；超时是宿主的 `Timeout` 错误，在飞请求不得继续被当作成功。
- 能力级失败放在 result 的 `{ok:false, error}` 内；协议级失败才用 JSON-RPC `error`。
- `shutdown` 后宿主等待 2s 让进程自行退出，超时 kill 并记录退出码。

---

## 4. 权限、能力网关与审计

- 插件不直接持有 Tauri 命令、`fs`、`shell`、`terminal` 或网络代理。
- 宿主派发 `capability/call` 前走 P15 `CapabilityGateway` 的固定流水线：
  **查表 → 输入 schema → grant 检查 → 审计 → 分派**。
- `initialize.grants` 是宿主传给插件的**已生效**权限；manifest 只申报，安装/信任/consent 阶段
  由用户确认。有效权限只会被收紧，不会被插件自行放宽。
- 授权链：`sessions.read ⊂ sessions.write ⊂ sessions.fullAccess`；其余独立。
- 审计写 `<data>/plugins/audit/<YYYY-MM-DD>.jsonl`，只记 `{ts, pluginId, capability, kind,
  grant, outcome, durationMs, errorCode?}`，不写正文、路径、提示词或密钥。
- 订阅由宿主投递；插件崩溃时宿主自动清空该插件订阅，不会继续投递。

**fs/shell/terminal 永远不代理**：任何 P15/P17 能力表都不提供文件系统、命令执行或终端代理。
需要这些能力的插件必须贡献核心工具或 MCP server，并走 §3.2 的工具流水线、审批与沙箱；
不得在插件进程内另开执行通道。

---

## 5. 启动、沙箱与环境

`PluginHost::launch(plugin, grants)` 必须：

1. 经 `ExecutionWorld`/`SandboxProvider` 启动；**没有可用 sandbox 时返回
   `HostError::Unavailable`，绝不 host spawn**。
2. 工作目录 = 插件目录。
3. 环境变量只传白名单：最小化 `PATH` 与 `WITCODE_PLUGIN_ID`；不传 API key、token、
   `*_SECRET*`、代理凭据或宿主 settings。
4. `stdin/stdout` 专用于协议；`stderr` 进宿主 ring buffer + 审计（截断，不写正文）。
5. 同一插件单实例；重复启动返回现有状态或明确错误，不并发起两个进程。

平台限制：当前只有 Windows sandbox provider。其他平台或未安装后端时，启动返回
`Unavailable`，插件保持不可用；不得降级为宿主进程内执行。

---

## 6. 生命周期与崩溃

`HostState`：

```text
Stopped -> Starting -> Ready
                     -> Crashed
                     -> Unavailable
Ready -> Stopped（shutdown）
Crashed -> Starting（显式 restart）
```

- `Stopped`：未运行，可启动。
- `Starting`：已创建进程，等待 `initialize` 响应 + `ready`。
- `Ready`：可接受 `capability/call` 与 `capability/subscribe`。
- `Crashed`：子进程异常退出（非零退出码/信号/协议中断）。
- `Unavailable`：没有沙箱或启动前置条件不满足；**没有进程被创建**。

崩溃语义：

- 子进程退出 → `Crashed`；所有在飞请求以 `Crashed` 失败。
- 该插件的订阅全部清空；不再投递事件。
- 插件自动 disable 并记录原因；**不影响当前会话、turn、审批或其它插件**。
- 不自动重启；UI/命令必须显式 `restart`，重启失败保持 `Unavailable`/`Crashed`。
- `--crash`（fixture 参数）用于验证“启动即退”的崩溃隔离路径。

事件：`plugin/host_started`、`plugin/host_crashed`、`plugin/host_stopped`、
`plugin/host_unavailable`、`plugin/host_message`；registry 计数与事件 kind 同步。

---

## 7. 信任分档与签名

```rust
pub enum PluginTrustTier {
    DeclarativeInProcess,
    ExecutableSandboxed,
}
```

- 声明式插件：P15 进程内受信，审计标签 `DeclarativeInProcess`。
- 可执行插件：强制 `ExecutableSandboxed`。
- 未签名插件就是默认档；索引里的 `official`/`verified` **只是展示标签**，
  不提供发布者信任链，也绝不允许把可执行插件标成进程内受信。
- UI 必须显示档位、隔离方式、最近崩溃/退出码；不允许隐藏 `Crashed`/`Unavailable`。

---

## 8. 从声明式迁移到可执行

### 步骤

1. **判断是否真的需要代码**：只声明工具/slot/hook 的插件继续用声明式；不要为了“看起来高级”而拆进程。
2. **加 `extension.main`**：入口放在插件目录内（如 `host.mjs`，无 `..`/绝对路径），
   在 `extension.host.args` 声明启动参数。
3. **声明权限**：只列真正需要的 grant；未知 grant 会导致清单校验失败。
4. **实现协议循环**：
   - 启动后不要输出任何非协议内容；
   - 处理 `initialize`，返回 `protocolVersion` 与 capabilities，再发 `ready`；
   - 处理 `capability/call`，回显 `requestId`，失败用 `{ok:false,error}`；
   - 处理 `capability/subscribe`，保存 `subscriptionId`，按过滤条件发 `event`；
   - 处理 `shutdown`，清定时器/句柄后退出；
   - 所有日志写 `stderr`。
5. **移除进程内假设**：不 import 宿主 crate、不调用 Tauri、不直接读写工作区、不 spawn shell。
   需要宿主数据时，把它建模成已授权 capability，由宿主派发；需要文件/命令时改为核心工具或 MCP。
6. **崩溃可接受**：任何未捕获异常都应按崩溃处理；不要在崩溃后尝试“自我恢复”或伪造成功。
7. **测试**：
   - 用 `test/plugins/echo-host` 对照协议；
   - 单测覆盖 initialize/call/subscribe/shutdown/未知字段/超时；
   - 用 `--crash` 验证崩溃隔离；
   - 在 `just dev` 中启动/调用/停止/重启，并确认无沙箱时是 `Unavailable` 且**没有进程**。

### 迁移对照

| P15 声明式做法 | P17 可执行做法 |
|---|---|
| 清单声明工具，宿主直接注册 | 清单仍可声明贡献点；运行逻辑放 `capability/call` |
| 直接读宿主状态 | 只使用 `initialize.grants` 允许的能力；宿主审计 |
| 进程内 hook 修改状态 | 通过能力调用返回结果；不得直接改宿主注册表 |
| 出错抛异常影响宿主 | 返回 `{ok:false,error}` 或让进程崩溃，由宿主隔离 |
| 无沙箱概念 | 必须经 `ExecutionWorld`；无后端 `Unavailable` |

### 兼容性

- 无 `main` 的插件完全保持 P15 行为，不需要迁移。
- 有 `main` 后不再进入声明式 loader；不要依赖“加载失败自动回退”。
- 协议 v1 是自定义契约，不承诺跨大版本兼容；升级宿主时按 changelog 适配。
- `extension.host` 的未知字段会保留，但 v1 只解释 `args`；扩展字段必须容忍被忽略。

---

## 9. 不能做的事

- 不能在插件进程内直接调用 Tauri 命令、宿主 `fs`/`shell`/`terminal` 或读取宿主密钥。
- 不能通过环境变量、命令行或配置文件获取 API key/secret；宿主只注入白名单 env。
- 不能绕过 `CapabilityGateway` 的查表/schema/grant/audit 流水线。
- 不能在没有沙箱后端时要求宿主“先跑起来再说”；必须 `Unavailable`。
- 不能把崩溃包装成成功响应；宿主以进程退出和在飞请求失败为准。
- 不能把签名/索引标签当作安全边界；沙箱和权限表才是边界。

---

## 10. 测试与验收

- `test/plugins/echo-host/`：Node 可执行插件 fixture，覆盖 initialize、echo call、
  定时订阅、严格 schema、`--crash`、`shutdown`。
- `data/acceptance/P17/check-echo-host.mjs`：清单契约 + 协议冒烟（不需要宿主）。
- `data/acceptance/P17/accept.sh|ps1`：fmt/clippy/workspace tests、`p17_host`、
  `p17_integration`、P15/P16 回归、UI tests/build/lint、src-tauri tests、`p4_acl`；
  末尾输出 `P17 ACCEPTANCE PASSED`。
- 手工：`just dev`，把 `test/plugins/echo-host` 安装/复制到插件目录，执行启动 → 调用 →
  订阅 → `--crash` → restart；在没有 sandbox 后端的平台确认 UI 显示 `Unavailable`，
  且任务管理器没有插件进程。

---

## 11. 已知限制

- 只有 Windows sandbox provider；其他平台可执行插件不可用（不 host spawn）。
- 不做 WASM 贡献点；不做签名验证/发布者信任链；签名只是展示标签。
- 协议 v1 没有跨版本兼容承诺；新字段必须容忍被旧宿主忽略。
- 审计用于归因与防误用，不防恶意插件；真正的边界是沙箱 + 能力表 + 用户授权。
- 声明式插件仍在进程内受信；P17 的隔离保证只适用于 `ExecutableSandboxed`。

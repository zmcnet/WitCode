# 0004 投影协议与桌面命令边界（P4）

- 编号：0004
- 标题：Projection snapshot/delta/resync、Tauri 命令登记与 intent 通道
- 日期：2026-12-07
- 状态：已接受（P4 实施依据）
- 决策者：主代理

## 背景

P4 要把 P2 的会话日志投影到桌面 UI，并建立“UI 只读投影 + 只提交 intent”的边界。SPEC §2/§3.1/§9 给出原则，但需要固定：投影状态形状、gen/rev 语义、RFC 6902 patch 的生成/应用、Tauri command 与 capability 的对应、intent 的最小集合。

## 决定

### 1. 投影状态（P4 最小）

```json
{
  "session_id": "uuid",
  "status": "idle" | "running" | "closed",
  "messages": [
    {
      "id": "m:0",
      "role": "user" | "assistant" | "tool",
      "content": "text",
      "tool_calls": [{ "call_id": "c1", "name": "tool", "args": {} }],
      "tool_call_id": "c1"
    }
  ],
  "inbox": [],
  "last_seq": 42
}
```

- `messages` 由 P2 `deriveMessages` 投影得到；id 用稳定的 `m:<index>`。
- `status`：`turn/started` → running；`turn/completed`/`turn/aborted` → idle；`session/closed` → closed；初始 idle。
- `inbox` P4 固定空数组；P9 填审批/提问。
- `last_seq` 为已投影的最大事件 seq。

### 2. 消息族

```rust
pub struct Snapshot { pub gen: u64, pub rev: u64, pub state: Value }
pub struct Delta { pub gen: u64, pub base_rev: u64, pub patch: Vec<PatchOperation> }
pub enum ProjectionMessage {
  Snapshot(Snapshot),
  Delta(Delta),
  ResyncRequired { gen: u64, reason: String },
}
```

- `gen`：投影世代；服务端重启、丢失历史、主动重同步时 +1。
- `rev`：同一 gen 内单调递增，snapshot 携带当前 rev；每个 delta 的 `base_rev` 是应用前 rev。
- patch 为 RFC 6902（add/replace/remove/move/copy/test 全集）；Rust 用 `json-patch` crate 的 diff/patch，前端用 `fast-json-patch`。
- 服务端每次事件后重算状态，与旧状态 diff 生成 patch；无变化不发 delta，但 rev 不前进。

### 3. 客户端应用规则（硬性）

1. 只接受 `delta.gen == local.gen` 且 `delta.base_rev == local.rev` 的 delta，应用后 `rev += 1`。
2. `gen` 不匹配或 `base_rev` 不匹配 → 丢弃本地缓存，发 `resync_required`，请求 snapshot；**不做事件重放**。
3. 收到 snapshot → 整体替换本地状态，记录 gen/rev。
4. `seen/unread` 等 UI 本地状态不进入投影，也不回写服务端。
5. 应用 patch 失败（非法路径/test 失败）→ 视为 gap，触发 resync。

### 4. Tauri 命令与 ACL

命令（全部登记到 `AppManifest::commands` 与 `generate_handler!`）：

| command | 作用 | capability |
|---|---|---|
| `app_info` | 版本信息 | `allow-app-info` |
| `projection_open` | 创建/加载会话并返回 snapshot | `allow-projection-open` |
| `projection_snapshot` | 重新拉取 snapshot | `allow-projection-snapshot` |
| `projection_subscribe` | 注册 `Channel<ProjectionMessage>`，先发 snapshot | `allow-projection-subscribe` |
| `submit_intent` | 提交用户意图 | `allow-submit-intent` |

- capability `default.json` 只放上述命令 + `core:default`；不得出现未登记命令的 allow。
- 未登记 command 无法被 `invoke`（Tauri 分发表不存在）；已登记但 capability 未授权的 command 被 ACL 拒绝。两者都要有测试/静态断言。
- 命令参数与返回值使用 serde 类型，不接收任意 shell/路径。

### 5. intent 最小集合

```rust
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserIntent {
  SendMessage { text: String },
  CancelRun,
  Resync,
}
```

- `SendMessage`：校验非空、长度上限（默认 32k chars），append `message/user` 到 SessionLog，更新 hub，向订阅者广播 delta。
- `CancelRun`：P4 只记录 `turn/aborted`（当前无运行中 loop 时返回 no-op 结果）。
- `Resync`：hub.gen += 1，返回新 snapshot，并广播 `resync_required`。
- 未知 intent → 错误，不写入日志。

### 6. 服务端状态

- `DesktopState`：`Mutex<HashMap<SessionId, ProjectionHub>>` + `Mutex<HashMap<SessionId, Vec<Channel<ProjectionMessage>>>>` + `SessionStore`。
- P4 会话根目录用 `app.path().app_data_dir()/sessions`（测试可注入临时目录）。
- hub 首次 open 时从 SessionStore 读全部事件；`submit_intent` 走 `append` 后 hub.apply。
- 订阅发送失败（窗口关闭）→ 移除该 channel，不影响其他订阅者。

### 7. UI

- `@tauri-apps/api` 的 `invoke` + `Channel`；无 Tauri 环境时（纯 Vite dev）使用内置 mock snapshot，仅用于 UI 开发。
- `useProjection`：唯一会话状态来源；实现 snapshot/delta/resync 规则；patch 应用失败即 resync。
- 视图：消息列表（工具调用可折叠）、状态面板、收件箱骨架；输入框发送 `SendMessage` intent。
- UI 不得自行生成/修改会话消息；乐观更新禁止（等待 delta）。

### 8. 测试与验收

- Rust：hub 状态折叠、snapshot/delta 序列、故意丢 delta 后 base_rev 不匹配 → resync、patch 应用失败 → resync、gen 递增。
- UI（vitest）：reducer 应用 snapshot/delta、丢 delta → resync、patch 失败 → resync；不依赖 Tauri。
- 静态边界：`AppManifest::commands` 列表 == `generate_handler!` 列表 == capability allow 列表（多/少都失败）。
- 窗口冒烟：`just dev` 打开窗口、标题 WitCode；`projection_open` 可通过 UI 触发（本地验收）。
- 验收脚本：`data/acceptance/P4/accept.sh` 与 `accept.ps1`，打印 `P4 ACCEPTANCE PASSED`。

### 9. 新增依赖

- Rust：`json-patch`（RFC 6902 diff/patch）。
- npm：`@tauri-apps/api`、`fast-json-patch`；dev：`vitest`（纯 reducer 测试）。
- 不引入 Playwright/WebDriver；P4 E2E 以“Rust 协议测试 + UI reducer 测试 + 静态 ACL 断言 + 窗口冒烟”组合验收。

### 10. 文件归属

- A：`crates/core/src/projection/**`、`crates/core/src/lib.rs` 一行、`Cargo.toml`/`crates/core/Cargo.toml`（json-patch）。
- B：`src-tauri/**`（commands、state、build.rs、capabilities、tauri.conf.json 的 CSP）。
- C：`ui/**`（projection client、views、intent、vitest）。
- D：`data/acceptance/P4/**`、`crates/core/tests/p4_projection.rs`、`src-tauri/tests/p4_acl.rs`（若可行）、窗口冒烟脚本。

## 后果

- 正面：UI 与核心通过明确协议解耦；delta 丢失可检测并恢复；命令/ACL 边界可静态审计。
- 负面/代价：P4 不做真实 agent loop，`SendMessage` 只落用户消息；inbox 为空；CSP 需在 P4 收紧。
- 后续需要关注：P9 审批 UI 必须复用同一 projection/intent 通道；P15 Web 端复用同一协议但只读。

## 参考

- SPEC §2、§3.1、§9、§6.3
- DEVELOPMENT-PLAN P4

## P4 实施记录（2026-12-07）

- 依赖：Rust `json-patch = "5"`；src-tauri 另加 `uuid`（生成 v7 会话 id）；npm `@tauri-apps/api`、`fast-json-patch`、`vitest`。
- `ProjectionMessage` 序列化为内部 tag `{"type":"snapshot"|"delta"|"resync_required",...}`；`Delta.patch` 为 RFC 6902 数组。
- `ProjectionClient` 在 gen/base_rev 不匹配或 patch 失败时返回 `ResyncRequired` 且不修改缓存；只有显式服务端 resync 消息才清空缓存。`ProjectionStatus::Closed` 为终态。
- 命令定义在 `src-tauri/src/lib.rs`，状态逻辑在 `src-tauri/src/state.rs`；`AppManifest`、`generate_handler!`、capability 三处由 `p4_acl` 静态断言一致。
- 新增 `IntentResult`（P4 补充）：`message_appended` / `turn_aborted` / `resynced`；UI 暂忽略返回值。
- CSP：生产 `default-src 'self'` 等最小集合；`devCsp` 放行 localhost:5173 与 ws，`just dev` 验证通过。
- UI 用 `sessionOpen.ts` 模块级 in-flight promise + `localStorage` 复用 session id，StrictMode 只建一个会话；应用重启继续同一会话。
- `projection_subscribe` 先发 snapshot 再登记，极端并发下可能漏一个 delta，客户端靠 base_rev 失配 resync 恢复。
- 窗口冒烟：`just dev` 窗口标题 `WitCode`、Vite 200、CSP 下 UI 触发 `projection_open`，应用数据目录生成 sessions/events.jsonl/SQLite。
- 未做：真实 agent loop、审批 UI、收件箱条目类型；留给 P5/P9。

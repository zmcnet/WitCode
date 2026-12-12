# WitCode 接手剖析笔记

本笔记基于对 `C:\dev\WitCode\WitCode` 的只读代码/文档梳理，以及本机可执行的验证。项目实际根目录是 `WitCode\` 子目录；外层 `C:\dev\WitCode` 主要是 `tmp\` 历史日志与参考文件，不是源码根。

## 1. 一句话结论

WitCode 是一个**桌面优先、可审计、fail-closed 的 AI 编程 Agent 工作台**：Tauri 2 壳 + React 19/Vite 前端 + Rust 多 crate 核心，已实现 P1–P19 的规格、代码、测试与验收记录；主链路（会话 → 投影 → 发消息 → Engine turn → 模型/工具 → 审批 → usage → 事件）已在代码层贯通，文档记录显示历史验收通过。当前接手的首要问题不是业务功能缺失，而是**本机工具链不完整、缺少 git 基线、构建/打包链未在本机复现，以及若干已记录的未接线/视觉差异**。

## 2. 项目定位与范围

### 2.1 核心定位

- 桌面优先的 AI 编程 Agent 工作台，目标不是聊天壳，而是把执行、审批、沙箱、日志、投影、预算、插件做成有契约的平台能力。
- 设计原则：可替换、可审计、fail-closed。
- 三大正交能力：
  1. **Engine Profile**：整体替换人格、提示词段、工具声明、循环策略、审批策略、模型选择；切换只在下一个 user message 前生效。
  2. **Partner**：并行顾问，只输出结构化裁决/风险/证据，不执行工具、不占工作区写权限。
  3. **Sub-agent**：进程内子执行单元，共享工作区但权限受父策略约束；本仓库当前阶段主要完成契约与状态机基础。
- MVP = P1–P13，最高验收标志为 P13 的 `MVP ACCEPTANCE PASSED`；P14–P19 为后续扩展与硬化，文档记录均已完成。

### 2.2 明确非目标

不做移动端、不做多机分布式子代理、不做内置默认市场、Web 端 MVP 不执行、不逐字复制外部 Agent 提示词、不为 UI 插件提供 fs/terminal 代理方法、P16 前不做外部运行时。

## 3. 必读文档与事实源

按优先级：

1. 用户最新指令
2. `data/SPEC-v2.md`：架构与数据契约唯一技术真源
3. `data/DEVELOPMENT-PLAN.md`：17 阶段计划（实际已扩展到 P19）
4. `data/STATUS.md`：当前进度、验收结果、残余风险（当前事实源）
5. `data/decisions/NNNN-*.md`：架构决策记录
6. `data/RESEARCH-INDEX.md`、`data/PLUGIN-ISOLATION.md`：背景与插件隔离细则

关键入口：

- `README.md`：快速开始
- `AGENTS.md`：主代理调度规则与开发铁律
- `data/acceptance/PXX/accept.sh` 与 `accept.ps1`：阶段验收
- `data/acceptance/P19/visual-checklist.md`：人工视觉验收清单

文档漂移：

- `AGENTS.md` 中写的工作目录 `C:\Data\work\agent\WitCode` 已过时。
- `README.md` 与 `DEVELOPMENT-PLAN.md` 主要描述到 P17，实际有 H1/H2/P18/P19 与 `crates/engine`。
- `AGENTS.md` 写“开工 git init 且不 push”，而 `OPEN-QUESTIONS.md` 记录 Gitea remote 已给；推送权限以用户最新指令为准。

## 4. 代码结构与职责

### 4.1 Rust 工作空间

根 `Cargo.toml`：`resolver=2`、`members=["crates/*"]`、`exclude=["src-tauri"]`，`rust-version = 1.88`。

| 路径 | 职责 |
|---|---|
| `crates/core` | 事件总线、SessionLog、投影、审批、checkpoint/recovery、context、budget、profile、plugin/market/host、memory/partner、secrets/settings、web 分享等，唯一业务真源 |
| `crates/engine` | H1 新增的宿主编排：串起 derive_messages、预算、adapter、工具调用、上下文、usage 落账、终态事件 |
| `crates/llm` | OpenAI/Anthropic adapter、SSE、retry、usage、routing/failover、embeddings |
| `crates/tools` | 文件工具、PTY shell、工具注册与观察契约 |
| `crates/sandbox` | Windows 受限令牌/AppContainer、能力 SID ACL、`ExecutionWorld`、流式受限子进程 |
| `crates/plugin-api` | 插件作者可见的纯类型包 |
| `src-tauri` | 独立 Cargo 工程，Tauri 2 壳、约 69 个 commands、ACL、状态对象、宿主后台线程 |
| `ui` | React 桌面前端 + `web.html` 只读 Web 客户端 |
| `plugins` | 第一方插件源码：`hello`、`web-endpoint` |
| `test/` | fixture、演示场景、示例 Profile/runtime/plugin，**不存放插件源码** |

### 4.2 双 Cargo 工程

- 根 workspace：`crates/*`，根 `Cargo.lock`。
- `src-tauri/Cargo.toml` 末尾有独立 `[workspace]`，必须单独检查。
- `src-tauri` 要求 `rust-version = 1.92`，根 workspace 要求 `1.88`。
- 只跑 `cargo test --workspace` 不够；必须同时跑 `cargo ... --manifest-path src-tauri/Cargo.toml`。`just check` 和高级验收脚本已覆盖两套。

### 4.3 Crate 依赖方向与内核定位

依赖方向可概括为：

```text
witcode-plugin-api
        ↑
    witcode-core  ← witcode-tools → witcode-sandbox
        ↑                 ↑
        └──────── witcode-engine ← witcode-llm
```

- `witcode-llm` 不依赖 `core`；`FailoverRouter` 通过 `BudgetView` trait 避免反向依赖。
- `core` 对 `witcode-llm` / `witcode-sandbox` 只在 dev-dependencies 中引用，不构成运行时环。
- `crates` 整体是同步阻塞风格，没有 Tokio/async runtime。
- `crates` 更像 host-agnostic 内核；最终可运行的 Agent 工作台依赖 `src-tauri` 做宿主接线。
- `crates/core/src/lib.rs` 与 `crates/core/Cargo.toml` 的 “P1 placeholder” 过期描述已在本轮修复中清理；待 Rust `fmt/check` 复跑确认。

## 4. 核心架构与不可违反的约束

### 4.1 分层边界

- UI/Web：只读投影 + 提交 intent；禁止维护第二份权威会话状态，禁止乐观更新。
- Tauri host：commands、ACL、Channel 投影、settings/secrets、后台 run_turn。
- Rust core：事件、日志、流水线、插件、审批、沙箱策略、投影、预算、上下文等，唯一真源在 core。
- llm：adapter、retry、usage、routing、failover；能力声明缺失即挂载失败。
- tools/sandbox：工具只产 body，不自拼角色消息；无 sandbox 不降级到宿主执行。
- plugins：声明式贡献点；插件不能绕过流水线直接碰 fs/shell。

### 4.2 硬约束（违反即不是“小改动”）

1. SessionLog 是唯一真源。
2. UI/Web 只读投影，只提交 intent。
3. 工具执行只有一条流水线。
4. 审批闭集、fail-closed；未知不是批准；`always_ask` 不可豁免。
5. deny 全局优先，跨 scope 最严格者胜；扩展策略只能收紧。
6. 沙箱不可用即拒绝，不静默降级宿主执行。
7. 受保护路径（`.git/**`、`.vscode/**`、AGENTS.md、规则/审批/插件配置等）不可被 allow 覆盖。
8. 未注册事件 kind 一律拒绝；派发模式必须与契约一致。
9. Tauri command 必须在 `build.rs`、`lib.rs`、`capabilities` 三处一致，`p4_acl` 必须绿。
10. 压缩不改 canonical transcript；exact 输出必须可 recall。
11. checkpoint/restore 不删历史；外部编辑和 HEAD 变化必须冲突检测。
12. 预算 fail-closed，预留必须结算。
13. 插件能力必须走 gateway，无 fs/shell/terminal 代理。
14. Web 只读，无 intent/execute 路由。
15. 外部 runtime 的 idle/unknown 不是授权；发文本必须审批。

## 5. 关键数据契约

### 5.1 事件与会话日志

- 事件封套固定 `version=1`，`id` 为 UUID v7，含 session_id、seq、ts、domain、kind、agent_id、turn_id、step_id、payload。
- 只有 `domain=session` 的事件持久化；agent/capability 事件只走总线。
- 五派发模式：emit、waterfall、parallel、serial、bail；kind 与 mode 绑定。
- 存储三轨：一事件一文件（真源）+ `events.jsonl`（快速顺序重放）+ SQLite WAL（索引查询）。
- `seq` 由存储层分配，有 `.seq` 持久 watermark；重复 seq 读取硬报错。
- `deriveMessages(log)` 从日志投影历史，禁止旁路 append；tool_call 与 tool result 必须配对。

### 5.2 投影与 intent

- `Snapshot { gen, rev, state }`、`Delta { gen, base_rev, patch }`、`ResyncRequired { gen, reason }`。
- patch 是 RFC 6902；只有 `delta.gen == local.gen && delta.base_rev == local.rev` 才应用。
- gen/base_rev 失配、patch 失败、decode_error → 清本地缓存并 resync；**不靠事件重放补缺口**。
- UI 只提交 `SendMessage`、`CancelRun`、`Resync` 等 intent，不维护第二份状态。
- `seen/unread` 是客户端本地状态，不进投影、不回写。

### 5.3 审批

- Outcome 闭集：`AllowedOnce | Rejected | Cancelled | Unavailable`。
- Decision 闭集：`Approved | ApprovedForSession | ApprovedExecpolicyAmendment | Denied | Abort`。
- answerer 缺失/异常/未知值 → Unavailable，绝不视为批准。
- 求值顺序：hooks → deny → ask → 权限模式 → allow/grant → answerer waterfall；实现含 protected-path 强制 Ask/Denied。
- tier：admin 5 > team 4 > user 3 > workspace 2 > session 1；跨 scope 最严格者胜。
- `deny > always_ask > ask > allow`。
- `args_hash = sha256(canonical_json(args))`，参数变化审批失效。
- 审计对 `approval/asked` + `approval/decided`；审计写失败 → Rejected。

### 5.4 沙箱、上下文、预算、插件

- 沙箱策略：read-only、workspace-write、danger-full-access；无可用 provider 或能力不满足即 `Unavailable`。
- Windows provider：read-only 用 AppContainer Low IL，workspace-write 用 WRITE_RESTRICTED token + capability SID ACL；junction/reparse 拒绝。
- 上下文：L0 offload、L1 清旧工具结果、L2 summary、L3 snapshot 重建；output_safety 为 exact/compact/passthrough。
- 预算：`billable_input = input - cached_input`；预留-结算；50/70/100 阶梯；多层取最严；持久化失败或计量缺失按估算 fail-closed 记账。
- 插件：贡献点含 tool_registry、agent_loop、ui_panel、approval_policy、sandbox_backend、web_endpoint、engine_profile、mcp_server、agent_runtime。
- P17 可执行插件：独立进程 + JSON-RPC stdio + sandbox transport；崩溃自动 disable；不提供 fs/shell 代理。

### 5.5 核心实现要点与测试抓手

**事件存储与回放**

- `SessionStore::append` 顺序：per-session mutex + `session.lock` → 分配 seq → 原子写 `events/event-{seq:05d}-{id}.json` → 推进 `.seq` watermark → append/fsync `events.jsonl` → 写 SQLite 索引 → 刷新 `meta.updated_at`。
- SQLite 写失败不使 append 失败，只产生 warning；因为事件文件才是真源，长期忽略 warning 会让 session list / index 滞后，需要 `rebuild_index`。
- JSONL 与事件文件完全一致时走快路径，否则扫描事件文件；缺 seq / 损坏文件生成内存 warning 事件，DuplicateEventSeq / CorruptLog 是硬错误。
- `derive_messages` 只投影 user/assistant/tool 消息；缺工具结果在 batch 边界合成 `tool result missing (interrupted)`；重复 observation 保留第一个。
- `ProjectionHub.apply` 是纯状态派生 + RFC 6902 diff，状态没变不推进 rev；`ProjectionClient` 严格校验 gen/base_rev，gap / patch 失败进入 resync。
- 恢复只追加结算事件（`session/resumed`、`step/interrupted`、合成 `message/tool`、`turn/aborted`），不改历史日志；resume token 不透明且统一错误。
- checkpoint 用每会话裸 Git shadow repo，只捕获 manifest 中的工具写文件；restore 有 HEAD CAS + 文件 hash 校验，默认拒绝覆盖外部修改；fork 只复制事件前缀。

**审批与沙箱**

- `evaluate_pre_answer` 固定顺序：hooks → deny → ask → protected paths → always_ask → permission mode → allow → session grant → headless → default ask。hooks 的 Allow 被忽略，Deny/Ask 可收紧；hook 异常/超时一律 Deny。
- `ApprovalService` 使用 live policy snapshot；pending 先注册再问；未知回答、超时、panic、Unavailable 全部 fail-closed；只有 `AllowedOnce` 可执行；审计写失败则拒绝执行。
- 固定拒绝文案：`已拒绝，不要重试`，编辑/删除拒绝 body 必须含 `文件未修改`。
- `SandboxPolicy` 能力检查：DangerFullAccess 是显式逃生门；ReadOnly / WorkspaceWrite 要求 provider 声明写隔离；network Deny 要求网络隔离；requires_admin_setup 视为未满足；降级原因必须显式记录。
- `ExecutionWorld` 只调用 provider 的 `execute_confined` / `execute_confined_streaming`；provider 没有 backend 返回 `Unavailable`，绝不回退 `std::process::Command`。FakeProvider 只用于测试，生产误接线是重大风险。
- `sandbox_exec` argv 直接 spawn，不做 shell 解析；confined mode cwd 必须在 workspace 内。

**文件流水线**

- `FilePipeline` 是唯一 workspace 写路径：词法规范化 `..` → 逐组件拒绝 symlink/junction/reparse → canonical 路径必须在 workspace root → 保护路径检查先于 hook/gate/lock/write。
- 写时 fs2 独占锁、锁内重读、expected version 校验、同目录 temp file、`sync_all` + rename、失败清理 temp；保留 BOM/EOL；`FileState` 强制 read-before-write。
- 外部路径只有带 `ExternalWriteGate` 的 `write_with_intent` 能写；无 gate fail-closed。

**上下文与预算**

- L0 把超限工具结果落 content-addressed artifact，只留 head/tail preview；L1 成对清旧工具结果，失败/截断输出不自动清；L2/L3 有结构化 summary / snapshot rebuild 实现但 Engine 未接。
- token 是字符估算，无 tokenizer 依赖。
- `compute_cost` 规则：`billable_input = input_tokens - cached_input_tokens`（saturating_sub），reasoning tokens 已含在 output 不重复计费，cache_write 单独计价，金额 6 位小数。
- `BudgetGuard` 有 reserve/settle/release/expire、TTL、append-only ledger、sticky fail-closed；50/70/100% 对应 Notify/Degrade/Stop；Engine 构造期有 price-table preflight。

**LLM / 插件 / MCP / Web**

- OpenAI-compatible adapter：blocking reqwest，`/v1/chat/completions`，stream 请求带 `stream_options.include_usage=true`；错误 body 截断 512 字符并脱敏当前 token；401 可通过 TokenSource 刷新一次。
- Anthropic adapter：`/v1/messages`，`x-api-key` + `anthropic-version: 2023-06-01`，不发送 Authorization；system messages 合并到顶层 system，连续 tool messages 合并成 user `tool_result` blocks；401 不刷新/不重试。
- Retry：non-stream 4 attempts、stream 5 attempts，确定性抖动；429/5xx/timeout retry，401 refresh，其他 fatal；已发文本/tool delta 后不再重试。
- 插件 v0 只处理声明式 tool/slot/hook，不执行插件代码；注册用 EffectScope 全部成功才 commit，失败逆序 rollback。
- 插件安装只支持 local index；git/npm 明确 `UnsupportedSource`；安装记录 manifest digest、本机 HMAC、trust pending、enabled、consentRevision、grants；HMAC 只是本机完整性标签，不是发布者签名。
- CapabilityGateway 固定流水线：闭集 capability 查表 → schema → grant → audit（不带 payload/path/prompt）→ backend dispatch；没有 filesystem/shell/terminal backend。
- plugin_host 只做 JSON-RPC line protocol 生命周期与 state，不 spawn 进程；进程由宿主通过 sandbox execution world 提供。crash 会让 in-flight 请求失败、清订阅、写 `plugin/host_crashed`，不自动重启。
- MCP 安装两段式：install 写 Pending，confirm 且 `mcp=true` 才 Confirmed；Pending 不能投影工具或启动 stdio。stdio startup 只生成 plan，env 只记录 key 和来源，无 sandbox 返回 `Unavailable`。工具名固定 `mcp:<serverId>:<rawToolName>`，风险元数据由宿主固定，MCP annotations 只展示不授权。
- Web share 绑定 `127.0.0.1:0`，32-byte token，constant-time compare，先校 token 再校 session；只有页面、`/api/session`、`/assets/<flat-file>` 三个路径，其他 method/path 405/404；legacy 页无脚本无外链，built SPA 有严格 CSP。它是冻结快照，不随事件流自动更新。

**关键测试文件**

- `crates/engine/tests/h1_engine.rs`：完整 turn 事件顺序、拒绝回灌、批准写文件、取消、budget stop、max_steps、重入拒绝、usage record。
- `crates/core/tests/p2_crash.rs`、`p2_replay.rs`、`p2_store_replay.rs`：事件落盘、崩溃残留、JSONL fallback、损坏事件、derive/replay。
- `crates/core/tests/p9_bypass.rs`：审批绕过、保护路径、deny/ask/never/plan/always_ask。
- `crates/tools/tests/p10_write_gate.rs`、`crates/sandbox/tests/p10_security.rs`：read-before-write、外部写 gate、stale read、provider capability、无 fallback。
- `crates/core/tests/p11_recovery.rs`、`p11_checkpoint.rs`：claim 结算、resume token、shadow git restore、CAS、fork。
- `crates/core/tests/p12_context.rs`、`p12_long_session.rs`：L0–L3、artifact recall、cache break、长会话投影。
- `crates/core/tests/p13_budget.rs`、`p13_failover.rs`、`mvp_e2e.rs`：预算阶梯、reservation、failover budget block、MVP E2E。
- `crates/llm/tests/p6_mock.rs`、`h1_anthropic.rs`：OpenAI-compatible SSE/retry/usage、Anthropic messages 映射。

## 6. 一条真实执行链

1. UI `Composer` → `sessionManager.sendMessage` → `submit_intent(send_message)`。
2. `src-tauri/commands.rs` 先 `ensure_engine`（要求 active provider + 已解锁密钥），再写 `message/user` 事件。
3. `ProjectionHub` 生成 delta，`Channel<ProjectionMessage>` 广播到 UI；UI 只应用 patch。
4. 后台线程 `engine.run_turn` 执行 `crates/engine` 的 turn 循环：
   - 从 SessionLog `read_all` + `derive_messages` 得到 provider messages。
   - 先做记忆召回注入，再按 `max_steps` 进入同步循环。
   - 用 `ContextPolicy` 检查上下文预算，必要时 L0/L1 只改请求投影，不改 canonical transcript。
   - 用 `BudgetGuard` 做 fail-closed 预算预估和结算；不可计价直接 abort。
   - 调用 `witcode_llm` adapter 的 **`complete()` 非流式调用**，处理 tool_calls、usage、retry；当前 Engine 不调用 `stream()`，也不调用 routing/failover。
   - 工具调用进入审批桥 `ApprovalBridge`；Tauri `approval_answer` 回写决定。只读白名单是 `read_file / glob / grep / shell_recall`，其他工具必须走审批。
   - 通过后进入 `witcode_tools` → `witcode_core::fs_pipeline`/sandbox → 原子写、diff、外部写门。
   - 每个关键节点 append session 事件：tool/call、approval/asked/decided、message/tool、usage/recorded、turn/completed 等。
   - `ApprovalService.evaluate` 当前在 Engine 侧传入空 hooks；answerer 完全依赖宿主配置。
5. `UsageLedger` 记录成本，预算 guard 结算；宿主 `SessionLog` 实现必须同时把 append 接到 EventBus / ProjectionHub / Channel，投影 delta 才能更新 UI。
6. UI 根据投影渲染 ChatView、TurnGroup、ToolCard、ApprovalCard；无权威状态副本。

### 6.1 Engine 与契约模块之间的接线边界

- Engine 当前接收静态 `system_prompt: String`，没有调用 `ProfileManager`；usage record 中 `profile_id="default"`、`profile_version="1"` 是硬编码。
- `core::agent_loop::termination` 的完整条件树未接入 Engine；当前终止只有 max_steps、budget、取消、模型错误、工具 Abort。
- `llm::routing/failover` 有完整实现，但 H1 Engine 的模型错误直接结束 turn，不自动切模型。
- Engine 的 `external_write_gate = None`，默认是安全边界：不能写工作区外文件。
- 取消是协作式：只在循环边界生效，已发出的 `complete()` 或审批等待不会被强制中断。
- L2/L3 上下文压缩在有 core 实现，但 H1 Engine 只接 L0/L1。

## 7. 物理分层与主要命令

Tauri 桌面壳：

- 入口：`src-tauri/src/main.rs` → `witcode_lib::run()`。
- 状态：`src-tauri/src/state.rs` 的 `DesktopState`，`Arc` 包裹 store/hubs/settings/secrets/engines/approval/memory/partner/plugins/runtimes/web_share 等。
- 命令注册：`src-tauri/src/lib.rs` 约 69 个命令；`build.rs` 显式列出同样命令；`capabilities/default.json` 授权；`window.json` 仅 5 项无边框窗口权限。
- ACL 三处一致性由 `p4_acl` 静态测试守护。

主要命令按领域：

- 基础/会话/投影：`app_info`、`projection_open/snapshot/subscribe`、`submit_intent`、`session_list`、`session_usage`。
- 设置/密钥：`settings_get/save`、`secrets_status/initialize/unlock/lock/set_api_key/clear_api_key`、`provider_test`。
- 审批：`approval_answer`。
- 伙伴/记忆：`partner_list/consult/panels`、`memory_add/list/recall/confirm/reject/forget*/set_policy/set_incognito`。
- 插件/MCP：`plugin_*`、`slot_*`、`mcp_list/remove/install/confirm`。
- 运行时：`runtime_*`。
- 插件隔离：`plugin_host_*`。
- Web 分享：`web_share_start/status/stop`。
- 另：`projection_*` 等命令详见 `src-tauri/src/lib.rs`。

## 8. 前端结构与用户入口

### 8.1 技术栈

React 19.3、TypeScript 6.0、Vite 8.4、Vitest 5.1、ESLint 10、`fast-json-patch`、Tauri API 2.13；无 react-router，使用状态式面板导航。

### 8.2 入口与组件

- `ui/index.html` + `ui/src/main.tsx` + `ui/src/App.tsx`：桌面工作台。
- `ui/web.html` + `ui/src/web/**：只读分享页。
- `ui/src/lib/sessionManager.ts`：React-free 会话状态 manager，通过 `useSyncExternalStore` 接入 UI。
- `ui/src/lib/projection.ts` + `useProjection.ts`：严格投影客户端与 React hook。
- `ui/src/lib/transport.ts`、`tauri.ts`、`mockTransport.ts`：Tauri/mock 双通道。
- `ui/src/app-shell/`：Sidebar、TopBar、StatusBar、AppShell。
- `ui/src/chat/`：ChatView、Composer、TurnGroup、ToolCard、TurnNavigator、内联审批。
- `ui/src/panels/SidePanel.tsx`：7 个 tab（审批/活动/伙伴/记忆/会话/插件/运行时）。
- `ui/src/settings/SettingsPanel.tsx`：22 个分页，其中 browser/computer/remote/subagents/skills/commands/hooks/dataSync/worktrees/archive 为占位。
- `ui/src/design/`：ZCode 风格 token、primitives、motion、icons。

### 8.3 用户可见入口

- **Provider/密钥**：设置 → 模型设置 + 密钥库；可 base_url/protocol/model/context/pricing/embedding_model，设置主密码、写 key（不回显）、测试连接。
- **发消息/审批**：Composer 发消息；右面板审批 tab 与 ChatView 内联审批卡都可批准/拒绝。
- **伙伴**：右面板伙伴 tab，选择问题/quorum/verbosity，结果卡显示 verdict/guidance/risks/dissent。
- **记忆**：右面板记忆 tab，候选确认/拒绝、手工 add、forget、recall、Incognito；设置页配置策略。
- **插件**：右面板插件 tab，安装/信任/授权/启用/禁用/更新/卸载；隔离区显示 trustTier/state/lastCrash/exitCode 并可 start/stop/restart/call。
- **运行时**：右面板运行时 tab，detect/launch/状态/只读 transcript/send text 审批/pin/resume/close。
- **Web 分享**：设置 → 分享管理，start/status/stop；Web 端只 GET `/api/session`，无 intent/execute 路由。

### 8.4 未接线或仅后端

- MCP：后端 `mcp_install/mcp_confirm` 有，UI MCP 页目前只有 list/remove，安装/确认无前台表单。
- `plugin_call/subscribe/unsubscribe`、`runtime_set_native_session_ref`、`runtime_ingest_signal` 无直接 UI 入口。
- `memory_set_policy` 由 `settings_save` 间接调用；后端缺少 `memory_get_incognito`，UI 初始 Incognito 可能不反映策略默认值。
- 设置中多个能力仍为占位页：browser、computer、remote、subagents、skills、commands、hooks、dataSync、worktrees、archive。
- P19 已知差异：项目树、拖拽调宽、多标签历史栈、dsh 会话 tab/Markdown 未复刻。

## 9. 阶段路线与当前状态

P1 工程基线 → P2 事件日志 → P3 插件 v0 → P4 桌面壳/投影 → P5 Loop/终止 → P6 LLM adapter → P7 工具/文件流水线 → P8 Engine Profile → P9 审批 → P10 沙箱 → P11 恢复/checkpoint → P12 上下文压缩 → P13 预算/MVP → H1 可用性硬化 → H2 UI 重构 → P14 伙伴/记忆 → P15 插件生态/Web → P16 外部运行时 → P17 插件隔离 → P18 交付后硬化 → P19 UI 对齐。

`data/STATUS.md` 记录 P1–P19 全部完成，最后更新 2026-12-07 21:30。验收包括：`just check`、P1–P19 脚本、H1/H2 脚本、workspace/src-tauri/UI 测试、H1 真实 provider 手动联调（mock OpenAI provider 触发 write_file 审批→写入→read_file 复核→usage 记账）。P19 文档结果为 `P19 ACCEPTANCE PASSED`，源码内相关测试与构建结果一致；历史日志 `tmp/p19/main2/accept.log` 也显示最终 pass。

## 10. 本机实测结果

已实际执行：

- UI 单元测试：35 个文件、327 个测试全部通过。
- `npm --prefix ui run typecheck`：通过。
- `npm --prefix ui run lint`：通过。
- `npm --prefix ui run build`：通过，生成 `ui/dist/index.html` 和 `ui/dist/web.html` 及 assets。
- `node data/acceptance/P19/check-ui-contracts.mjs`：体检时**失败**，唯一错误为 `settings motion/theme: missing "@media (max-width: 760px)"`；本轮修复已在 `ui/src/settings/settings.css` 加入 760px 断点并静态确认存在。由于命令执行环境异常，修复后尚未实际重跑契约脚本，不能宣称已通过。
- `tmp/p19/main/accept.log` 记录历史一次 P19 失败（`src-tauri tests (serial)`），但 `tmp/p19/main2/accept.log` 与 STATUS 记录显示后续通过。

未能执行：

- `cargo` / `rustc` / `rustup` / `git` / `just` / `bash` 不在当前 PowerShell PATH；常见安装路径也未找到 Rust 工具链。
- `src-tauri/Cargo.toml` 要求 Rust 1.92；根 workspace 要求 1.88；`target/.rustc_info.json` 显示历史构建使用过 Rust 1.100.1，但来自另一用户环境，不代表当前可用。
- 无法本机复跑 `cargo test/clippy/build`、Tauri 验收或打包。

## 11. 工程与部署现状

- 根 Cargo workspace 包含 `crates/*`，排除 `src-tauri`；src-tauri 是独立 Cargo 工程并有独立 lock。
- 根 npm 包只包装 Tauri CLI；UI 包独立安装。
- `justfile` 强制 `bash -uc`，Windows 下依赖 Git Bash；阶段验收同时提供 `.ps1` 原生版本。
- `start-witcode.bat` 检查 cargo/npm、按需 install、清 Vite lock，再运行 `npm run tauri dev`。
- 数据目录：优先 `WITCODE_DATA_DIR`，否则 Tauri `app_data_dir`（Windows 通常 `%APPDATA%\com.witcode.desktop`）。
- 数据布局：
  - `witcode.db`（SQLite WAL）
  - `settings.json`
  - `secrets.enc.json`（Argon2id + XChaCha20-Poly1305）
  - `plugins/signing.key`（本机 HMAC，不是发布者签名）
  - `sessions/<uuid>/`：`meta.json`、`events/`、`events.jsonl`、`.seq`、`artifacts/`、`snapshots/`
  - `runtimes/transcripts/<runtime_id>/<pane_id>.jsonl`
- 其他环境变量：`WITCODE_WEB_DIST`（覆盖 Web dist 查找）、`WITCODE_RUNTIME_DIR`、`WITCODE_PLUGIN_ID`、`NO_PROXY/no_proxy`（回环测试）、`MSYS_NO_PATHCONV=1`。
- CI：`.github/workflows/ci.yml` 与 `.gitea/workflows/ci.yml` 都只跑 `just check`，不打包、不上传 artifact、不签名、不发布。Gitea runner 状态未确认。
- 打包：`bundle.targets = all`，但仓库无安装包产物，无 updater/签名/release 配置。
- `ui/dist` 未配置为 Tauri resource；安装包内 Web 分享可能回退 legacy HTML，需补 resource 或 `WITCODE_WEB_DIST`。
- 项目当前无 `.git` 目录，与 AGENTS.md 的 git init/commit/tag 规则不一致。

## 12. 已知风险与残余问题

按影响排序：

1. **本机工具链缺失**：无法实际跑 Rust/Tauri/打包；这是继续开发第一障碍。
2. **P19 UI 契约回退**：settings.css 缺少 760px media query，静态契约失败。
3. **无 git 基线**：无法审计改动、diff、回滚；接手第一步应 init + 首次提交。
4. **打包未验证**：`just build` 未跑，Web share 资源可能回退旧 HTML；无安装包产物。
5. **工具链版本漂移**：stable 浮动，根 1.88 / Tauri 1.92；历史 1.100.1 来自另一环境。
6. **mock 模式掩盖真实链路**：纯 Vite dev 是 mock，无审批、无真实 provider；必须在 Tauri 中人工验收。
7. **宿主 sandbox 未注入**：`EngineConfig.sandbox: None`，`sandbox_exec` fail-closed，`shell_exec` 走 PTY 且必须审批。
8. **Engine 只用非流式 `complete()`**：LLM adapter 有完整 SSE/stream 实现，但 H1 turn loop 没调用；UI 的流式显示来自投影/事件呈现，不等于真实 token stream。
9. **ProfileManager / routing / termination 条件树未接入 Engine**：core 与 llm 有实现，Engine 当前使用静态 system_prompt、硬编码 profile 元数据和 max_steps；若需要切换策略或自动 failover，需在宿主或 Engine 外层补接线。
10. **审批 diff 不完整**：UI 中 edit diff 由 args_summary 合成，不是完整文件正文；args_hash 绑定完整参数。
11. **H1 并发发送**：可能产生无对应 turn 的 message/user；审批等待期投影瞬态显示“结果缺失”。
12. **P14 人工体验缺口**：伙伴/记忆真实 UI 交互文档标注尚未人工验收；伙伴审计写最近打开会话，多会话并发归属可能不准。
13. **Web 分享**：token 泄露风险；打包后 dist 资源问题；Web 端不解析 Markdown；Web share 是冻结快照，不是实时流。
14. **CI/安全**：无代码签名/updater/release；npm lock 大量指向 npmmirror；secrets 文件 Windows 无 0600 语义；HMAC 不是公钥签名。
15. **历史 flake**：`p7_shell timeout`、`runtime_host` 状态回环端口、代理设置可能影响测试；已用 `--test-threads=1`、`NO_PROXY` 等缓解。
16. **SQLite warning 与过期注释**：事件文件是真源，但长期忽略 SQLite warning 会让索引滞后；`crates/core` 的 “P1 placeholder” 文本已在本轮修复中清理，待 Rust `fmt/check` 复跑确认。`p6_mock.rs` 有过期 TODO(A) 注释但代码看似匹配当前 Config 签名，需复核而非直接判为未完成。

## 13. 接手路线建议

### 第一部分：恢复环境与基线

1. 安装/恢复 Rust（≥1.92）、Node 22、Git、just、Git Bash/Just Bash、MSVC BuildTools + Windows 11 SDK、WebView2。
2. 刷新 PATH；确认 `rustc --version`、`node --version`、`git --version`、`just --version`、`bash --version`。
3. 在 `C:\dev\WitCode\WitCode` 执行 `git init -b main`，检查 `.gitignore` 生效，做首次提交；按项目规则打阶段 tag。
4. 运行 `npm ci` 与 `npm --prefix ui ci`，再 `just check`。
5. 使用 `.ps1` 验收脚本跑最高门禁：`data/acceptance/P19/accept.ps1`。

### 第二部分：修复当前可见缺陷

1. 在 `ui/src/settings/settings.css` 增加 `@media (max-width: 760px)` 断点，使 P19 UI contract check 通过；参考 visual-checklist D4/E4。
2. 再做一次 UI test/typecheck/lint/build 与 contract check。
3. 在真实 Tauri 窗口按 `data/acceptance/P19/visual-checklist.md` 做人工视觉验收，尤其窄屏、浅色/reduced-motion、审批卡、Web 分享页。

### 第三部分：补齐“可交付”能力

1. 打包：`just build` 产出安装包；补 Tauri resource 或 `WITCODE_WEB_DIST`，使 Web share 使用真实 Vite web.html/assets。
2. CI：把 build/artifact upload 加到 Gitea Actions；确认 runner；Windows 包至少产出 NSIS/MSI 并保持版本一致。
3. 补前台缺口：MCP install/confirm 表单、`memory_get_incognito` 读取命令、真实 provider 下伙伴/记忆人工验收。
4. 若继续推进架构能力：子代理执行、项目树、多标签历史栈、dsh Markdown、发布者签名/updater 可作为独立阶段规划。

### 第四部分：开发时遵守的规则

- 修改事件 kind → 同步 `SPEC-v2`、core registry、持久化、投影、UI、测试。
- 修改 Tauri command → 同步 `build.rs`、`lib.rs`、`capabilities`、autogenerated permission、`p4_acl`、UI API。
- 修改审批/沙箱/插件能力 → 默认拒绝，不能新增放宽路径。
- 修改投影 → 保持 gen/base_rev 严格校验和 resync 行为。
- 修改 UI → 禁止乐观更新，所有用户动作走 intent。
- 任何新功能按用户全局规则做到前台、交互、后台接口、数据读写、设置项、状态反馈、异常提示闭环；只完成接口阶段必须明确报告为“后端/接口已完成”。

## 14. 给下一任开发者的最短上手路径

1. 先装工具链并建 git 基线。
2. 跑 `just check` 与 `P19/accept.ps1`，把绿色基线建立起来。
3. 用 `start-witcode.bat` 启动，设置一个 OpenAI 兼容 provider、初始化 secrets、发消息触发真实 turn 和审批。
4. 读代码顺序建议：`data/SPEC-v2.md` → `crates/core/src/events` → `crates/core/src/projection` → `crates/engine/src/engine.rs` → `src-tauri/src/{state,commands,host}.rs` → `ui/src/lib/{sessionManager,projection,transport}.ts` → `ui/src/{App,ChatView,SettingsPanel}.tsx`。
5. 每次改动都从契约和测试入手，而不是复制现有 UI 逻辑另起状态源。

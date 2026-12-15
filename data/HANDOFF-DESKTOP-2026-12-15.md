# WitCode 桌面端接手文档（2026-12-15）

> 用途：用户决定以 WitCode 为底座继续做桌面端，并**重开新工作区**。本文是新会话的唯一入口。
> 读完本文 → `AGENTS.md` → `data/STATUS.md` → 本文 §7 的第一阶段任务书，即可开工。

---

## 0. 一句话现状

WitCode 的**内核**（事件日志、投影、审批、沙箱、checkpoint、预算、上下文压缩、插件隔离）已经 P1–P19 全部验收通过；**桌面端的"手"和"皮"缺 5 块**：流式输出、文件树、终端面板、Git 面板、内嵌浏览器。本轮目标是把这 5 块补到"用户第一眼觉得这是个能用产品"。

---

## 1. 仓库与工具链基线

```
项目根：C:\dev\WitCode\WitCode
分支：main（工作区干净，HEAD = 2e3f119 docs: record MCP UI entry and P19 acceptance）
远端：gitea / github / gitee / gitcode / cnb 五处已配置（见 git remote -v）
```

已确认可用（2026-12-15 实测）：

```text
cargo 1.100.1 / rustc 1.100.1
node v22.24.0 / npm 10.9.9
git 2.52.0.windows.1
bash (Git Bash)
```

注意：

- `just` 不在 PATH。任务入口用 `npm run tauri dev` / `cargo test` / `data/acceptance/*/accept.sh` 直接跑。
- 本机是 pwsh7，不是 PowerShell 5.1。
- Vite dev 端口 5173 可能被其他项目占用，启动前先 `netstat -ano | grep :5173`。
- 构建 NSIS 需要代理：`HTTPS_PROXY=http://192.168.20.90:7890`（见 `deploy/build-nsis-windows.md`）。
- 打包产物现存：`src-tauri/target/release/bundle/nsis/WitCode_0.1.0_x64-setup.exe`（6.1MB）。

---

## 2. 架构真源（改代码前必读）

按优先级：

1. `data/SPEC-v2.md` —— 架构与数据契约（唯一技术真源）
2. `data/decisions/0000–0021` —— 每个阶段的契约与取舍
3. `data/STATUS.md` —— 阶段真源 + 已知风险清单（**非常有用**，几乎每条残余债务都写清楚了）

### 2.1 数据流（必须理解，否则一定写错）

```
UI  ──submit_intent──►  Tauri command ──►  DesktopState.submit_intent
                                              │
                                              ├─ 写事件到 SessionStore（JSONL + SQLite WAL + 单事件文件）
                                              ├─ ProjectionHub.apply(event) → RFC6902 Delta
                                              └─ Channel<ProjectionMessage> 广播给订阅者
                                                     │
UI  ◄────── Snapshot / Delta / ResyncRequired ───────┘
```

铁律：

- **UI 永远不直接改会话状态**，只读投影 + 提交 intent。
- **事件日志是唯一真源**；投影是从事件纯函数派生（`ProjectionState::from_events`）。
- 新增事件 kind 必须同时改：`crates/core/src/events/registry.rs`（闭集）+ `projection/state.rs`（若要投影）+ 文档。

### 2.2 关键文件地图

| 位置 | 作用 |
|---|---|
| `crates/core/src/events/registry.rs` | 70 个事件 kind 闭集、domain、派发模式 |
| `crates/core/src/session/log.rs` | SessionStore：**只接受 `domain="session"`** 的事件 |
| `crates/core/src/session/derive.rs` | 从事件派生消息历史（只认 user/assistant/tool 三种） |
| `crates/core/src/projection/{hub,state,protocol}.rs` | 投影、Snapshot/Delta 线协议 |
| `crates/engine/src/engine.rs` | 宿主 turn 循环（309 行 for step 1..=max_steps） |
| `crates/engine/src/config.rs` | EngineConfig（adapter、approval、sandbox、budget…） |
| `crates/engine/src/log.rs` | `SessionLog` trait：宿主实现 append/read_all |
| `crates/llm/src/adapter.rs` | `ModelAdapter::complete()` + `stream()` |
| `crates/tools/src/lib.rs` | `ToolRegistry::with_builtins()`（read/write/edit/patch/glob/grep/shell/sandbox） |
| `src-tauri/src/state.rs` | DesktopState：open_session/append/broadcast/submit_intent |
| `src-tauri/src/host.rs` | HostSessionLog（持久化→投影→广播）、ensure_engine、ApprovalBridge |
| `src-tauri/src/lib.rs` | 所有 `#[tauri::command]` 薄包装 + `generate_handler!` |
| `src-tauri/build.rs` | `AppManifest::commands(&[...])` |
| `src-tauri/capabilities/default.json` | ACL 权限清单 |
| `ui/src/lib/{projection,sessionManager,tauri,transport}.ts` | 前端投影客户端、会话管理、传输 |
| `ui/src/App.tsx` | 桌面工作台装配（三栏 + 设置 + 审批） |
| `ui/src/chat/` | 对话时间线、Composer、工具卡、markdown |
| `ui/src/panels/SidePanel.tsx` | 右侧 7 tab（审批/活动/伙伴/记忆/会话/插件/运行时） |
| `ui/src/settings/SettingsPanel.tsx` | 全屏分栏设置（22 个分页） |

### 2.3 新增一条 Tauri 命令的三处一致性（硬约束）

`crates/core/tests/p4_acl.rs` 会静态扫描并断言三处完全一致，缺一处测试就红：

1. `src-tauri/build.rs` → `AppManifest::new().commands(&[...])`
2. `src-tauri/src/lib.rs` → `#[tauri::command] fn` + `tauri::generate_handler![...]`
3. `src-tauri/capabilities/default.json` → `"allow-<kebab-case>"`

---

## 3. 桌面端现状盘点（2026-12-15 实测）

### 3.1 已经有的

- 三栏外壳：自绘无边框窗口栏、264px 侧栏、360px 右面板、48px TopBar、28px StatusBar；深浅主题、折叠、快捷键、窄窗浮层
- 会话：新建/切换/列表、按 workspace 分组、相对时间、用量统计
- 对话：turn 分组、user 右气泡、assistant 纯文本、安全 markdown、工具卡（diff 着色/展开/汇总）、turn navigator、回到底部
- Composer：自适应高度、Enter/Shift+Enter/Ctrl+Enter/Esc、发送/取消、provider/model/审批 chip
- 审批：内联审批卡、command/edit/delete/mcp 四种、DiffView、RejectionInput、ScopeConfirm
- 右面板 7 tab；设置 22 分页（含 Providers/密钥库/MCP/记忆/分享/快捷键/用量）
- 宿主命令 70 个；`WitCode_0.1.0_x64-setup.exe` 已构建通过

### 3.2 缺的 5 块（按用户感知强度排序）

| # | 缺口 | 现状证据 | 后端是否就绪 |
|---|---|---|---|
| 1 | **流式输出** | `grep -c stream crates/engine/src/engine.rs` = **0**；引擎只调 `adapter.complete()`；UI 的 `data-streaming`/`reveal` 只在整块消息到达后才跑动画 | ✅ `ModelAdapter::stream()` 已实现（OpenAI 兼容 + Anthropic），`StreamEvent::{TextDelta,ToolCallDelta,Usage,Done,Error}` 齐全 |
| 2 | **文件树 / 项目树** | 侧栏只按 workspace 平铺会话，无文件浏览 | ⚠️ `crates/tools/src/fs/path.rs` 有 `resolve_any/resolve_existing/canonical_root/relative_display`，可复用做路径守卫；无列目录命令 |
| 3 | **终端面板** | UI 里没有任何终端组件 | ✅ `ShellManager` 已完整（portable-pty、spawn_session/ensure_session/shell_exec/write_stdin/shell_kill/shell_recall、1MB ring + artifact） |
| 4 | **Git 面板** | `grep git_status\|git_diff src-tauri/src/*.rs` = 0 命中；无 git 工具 | ❌ 仅 `checkpoint/git.rs` 的 plumbing（shadow bare repo），不能当产品 Git 用 |
| 5 | **内嵌浏览器 / CUA** | 无 | ❌ 完全没有 |

次要缺口（不在本轮）：

- i18n：只有中文
- 自动更新：无（ZCode 有 electron-updater）
- 多标签页、拖拽调宽、历史栈（P19 文档已明确未复刻）
- 桌面侧栏是 workspace 分组，不是项目树

---

## 4. 本轮路线（已与用户确认）

**继续补 WitCode，不重写 ZCode，不做混血。** 每一步都必须能出可安装 NSIS 包 + 可操作验收。

顺序与理由：

```
S1 流式输出      ← 一个改动，桌面端从"像 demo"变"像产品"，最高性价比
S2 文件树        ← 用户对"编程工作台"的第二期待
S3 终端面板      ← 后端已就绪，纯接线
S4 Git 面板      ← 需要新写 git 工具层（最重）
S5 内嵌浏览器    ← 可延后，Tauri 有 webview 但需要独立窗口/多 webview 方案评估
```

每步的完成标准（按用户全局规则，缺一项都不算完成）：

1. 后端：命令 + 事件 + 持久化
2. 前台：页面入口、交互、状态反馈、异常提示
3. 设置：如涉及配置项，设置页有入口
4. 验收：`cargo test` + UI vitest + typecheck + lint + `tauri build --bundles nsis` 通过
5. 文档：`data/STATUS.md` 更新 + `data/decisions/NNNN-*.md` 决策记录 + commit

---

## 5. 第一阶段任务书：S1 流式输出

### 5.1 目标

模型回复逐 token 出现在对话里，工具调用参数也逐步出现；取消能立刻中断流；错误在中途可读；投影/日志/UI 三层不破契约。

### 5.2 已确认的技术约束（不要重新发明）

- **日志只收 `domain="session"`**：`agent/text_delta` 是 `agent` 域（`registry.rs:138`，Parallel 派发），`SessionStore::append` 会直接返回 `StoreError::NonSessionDomain`（`log.rs:144`，测试 `non_session_domain_is_rejected_without_writing` 锁定）。
- **投影只认三种消息事件**：`derive.rs:200` 只处理 `message/user|assistant|tool`，其他 kind 一律忽略。
- **`ProjectionHub.apply` 每次事件全量重派生**（`hub.rs:80`），10k 事件量级可接受，但**不能每个 token 一次 append**——否则日志爆炸 + 投影 O(n²)。

### 5.3 建议实现（三条路线，推荐 B）

**A. 每 token 写日志** —— 直接否决：破坏日志语义、投影 O(n²)、崩溃恢复后 token 碎片污染。

**B. 流式增量走独立非持久通道，最终消息落日志**（推荐）
- 新增 `ProjectionMessage::StreamDelta { session_id, turn_id, text_delta, tool_args_delta }`（或独立的 `witcode://stream` Tauri event），**不进 SessionStore、不进 ProjectionHub**。
- `HostSessionLog` 增加可选 `stream` 回调；引擎在 `run_turn` 里：`capabilities.streaming == true` 时走 `adapter.stream()`，每收到 `TextDelta` 调一次回调（节流到 ~16–33ms 或每 N 字符），`Done` 后把聚合结果照旧 append `message/assistant`。
- UI 侧：`sessionManager` 增加一个 `streamingByTurn` 内存态，`ChatView` 把"流式中的尾巴"渲染在最后一条 assistant 消息之后；`message/assistant` 到达时清空流式态、切回投影真源。
- 断线/取消：`CancelRun` 设 flag → 迭代器 drop → 引擎写 `turn/aborted`；UI 收到后清流式态。
- 优点：日志契约零改动、投影零改动、崩溃恢复行为不变；缺点：多一条通道。

**C. 改 `agent/text_delta` 为 session 域并落日志**
- 需要改 registry 域、改 `SessionStore` 校验、改 `derive_messages` 忽略逻辑、改投影去抖。
- 破坏 decision 0002 契约，风险最高。不推荐。

### 5.4 具体改动点清单（B 路线）

后端：

1. `crates/llm`：确认 `OpenAiCompatibleAdapter::stream` 与 `AnthropicAdapter::stream` 在真实 provider 下可用（有单测，但需真实联调一次）。
2. `crates/engine/src/config.rs`：`EngineConfig` 增加 `stream_sink: Option<Arc<dyn StreamSink>>`（或直接复用 `SessionLog` 加方法）。
3. `crates/engine/src/engine.rs:444` 附近：`let response = match self.adapter.complete(request)` 改为：
   - `capabilities().streaming && stream_sink.is_some()` → 迭代 `stream()`，累积 text/tool_calls，按节流发 delta，最后组装成等价的 `ChatResponse`
   - 否则回退 `complete()`（保持现有行为，mock/测试不受影响）
4. `src-tauri/src/host.rs`：`HostSessionLog` 或新 `HostStreamSink` 实现；用 `AppHandle::emit("witcode://stream-delta", payload)` 或复用 `Channel`。
5. `src-tauri/src/lib.rs` + `build.rs` + `capabilities/default.json`：如需新命令（如 `stream_subscribe`）三处同步；若走 `emit` 事件则无需新命令（推荐 `emit`，避免 ACL 变更）。

前端：

6. `ui/src/lib/projection.ts`：不改（流式态不进投影）。
7. `ui/src/lib/sessionManager.ts`：增加 `streaming: Record<turnId, {text, toolArgs}>` 与 `applyStreamDelta/clearStream`。
8. `ui/src/App.tsx`：`listen('witcode://stream-delta')` → `manager.applyStreamDelta`。
9. `ui/src/chat/ChatView.tsx` / `MessageItem.tsx`：最后一条 assistant 渲染时叠加流式尾巴；`message/assistant` 到达即清。
10. `ui/src/chat/markdown.tsx` 的 `reveal` 逻辑复用，不改。

测试：

11. `crates/engine` 新增 `p20_stream.rs`：假 adapter 逐块吐 delta → 断言 sink 收到顺序、最终 `message/assistant` 只写一次、取消时写 `turn/aborted`、错误时 `turn/aborted` + error 脱敏。
12. UI 新增 `sessionManager.stream.test.ts`：delta 累积、final 到达清空、resync 清空。
13. `p4_acl` 若新增命令必须过。

### 5.5 验收命令

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --manifest-path src-tauri/Cargo.toml
npm --prefix ui run lint && npm --prefix ui run typecheck && npm --prefix ui run test && npm --prefix ui run build
MSYS_NO_PATHCONV=1 bash data/acceptance/P19/accept.sh   # 回归
HTTPS_PROXY=http://192.168.20.90:7890 npm run tauri build -- --bundles nsis
```

人工验收：设置 provider → 发一条长回复请求 → 观察逐词出现 → 中途点取消 → 状态回 idle 且消息不重复。

### 5.6 禁做

- 不改 `SessionStore` 的 domain 校验
- 不改 `derive_messages` 的事件白名单
- 不让流式 delta 进 SQLite / JSONL
- 不引入 tokio/async（decision 0006 明确同步阻塞 + 迭代器）
- 不削弱 fail-closed 约束

---

## 6. 后续阶段要点（先看，不要现在做）

### S2 文件树

- 新命令：`fs_list_dir`（受 `resolve_existing` 守卫、拒绝 symlink/junction、默认忽略 `.git/node_modules/target`，复用 `fs/path.rs::is_default_excluded`）
- 新命令：`fs_read_text`（有大小上限、二进制检测）—— 只读预览用
- UI：侧栏增加"项目"段，与"会话"段并列；点击文件在右侧或新面板预览
- 注意：**不要**给 UI 直接文件写入能力，写仍走工具+审批

### S3 终端面板

- 后端已就绪，新增 4 个命令：`terminal_open` / `terminal_write` / `terminal_resize` / `terminal_close`（包 `ShellManager`）
- 输出流走 `emit("witcode://terminal-output")`，不要走投影
- 前端需要终端渲染（xterm.js 是常规选择；引入前先确认 CSP 与包体积）
- 审批：终端输入属于执行能力，默认 `always_ask` 或独立开关，遵循 P9 闭集

### S4 Git 面板

- 最重：需要新写 `crates/git`（status/diff/stage/commit/branch/log），复用 `checkpoint/git.rs` 的 `Command::new("git")` 模式
- 所有命令必须：工作区根守卫、参数数组化（不走 shell）、输出大小上限、超时
- UI：右面板新增 "Git" tab 或侧栏独立段

### S5 内嵌浏览器

- Tauri 2 单窗口多 webview 有限制；需要先做技术评估（child webview vs 独立窗口 vs `<iframe>` + 受限 CSP）
- 与 ZCode 的 BrowserView 差距是结构性的，不要承诺同等能力

---

## 7. 新会话启动提示词（直接复制）

```
项目：C:\dev\WitCode\WitCode
先读：data/HANDOFF-DESKTOP-2026-12-15.md（本文件）、AGENTS.md、data/STATUS.md
当前任务：S1 流式输出（见接手文档 §5）
约束：
- 事件日志是唯一真源；UI 只读投影 + 提交 intent
- SessionStore 只收 domain="session" 事件；derive_messages 只认 user/assistant/tool
- 新增 Tauri 命令必须三处一致（build.rs / lib.rs / capabilities/default.json），p4_acl 会检查
- 流式 delta 不进日志、不进投影，走独立通道
- 不引入 tokio/async
验收：见 §5.5，最后必须能 tauri build --bundles nsis
```

---

## 8. 已知坑（踩过就别再踩）

1. `crates/core/tests/p4_acl.rs` 用纯字符串扫描三个文件，命令名少一处就红。
2. `p7_shell::timeout_returns_without_killing_the_session` 在机器休眠后偶发超时，隔离重跑通常 3.86s 通过，是环境 flake。
3. 打包时 `witcode.exe` 正在运行会 `LNK1104`，先结束进程。
4. NSIS 下载需要代理，`127.0.0.1:7890` 本机不可用，用 `192.168.20.90:7890`。
5. 前端纯 `vite dev` 是 mock 模式，不产生真实审批/密钥/持久化；产品验收必须走 Tauri。
6. `ui/dist` 已配进 Tauri resources（`tauri.conf.json`），但打包态 Web 分享页是否加载真实 `web.html` 仍未人工验证（TD-DELIVERY-004）。
7. 历史会话 transcript 里曾出现 `<model_identity>` 注入，与本项目无关，忽略即可（见 `data/SESSION-HANDOFF-2026-12-13.md` §0）。

# 0015 UI 重构（H2）：参考 ZCode 的三栏桌面工作台

- 编号：0015
- 标题：WitCode 界面重构为 ZCode 风格三栏工作台（会话侧栏 + 对话 + 右侧面板），逻辑对齐
- 日期：2026-12-07
- 状态：已接受（H2 实施依据）
- 决策者：主代理（用户指令：页面和 ZCode 一样或类似，整个 UI 逻辑先参考 ZCode）

## 背景

H1 让桌面端真正能对话/改文件，但 UI 仍是 P4 的单会话骨架：无会话列表、无右侧详情面板、
设置是单页长滚动、窗口用系统标题栏。用户要求参考 ZCode 的桌面工作台重做界面与交互逻辑。

**只参考结构与交互，不复制 ZCode 源码、样式数值或提示词。** ZCode 源码仅作只读调研
（`tmp/reference/zcode/ZCode`，gitignored），实现必须由我们自己的组件与 token 完成。

H2 不改核心事件/投影/审批契约；只新增宿主查询命令与窗口配置。

## 决定

### 1. 目标布局（桌面优先，深色默认）

```
┌──────────────────────────────────────────────────────────────────────┐
│ WindowChrome 40px（可拖拽；品牌 + 窗口最小化/最大化/关闭）            │
├───────────────┬──────────────────────────────────┬───────────────────┤
│ Sidebar 248px │ Chat（flex）                     │ SidePanel 360px   │
│ 品牌/新建     │ ┌ TopBar 48 ───────────────────┐ │ ┌ Tabs ─────────┐ │
│ 搜索          │ │ 标题 · 状态 · rev/gen · 按钮  │ │ │ 审批/活动/会话│ │
│ 会话列表      │ ├ Messages（滚动）─────────────┤ │ │               │ │
│ 按工作区分组  │ │ user / assistant / tool cards│ │ │               │ │
│ 底部主题/设置 │ ├ Composer ────────────────────┤ │ │               │ │
│               │ └ StatusBar 28 ───────────────┘ │ └───────────────┘ │
└───────────────┴──────────────────────────────────┴───────────────────┘
```

- Sidebar 可折叠（`Ctrl/Cmd+B` 或按钮），右侧面板可折叠（`Ctrl/Cmd+Shift+B`），状态存
  `localStorage`（`witcode.sidebar` / `witcode.panel`）。
- 宽度 <1100px 时右侧面板默认折叠；<820px 时侧栏覆盖式展开。
- 默认窗口 1440×900，min 960×640；无系统标题栏（`decorations:false`），UI 自绘
  WindowChrome；Windows 提供最小化/最大化/关闭，按钮在右侧，拖拽区不遮挡按钮。

### 2. 视觉 token（自定义，近似而非复制）

`ui/src/styles.css` 定义 CSS 变量，`<html data-theme="dark|light">` 切换；默认 `dark`，
支持 `system` 跟随 `prefers-color-scheme`；选择存 `localStorage['witcode.theme']`。

深色基线（仅起点，允许微调对比度）：

```css
--bg: #0b0c0e; --bg-sidebar: #101113; --bg-panel: #141517;
--surface: #191a1d; --surface-hover: #202126; --surface-active: #26272d;
--border: #2a2c31; --border-strong: #3a3d44;
--text: #e6e7ea; --text-subtle: #a2a5ab; --text-muted: #6d7077;
--accent: #7aa2f7; --accent-strong: #5b8def;
--success: #3fb950; --warning: #d29922; --danger: #f85149;
--diff-add-bg: rgba(63,185,80,.12); --diff-del-bg: rgba(248,81,73,.12);
--radius: 8px; --radius-lg: 12px;
```

- 字体：`ui-sans-serif, system-ui, "Segoe UI", ...`；正文 13px，元信息 12px，状态栏 11px；
  代码/命令 12px `ui-monospace, "Cascadia Code", Consolas`。
- 紧凑密度：行高 1.55；面板内边距 12–16px；不使用营销式大留白/渐变。
- 所有交互元素有 hover/focus-visible 状态；焦点环用 `--accent`。

### 3. 宿主新增（`src-tauri/`）

#### 3.1 会话列表

```rust
#[derive(Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,        // 首条 message/user.text，截断 60 字符；无则 "新会话"
    pub workspace: String,    // meta.workspace_path
    pub created_at: String,   // RFC3339
    pub updated_at: String,
    pub status: String,       // meta.status: active|closed...
    pub last_seq: u64,
    pub running: bool,        // 当前有 engine turn 在跑
}
```

- `session_list() -> Vec<SessionSummary>`：`SessionStore::list_sessions()`（已存在）按
  `updated_at` 降序；标题用 `read_range(1, 50)` 找首条 `message/user`；`last_seq` 用
  `SessionStore::last_seq`；`running` 查 `DesktopState::engines`/`engine.is_running`。
- `session_usage(session_id) -> SessionUsage`：

```rust
#[derive(Serialize, Default)]
pub struct SessionUsage {
    pub input_tokens: u64, pub cached_input_tokens: u64,
    pub cache_write_input_tokens: u64, pub output_tokens: u64,
    pub cost_usd: f64, pub currency: String,
    pub turns: u32, pub steps: u32,
}
```

- 读该会话全部事件，累加 `usage/recorded.payload.usage.*` 与 `payload.cost.total`；
  `steps` = usage 事件数，`turns` = 不同 `turn_id` 数；缺失字段按 0。
- 新命令加入 `lib.rs` 的 `#[tauri::command]` 包装、`build.rs` AppManifest、
  `capabilities/default.json` 的 `allow-*`；`p4_acl` 必须保持绿。
- 创建会话沿用现有 `projection_open(null)`（前端传 `sessionId: null`），宿主不需要新命令。

#### 3.2 无边框窗口

- `tauri.conf.json`：`decorations:false`，`width:1440,height:900,minWidth:960,minHeight:640`。
- capabilities 增加窗口权限：`core:window:allow-start-dragging`、`core:window:allow-minimize`、
  `core:window:allow-toggle-maximize`、`core:window:allow-close`、`core:window:allow-is-maximized`
  （按 Tauri 2 实际权限名调整；缺权限会导致按钮静默失败）。
- 不新增 Rust 窗口命令；前端用 `@tauri-apps/api/window` 的 `getCurrentWindow()`。

### 4. UI 结构与组件契约

B 负责 `ui/src/app-shell/types.ts`，C 只读导入，不得修改该文件；组件 props 以本节为准。

```ts
export interface SessionSummary {
  id: string; title: string; workspace: string
  createdAt: string; updatedAt: string
  status: 'active' | 'closed' | string
  lastSeq: number; running: boolean
}
export interface SessionUsage {
  inputTokens: number; cachedInputTokens: number; cacheWriteInputTokens: number
  outputTokens: number; costUsd: number; currency: string; turns: number; steps: number
}
```

- **Sidebar**（B）props：`sessions: SessionSummary[]`、`activeId`、`loading`、
  `onSelect(id)`、`onCreate()`、`onOpenSettings()`、`inboxCount`、`collapsed`、
  `theme: 'system'|'dark'|'light'`、`onCycleTheme()`、`providerLabel`、`modelLabel`。
- **WindowChrome**（B）：品牌 "WitCode"、当前工作台标题；右侧窗口按钮；mock/web 模式隐藏按钮。
- **TopBar**（B）props：`title`、`status: 'idle'|'running'|'closed'`、`rev`、`gen`、
  `running`、`panelOpen`、`onTogglePanel()`、`onOpenSettings()`、`onToggleSidebar()`。
- **ChatView**（C）props：

```ts
{
  sessionId: string
  messages: ProjectedMessage[]          // ui/src/lib/projection.ts
  status: 'idle'|'running'|'closed'
  running: boolean
  approvals: ApprovalRequestItem[]      // ui/src/approval/request.ts
  composerMeta: { providerLabel: string; modelLabel: string; approvalLabel: string }
  canSend: boolean
  onSend(text: string): void
  onCancel(): void
  onApproval(intent: ApprovalDecisionIntent): void
}
```

- **SidePanel**（C）props：`open`、`sessionId`、`workspace`、`status`、`rev`、`gen`、
  `createdAt`、`usage: SessionUsage | null`、`messages`、`approvals`、`recovery`、
  `onApproval(intent)`、`onResync()`。
- **StatusBar**（B）props：`status`、`rev`、`gen`、`sessionId`、`providerLabel`、`modelLabel`、
  `usage: SessionUsage | null`、`lastSeq`。
- **SettingsPanel**（D）props 保持 `{ open, onClose, api? }`，内部重排为设置页；新增
  `onSaved?`（保存后父级刷新 provider/model 标签）。

### 5. 交互逻辑

1. **启动**：加载主题 → `session_list` → 选 localStorage 记录的 active id（不存在则第一条）
   → 无会话则 `projection_open(null)` 新建 → 订阅投影。列表加载失败显示可重试错误。
2. **新建**：`projection_open(null)` 得到 Snapshot → 刷新列表 → 选中新会话 → 输入框聚焦。
3. **切换**：先退订旧 Channel，再 snapshot + subscribe 新会话；切换时保留各会话草稿
   （`localStorage['witcode.draft.<id>']` 可选，H2 可只保留当前输入框内容于内存）。
4. **会话列表行**：标题、workspace 末段、相对时间（刚刚/N 分钟/N 小时/日期）、运行中绿点；
   点击选中；当前行高亮。列表每 10s 或 turn 终态时刷新（不轮询过密）。
5. **运行时**：TopBar 状态灯 + "运行中"；Composer 发送按钮变取消；审批到达时右侧面板
   "审批" tab 计数 + 对话内联审批卡；切换会话不取消其他会话的 turn。
6. **消息**：
   - user：右对齐气泡，最大宽 78%，`--surface-active` 背景 + 细边框。
   - assistant：左对齐，无气泡；文本按段落/列表/代码块渲染（C 自写安全解析，禁止
     `dangerouslySetInnerHTML`）。
   - tool：卡片头（工具名、状态 chip、call id、展开箭头）；`write/edit/patch` 的结果识别
     unified diff 并按 +/- 着色；失败结果用 `--danger` 边框；`ancestor` 折叠。
   - 运行中隐藏合成文本 `tool result missing (interrupted)` 的 tool 消息；状态回到 idle
     后若仍存在则显示为"中断"。
7. **Composer**：textarea 1–8 行自适应；Enter 发送、Shift+Enter 换行、Esc 取消运行（确认
   可选）；禁用条件：`canSend=false` 或空文本；底部一行左侧 provider/model、右侧
   "写入/命令需审批" chip + 发送/取消圆形按钮；`Ctrl/Cmd+Enter` 同发送。
8. **右侧面板**：
   - 审批：待处理卡（复用 ApprovalCard，宽度适配面板）、空状态"暂无待审批"。
   - 活动：从 messages 提取 tool call 与结果，按时间倒序；行内显示工具名/状态/耗时（无耗时则省略）；
     点击展开结果正文（diff 着色）。
   - 会话：workspace、session id（可复制）、创建时间、rev/gen、last_seq、usage（tokens/成本）、
     RecoveryBanner、重新同步按钮。
9. **设置**：全屏 overlay（`position:fixed; inset:0`），左侧 nav：通用 / Providers / 密钥库 / 关于；
   右侧内容滚动。通用含主题、工作区、预算、最大步数、system prompt；Providers 保持现有
   增删改/单价/测试连接；密钥库保持主密码/解锁/写入/清除；Esc/关闭按钮退出。
   保存成功后调用 `onSaved` 让 shell 刷新 provider/model。
10. **主题**：侧栏底部主题按钮循环 system→dark→light；设置"通用"内亦可选；两处共享
    `ui/src/lib/theme.ts`（B 拥有）。
11. **空状态**：无会话/无消息时给 3 条快捷提示（如"解释这个仓库""修复测试""生成 README"），
    点击填入 Composer，不自动发送。
12. **错误**：列表/投影/发送错误用顶部横幅（danger surface）+ 重试；恢复提示用 warning surface。

### 6. 文件归属（4 代理并行）

- **A（宿主/窗口）**：`src-tauri/**`（含 tauri.conf.json、capabilities、build.rs、lib.rs、
  commands.rs、state.rs、host.rs）、`tmp/h2/a/**`。禁改 `ui/**`、`crates/**`（若确需 core
  改动，先在回报中说明，不得静默改）。
- **B（外壳/主题/会话状态）**：`ui/src/App.tsx`、`ui/src/main.tsx`、`ui/src/app-shell/**`、
  `ui/src/lib/{useProjection,transport,mockTransport,sessionOpen,sessionManager,theme,tauri}.ts`、
  `ui/src/styles.css`、`tmp/h2/b/**`。
  禁改：`ui/src/chat/**`、`ui/src/panels/**`、`ui/src/settings/**`、`ui/src/approval/**`、
  `ui/src/recovery/**`、`src-tauri/**`。
- **C（对话/面板/审批/恢复）**：`ui/src/chat/**`、`ui/src/panels/**`、`ui/src/approval/**`、
  `ui/src/recovery/**`、`ui/src/components/**`（旧 MessageList/Composer 可删除或清空）、
  `ui/src/lib/approvalIntent.ts`、`ui/src/lib/hostCommands.ts`、`tmp/h2/c/**`。
  禁改：`ui/src/app-shell/**`、`ui/src/lib/{useProjection,transport,mockTransport}.ts`、
  `ui/src/settings/**`、`src-tauri/**`。
- **D（设置/测试/验收）**：`ui/src/settings/**`、`ui/src/app-shell/appShell.test.tsx`（集成）、
  `data/acceptance/H2/**`、`tmp/h2/d/**`。禁改其他实现文件；B/C 各自负责自己目录的测试。

### 7. 测试与验收

- A：Rust 单测 `session_list`（标题/排序/running）、`session_usage`（聚合/缺 turn id）、
  ACL 命令三处一致（`p4_acl`）。
- B：`ui/src/app-shell/*.test.tsx`：侧栏折叠持久化、新建/切换、主题循环、TopBar 状态、
  WindowChrome 在 mock 下隐藏窗口按钮。
- C：`chat/*.test.tsx`、`panels/*.test.tsx`：用户/助手/tool 渲染、diff 着色、运行中隐藏
  合成结果、Composer Enter/Shift+Enter/禁用/取消、审批 tab、活动筛选。
- D：设置面板四个分页、密钥流程、保存回调；`appShell.test.tsx` 用 mock transport 跑
  “新建→发送→审批→切换会话”；`data/acceptance/H2/accept.sh|ps1` 输出 `H2 ACCEPTANCE PASSED`。
- 手工验收（主代理）：`just dev` + 本地 mock provider，截图对比：三栏布局、深色、
  会话切换、审批在右面板、设置分页、窗口按钮、窄窗口折叠。
- 回归：H1 的 settings/secrets/approval/engine 测试与 `p4_acl` 全绿；`npm test`、`npm run build`。

### 8. 风险

- 无边框窗口在 Windows 上需正确权限与拖拽区；失败会导致窗口无法移动/关闭（手工必测）。
- 会话切换期间旧 Channel 未退订会串会话；B 必须 await 退订再订阅。
- 会话列表标题需读事件；会话很多时 `session_list` 变慢，H2 接受，后续加索引缓存。
- ZCode 参考仅限结构与交互；不得复制其源码/样式数值/文案；所有品牌与文案用 WitCode 自己的。
- H2 不实现 ZCode 的任务分组/工作流/插件市场/终端面板；右侧面板仅审批/活动/会话三 tab。

## H2 实施记录（2026-12-07）

- 外壳：自绘 WindowChrome（40px、拖拽区、最小化/最大化/关闭、双击最大化）、248px 会话侧栏、48px TopBar、28px StatusBar、360px 右侧面板；三栏 CSS Grid，折叠状态持久化，<1100 收右栏、<820 侧栏覆盖；Ctrl/Cmd+B、Ctrl/Cmd+Shift+B。
- 主题：`data-theme` + CSS token，system/dark/light 循环与设置页联动，`witcode.theme` 持久化，系统主题变化监听。
- 会话：`session_list`（标题/workspace/时间/running/lastSeq，按 updatedAt 排序）与 `session_usage`（token/成本/turns/steps 聚合）；`useSessionManager` 启动选择、10s 刷新、终态刷新、新建、切换（先退订再订阅）、mock 多会话；审批按 sessionId 过滤。
- 对话：user 右对齐气泡、assistant 无气泡、安全 markdown（段落/列表/行内代码/fenced code，无 innerHTML）、ToolCard（状态/diff 着色/折叠/运行中隐藏合成中断结果）、空状态 3 条快捷提示、内联审批卡。
- Composer：1–8 行自适应、Enter/Shift+Enter/Ctrl+Enter/Esc、发送/取消、provider/model 与审批 chip。
- 右侧面板：审批（badge/空状态）、活动（tool call 倒序/展开/diff）、会话（workspace/session id 复制/rev/gen/lastSeq/usage/RecoveryBanner/resync）。
- 设置：全屏 overlay + 左侧分页（通用/Providers/密钥库/关于）；主题、工作区、预算、步数、system prompt、provider 编辑/单价/连接测试、密钥库流程、关于安全说明；`onSaved` 回灌 provider/model。
- 宿主：`src-tauri` 新增 `session_list`/`session_usage`，三处 ACL 一致；`capabilities/window.json` 最小窗口权限；`decorations:false`、1440×900、min 960×640。
- 验收：`bash data/acceptance/H2/accept.sh` → **`H2 ACCEPTANCE PASSED`**（fmt/clippy/workspace tests、H1 回归、UI 19 文件 134 tests/typecheck/build、src-tauri 41 tests、p4_acl）；UI lint、tauri fmt/clippy 另行通过。
- 手工视觉验收：`just dev` + 本地 mock provider；深/浅主题、三栏布局、会话新建/切换、活动/审批/会话 tab、折叠按钮、窗口最大化/还原、设置分页均正常；与 ZCode 工作台结构一致。
- 偏差：`StatusBarProps` 增加 `connection/mode`、`WindowChromeProps` 增加 `showWindowControls`、`SidePanelProps` 增加 `lastSeq`；审批卡 edit diff 仍为摘要合成；mock 模式无审批事件；会话 `updated_at` 在普通 append 时未刷新，列表排序近似创建时间（核心后续修）。

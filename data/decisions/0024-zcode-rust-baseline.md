# 0024 — 回归 ZCode 源码基线（React 原版 UI + Rust/Tauri 内核）

- 日期：2026-12-16
- 状态：已完成（2026-12-16，P19/P20 验收通过；待用户验收与推送授权）
- 取代：`0023-zcode-ui-port.md` 中"手写仿制 ZCode 视觉"的路线

## 1. 背景

`0023` 采用手写 Tailwind 组件与页面"仿制 ZCode 视觉"。用户复核后明确否决仿制路线，要求：

> 重新定基线，回归到 ZCode 上面去，不另起炉灶，直接用 ZCode 那一套……完整改成 Rust + Tauri + React + Tailwind。最重要的是简洁（不要那么多死代码）、高性能。是 ZCode 一模一样，但底层是 Rust。

因此本决策以 **ZCode v4.0.0 原版源码**（Apache-2.0，参考副本 commit `a4b44451`）作为前端界面基线，界面组件、布局、主题、i18n、交互与页面代码直接取自 ZCode，不再维护自绘仿制实现；后端由 WitCode 既有 Rust 内核 + Tauri 壳承担。

## 2. 决策

1. **UI 基线 = ZCode 原版源码**
   - `ui/src` 直接承载 ZCode `packages/ui/src`（React 19 + TypeScript + Vite + Tailwind v4），保持上游结构、class/主题 token 与组件行为。
   - UI 依赖的 ZCode 浏览器安全 workspace 包（`shared`、`services` 等）以 `ui/vendor/zcode/*` 形式只读引入，保留来源与 Apache-2.0 归属；不引入 `desktop`（Electron）、`server`（Node 服务）、`cli` 等 Node 宿主代码。
   - 不把 ZCode 的 Node/Electron 业务服务照搬进来。
2. **底层 = Rust + Tauri**
   - 复用现有 `crates/*` 与 `src-tauri`（事件日志唯一真源、投影、引擎、工具/审批/沙箱、设置/密钥库、会话管理、流式输出等）。
   - ZCode UI 只通过 `IServiceAccessor` / `IPlatformService` 消费能力；我们在 `ui/app/` 提供 **Tauri 适配层**实现这两个接口，经 `invoke` 调 Rust 命令、经 Tauri 事件接收投影/流式/审批推送。不引入 ZCode RPC/WebSocket/MessagePort 传输栈。
   - ZCode UI 的数据模型（任务/会话/消息/设置/Provider）与 WitCode 投影在适配层做显式映射，不修改核心日志与投影契约。
3. **保留的安全与数据契约**
   - 事件日志仍是唯一真源；流式 delta 仍只走非持久通道（`witcode://stream-delta` / `witcode://stream-end`，不进日志，decision 0022）。
   - 审批闭集、`always_ask` 不可豁免、沙箱不可用即拒绝、流水线唯一路径等 fail-closed 约束不变；UI 适配层不得绕过审批或直接改会话状态。
   - Tauri 命令仍受 `build.rs` / `generate_handler!` / `capabilities/default.json` 三处 ACL 一致约束。
4. **简洁与高性能**
   - 删除 `0023` 阶段手写的仿制 UI 组件、重复样式与仅服务仿制层的测试，不保留并行两套界面。
   - 适配层只实现当前可见闭环实际需要的服务面；未启用的 ZCode 功能域返回显式"不支持/未配置"状态或由特性开关隐藏，不伪造成功、不写死代码。
   - 不在每次渲染/事件中做无界缓存或全量重建；会话、消息、设置按快照/增量更新。

## 3. 范围与边界

- 本阶段目标：ZCode 原版桌面界面在 Tauri 中真实启动；会话列表、打开会话、发送消息、流式输出、取消、审批、设置/Provider/密钥库等核心链路接到 Rust；不再出现手写仿制的 ZCode 界面。
- 暂不移植：ZCode 账号登录/计费/云端分享/远程设备/内置浏览器/Electron 专有能力等需要外部云服务或 Electron 的功能域；保留 ZCode UI 的入口形态，但通过服务返回未配置/不支持。
- 不修改 ZCode 参考源码目录；不引入 ZCode 的 Node 服务实现。

## 4. 验收口径

- `ui` 由 ZCode 原版源码构建，构建通过且产物由 Tauri 加载。
- 桌面端真机验证：启动后呈现 ZCode 原版界面（非仿制），核心会话/聊天/流式/设置/审批操作可用并有错误反馈。
- Rust 侧原有契约测试与 P20 流式验收保持通过；依赖旧仿制 UI 文件路径/类名的验收脚本更新为针对 ZCode 适配层的等价契约检查。
- 移除旧仿制 UI 后无悬挂引用、无未使用依赖。

## 5. 实施记录（2026-12-16）

- 基线提交：`8fe754c feat(ui): replace facsimile with ZCode upstream UI baseline`
  （`ui/src` = ZCode `packages/ui/src` 2230 文件；`ui/vendor/zcode/*` 9 个只读 workspace 包；
  旧仿制 UI 删除）。构建通过，欢迎页/登录页可在浏览器渲染。
- 宿主桥接：`b7fc4ff feat(host): add ZCode UI helper commands` 新增
  `zcode_system_info` / `zcode_workspace_ensure` / `zcode_fs_readdir` / `zcode_fs_stat` /
  `zcode_fs_read_text`（有界读取、UTF-8 边界、二进制检测），三处 ACL 同步。
- 适配层：`538635b feat(ui): wire ZCode shell to Tauri Rust backend`
  - `ui/app/services/**` 实现 `IServiceAccessor`：`settings_get/save`、Provider/模型视图、
    项目/任务（`session_list` + 本地元数据）、文件（`zcode_fs_*`）、密钥库、系统信息、
    OAuth/凭据/广播/终端等未实现域显式降级。
  - `ui/app/agent/**` 实现 ZCode v4 conversation 协议：Hello（含
    `independentPlanState:true`）、Conversation/sessions-index wire 帧、Rust 投影 → rows、
    `witcode://stream-delta`/`stream-end` 流式尾行、审批 `pendingInteractions` →
    `approval_answer`、命令 ACK。
  - `ui/app/settings/WitCodeSettingsSection.tsx` 挂在 ZCode 设置页「WitCode」分区：
    密钥库初始化/解锁/锁定、流式输出、最大步数、会话预算、工作区根目录。
  - 修复首启自动弹出 ZCode 迁移向导（`settingsSyncService` 空发现）、发送后
    「分组操作失败」常驻 toast（`taskGroupService.read/admit` 空实现）。
  - Tauri：移除不存在的 `ui/dist/web.html` resources；窗口核心权限集中到既有
    `capabilities/window.json`（最小化/最大化/还原/toggle/internal-toggle/关闭/拖动/全屏/
    is-maximized/is-fullscreen），`capabilities/default.json` 保持只含 `core:default` 与命令
    `allow-*`（`p4_acl` 契约）；`cargo build -p src-tauri` 不再需要 `TAURI_CONFIG` 覆盖。
- 真机验证（Tauri WebView2 + CDP + 本地 mock OpenAI SSE，数据目录
  `tmp/zcode-baseline/dev-data`）：
  - 首启直接进入 ZCode 工作区，无 Welcome、无迁移向导；侧栏显示 `default` 项目与任务。
  - 设置 → 模型设置可保存 Base URL/API Key；密钥库未解锁时保存 Key 有中文引导；
    WitCode 分区可初始化/解锁/锁定密钥库并保存运行设置。
  - 新任务发送、逐词流式、非流式回退（mock 请求 `stream=false`）、工具调用（折叠在
    「已处理」内，可展开「已读取 README.md」）、`write_file` 审批（允许一次 → 文件落盘）、
    停止生成、历史任务重开（消息/模型选择恢复）均通过。
  - 窗口最大化/还原生效；重启后会话历史与侧栏任务仍在。

## 6. 本工作树对 ZCode 上游源码的最小修改

除 `ui/app/**` 适配层外，`ui/src` 只做下述最小接入改动（均记录在此，便于后续同步上游）：

1. `ui/src/styles.css`：Tailwind `@source` 路径从 monorepo 布局改为
   `../node_modules/streamdown/dist/*.js`。
2. `ui/src/settings/settingsPageConfig.ts`、`ui/src/lib/settingsNavigation.ts`、
   `ui/src/SettingsPage.tsx`、`ui/src/settings-search/settingsSearchIndex.ts`：
   新增 `witcode` 设置分区（基础设置组）及渲染分支；`ui/src/i18n/locales/zh-CN.ts`、
   `en-US.ts` 增加对应文案 key。
3. 启动性能优化（最小懒加载接入）：
   - `ui/src/root/lazyRootModules.ts`（新增）：`SettingsPage`、`SSHDialog` 懒加载；`Root.tsx`、
     `root/WorkspaceSettingsLayer.tsx` 改为从该模块导入。
   - `ui/src/app-shell/{lazyPane.tsx,PaneLoadingFallback.tsx,lazyModules.ts}`（新增）：
     非首屏重型面板统一 `React.lazy + 局部 Suspense`（Terminal、PreviewPane/FileManager、
     GitPane、ModelTrajectoryPane、DeveloperToolsPane、Treemapping/Whiteboard、工作流侧栏、
     AutomationsSection、PluginStorePage 等）；`AnimatedTerminalPanel.tsx`、
     `AnimatedSidePanePanel.tsx`、`WorkspaceShellLayout.tsx` 仅替换导入与常量来源。
   - `ui/src/i18n/localeMessages.ts`、`IntlProvider.tsx`：zh-CN/en-US 同步首屏，ja-JP/ru-RU/
     ko-KR 动态加载并按 locale 缓存，切换时保留旧文案直到新语言就绪。
   - `ui/src/components/ClientSceneLucideIcon.tsx`：`lucide-react/dynamic` 的图标表按需加载。
   - `ui/vite/pdfJsCMapsPlugin.ts`：仅 build 模式执行 `emitFile`，dev/serve 不再刷警告。
   - 入口构建：主 chunk 12,952.81 kB（gzip 3,495.79 kB）→ 9,262.10 kB（gzip 2,674.41 kB），
     raw -28.5%、gzip -23.5%；拆出语言包、SettingsPage、Terminal、各侧栏面板等独立 chunk。

`ui/vendor/zcode/**` 保持只读，不修改。

## 7. 验收记录（2026-12-16）

- `bash data/acceptance/P20/accept.sh`（日志 `tmp/zcode-baseline/p20-accept-final.log`）→
  `P20 ACCEPTANCE PASSED`：fmt/clippy/workspace、p20_stream 11、p20_stream_adapter 2、
  P19 core/web 回归、UI 合同守卫、UI 8 文件 80 tests、typecheck、ZCode 桌面 UI 生产构建、
  src-tauri serial tests、p4_acl 3。
- `bash data/acceptance/P19/accept.sh`（日志 `tmp/zcode-baseline/p19-accept-final.log`）→
  `P19 ACCEPTANCE PASSED`：UI 合同守卫、fmt/clippy/workspace、P18 三组回归、core/web 测试、
  UI 8 文件 80 tests、typecheck、生产构建、src-tauri serial tests、p4_acl 3。
- 窗口权限修复：`default.json` 只保留 `core:default` + 命令 `allow-*`（满足 `p4_acl`），
  10 条窗口核心权限集中在 `capabilities/window.json`。
- NSIS：`WitCode_0.1.0_x64-setup.exe`（20,037,688 字节，SHA-256
  `8c91ab3fb5f198365aefdb576d2790899eb5a857f668178de746e108e2dc8ffe`）；release exe
  以 `tmp/zcode-baseline/dev-data` 启动验证主界面、窗口最大化/还原、设置页与多语言切换
  （日文按需加载后切回中文）。

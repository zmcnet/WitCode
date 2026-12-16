# 0023 ZCode UI 整套移植（界面层）

- 日期：2026-12-16
- 状态：已实施（2026-12-16）
- 相关：`data/decisions/0021-p19-zcode-dsh-ui-parity.md`（P19 仅 token 对齐）

## 背景

用户认为现有 WitCode 界面需要大改，要求直接搬 ZCode 的界面。ZCode v4.0.0 参考源码位于
worktree 之外的 `C:\dev\WitCode\tmp\reference\zcode\ZCode`（Apache-2.0）。

评估结论：

- ZCode `packages/ui` 约 46.7 万行、2,230 个文件，依赖其 `@zcode/shared`（6.8 万行）、
  `@zcode/services`（14.4 万行）、`@zcode/rpc`、`@zcode/provider` 以及 Electron 平台层；
  `IServiceAccessor` 包含 25+ 必选、25+ 可选服务接口，WitCode 的 Rust 后端只覆盖其中一部分。
- 直接把 `@zcode/ui` 源码整包搬入并不可运行：它依赖 ZCode 的 Electron IPC、CLI host 与
  服务协议；WitCode 的安全边界（投影只读、UserIntent、审批闭集、fail-closed）不能被绕过。

## 决策

用户选择 **「整套视觉 + 核心页面」** 方案：

1. **视觉与组件基础**：采用 ZCode 的 Tailwind v4 + Zai Light / Zai Dark 主题 tokens、
   `text-ui-*` 字体阶层、`DESIGN.md` 设计约束，并复制 ZCode `components/ui` 的
   shadcn/Radix 基础组件（button/input/dialog/select/dropdown/tooltip/...）。
2. **核心页面按 ZCode 布局与交互重做**：无边框外壳与窗控、左侧项目/会话侧栏与底部 footer、
   顶部 Workspace Header、对话区（turn 分组、用户气泡、assistant 文本、工具调用块、流式尾巴、
   turn 导航）、Composer（模型/审批 chip、发送/取消）、右侧面板（审批/活动/伙伴/记忆/会话/
   插件/运行时）、全屏设置页（左侧导航 + ZCode 卡片/表单/开关风格）。
3. **数据层保持 WitCode 现状**：仍只通过 `ProjectionTransport`/`sessionManager`/
   `hostCommands`/Tauri 命令读写；流式仍走 `witcode://stream-delta` / `witcode://stream-end`；
   不改 Rust 投影契约、事件日志唯一真源、审批闭集与 fail-closed 行为。
4. **不搬运 ZCode 业务层**：不引入 `@zcode/{ui,shared,services,rpc,provider,client}`、
   ZCode store 或 Electron 平台适配；不引入 ZCode 中依赖重型三方库的预览组件
   （pdf/pptx/office/shiki/xterm/recharts/diffs 等）。
5. WitCode 后端未实现的能力（云登录、Coding Plan、工作流、浏览器、远程设备、语音等）
   不展示入口或禁用；已有功能（多会话、设置/密钥库/Provider、MCP、审批、伙伴、记忆、
   插件、运行时、分享、回滚、流式输出）必须全部保持可用。
6. 保留稳定的 DOM/aria 锚点（如 `.chat-message-streaming`、`.chat-stream-tool`、
   `.chat-working`、`.chat-tool-card`、`.chat-user-bubble`、`.chat-message-assistant`、
   `.topbar-status`、`#chat-composer-input`、`#settings-streaming` 等），或同步更新
   P20 验收/端到端脚本与测试，确保自动化验收继续可用。

## 后果

- 新增前端依赖（Tailwind v4、Radix、lucide-react、clsx/tailwind-merge/cva 等），由
  `ui/package-lock.json` 锁定。
- 现有 `ui/src/design/*`、旧 `styles.css` 与各模块 CSS 逐步由 ZCode 设计层替代；
  旧 UI 测试随页面重写同步更新。
- 许可：复制自 ZCode（Apache-2.0）的组件/CSS 保留来源说明（见 `ui/src/components/ui/README.md`
  或 `ui/src/styles/zcode/README.md`），发布时按 Apache-2.0 附 NOTICE。
- 第三方功能（浏览器/终端/工作流等）不在本次移植范围；若后续需要，再评估后端能力。

## 实施结果（2026-12-16）

- 基础层：`ui/src/styles/zcode/{index,tokens,theme,base}.css` + `ui/src/components/ui/`（32 个 shadcn/Radix 组件，来源与 Apache-2.0 说明见各 README）；`ui/src/lib/theme.ts` 同步切换 `dark` + `theme-zai-light|dark` 并保留 `data-theme`；新增依赖锁在 `ui/package-lock.json`。
- 核心页面：`app-shell/*` + `App.tsx`（ZCode 外形外壳/侧栏/48px header/26px 状态栏）、`chat/*` + `approval/*`（max-w-4xl 对话列、气泡、Markdown、工具卡、流式尾巴与 Composer）、`settings/*`（SettingsPage 风格侧栏/卡片/表单）、`panels/*` + `partner/memory/plugins/runtime/recovery`（7 个等宽纵向 tab 与卡片化模块）。
- 行为约束：数据层/投影/Tauri 命令/审批语义未改；P19 合同锚点以兼容 class/属性方式保留；P20 流式 4 场景（stream/cancel/tool/off）在 Tauri dev + 本地 mock 上复跑全部 PASS。
- 验收：`P20 ACCEPTANCE PASSED`（UI 38 文件 371 测试 + typecheck/lint/build + P19 守卫 + Rust 全量）；NSIS 安装包重建（6,181,751 字节，SHA-256 `364cd244a869b0e70b28cabf6dfbbb70eb7b302b7561e5de1478ce36857057f3`）。
- 决策后补充：右面板 7 tab 在 360px 下改为等宽纵向（图标上/文字下）以避免「运行时」截断。

# WitCode UI — ZCode 原版界面 + Tauri/Rust 适配层

本目录承载 ZCode v4.0.0 原版桌面 UI（React 19 + TypeScript + Vite + Tailwind v4），
通过 `ui/app/` 的适配层接到 WitCode 的 Rust/Tauri 内核。界面代码来自 ZCode
`packages/ui/src`，运行时依赖的浏览器安全 workspace 包以只读形式放在
`ui/vendor/zcode/`（Apache-2.0，来源与修改说明见 `vendor/zcode/README.md`）。

## 结构

- `src/` — ZCode 原版 UI 源码（只做最小接入修改：设置页新增 WitCode 分区入口）。
- `vendor/zcode/` — `@zcode/shared`、`services`、`rpc`、`provider` 等只读依赖，去掉了
  Electron/Node 原生重依赖。
- `app/main.tsx` — 真实入口：挂载 `AppErrorBoundary + ZCodeIntlProvider + Root`。
- `app/platform.ts` — `IPlatformService` 的 Tauri 实现（窗口、通知、设备 id、本地文件等）。
- `app/services/` — `IServiceAccessor` 的 Tauri 实现：设置、Provider/模型选择、项目/任务、
  文件、密钥库、系统信息等；数据来自 Rust `settings_get` / `session_list` / `zcode_fs_*`
  等命令。
- `app/agent/` — ZCode v4 会话协议适配：Hello 握手、Conversation/sessions-index 帧、
  Rust 投影 → v4 rows、流式 tail、审批 pendingInteractions、命令 ACK。
- `app/settings/WitCodeSettingsSection.tsx` — 设置页「WitCode」分区：密钥库初始化/解锁/锁定
  与流式输出、最大步数、会话预算、工作区根目录等运行设置。
- `app/agent/__tests__`、`app/*.test.ts` — Vitest 契约/映射测试。

## 开发

```bash
pnpm --dir ui install   # vendor workspace + ZCode UI 依赖
npm run dev             # 在仓库根目录启动 Tauri dev（Vite 5173 + Rust）
```

单独前端：

```bash
npm --prefix ui run dev
npm --prefix ui test
npm --prefix ui run typecheck
npm --prefix ui run build
```

Tauri dev 下 WebView2 可加 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222`
便于 CDP 自检。

## 与 ZCode 上游的差异

- 宿主适配层在 `ui/app/`，不改 ZCode 的核心界面逻辑；`ui/src` 仅增加设置页 `witcode`
  分区入口与对应 i18n/搜索索引 key。
- 不引入 ZCode 的 Electron/Node 服务、RPC/WebSocket 传输栈与云端账号能力；未实现的
  服务方法返回明确的中文「不支持/未配置」，不伪造成功。
- Web 只读分享客户端（`web.html`）不在本基线内，`core/web` 的分享能力保留，后续按
  decision 0024 作为插件恢复。
- API Key 只写入 Rust 加密密钥库，界面不回显；密钥库未解锁时保存 Key 会给出中文引导。

## 已知限制

- 任务重命名/置顶/归档等本地操作目前是适配层内存覆盖，重启后回到 Rust 会话标题。
- 运行中再次发送由 Rust 拒绝（无队列语义），UI 会显示错误；模型切换/压缩等命令返回
  rejected，不伪装成功。
- 非首屏页面（设置、预览、终端、Git/模型轨迹等侧栏与语言包）已按需懒加载；主入口经优化后约
  9.26 MB raw / 2.67 MB gzip（优化前 12.95 MB / 3.50 MB），聊天核心（SessionPane、Markdown、
  katex/mermaid）仍随主包加载。
- `ui/scripts/typecheck.mjs` 白名单保留了 4 个 ZCode 上游既有类型错误。

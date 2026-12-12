# 0021 ZCode 桌面 UI 对齐 + dsh Web 只读端契约（P19）

- 编号：0021
- 标题：桌面端按 ZCode 复刻布局/动画/交互；Web 只读端按 dsh Web 复刻
- 日期：2026-12-07
- 状态：已接受（用户要求“一模一样”，继续并发开发）
- 决策者：主代理

## 背景

P1–P18 已完成功能。用户要求桌面 UI 尽量与 ZCode 一致（布局、动画、操作逻辑），
Web 只读端按 dsh（DeepSeek Harness）Web UI 复刻。参考源码：
- `tmp/reference/zcode/ZCode`（Apache-2.0）
- `tmp/reference/dsh`（MIT，浅克隆中；以实际源码为准）
只做 UI/交互层；不改审批、沙箱、事件、存储契约。可借鉴结构与样式数值，但不复制外部提示词/品牌。

## 决定

### 1. 桌面端目标（ZCode 视觉/交互）

- 单行顶部栏：左侧侧栏开关/返回前进（无历史时禁用）/会话标题/状态；右侧运行状态、面板开关、设置、窗口按钮。
- 左侧栏：品牌、项目/工作区分组、任务列表（相对时间/运行点/选中态）、底部模型/主题/设置；折叠有宽度过渡。
- 中间：turn 分组时间线、user 右对齐气泡、assistant 纯文本 + 流式新词淡入、tool 行（状态 glyph/进度条/展开）、
  “已执行 N 命令/已修改 M 文件”汇总、turn navigator（右侧点列）、回到底部按钮。
- Composer：圆角浮层、输入自适应、底部工具栏（附件/模型/权限/发送）、运行时取消、空状态建议。
- 右侧面板：图标 tab（审批/活动/伙伴/记忆/会话/插件/运行时），宽度/滑入动画、可折叠。
- 设置：全屏覆盖、左侧分组、右侧内容、卡片/输入/下拉/开关与 ZCode 一致；打开/关闭动画。
- 统一 token：深色优先、间距 4px 网格、13px 正文、12px 元信息、11px 状态栏；圆角 8/12；hover/active/focus 过渡 120–180ms。
- 动画：面板展开/收起、tool 展开、消息流式淡入、运行中呼吸/进度、按钮按压、设置淡入；尊重 `prefers-reduced-motion`。
- 操作逻辑：会话切换、运行中状态、审批卡、工具展开、复制、键盘快捷键（Ctrl/Cmd+B 侧栏、Ctrl/Cmd+Shift+B 面板、Esc 关闭浮层）。

### 2. dsh Web 只读端

- 新 `web/` React + Vite + TypeScript 客户端（无写操作），复刻 dsh Web 的布局/视觉/交互：
  - 顶部栏/品牌、左侧会话/目录导航、中间消息时间线、右侧详情（只读）；
  - 读取 `/api/session` + token，不提供 intent/execute 路由；
  - 响应式：窄屏侧栏折叠；深色/浅色跟随系统或 URL 参数；
  - 明确“本机 · 只读 · 执行位置”标识。
- `core/web` 从静态 HTML 改为托管 `web/dist` 资产（index.html/assets），保留 `/api/session` 与 token 校验；
  无 dist 时回退现有只读 HTML（fail-safe）。
- `web_share_*` 命令/URL 不变；分享页路径 `/share/<token>/<session_id>/` 加载 Web 客户端。

### 3. 非目标

- 不改后端语义（审批/沙箱/预算/事件/记忆/插件）。
- 不复制 ZCode/dsh 的品牌、提示词、图标资源；用自有文本/SVG。
- 不实现 dsh 的编辑/执行/插件市场 Web 功能；只读会话浏览。

### 4. 文件归属（4 路并行）

- A（桌面外壳）：`ui/src/App.tsx`、`ui/src/app-shell/**`、`ui/src/styles.css`、`ui/src/lib/theme.ts`、
  `ui/src/lib/shellLayout.ts`（如存在）。
- B（对话/Composer）：`ui/src/chat/**`、`ui/src/approval/**`（仅卡片样式）、`ui/src/components/**`。
- C（面板/设置/各功能页视觉）：`ui/src/panels/**`、`ui/src/settings/**`、`ui/src/plugins/**`、
  `ui/src/runtime/**`、`ui/src/memory/**`、`ui/src/partner/**`、`ui/src/recovery/**`。
- D（dsh Web）：`web/**`（新）、`crates/core/src/web/**`、`data/acceptance/P19/**`、root `package.json` 仅必要 script。
- 禁止：跨边界；不新增重型依赖；不复制第三方源码文件；不改 core 非 web 模块、src-tauri、engine/tools。

### 5. 验收

- A/B/C：UI 单测更新/新增（布局/快捷键/动画类存在/交互），`npm test`、typecheck、build、lint。
- D：`web` 测试/构建；`core/web` 托管资产/token/404/无 dist 回退；分享页只读（无 intent/execute）。
- P19 验收脚本 `data/acceptance/P19/accept.sh|ps1` → `P19 ACCEPTANCE PASSED`；回归 P18/H1。
- 主代理手工：`just dev` 对比 ZCode 截图；开启 Web 分享对比 dsh 布局；窄屏/浅色/reduced-motion。

### 6. 风险

- ZCode 组件规模巨大，P19 只对齐可见主流程与高频交互，不追求每个弹窗/工作流。
- dsh 仓库浅克隆可能较慢；以其 Web client/docs 实际源码为准，缺失时用 `data/research/dsh.md` 与官方文档。
- 视觉回归无法完全自动断言，依赖主代理截图验收。

## P19 实施记录（2026-12-07）

- 桌面外壳：ZCode 暗色 token（#161616/#202020/10% 白边）、264px 侧栏、360px 面板、48px 单行顶栏、6px 内缩 + 12px 圆角；侧栏/面板 170–200ms 宽度过渡、内容淡出、窄屏抽屉+scrim；Ctrl/Cmd+B、Ctrl/Cmd+Shift+B、Esc；reduced-motion 降级。
- 对话：turn 分组（user 右气泡/assistant 无气泡）、流式尾部逐词淡入、工具汇总卡（已查阅/执行/修改）、工具行 glyph/进度/展开、turn navigator、回到底部、Composer 圆角浮层+工具栏。
- 面板/设置：7 个图标 tab（胶囊+下划线）、内容淡入、卡片节奏；设置全屏 248px 分组导航、统一输入/开关/危险操作确认。
- 设计层：`ui/src/design/{tokens,motion,primitives}.css`、`primitives.tsx`、SVG icons（20 个），独立入口测试。
- dsh Web：`ui/web.html` + `ui/src/web/**` 三栏只读客户端（280/748/360，1024 收轨、768 抽屉）；纯文本、无输入/执行、token/只读标识；`ui/vite.config.ts` 多入口；`core/web` 托管 dist（`WITCODE_WEB_DIST`/target/workspace 发现），token+session 校验、SPA CSP、无 dist 回退旧 HTML、308 尾斜杠。
- 验收：`data/acceptance/P19/accept.sh|ps1` → **P19 ACCEPTANCE PASSED**（UI 35 文件 313 tests、typecheck/build/lint、workspace/P18 回归、core/web、src-tauri 97、p4_acl 3、真实 Vite 构建托管）。
- 修复：runtime_host 状态测试竞态（等待 screen source）；api.test Response 断言；Vite 多页入口。
- 差异：ZCode 项目树/拖拽调宽/历史栈/多标签页/部分高级动效未复刻；dsh Web 详情固定 360、纯文本不解析 Markdown；打包后 core 若无 dist 目录回退旧 HTML（需后续 resource 配置）。

# ZCode 设计基础层样式

来源：ZCode v4.0.0 `packages/ui/src/styles.css` 与 `DESIGN.md`（Apache-2.0），以及上游
`shadcn/tailwind.css` 的 custom variants（MIT）。发布时按 Apache-2.0 附 NOTICE。

## 文件结构

- `index.css`：入口。引入 Tailwind v4（扫描 `ui/src/**/*.{ts,tsx}`）、`tw-animate-css`、
  `tailwind-scrollbar-hide/v4`、typography 插件，并依次引入下面三个文件。
- `tokens.css`：运行时主题变量。
  - `:root`：ZCode fallback 浅色主题 + `--ui-font-size: 14px` + `--zcode-font-*` / `--zcode-radius-*`
    + Tailwind preflight 默认字体变量 + 兼容语义色（`--color-ring` / `--color-muted` /
    `--color-muted-foreground` / `--color-secondary-foreground` / `--color-accent-foreground`）。
  - `.dark`：ZCode fallback 深色主题。
  - `.theme-zai-light`：Zai Light（当前浅色主题）。
  - `.theme-zai-dark`：Zai Dark（当前深色主题）。
  - ZCode 原文件中的 Tailwind 调色板引用（如 `var(--color-neutral-50)`）已固化为对应的 oklch
    字面量，不依赖 Tailwind 的按需变量输出；多行业务专用变量全部保留。
- `theme.css`：Tailwind v4 `@theme inline` 映射（175 个语义色、圆角、字体、`text-ui-*` 字号刻度）
  与 `@custom-variant`（`dark`、Radix `data-open/closed/checked/unchecked/selected/disabled/active`、
  `data-horizontal/vertical`、桌面平台与 `compact-web`）。折叠动画关键帧也在此定义。
- `base.css`：`@layer base` 下的 html/body 字体、滚动条、`::selection`、`:focus-visible` 基线，
  以及 `text-wrap-phrase` / `animated-gradient-text` utility。

## 主题切换约定

`ui/src/lib/theme.ts` 的 `applyTheme()` 同时维护：

- `document.documentElement.dataset.theme = 'dark' | 'light'` 与 `style.colorScheme`（旧样式依赖）；
- 深色：`dark` + `theme-zai-dark`；浅色：`theme-zai-light`（互斥切换）。

## 与旧样式的边界

- `index.css` 由 `ui/src/main.tsx` 在旧 `ui/src/styles.css`（`App.tsx` 引入）之后加载。
- `base.css` 全部位于 `@layer base`，旧 UI 的未分层 CSS 优先于它，不改变旧页面既有视觉。
- 旧 `styles.css` 已定义 `--radius-sm: 6px` / `--radius-lg: 12px` / `--font-sans` / `--font-mono`；
  本层不覆盖这些运行时变量，Tailwind 圆角工具类改为走 `--zcode-radius-*`。
- 注意：后续重写页面如果仍保留旧的未分层 CSS，其规则会压过 Tailwind utilities 层；
  页面整体迁移到 ZCode 时应移除旧 `styles.css` / 模块 CSS 的引入。

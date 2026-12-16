# ZCode shadcn/Radix 基础组件（复制精简版）

来源：ZCode v4.0.0 `packages/ui/src/components/ui/`（Apache-2.0）。
仅复制通用无业务依赖的基础组件，作为 WitCode 新界面的设计基础层；业务页面重写时直接基于这些组件构建。

## 相对上游的调整

- import 去掉 `.js` 扩展名并使用相对路径（`../lib/utils`、`./button` 等）；`@/` alias 也可用。
- `dialog.tsx` / `spinner.tsx`：去掉 ZCode `i18n/IntlProvider` 运行时依赖，关闭/加载文案使用中文默认值。
- `kbd.tsx`：内联上游 `ControlShortcutBadge` 与 Apple 平台判断，去掉业务 util 依赖。
- `toast.tsx`：仅做 TypeScript 严格模式适配（`exactOptionalPropertyTypes` / 未使用局部变量）。
- 其余组件保持上游 class 与导出 API 不变。
- 未复制依赖重型三方库（shiki / pdfjs / pptx / xterm / recharts / @pierre/diffs / embla 等）的预览/图表组件。

## 依赖

`radix-ui`、`@radix-ui/react-radio-group`、`class-variance-authority`、`clsx`、`tailwind-merge`、
`lucide-react`、`cmdk`、`react-resizable-panels`；样式依赖 `ui/src/styles/zcode/` 的 tokens、`text-ui-*`
字号刻度与 Tailwind v4 配置。

# WitCode UI

React 19 + TypeScript + Vite 8 前端，包含桌面工作台与只读 Web 分享客户端。

- 桌面入口：`index.html` → `src/main.tsx` → `src/App.tsx`
- Web 只读入口：`web.html` → `src/web/main.tsx`
- 状态真源：`src/lib/projection.ts` + `src/lib/sessionManager.ts`；UI 只应用投影并提交 intent
- 传输层：`src/lib/tauri.ts`（真实 Tauri）与 `src/lib/mockTransport.ts`（纯浏览器 mock）

```bash
npm install          # 安装依赖
npm run dev          # Vite 开发服务器（无 Tauri 环境时进入 mock 模式）
npm run test         # Vitest
npm run typecheck    # TypeScript
npm run lint         # ESLint
npm run build        # 生产构建：index.html + web.html + assets
npm run preview      # 预览构建产物
```

注意：纯浏览器 `npm run dev` 是 mock 模式，不产生真实审批、密钥库、持久化或 provider 请求；产品验收必须经 Tauri 桌面壳启动。
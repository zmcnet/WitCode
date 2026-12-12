import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// P1 工程基线：固定开发端口，构建输出到 dist。
// P19：多页入口 —— index.html 为桌面壳，web.html 为只读分享页。
// 相对 base 让分享页在 /share/<token>/<session>/ 下加载 ./assets/*；
// Tauri 自定义协议根路径同样能解析相对地址。
export default defineConfig({
  plugins: [react()],
  base: './',
  // Vite 8 起 clearScreen 为顶层配置项（原 server.clearScreen）。
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    rollupOptions: {
      input: {
        main: 'index.html',
        web: 'web.html',
      },
    },
  },
})

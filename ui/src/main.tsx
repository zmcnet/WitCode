import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import App from './App'
import { applyTheme, readThemeChoice } from './lib/theme'
// ZCode 设计基础层：放在旧 ./styles.css（App.tsx 内引入）之后加载。
import './styles/zcode/index.css'

// Apply the persisted theme before the first paint (no flash of the wrong
// palette); the shell hook keeps it in sync afterwards.
applyTheme(readThemeChoice())

const rootElement = document.getElementById('root')

if (!rootElement) {
  throw new Error('未找到 #root 挂载节点')
}

createRoot(rootElement).render(
  <StrictMode>
    <App />
  </StrictMode>,
)

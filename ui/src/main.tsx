import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import App from './App'
import { applyTheme, readThemeChoice } from './lib/theme'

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

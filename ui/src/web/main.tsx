import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'

import { WebApp } from './WebApp'
import { applyWebTheme, initialTheme, safeStorage } from './webTheme'
import './web.css'

// Apply the stored/URL-selected palette before the first React paint.
const initial = initialTheme(window.location.search, safeStorage())
applyWebTheme(initial)

const rootElement = document.getElementById('root')

if (!rootElement) {
  throw new Error('未找到 #root 挂载节点')
}

createRoot(rootElement).render(
  <StrictMode>
    <WebApp initialTheme={initial} />
  </StrictMode>,
)

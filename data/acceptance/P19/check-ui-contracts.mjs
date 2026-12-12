#!/usr/bin/env node
/**
 * P19 UI contract guard (no external packages).
 *
 * Scans the desktop shell/chat/panel/settings sources and the read-only Web
 * client for the structural anchors frozen by decision 0021. The goal is to
 * catch accidental regressions (class names, ARIA labels, tokens, animation
 * names, theme/reduced-motion rules, read-only route shape) before a visual
 * review. It does not try to judge pixels.
 *
 * Usage:
 *   node data/acceptance/P19/check-ui-contracts.mjs [repo-root]
 *
 * Exit code 0 means every checked contract is present. Missing anchors are
 * printed one per line and the process exits 1.
 */
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const scriptDir = dirname(fileURLToPath(import.meta.url))
const repoRoot = resolve(process.argv[2] ?? resolve(scriptDir, '../../..'))

const failures = []

function fail(message) {
  failures.push(message)
}

function absolute(relativePath) {
  return join(repoRoot, relativePath)
}

function readText(relativePath) {
  const full = absolute(relativePath)
  if (!existsSync(full)) {
    fail(`missing file: ${relativePath}`)
    return null
  }
  try {
    return readFileSync(full, 'utf8')
  } catch (error) {
    fail(`unreadable file: ${relativePath} (${error.message})`)
    return null
  }
}

/** Reads a tree of text sources, skipping build output and dependencies. */
function readTree(relativeDir, options = {}) {
  const { productionOnly = false } = options
  const full = absolute(relativeDir)
  if (!existsSync(full)) {
    fail(`missing directory: ${relativeDir}`)
    return null
  }
  const parts = []
  const skip = new Set(['node_modules', 'dist', 'coverage', '.vite'])
  const walk = (dir) => {
    for (const entry of readdirSync(dir)) {
      if (skip.has(entry)) continue
      const child = join(dir, entry)
      const stat = statSync(child)
      if (stat.isDirectory()) {
        walk(child)
        continue
      }
      if (productionOnly && /\.test\./i.test(entry)) continue
      if (!/\.(?:rs|tsx?|jsx?|mjs|css|html|json)$/i.test(entry)) continue
      let text = readFileSync(child, 'utf8')
      if (productionOnly && entry.endsWith('.rs')) {
        // Negative route checks must ignore tests that assert 404 for
        // intentionally unsupported paths.
        const testModule = text.indexOf('#[cfg(test)]')
        if (testModule !== -1) text = text.slice(0, testModule)
      }
      parts.push(text)
    }
  }
  try {
    walk(full)
  } catch (error) {
    fail(`unreadable tree: ${relativeDir} (${error.message})`)
    return null
  }
  return parts.join('\n')
}

function expectText(label, text, needles) {
  if (text === null) return
  for (const needle of [...needles]) {
    if (!text.includes(needle)) {
      fail(`${label}: missing "${needle}"`)
    }
  }
}

function expectFileText(label, relativePath, needles) {
  expectText(label, readText(relativePath), needles)
}

function expectTreeText(label, relativeDir, needles) {
  expectText(label, readTree(relativeDir), needles)
}

function expectAbsent(label, text, needles) {
  if (text === null) return
  for (const needle of needles) {
    if (text.includes(needle)) {
      fail(`${label}: unexpected "${needle}"`)
    }
  }
}

// ---------------------------------------------------------------------------
// Desktop shell (A)
// ---------------------------------------------------------------------------
expectFileText('app shell', 'ui/src/app-shell/AppShell.tsx', [
  'app-shell-body',
  'app-shell-panel-slot',
  'app-shell-scrim',
  'data-sidebar',
  'data-panel',
])

expectFileText('top bar', 'ui/src/app-shell/TopBar.tsx', [
  'topbar-left',
  'topbar-nav',
  'topbar-heading',
  'topbar-running',
  'topbar-window-controls',
  'aria-label="切换侧栏"',
  'aria-label="设置"',
])

expectFileText('sidebar', 'ui/src/app-shell/Sidebar.tsx', [
  'sidebar-brand',
  'sidebar-create',
  'sidebar-scroll',
  'data-collapsed',
  'is-collapsed',
])

expectFileText('status bar', 'ui/src/app-shell/StatusBar.tsx', [
  'statusbar',
  'statusbar-model',
])

expectFileText('shell layout', 'ui/src/app-shell/shellLayout.ts', [
  'PANEL_COLLAPSE_MAX_WIDTH = 1100',
  'NARROW_SIDEBAR_MAX_WIDTH = 820',
  'SIDEBAR_STORAGE_KEY',
  'PANEL_STORAGE_KEY',
  'isNarrowViewport',
])

expectFileText('theme', 'ui/src/lib/theme.ts', [
  'THEME_STORAGE_KEY',
  'applyTheme',
  'prefers-color-scheme: light',
  'dataset.theme',
])

expectFileText('shell tokens/motion/responsive', 'ui/src/styles.css', [
  '--sidebar-w',
  '--panel-w',
  '--topbar-h',
  'html[data-theme=\'light\']',
  '@media (prefers-reduced-motion: reduce)',
  '@media (max-width: 819px)',
])

// ---------------------------------------------------------------------------
// Conversation surface (B)
// ---------------------------------------------------------------------------
expectFileText('chat view', 'ui/src/chat/ChatView.tsx', [
  'chat-view',
  'chat-messages',
  'chat-jump-bottom',
  'chat-approvals',
  'TurnNavigator',
])

expectFileText('turn group', 'ui/src/chat/TurnGroup.tsx', [
  'chat-turn',
  'data-turn-key',
  'chat-turn-body',
])

expectFileText('message item', 'ui/src/chat/MessageItem.tsx', [
  'chat-message-user',
  'chat-user-bubble',
  'chat-message-assistant',
  'data-streaming',
])

expectFileText('turn navigator', 'ui/src/chat/TurnNavigator.tsx', [
  'chat-turn-nav',
  'chat-turn-nav-item-active',
  'aria-current',
])

expectFileText('tool group', 'ui/src/chat/ToolGroup.tsx', [
  'chat-tool-group',
  'data-tool-group-open',
  'role="progressbar"',
  'chat-tool-group-active-detail',
])

expectFileText('tool card', 'ui/src/chat/ToolCard.tsx', [
  'chat-tool-result',
  'chat-tool-glyph',
  'chat-diff',
])

expectFileText('composer', 'ui/src/chat/Composer.tsx', [
  'chat-composer-box',
  'chat-composer-bar',
  'chat-composer-tools',
  'chat-composer-actions',
  'chat-send-button',
  'aria-label="取消运行"',
  'Shift+Enter',
])

expectFileText('tool summary', 'ui/src/chat/toolSummary.ts', [
  '已执行',
  '已修改',
])

expectFileText('chat motion', 'ui/src/chat/chat.css', [
  '@keyframes chat-message-enter',
  '@keyframes chat-stream-in',
  '@keyframes chat-breathe',
  '@media (prefers-reduced-motion: reduce)',
])

// ---------------------------------------------------------------------------
// Right panel and settings (C)
// ---------------------------------------------------------------------------
expectFileText('side panel', 'ui/src/panels/SidePanel.tsx', [
  'side-panel',
  'panel-tabs',
  'panel-tab-active',
  'panel-view',
  'data-panel-view',
  '审批',
  '活动',
  '伙伴',
  '记忆',
  '会话',
  '插件',
  '运行时',
])

expectFileText('panel motion/theme', 'ui/src/panels/panels.css', [
  '@keyframes panel-surface-in',
  'panel-tab-active',
  'html[data-theme=\'light\']',
  '@media (prefers-reduced-motion: reduce)',
])

expectFileText('settings overlay', 'ui/src/settings/SettingsPanel.tsx', [
  'settings-overlay',
  'settings-shell',
  'settings-sidebar',
  'settings-nav',
  'settings-content',
  'settings-nav-item',
  'is-closing',
])

expectFileText('settings motion/theme', 'ui/src/settings/settings.css', [
  '@keyframes settings-overlay-in',
  '@keyframes settings-shell-in',
  'html[data-theme=\'light\']',
  '@media (prefers-reduced-motion: reduce)',
  '@media (max-width: 760px)',
])

// ---------------------------------------------------------------------------
// Read-only Web client (D)
// ---------------------------------------------------------------------------
const webHtml = readText('ui/web.html')
if (webHtml !== null) {
  expectText('web entry', webHtml, ['id="root"', 'WitCode'])
  if (!/src=["'][^"']*src\/web\/main\.tsx/.test(webHtml)) {
    fail('web entry: missing module script for src/web/main.tsx')
  }
}

const viteConfig = readText('ui/vite.config.ts')
if (viteConfig !== null) {
  expectText('web build wiring', viteConfig, ['web.html'])
}

const webSource = readTree('ui/src/web')
expectText('web client', webSource, [
  '/api/session',
  '只读',
  '本机',
  'executionLocation',
  'fetch',
])
const webPresentation = `${webHtml ?? ''}\n${webSource ?? ''}`
expectText('web theme', webPresentation, ['prefers-color-scheme'])
expectText('web responsive', webPresentation, ['@media'])
expectAbsent('web read-only shape', readTree('ui/src/web', { productionOnly: true }) ?? '', [
  '/api/intent',
  '/api/execute',
  'invoke(',
  '@tauri-apps',
])

expectTreeText('core web assets', 'crates/core/src/web', [
  'WEB_INDEX_FILE',
  '"web.html"',
  'ShareAssets',
  'read_asset',
])
expectTreeText('core web serving', 'crates/core/src/web', [
  'SPA_CSP',
  "script-src 'self'",
  "connect-src 'self'",
  'Route::Asset',
  'index_html',
  'render_session_html',
])
expectAbsent(
  'core web read-only shape',
  readTree('crates/core/src/web', { productionOnly: true }) ?? '',
  ['/api/intent', '/api/execute', 'Some("intent")', 'Some("execute")'],
)

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------
if (failures.length > 0) {
  const rootLabel = relative(process.cwd(), repoRoot) || repoRoot
  console.error(`[P19] UI contract check failed (${failures.length}) in ${rootLabel}:`)
  for (const failure of failures) console.error(`  - ${failure}`)
  process.exit(1)
}

console.log('[P19] UI contract check passed')

#!/usr/bin/env node
/**
 * P19 UI contract guard for the ZCode upstream baseline (decision 0024).
 *
 * The hand-written ZCode facsimile from decision 0021 was replaced by the
 * upstream ZCode React sources in `ui/src` plus a Tauri adapter in `ui/app`.
 * This guard checks the structural anchors we must not lose:
 * - the entry mounts ZCode `Root` with the real Tauri platform/services;
 * - the adapter implements IServiceAccessor/IPlatformService and the v4
 *   conversation handshake/subscription/approval contract;
 * - streaming still flows over the non-persistent host events;
 * - the WitCode settings section exposes the key store and runtime settings;
 * - the old facsimile sources and the web.html bundle hack stay deleted;
 * - Tauri keeps its command ACL and window permissions in sync.
 *
 * Usage: node data/acceptance/P19/check-ui-contracts.mjs [repo-root]
 * Exit code 0 means every anchor is present.
 */
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const scriptDir = dirname(fileURLToPath(import.meta.url))
const repoRoot = resolve(process.argv[2] ?? resolve(scriptDir, '../../..'))
const failures = []

function fail(message) {
  failures.push(message)
}

function absolute(path) {
  return join(repoRoot, path)
}

function readText(path) {
  const full = absolute(path)
  if (!existsSync(full)) {
    fail(`missing file: ${path}`)
    return null
  }
  try {
    return readFileSync(full, 'utf8')
  } catch (error) {
    fail(`unreadable file: ${path} (${error.message})`)
    return null
  }
}

function readTree(path, { productionOnly = false } = {}) {
  const full = absolute(path)
  if (!existsSync(full)) {
    fail(`missing directory: ${path}`)
    return null
  }
  const skip = new Set(['node_modules', 'dist', 'coverage', '.vite'])
  const parts = []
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
      parts.push(readFileSync(child, 'utf8'))
    }
  }
  walk(full)
  return parts.join('\n')
}

function expectText(label, text, needles) {
  if (text === null) return
  for (const needle of needles) {
    if (!text.includes(needle)) fail(`${label}: missing "${needle}"`)
  }
}

function expectFile(label, path, needles) {
  expectText(label, readText(path), needles)
}

function expectTree(label, path, needles, options) {
  expectText(label, readTree(path, options), needles)
}

function expectAbsent(label, path, needles) {
  const full = absolute(path)
  if (!existsSync(full)) return
  const text = readFileSync(full, 'utf8')
  for (const needle of needles) {
    if (text.includes(needle)) fail(`${label}: unexpected "${needle}"`)
  }
}

const requiredPaths = [
  'data/decisions/0024-zcode-rust-baseline.md',
  'ui/src/Root.tsx',
  'ui/src/styles.css',
  'ui/src/index.ts',
  'ui/vendor/zcode/LICENSE',
  'ui/vendor/zcode/NOTICE.md',
  'ui/vendor/zcode/README.md',
  'ui/vendor/zcode/shared/package.json',
  'ui/vendor/zcode/services/package.json',
  'ui/app/main.tsx',
  'ui/app/platform.ts',
  'ui/app/services/accessor.ts',
  'ui/app/services/mapping.ts',
  'ui/app/agent/service.ts',
  'ui/app/agent/snapshot.ts',
  'ui/app/agent/rows.ts',
  'ui/app/agent/approval.ts',
  'ui/app/settings/WitCodeSettingsSection.tsx',
  'src-tauri/capabilities/default.json',
  'src-tauri/capabilities/window.json',
  'src-tauri/tauri.conf.json',
  'crates/engine/src/stream.rs',
  'src-tauri/src/host.rs',
]
for (const path of requiredPaths) {
  if (!existsSync(absolute(path))) fail(`missing required path: ${path}`)
}

// Upstream provenance and untouched upstream style source anchor.
expectFile('vendor provenance', 'ui/vendor/zcode/README.md', [
  'a4b4445141eb7d3b3e99eada9292775383bfc44e',
  'Apache-2.0',
])
expectFile('upstream styles', 'ui/src/styles.css', [
  '@source "../node_modules/streamdown',
])
expectFile('decision baseline', 'data/decisions/0024-zcode-rust-baseline.md', [
  'ZCode',
  'Rust',
  'IServiceAccessor',
  'IPlatformService',
])

// Desktop entry: real Tauri services/platform, no disabled startup gates.
expectFile('desktop entry', 'ui/app/main.tsx', [
  'AppErrorBoundary',
  'ZCodeIntlProvider',
  'Root',
  'createWitCodePlatform',
  'getWitCodeServices',
  'initialWorkspacePurpose',
  'allowOpenWorkspace',
  'isDesktop',
])
expectAbsent('desktop entry', 'ui/app/main.tsx', [
  'restoreSession={false}',
  'allowOpenWorkspace={false}',
  'placeholderServices',
  'placeholderPlatform',
])
expectFile('tauri platform', 'ui/app/platform.ts', [
  'IPlatformService',
  '@tauri-apps/api/window',
  'getDeviceId',
  'onOAuthCallback',
  'notifyRendererReady',
  'syncWindowUnreadCount',
])
expectFile('settings section', 'ui/app/settings/WitCodeSettingsSection.tsx', [
  'witcode-settings-section',
  'witcode-secret-status',
  'witcode-secret-init',
  'witcode-secret-unlock',
  'witcode-secret-lock',
  'witcode-streaming-toggle',
  'witcode-max-steps',
  'witcode-budget',
  'witcode-workspace-root',
  'witcode-save-settings',
])
expectTree('Tauri shell services', 'ui/app/services', [
  'settings_get',
  'settings_save',
  'secrets_initialize',
  'secrets_unlock',
  'secrets_set_api_key',
  'zcode_workspace_ensure',
  'zcode_fs_readdir',
  'taskGroupService',
  'settingsSyncService',
  'providerFamilyDomain',
  'streamingEnabled',
])
expectTree('v4 conversation adapter', 'ui/app/agent', [
  'helloConversationV4',
  'independentPlanState',
  'projection_subscribe',
  'witcode://stream-delta',
  'witcode://stream-end',
  'approval_answer',
  'modelSelection',
  'sessions-index',
], { productionOnly: true })

// Host/engine streaming contract must stay non-persistent and host-forwarded.
expectFile('engine stream sink', 'crates/engine/src/stream.rs', [
  'pub trait StreamSink',
  'on_text_delta',
  'on_tool_args_delta',
  'on_stream_end',
])
expectFile('host stream events', 'src-tauri/src/host.rs', [
  'witcode://stream-delta',
  'witcode://stream-end',
])
expectFile('approval command', 'src-tauri/src/commands.rs', [
  'pub fn approval_answer',
  'parse_approval_decision',
])

// Tauri ACL/config anchors.
expectFile('capabilities', 'src-tauri/capabilities/default.json', [
  'allow-zcode-system-info',
  'allow-zcode-workspace-ensure',
  'allow-zcode-fs-readdir',
  'allow-zcode-fs-stat',
  'allow-zcode-fs-read-text',
  'allow-secrets-set-api-key',
  'allow-approval-answer',
])
expectFile('window capability', 'src-tauri/capabilities/window.json', [
  'core:window:allow-minimize',
  'core:window:allow-maximize',
  'core:window:allow-close',
  'core:window:allow-start-dragging',
  'core:window:allow-set-fullscreen',
])
expectFile('tauri config', 'src-tauri/tauri.conf.json', [
  '"frontendDist": "../ui/dist"',
  '"devUrl": "http://localhost:5173"',
])
expectAbsent('tauri config', 'src-tauri/tauri.conf.json', [
  '../ui/dist/web.html',
  '../ui/dist/assets',
])

// Old hand-written facsimile and the web.html multi-page hack stay deleted.
const removedPaths = [
  'ui/src/chat',
  'ui/src/app-shell/AppShell.tsx',
  'ui/src/settings/RegularSection.tsx',
  'ui/src/lib/stream.ts',
  'ui/web.html',
  'ui/app/placeholderServices.ts',
  'ui/app/placeholderPlatform.ts',
]
for (const path of removedPaths) {
  if (existsSync(absolute(path))) fail(`removed facsimile path reappeared: ${path}`)
}

if (failures.length > 0) {
  console.error(failures.map((failure) => `[P19] ${failure}`).join('\n'))
  process.exit(1)
}
console.log('[P19] UI contract guard passed (ZCode upstream baseline).')

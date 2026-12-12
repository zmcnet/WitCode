/**
 * Plugin transport (decision 0017 §1–§4).
 *
 * Command names are the frozen P15 surface. In plain `vite dev` an in-memory
 * mock keeps install/trust/grants/slot flows demonstrable without the Rust
 * host. Every list/render response is normalized by `./types`, so both
 * camelCase views and snake_case core structs work while C lands.
 */
import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'
import {
  EMPTY_GRANTS,
  grantPayload,
  normalizeGrantHierarchy,
  normalizeIndexEntries,
  normalizeInstalledPlugin,
  normalizeInstalledPlugins,
  normalizePluginHostCallResult,
  normalizePluginHostStatus,
  normalizeSlotContent,
  normalizeSlotViews,
  type InstalledPlugin,
  type PluginGrants,
  type PluginHostCallResult,
  type PluginHostState,
  type PluginHostStatus,
  type PluginIndexEntry,
  type SlotContent,
  type SlotView,
} from './types'

/** Frozen command names; C wires the same strings in src-tauri. */
export const PLUGIN_COMMANDS = {
  indexList: 'plugin_index_list',
  install: 'plugin_install',
  list: 'plugin_list',
  trust: 'plugin_trust',
  setGrants: 'plugin_set_grants',
  enable: 'plugin_enable',
  disable: 'plugin_disable',
  uninstall: 'plugin_uninstall',
  update: 'plugin_update',
  slots: 'slot_list',
  renderSlot: 'slot_render',
} as const

/** Frozen P17 command names (decision 0019 §6); B wires the same strings. */
export const PLUGIN_HOST_COMMANDS = {
  status: 'plugin_host_status',
  start: 'plugin_host_start',
  stop: 'plugin_host_stop',
  restart: 'plugin_host_restart',
  call: 'plugin_host_call',
} as const

/**
 * P17 host isolation surface. Kept as an optional namespace so P15 callers
 * that inject a minimal `PluginApi` still typecheck; production transports
 * always provide it.
 */
export interface PluginHostApi {
  status: (pluginId: string) => Promise<PluginHostStatus>
  start: (pluginId: string) => Promise<PluginHostStatus | null>
  stop: (pluginId: string) => Promise<PluginHostStatus | null>
  restart: (pluginId: string) => Promise<PluginHostStatus | null>
  call: (
    pluginId: string,
    capability: string,
    payload: unknown,
  ) => Promise<PluginHostCallResult>
}

export interface PluginApi {
  readonly mode: 'tauri' | 'mock'
  readonly host?: PluginHostApi
  listIndex: (indexPath: string) => Promise<PluginIndexEntry[]>
  install: (
    indexPath: string,
    pluginId: string,
  ) => Promise<InstalledPlugin | null>
  list: () => Promise<InstalledPlugin[]>
  trust: (pluginId: string) => Promise<void>
  setGrants: (pluginId: string, grants: PluginGrants) => Promise<void>
  enable: (pluginId: string) => Promise<void>
  disable: (pluginId: string) => Promise<void>
  uninstall: (pluginId: string) => Promise<void>
  update: (
    indexPath: string,
    pluginId: string,
  ) => Promise<InstalledPlugin | null>
  slots: (slot?: string | null) => Promise<SlotView[]>
  renderSlot: (slotId: string) => Promise<SlotContent | null>
}

function createTauriPluginApi(): PluginApi {
  return {
    mode: 'tauri',

    listIndex: async (indexPath) =>
      normalizeIndexEntries(
        await invoke<unknown>(PLUGIN_COMMANDS.indexList, { indexPath }),
      ),

    install: async (indexPath, pluginId) =>
      normalizeInstalledPlugin(
        await invoke<unknown>(PLUGIN_COMMANDS.install, {
          indexPath,
          pluginId,
        }),
      ),

    list: async () =>
      normalizeInstalledPlugins(await invoke<unknown>(PLUGIN_COMMANDS.list)),

    trust: async (pluginId) => {
      await invoke<void>(PLUGIN_COMMANDS.trust, { pluginId })
    },

    setGrants: async (pluginId, grants) => {
      await invoke<void>(PLUGIN_COMMANDS.setGrants, {
        pluginId,
        grants: grantPayload(grants),
      })
    },

    enable: async (pluginId) => {
      await invoke<void>(PLUGIN_COMMANDS.enable, { pluginId })
    },

    disable: async (pluginId) => {
      await invoke<void>(PLUGIN_COMMANDS.disable, { pluginId })
    },

    uninstall: async (pluginId) => {
      await invoke<void>(PLUGIN_COMMANDS.uninstall, { pluginId })
    },

    update: async (indexPath, pluginId) =>
      normalizeInstalledPlugin(
        await invoke<unknown>(PLUGIN_COMMANDS.update, {
          indexPath,
          pluginId,
        }),
      ),

    slots: async (slot) =>
      normalizeSlotViews(
        await invoke<unknown>(PLUGIN_COMMANDS.slots, {
          slot: slot ?? null,
        }),
      ),

    renderSlot: async (slotId) =>
      normalizeSlotContent(
        await invoke<unknown>(PLUGIN_COMMANDS.renderSlot, { slotId }),
      ),

    host: {
      status: async (pluginId) => {
        const status = normalizePluginHostStatus(
          await invoke<unknown>(PLUGIN_HOST_COMMANDS.status, { pluginId }),
        )
        if (status === null) {
          throw new Error(`宿主未返回插件隔离状态：${pluginId}`)
        }
        return status
      },

      start: async (pluginId) =>
        normalizePluginHostStatus(
          await invoke<unknown>(PLUGIN_HOST_COMMANDS.start, { pluginId }),
        ),

      stop: async (pluginId) =>
        normalizePluginHostStatus(
          await invoke<unknown>(PLUGIN_HOST_COMMANDS.stop, { pluginId }),
        ),

      restart: async (pluginId) =>
        normalizePluginHostStatus(
          await invoke<unknown>(PLUGIN_HOST_COMMANDS.restart, { pluginId }),
        ),

      call: async (pluginId, capability, payload) => {
        const raw = await invoke<unknown>(PLUGIN_HOST_COMMANDS.call, {
          pluginId,
          capability,
          payload,
        })
        return (
          normalizePluginHostCallResult(raw) ?? {
            requestId: null,
            ok: true,
            payload: raw ?? null,
            error: null,
          }
        )
      },
    },
  }
}

// ---------------------------------------------------------------------------
// Mock store (vite dev + component tests that do not inject their own API)
// ---------------------------------------------------------------------------

function mockDigest(id: string, version: string): string {
  let out = ''
  const seed = `${id}@${version}`
  for (let index = 0; index < 32; index += 1) {
    const code = seed.charCodeAt(index % seed.length)
    out += ((code * 31 + index * 17) % 256).toString(16).padStart(2, '0')
  }
  return out
}

function mockIndex(): PluginIndexEntry[] {
  return [
    {
      id: 'hello',
      name: 'Hello',
      version: '0.1.0',
      description: '最小声明式插件：提供一个侧栏卡片。',
      author: 'WitCode',
      license: 'MIT',
      tags: ['demo'],
      enginesWitcode: '^0.1.0',
      source: { kind: 'local', path: 'plugins/hello', commit: null, package: null },
      integrity: `sha256:${mockDigest('hello', '0.1.0')}`,
      consentRevision: 1,
    },
    {
      id: 'metrics',
      name: 'Metrics',
      version: '0.2.0',
      description: '只读会话统计卡片（未安装示例）。',
      author: 'WitCode',
      license: 'MIT',
      tags: ['demo', 'stats'],
      enginesWitcode: '^0.1.0',
      source: {
        kind: 'local',
        path: 'plugins/metrics',
        commit: null,
        package: null,
      },
      integrity: `sha256:${mockDigest('metrics', '0.2.0')}`,
      consentRevision: 2,
    },
    {
      id: 'legacy',
      name: 'Legacy Notes',
      version: '0.0.9',
      description: '授权修订号已变化的示例插件。',
      author: 'WitCode',
      license: 'MIT',
      tags: ['demo'],
      enginesWitcode: '^0.1.0',
      source: {
        kind: 'local',
        path: 'plugins/legacy',
        commit: null,
        package: null,
      },
      integrity: null,
      consentRevision: 2,
    },
  ]
}

interface MockSlotDeclaration {
  slot: SlotView
  content: SlotContent
}

const MOCK_SLOTS: Record<string, MockSlotDeclaration[]> = {
  hello: [
    {
      slot: {
        id: 'hello.card',
        pluginId: 'hello',
        slot: 'main.sidebar',
        cardinality: 'many',
        scope: 'session',
        title: 'Hello 卡片',
      },
      content: {
        title: 'Hello 卡片',
        pluginId: 'hello',
        markdown: [
          '## Hello',
          '',
          '- 来自本地插件 `hello` 的安全 Markdown 卡片。',
          '- 内容经纯文本/Markdown 渲染，不允许 HTML 或脚本。',
          '',
          '> 插件只能通过能力网关读取会话。',
        ].join('\n'),
      },
    },
  ],
  legacy: [
    {
      slot: {
        id: 'legacy.card',
        pluginId: 'legacy',
        slot: 'main.sidebar',
        cardinality: 'one',
        scope: 'session',
        title: 'Legacy 卡片',
      },
      content: {
        title: 'Legacy 卡片',
        pluginId: 'legacy',
        markdown: '这段内容不应在待信任/禁用时出现。',
      },
    },
  ],
}

function mockInstalled(): InstalledPlugin[] {
  return [
    {
      id: 'hello',
      name: 'Hello',
      version: '0.1.0',
      digest: `sha256:${mockDigest('hello', '0.1.0')}`,
      path: 'plugins/hello',
      enabled: true,
      executable: false,
      trust: 'trusted',
      consentedRevision: 1,
      consentRevision: 1,
      consentRequired: false,
      installedAt: '2026-12-07T08:00:00Z',
      description: '最小声明式插件：提供一个侧栏卡片。',
      grants: { ...EMPTY_GRANTS, sessionsRead: true, uiSlots: true },
      signature: 'hmac:mock-hello',
      signatureAlgorithm: 'hmac-sha256-local',
      signatureLabel: 'verified',
      integrityOk: true,
    },
    {
      id: 'legacy',
      name: 'Legacy Notes',
      version: '0.0.9',
      digest: `sha256:${mockDigest('legacy', '0.0.9')}`,
      path: 'plugins/legacy',
      enabled: true,
      executable: false,
      trust: 'pending',
      consentedRevision: 1,
      consentRevision: 2,
      consentRequired: true,
      installedAt: '2026-12-07T08:10:00Z',
      description: '授权修订号已变化的示例插件。',
      grants: { ...EMPTY_GRANTS, notifications: true },
      signature: 'hmac:mock-legacy',
      signatureAlgorithm: 'hmac-sha256-local',
      signatureLabel: 'community',
      integrityOk: true,
    },
    {
      id: 'paused',
      name: 'Paused',
      version: '0.1.0',
      digest: `sha256:${mockDigest('paused', '0.1.0')}`,
      path: 'plugins/paused',
      enabled: false,
      executable: false,
      trust: 'trusted',
      consentedRevision: 1,
      consentRevision: 1,
      consentRequired: false,
      installedAt: '2026-12-07T08:20:00Z',
      description: '已禁用的示例插件。',
      grants: { ...EMPTY_GRANTS, mcp: true },
      signature: null,
      signatureAlgorithm: 'hmac-sha256-local',
      signatureLabel: null,
      integrityOk: true,
    },
    {
      id: 'echo',
      name: 'Echo Host',
      version: '0.1.0',
      digest: `sha256:${mockDigest('echo', '0.1.0')}`,
      path: 'plugins/echo',
      enabled: true,
      executable: true,
      trust: 'trusted',
      consentedRevision: 1,
      consentRevision: 1,
      consentRequired: false,
      installedAt: '2026-12-07T08:30:00Z',
      description: '可执行插件示例：独立子进程 + JSON-RPC 能力桥（mock）。',
      grants: { ...EMPTY_GRANTS, sessionsRead: true },
      signature: 'hmac:mock-echo',
      signatureAlgorithm: 'hmac-sha256-local',
      signatureLabel: 'official',
      integrityOk: true,
    },
  ]
}

function createMockPluginApi(): PluginApi {
  let installed = mockInstalled()
  let index: PluginIndexEntry[] = mockIndex()

  const requireInstalled = (pluginId: string): InstalledPlugin => {
    const plugin = installed.find((item) => item.id === pluginId)
    if (plugin === undefined) throw new Error(`插件未安装：${pluginId}`)
    return plugin
  }

  const patchInstalled = (
    pluginId: string,
    patch: (plugin: InstalledPlugin) => InstalledPlugin,
  ) => {
    installed = installed.map((plugin) =>
      plugin.id === pluginId ? patch(plugin) : plugin,
    )
  }

  interface MockHostRecord {
    state: PluginHostState
    lastCrashAt: string | null
    lastExitCode: number | null
    capabilities: string[]
  }

  const MOCK_CAPABILITIES = ['echo', 'echo.events']
  const hostRecords: Record<string, MockHostRecord> = {}

  const hostRecord = (pluginId: string): MockHostRecord => {
    const existing = hostRecords[pluginId]
    if (existing !== undefined) return existing
    const created: MockHostRecord = {
      state: 'stopped',
      lastCrashAt: null,
      lastExitCode: null,
      capabilities: [...MOCK_CAPABILITIES],
    }
    hostRecords[pluginId] = created
    return created
  }

  const requireExecutable = (pluginId: string): InstalledPlugin => {
    const plugin = requireInstalled(pluginId)
    if (!plugin.executable) {
      throw new Error(`插件 ${pluginId} 是声明式插件，没有独立进程`)
    }
    return plugin
  }

  const hostStatusOf = (pluginId: string): PluginHostStatus => {
    const plugin = requireInstalled(pluginId)
    if (!plugin.executable) {
      return {
        pluginId,
        trustTier: 'DeclarativeInProcess',
        executable: false,
        state: 'stopped',
        isolation:
          '声明式插件：在宿主进程内受信加载（P15），能力调用经宿主网关审计；无独立进程。',
        lastCrashAt: null,
        lastExitCode: null,
        capabilities: [],
        sandbox: null,
      }
    }
    const record = hostRecord(pluginId)
    return {
      pluginId,
      trustTier: 'ExecutableSandboxed',
      executable: true,
      state: record.state,
      isolation:
        '可执行插件：独立子进程 + JSON-RPC 能力桥；必须经沙箱启动，崩溃不影响会话。（mock）',
      lastCrashAt: record.lastCrashAt,
      lastExitCode: record.lastExitCode,
      capabilities: [...record.capabilities],
      sandbox: 'mock-execution-world',
    }
  }

  return {
    mode: 'mock',

    listIndex: async (indexPath) => {
      if (indexPath.trim().length === 0) {
        throw new Error('索引路径不能为空')
      }
      // A fresh copy so panels cannot mutate the mock store.
      index = mockIndex()
      return index.map((entry) => ({
        ...entry,
        tags: [...entry.tags],
        source: { ...entry.source },
      }))
    },

    install: async (indexPath, pluginId) => {
      if (indexPath.trim().length === 0) {
        throw new Error('索引路径不能为空')
      }
      const entry = index.find((item) => item.id === pluginId)
      if (entry === undefined) throw new Error(`索引中没有插件：${pluginId}`)
      if (installed.some((plugin) => plugin.id === pluginId)) {
        throw new Error(`插件已安装：${pluginId}`)
      }
      if (entry.source.kind !== 'local') {
        throw new Error('Mock 模式只支持本地索引安装')
      }
      const plugin: InstalledPlugin = {
        id: entry.id,
        name: entry.name,
        version: entry.version,
        digest: entry.integrity ?? `sha256:${mockDigest(entry.id, entry.version)}`,
        path: entry.source.path ?? `plugins/${entry.id}`,
        enabled: true,
        executable: false,
        trust: 'pending',
        consentedRevision: 0,
        consentRevision: entry.consentRevision,
        consentRequired: true,
        installedAt: new Date().toISOString(),
        description: entry.description,
        grants: { ...EMPTY_GRANTS },
        signature: `hmac:mock-${entry.id}`,
        signatureAlgorithm: 'hmac-sha256-local',
        signatureLabel: null,
        integrityOk: true,
      }
      installed = [plugin, ...installed]
      return plugin
    },

    list: async () => installed.map((plugin) => ({
      ...plugin,
      grants: { ...plugin.grants },
    })),

    trust: async (pluginId) => {
      requireInstalled(pluginId)
      patchInstalled(pluginId, (plugin) => ({ ...plugin, trust: 'trusted' }))
    },

    setGrants: async (pluginId, grants) => {
      requireInstalled(pluginId)
      patchInstalled(pluginId, (plugin) => {
        const normalized = normalizeGrantHierarchy(grants)
        return {
          ...plugin,
          grants: normalized,
          consentedRevision: plugin.consentRevision,
          consentRequired: false,
        }
      })
    },

    enable: async (pluginId) => {
      requireInstalled(pluginId)
      patchInstalled(pluginId, (plugin) => ({ ...plugin, enabled: true }))
    },

    disable: async (pluginId) => {
      requireInstalled(pluginId)
      patchInstalled(pluginId, (plugin) => ({ ...plugin, enabled: false }))
    },

    uninstall: async (pluginId) => {
      requireInstalled(pluginId)
      installed = installed.filter((plugin) => plugin.id !== pluginId)
    },

    update: async (indexPath, pluginId) => {
      if (indexPath.trim().length === 0) {
        throw new Error('更新需要本地索引路径')
      }
      const current = requireInstalled(pluginId)
      const entry = mockIndex().find((item) => item.id === pluginId)
      if (entry === undefined) throw new Error(`索引中没有插件：${pluginId}`)
      const digest =
        entry.integrity ?? `sha256:${mockDigest(entry.id, entry.version)}`
      if (digest === current.digest && entry.version === current.version) {
        throw new Error('没有可用更新')
      }
      const next: InstalledPlugin = {
        ...current,
        name: entry.name,
        version: entry.version,
        digest,
        path: entry.source.path ?? current.path,
        trust: 'pending',
        consentRevision: entry.consentRevision,
        consentRequired: entry.consentRevision > current.consentedRevision,
        description: entry.description,
      }
      installed = installed.map((plugin) =>
        plugin.id === pluginId ? next : plugin,
      )
      return next
    },

    slots: async (slot) => {
      const allowed = new Set(
        installed
          .filter((plugin) => plugin.trust === 'trusted' && plugin.enabled)
          .map((plugin) => plugin.id),
      )
      const slots: SlotView[] = []
      for (const [pluginId, declarations] of Object.entries(MOCK_SLOTS)) {
        if (!allowed.has(pluginId)) continue
        for (const declaration of declarations) {
          if (slot !== undefined && slot !== null && declaration.slot.slot !== slot) {
            continue
          }
          slots.push({ ...declaration.slot })
        }
      }
      return slots
    },

    renderSlot: async (slotId) => {
      for (const [pluginId, declarations] of Object.entries(MOCK_SLOTS)) {
        const plugin = installed.find((item) => item.id === pluginId)
        if (plugin === undefined || plugin.trust !== 'trusted' || !plugin.enabled) {
          continue
        }
        // Mirror the core gateway: slot.render requires the ui_slots grant.
        if (!plugin.grants.uiSlots) {
          throw new Error(`插件未授予 ui_slots：${pluginId}`)
        }
        const declaration = declarations.find((item) => item.slot.id === slotId)
        if (declaration !== undefined) {
          return { ...declaration.content }
        }
      }
      throw new Error(`插件卡片不可渲染：${slotId}`)
    },

    host: {
      status: async (pluginId) => hostStatusOf(pluginId),

      start: async (pluginId) => {
        requireExecutable(pluginId)
        const record = hostRecord(pluginId)
        if (record.state === 'unavailable') {
          throw new Error('沙箱不可用，未启动')
        }
        record.state = 'ready'
        return hostStatusOf(pluginId)
      },

      stop: async (pluginId) => {
        requireExecutable(pluginId)
        hostRecord(pluginId).state = 'stopped'
        return hostStatusOf(pluginId)
      },

      restart: async (pluginId) => {
        requireExecutable(pluginId)
        const record = hostRecord(pluginId)
        if (record.state === 'unavailable') {
          throw new Error('沙箱不可用，未启动')
        }
        record.state = 'ready'
        return hostStatusOf(pluginId)
      },

      call: async (pluginId, capability, payload) => {
        requireExecutable(pluginId)
        const record = hostRecord(pluginId)
        if (record.state !== 'ready') {
          throw new Error(`插件未就绪（${record.state}）`)
        }
        if (capability.trim().length === 0) {
          throw new Error('capability 不能为空')
        }
        const payloadRecord =
          typeof payload === 'object' && payload !== null && !Array.isArray(payload)
            ? (payload as Record<string, unknown>)
            : null
        if (payloadRecord !== null && payloadRecord.__crash === true) {
          record.state = 'crashed'
          record.lastCrashAt = new Date().toISOString()
          record.lastExitCode = 101
          // Mirror §3: a crash auto-disables the plugin until the user restarts.
          patchInstalled(pluginId, (plugin) => ({ ...plugin, enabled: false }))
          return {
            requestId: 'mock-crash',
            ok: false,
            payload: null,
            error: '插件进程崩溃（exit code 101）',
          }
        }
        return {
          requestId: `mock-${Date.now()}`,
          ok: true,
          payload: { capability, echo: payload },
          error: null,
        }
      },
    },
  }
}

export function createPluginApi(): PluginApi {
  return hasTauriRuntime() ? createTauriPluginApi() : createMockPluginApi()
}

/** Normalizes command failures for the plugin panel. */
export function pluginErrorMessage(error: unknown): string {
  return formatError(error)
}

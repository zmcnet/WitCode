import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'

export interface McpServerView {
  id: string
  name: string
  transportKind: string
  state: string
  connected: boolean
  toolCount: number
  granted: boolean
  allowedTools: string[]
  envKeys: string[]
  declarationDigest: string
  transport: Record<string, unknown>
}

export interface McpApi {
  readonly mode: 'tauri' | 'mock'
  list: () => Promise<McpServerView[]>
  remove: (id: string) => Promise<void>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function pick(record: Record<string, unknown>, ...keys: string[]): unknown {
  for (const key of keys) {
    if (Object.prototype.hasOwnProperty.call(record, key)) return record[key]
  }
  return undefined
}

function text(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback
}

function stringList(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === 'string')
    : []
}

export function normalizeMcpServer(value: unknown): McpServerView | null {
  if (!isRecord(value)) return null
  const id = text(pick(value, 'id')).trim()
  if (id.length === 0) return null
  const transport = pick(value, 'transport')
  return {
    id,
    name: text(pick(value, 'name'), id),
    transportKind: text(pick(value, 'transport_kind', 'transportKind'), '—'),
    state: text(pick(value, 'state'), 'unknown'),
    connected: pick(value, 'connected') === true,
    toolCount:
      typeof pick(value, 'tool_count', 'toolCount') === 'number'
        ? Math.max(0, Math.trunc(pick(value, 'tool_count', 'toolCount') as number))
        : 0,
    granted: pick(value, 'granted') === true,
    allowedTools: stringList(pick(value, 'allowed_tools', 'allowedTools')),
    envKeys: stringList(pick(value, 'env_keys', 'envKeys')),
    declarationDigest: text(
      pick(value, 'declaration_digest', 'declarationDigest'),
    ),
    transport: isRecord(transport) ? transport : {},
  }
}

function createTauriMcpApi(): McpApi {
  return {
    mode: 'tauri',
    list: async () => {
      const raw = await invoke<unknown>('mcp_list')
      if (!Array.isArray(raw)) return []
      return raw.flatMap((item) => {
        const server = normalizeMcpServer(item)
        return server === null ? [] : [server]
      })
    },
    remove: async (id) => {
      await invoke<void>('mcp_remove', { id })
    },
  }
}

let mockServers: McpServerView[] = [
  {
    id: 'filesystem',
    name: 'Filesystem',
    transportKind: 'stdio',
    state: 'confirmed',
    connected: true,
    toolCount: 4,
    granted: true,
    allowedTools: ['read_file', 'write_file', 'list_directory', 'search'],
    envKeys: [],
    declarationDigest: 'mock-filesystem-digest',
    transport: { command: 'mock-mcp-filesystem' },
  },
  {
    id: 'remote-docs',
    name: 'Remote Docs',
    transportKind: 'http',
    state: 'pending',
    connected: false,
    toolCount: 0,
    granted: false,
    allowedTools: [],
    envKeys: ['MCP_DOCS_TOKEN'],
    declarationDigest: 'mock-remote-docs-digest',
    transport: { url: 'https://mcp.example.invalid' },
  },
]

function createMockMcpApi(): McpApi {
  return {
    mode: 'mock',
    list: async () => mockServers.map((server) => ({ ...server })),
    remove: async (id) => {
      mockServers = mockServers.filter((server) => server.id !== id)
    },
  }
}

export function createMcpApi(): McpApi {
  return hasTauriRuntime() ? createTauriMcpApi() : createMockMcpApi()
}

export function mcpErrorMessage(error: unknown): string {
  return formatError(error)
}

export function resetMockMcpForTests(): void {
  mockServers = []
}

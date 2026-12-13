import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'
import {
  MCP_ENV_KEY_PATTERN,
  MCP_SERVER_ID_PATTERN,
} from './types'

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

/** `McpServerDecl` transport, serialized exactly as the Rust enum expects. */
export type McpTransportDecl =
  | { type: 'stdio'; command: string; args?: string[]; env_keys?: string[] }
  | { type: 'http'; url: string }

/** `McpServerDecl` — the `decl` argument of `mcp_install`. */
export interface McpServerDecl {
  id: string
  name: string
  transport: McpTransportDecl
  allowed_tools?: string[]
  declaration_digest: string
}

/** `McpGrants` — only `mcp: true` is accepted by `mcp_confirm`. */
export interface McpGrants {
  mcp: boolean
}

export interface McpApi {
  readonly mode: 'tauri' | 'mock'
  list: () => Promise<McpServerView[]>
  /** Optional for legacy injected test doubles; both real adapters implement it. */
  install?: (decl: McpServerDecl) => Promise<McpServerView>
  confirm?: (id: string, grants: McpGrants) => Promise<McpServerView>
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

const MCP_ID = new RegExp(MCP_SERVER_ID_PATTERN)
const ENV_KEY = new RegExp(MCP_ENV_KEY_PATTERN)
const TOOL_NAME = /^[^\s:{}]{1,128}$/
function invalidMcpDeclaration(reason: string): Error {
  return new Error(`MCP 声明无效：${reason}`)
}

function transportOf(value: unknown): McpTransportDecl {
  if (!isRecord(value)) throw invalidMcpDeclaration('缺少 transport')
  const type = text(value.type)
  if (type === 'stdio') {
    const command = text(value.command).trim()
    if (command.length === 0) throw invalidMcpDeclaration('stdio command 不能为空')
    return {
      type: 'stdio',
      command,
      ...(value.args !== undefined ? { args: stringList(value.args) } : {}),
      ...(value.env_keys !== undefined
        ? { env_keys: stringList(value.env_keys) }
        : {}),
    }
  }
  if (type === 'http') {
    const url = text(value.url)
    if (url.length === 0 || url.trim() !== url || /\s/.test(url)) {
      throw invalidMcpDeclaration('http url 不能为空或包含空白')
    }
    if (!/^https?:\/\//.test(url)) {
      throw invalidMcpDeclaration('http url 必须以 http:// 或 https:// 开头')
    }
    if (url.includes('@')) {
      throw invalidMcpDeclaration('http url 不能内嵌凭据')
    }
    return { type: 'http', url }
  }
  throw invalidMcpDeclaration('transport.type 仅支持 stdio 或 http')
}

/** Client-side mirror of `McpServerDecl::validate` for both host and mock. */
export function normalizeMcpDecl(value: unknown): McpServerDecl {
  if (!isRecord(value)) throw invalidMcpDeclaration('声明必须是 JSON 对象')
  const id = text(value.id).trim()
  if (!MCP_ID.test(id)) {
    throw invalidMcpDeclaration(
      'id 仅允许 ASCII 字母/数字开头，随后可使用字母、数字、.、_、-（最长 64）',
    )
  }
  const name = text(value.name).trim()
  if (name.length === 0) throw invalidMcpDeclaration('name 不能为空')
  if (Array.from(name).some((ch) => ch.charCodeAt(0) < 32 || ch.charCodeAt(0) === 127)) {
    throw invalidMcpDeclaration('name 不能包含控制字符')
  }
  const rawDigest = text(value.declaration_digest).trim()
  if (rawDigest.length === 0) {
    throw invalidMcpDeclaration('声明摘要不能为空')
  }
  const allowedTools = stringList(value.allowed_tools)
  if (allowedTools.some((tool) => !TOOL_NAME.test(tool))) {
    throw invalidMcpDeclaration('allowed_tools 含非法工具名（不接受空白、冒号或花括号）')
  }
  const transport = transportOf(value.transport)
  const envKeys = transport.type === 'stdio' ? (transport.env_keys ?? []) : []
  if (envKeys.some((key) => !ENV_KEY.test(key))) {
    throw invalidMcpDeclaration('env_keys 只接受键名，不能写入 KEY=value')
  }
  return {
    id,
    name,
    transport,
    declaration_digest: rawDigest,
    ...(allowedTools.length > 0 ? { allowed_tools: allowedTools } : {}),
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
    install: async (decl) => {
      const normalized = normalizeMcpDecl(decl)
      const raw = await invoke<unknown>('mcp_install', { decl: normalized })
      const server = normalizeMcpServer(raw)
      if (server === null) throw new Error('mcp_install 返回了无效的服务器记录')
      return server
    },
    confirm: async (id, grants) => {
      const raw = await invoke<unknown>('mcp_confirm', { id, grants })
      const server = normalizeMcpServer(raw)
      if (server === null) throw invalidMcpDeclaration('mcp_confirm 返回了无效记录')
      return server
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
    declarationDigest: 'sha256:mock-filesystem-digest',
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
    declarationDigest: 'sha256:mock-remote-docs-digest',
    transport: { url: 'https://mcp.example.invalid' },
  },
]

function mockView(decl: McpServerDecl): McpServerView {
  return {
    id: decl.id,
    name: decl.name,
    transportKind: decl.transport.type,
    state: 'pending',
    connected: false,
    toolCount: 0,
    granted: false,
    allowedTools: decl.allowed_tools ?? [],
    envKeys: decl.transport.type === 'stdio' ? (decl.transport.env_keys ?? []) : [],
    declarationDigest: decl.declaration_digest,
    transport: { ...decl.transport },
  }
}

function createMockMcpApi(): McpApi {
  return {
    mode: 'mock',
    list: async () => mockServers.map((server) => ({ ...server })),
    install: async (decl) => {
      const normalized = normalizeMcpDecl(decl)
      if (mockServers.some((server) => server.id === normalized.id)) {
        throw new Error(`MCP 服务器 ${normalized.id} 已存在`)
      }
      const view = mockView(normalized)
      mockServers = [...mockServers, view]
      return { ...view }
    },
    confirm: async (id, grants) => {
      if (!grants.mcp) throw new Error('确认 MCP 安装需要授予 mcp 权限')
      const existing = mockServers.find((server) => server.id === id)
      if (!existing) throw new Error(`MCP 服务器 ${id} 不存在`)
      const confirmed: McpServerView = {
        ...existing,
        state: 'confirmed',
        granted: true,
      }
      mockServers = mockServers.map((server) =>
        server.id === id ? confirmed : server,
      )
      return { ...confirmed }
    },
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

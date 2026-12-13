// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { invoke } from '@tauri-apps/api/core'
import { McpServersSection } from './McpServersSection'
import {
  normalizeMcpDecl,
  normalizeMcpServer,
  resetMockMcpForTests,
  type McpApi,
  type McpServerDecl,
  type McpServerView,
} from './mcpApi'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

const invokeMock = vi.mocked(invoke)

interface TestMcpApi extends McpApi {
  install: (decl: McpServerDecl) => Promise<McpServerView>
  confirm: (id: string, grants: { mcp: boolean }) => Promise<McpServerView>
}

function declaredApi(api: McpApi): TestMcpApi {
  if (!api.install || !api.confirm) throw new Error('test API must support install/confirm')
  return api as TestMcpApi
}

function tauriApi(overrides: Partial<TestMcpApi> = {}): TestMcpApi {
  return {
    mode: 'tauri',
    list: vi.fn(async () => []),
    install: vi.fn(async () => pendingView('docs')),
    confirm: vi.fn(async () => ({
      ...pendingView('docs'),
      state: 'confirmed',
      connected: true,
      toolCount: 2,
      granted: true,
    })),
    remove: vi.fn(async () => {}),
    ...overrides,
  }
}

function pendingView(id: string): McpServerView {
  return {
    id,
    name: 'Docs',
    transportKind: 'stdio',
    state: 'pending',
    connected: false,
    toolCount: 0,
    granted: false,
    allowedTools: ['search'],
    envKeys: ['DOCS_TOKEN'],
    declarationDigest: 'sha256:abc',
    transport: { type: 'stdio', command: 'node', args: ['server.js'] },
  }
}

function fillForm(): void {
  fireEvent.change(screen.getByLabelText('Server ID'), {
    target: { value: 'docs' },
  })
  fireEvent.change(screen.getByLabelText('显示名称'), {
    target: { value: 'Docs' },
  })
  fireEvent.change(screen.getByLabelText('启动命令'), {
    target: { value: 'node' },
  })
  fireEvent.change(screen.getByLabelText('参数（每行一项，可选）'), {
    target: { value: 'server.js' },
  })
  fireEvent.change(screen.getByLabelText('Env 键名（每行一项，可选）'), {
    target: { value: 'DOCS_TOKEN' },
  })
  fireEvent.change(screen.getByLabelText('允许的工具（每行一项，可选）'), {
    target: { value: 'search' },
  })
  fireEvent.change(screen.getByLabelText('声明摘要（必填，sha256:…）'), {
    target: { value: 'sha256:abc' },
  })
}

afterEach(() => {
  cleanup()
  invokeMock.mockReset()
  resetMockMcpForTests()
})

describe('MCP settings declaration normalization', () => {
  it('只保留后端 McpServerDecl 接受的字段与 stdio env 键名', () => {
    const decl = normalizeMcpDecl({
      id: ' docs ',
      name: ' Docs ',
      transport: {
        type: 'stdio',
        command: ' node ',
        args: ['server.js'],
        env_keys: ['DOCS_TOKEN'],
      },
      allowed_tools: ['search'],
      declaration_digest: 'sha256:abc',
      grants: { mcp: true },
    })
    expect(decl).toEqual({
      id: 'docs',
      name: 'Docs',
      transport: {
        type: 'stdio',
        command: 'node',
        args: ['server.js'],
        env_keys: ['DOCS_TOKEN'],
      },
      allowed_tools: ['search'],
      declaration_digest: 'sha256:abc',
    } satisfies McpServerDecl)
  })

  it('拒绝伪造的 grants、非法 id 与 env 值', () => {
    expect(() =>
      normalizeMcpDecl({
        id: 'bad:id',
        name: 'Bad',
        transport: { type: 'http', url: 'https://example.com/mcp' },
        declaration_digest: 'sha256:abc',
      }),
    ).toThrow(/id/)
    expect(() =>
      normalizeMcpDecl({
        id: 'docs',
        name: 'Docs',
        transport: {
          type: 'http',
          url: 'https://user:pass@example.com/mcp',
        },
        declaration_digest: 'sha256:abc',
      }),
    ).toThrow(/凭据/)
  })

  it('归一化真实命令返回的 snake_case 字段', () => {
    expect(
      normalizeMcpServer({
        id: 'filesystem',
        name: 'Filesystem',
        transportKind: 'stdio',
        transport: { command: 'mock-mcp-filesystem' },
        allowedTools: ['read_file'],
        envKeys: ['TOKEN'],
        declarationDigest: 'sha256:abc',
        state: 'confirmed',
        connected: true,
        toolCount: 1,
        granted: true,
      }),
    ).toMatchObject({
      id: 'filesystem',
      transportKind: 'stdio',
      allowedTools: ['read_file'],
      envKeys: ['TOKEN'],
      declarationDigest: 'sha256:abc',
      state: 'confirmed',
      connected: true,
      toolCount: 1,
      granted: true,
    })
  })
})

describe('MCP settings install/confirm API adapters', () => {
  it('真实适配器调用 mcp_install 与 mcp_confirm 的后端参数形状', async () => {
    invokeMock.mockImplementation(async (command: string) => {
      if (command === 'mcp_install') return pendingView('docs')
      if (command === 'mcp_confirm') {
        return { ...pendingView('docs'), state: 'confirmed', granted: true }
      }
      return []
    })
    const { createMcpApi } = await import('./mcpApi')
    // jsdom has no Tauri internals, so instantiate through the exported factory
    // while temporarily presenting the host marker to the runtime check.
    Object.defineProperty(window, '__TAURI_INTERNALS__', {
      configurable: true,
      value: {},
    })
    const api = declaredApi(createMcpApi())
    expect(api.mode).toBe('tauri')

    const decl = normalizeMcpDecl({
      id: 'docs',
      name: 'Docs',
      transport: { type: 'stdio', command: 'node' },
      allowed_tools: ['search'],
      declaration_digest: 'sha256:abc',
    })
    expect(await api.install(decl)).toMatchObject({
      id: 'docs',
      state: 'pending',
      toolCount: 0,
    })
    expect(invokeMock).toHaveBeenCalledWith('mcp_install', { decl })

    expect(await api.confirm('docs', { mcp: true })).toMatchObject({
      id: 'docs',
      state: 'confirmed',
      granted: true,
    })
    expect(invokeMock).toHaveBeenCalledWith('mcp_confirm', {
      id: 'docs',
      grants: { mcp: true },
    })
    Reflect.deleteProperty(window, '__TAURI_INTERNALS__')
  })

  it('mock 适配器安装后 pending，确认后 confirmed，并拒绝缺少 mcp 授权', async () => {
    const { createMcpApi } = await import('./mcpApi')
    const api = declaredApi(createMcpApi())
    expect(api.mode).toBe('mock')
    const decl = normalizeMcpDecl({
      id: 'demo',
      name: 'Demo',
      transport: { type: 'http', url: 'https://example.com/mcp' },
      declaration_digest: 'sha256:abc',
    })
    const pending = await api.install(decl)
    expect(pending).toMatchObject({
      id: 'demo',
      state: 'pending',
      transport: { type: 'http', url: 'https://example.com/mcp' },
    })
    expect((await api.list()).some((item) => item.id === 'demo')).toBe(true)
    await expect(api.confirm('demo', { mcp: false })).rejects.toThrow(/mcp/)
    const confirmed = await api.confirm('demo', { mcp: true })
    expect(confirmed).toMatchObject({ state: 'confirmed', granted: true })
    expect((await api.list()).find((item) => item.id === 'demo')?.state).toBe(
      'confirmed',
    )
  })
})

describe('McpServersSection', () => {
  it('安装成功出现待确认项，确认后状态与工具数更新', async () => {
    const api = tauriApi()
    render(<McpServersSection api={api} />)
    expect(await screen.findByText('服务器 · 0')).toBeTruthy()

    fillForm()
    fireEvent.click(screen.getByRole('button', { name: '添加 MCP Server' }))

    expect(await screen.findByText('待确认')).toBeTruthy()
    expect(api.install).toHaveBeenCalledWith({
      id: 'docs',
      name: 'Docs',
      transport: {
        type: 'stdio',
        command: 'node',
        args: ['server.js'],
        env_keys: ['DOCS_TOKEN'],
      },
      allowed_tools: ['search'],
      declaration_digest: 'sha256:abc',
    } satisfies McpServerDecl)
    expect(
      screen.getByRole('status').textContent,
    ).toContain('当前为待确认')

    fireEvent.click(screen.getByRole('button', { name: '确认 MCP 服务器 docs' }))
    await waitFor(() => {
      expect(api.confirm).toHaveBeenCalledWith('docs', { mcp: true })
    })
    expect(await screen.findByText('已确认')).toBeTruthy()
    expect(screen.getByText('2 工具')).toBeTruthy()
  })

  it('安装与确认失败时就近显示错误提示', async () => {
    const api = tauriApi({
      install: vi.fn(async () => {
        throw new Error('声明重复')
      }),
      confirm: vi.fn(async () => {
        throw new Error('授权被拒绝')
      }),
      list: vi.fn(async () => [pendingView('docs')]),
    })
    render(<McpServersSection api={api} />)
    expect(await screen.findByText('待确认')).toBeTruthy()

    fillForm()
    fireEvent.click(screen.getByRole('button', { name: '添加 MCP Server' }))
    expect((await screen.findByRole('alert')).textContent).toContain('声明重复')

    fireEvent.click(screen.getByRole('button', { name: '确认 MCP 服务器 docs' }))
    await waitFor(() => {
      expect(screen.getAllByRole('alert').some((node) =>
        node.textContent?.includes('确认失败：授权被拒绝'),
      )).toBe(true)
    })
  })

  it('保留移除二次确认，且 busy 态禁用其他按钮', async () => {
    const removeDeferred: { release: () => void } = { release: () => {} }
    let removeStarted = false
    const removePromise = new Promise<void>((resolve) => {
      removeDeferred.release = resolve
    })
    const api = tauriApi({
      list: vi.fn(async () => [pendingView('docs')]),
      remove: vi.fn(async () => {
        removeStarted = true
        await removePromise
      }),
    })
    render(<McpServersSection api={api} />)
    expect(await screen.findByText('待确认')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '移除 MCP 服务器 docs' }))
    const dialog = screen.getByRole('alertdialog', {
      name: '确认移除 MCP 服务器 docs',
    })
    expect(dialog).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '确认移除' }))
    await waitFor(() => {
      expect(removeStarted).toBe(true)
      expect(
        (screen.getByRole('button', { name: '添加 MCP Server' }) as HTMLButtonElement)
          .disabled,
      ).toBe(true)
    })
    removeDeferred.release()
    await waitFor(() => {
      expect(api.remove).toHaveBeenCalledWith('docs')
    })
  })
})

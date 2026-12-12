// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { SettingsPanel } from './SettingsPanel'
import { resetMockSettingsForTests, type SettingsApi } from './api'
import type { McpApi } from './mcpApi'
import type { SettingsSessionDataApi } from './sessionDataApi'
import { inactiveShareStatus, type ShareApi } from './share'
import { THEME_STORAGE_KEY } from './theme'
import type { PluginApi } from '../plugins/api'
import { ACTIVE_SESSION_STORAGE_KEY } from '../lib/sessionManager'
import {
  defaultSettings,
  type ProviderConfig,
  type SecretsStatus,
  type Settings,
} from './types'

const PROVIDER: ProviderConfig = {
  id: 'local',
  display_name: '本地测试',
  protocol: 'openai_compatible',
  base_url: 'http://127.0.0.1:8080',
  model: 'test-model',
  embedding_model: null,
  context_window: 8192,
  max_input_tokens: 8192,
  max_output_tokens: 1024,
  cost_class: 'standard',
  request_timeout_secs: 30,
  stream_idle_timeout_secs: 10,
  pricing: {
    input_per_mtok: 0,
    cached_input_per_mtok: 0,
    cache_write_per_mtok: 0,
    output_per_mtok: 0,
    currency: 'USD',
    version: 'user-v1',
  },
}

function makeSettings(overrides: Partial<Settings> = {}): Settings {
  return {
    ...defaultSettings(),
    providers: [{ ...PROVIDER }],
    active_provider: 'local',
    ...overrides,
  }
}

function makeApi(
  secrets: SecretsStatus = { initialized: true, unlocked: true },
  settings: Settings = makeSettings(),
  configuredProviders: string[] = ['local'],
): SettingsApi {
  return {
    mode: 'tauri',
    get: vi.fn(async () => ({ settings, secrets, configuredProviders })),
    save: vi.fn(async () => {}),
    initialize: vi.fn(async () => {}),
    unlock: vi.fn(async () => {}),
    lock: vi.fn(async () => {}),
    setApiKey: vi.fn(async () => {}),
    clearApiKey: vi.fn(async () => {}),
    testProvider: vi.fn(async () => ({
      ok: true,
      latencyMs: 42,
      model: 'test-model',
      error: null,
    })),
  }
}

function makePluginApi(): PluginApi {
  return {
    mode: 'mock',
    listIndex: vi.fn(async () => []),
    install: vi.fn(async () => null),
    list: vi.fn(async () => []),
    trust: vi.fn(async () => {}),
    setGrants: vi.fn(async () => {}),
    enable: vi.fn(async () => {}),
    disable: vi.fn(async () => {}),
    uninstall: vi.fn(async () => {}),
    update: vi.fn(async () => null),
    slots: vi.fn(async () => []),
    renderSlot: vi.fn(async () => null),
  }
}

function makeMcpApi(): McpApi {
  return {
    mode: 'tauri',
    list: vi.fn(async () => [
      {
        id: 'filesystem',
        name: 'Filesystem',
        transportKind: 'stdio',
        state: 'confirmed',
        connected: true,
        toolCount: 4,
        granted: true,
        allowedTools: ['read_file'],
        envKeys: [],
        declarationDigest: 'digest-1',
        transport: { command: 'mock-mcp' },
      },
    ]),
    remove: vi.fn(async () => {}),
  }
}

function makeSessionDataApi(): SettingsSessionDataApi {
  return {
    mode: 'tauri',
    listSessions: vi.fn(async () => [
      {
        id: 'session-usage',
        title: '用量会话',
        workspace: 'C:/work/demo',
        createdAt: '2026-12-07T08:00:00Z',
        updatedAt: '2026-12-07T08:10:00Z',
        status: 'idle',
        lastSeq: 4,
        running: false,
      },
    ]),
    fetchUsage: vi.fn(async () => ({
      inputTokens: 1234,
      cachedInputTokens: 50,
      cacheWriteInputTokens: 25,
      outputTokens: 567,
      costUsd: 0.0123,
      currency: 'USD',
      turns: 2,
      steps: 5,
    })),
  }
}

/** Navigate to a page using the left nav (accessible name starts with label). */
function gotoTab(label: string) {
  fireEvent.click(screen.getByRole('button', { name: new RegExp(`^${label}`) }))
}

beforeEach(() => {
  // No React tree, mock memory state, storage, or theme attribute may leak
  // between cases: the save+test flow renders async results after several
  // awaits and the panel writes the theme preference.
  cleanup()
  resetMockSettingsForTests()
  window.localStorage.clear()
  delete document.documentElement.dataset.theme
  document.documentElement.style.colorScheme = ''
})

afterEach(() => {
  cleanup()
  delete document.documentElement.dataset.theme
})

describe('SettingsPanel', () => {
  it('renders the three navigation groups with the full page set', async () => {
    const api = makeApi()
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    expect(
      await screen.findByRole('heading', { name: '常规' }),
    ).toBeTruthy()
    expect(screen.getByRole('heading', { name: '系统提示词' })).toBeTruthy()

    expect(
      within(screen.getByRole('group', { name: '基础设置' })).getAllByRole(
        'button',
      ),
    ).toHaveLength(8)
    expect(
      within(screen.getByRole('group', { name: 'Agent 能力' })).getAllByRole(
        'button',
      ),
    ).toHaveLength(8)
    expect(
      within(screen.getByRole('group', { name: '数据与统计' })).getAllByRole(
        'button',
      ),
    ).toHaveLength(6)

    gotoTab('模型设置')
    expect(screen.getByRole('heading', { name: '模型设置' })).toBeTruthy()

    gotoTab('密钥库')
    expect(screen.getByRole('heading', { name: '密钥库' })).toBeTruthy()

    gotoTab('分享管理')
    expect(
      screen.getByRole('heading', { name: 'Web 只读分享' }),
    ).toBeTruthy()
  })

  it('shows configured keys as a badge and never renders key material', async () => {
    const api = makeApi()
    const { container } = render(
      <SettingsPanel open onClose={() => {}} api={api} />,
    )

    gotoTab('模型设置')
    await screen.findByDisplayValue('test-model')
    expect(screen.getAllByText('本地测试').length).toBeGreaterThan(0)
    expect(screen.getByText(/已配置密钥/)).toBeTruthy()

    gotoTab('密钥库')
    expect(
      screen.getByText(/已配置 API key（不会回显）/),
    ).toBeTruthy()

    const keyInput = screen.getByPlaceholderText('写入新的 API key')
    expect((keyInput as HTMLInputElement).value).toBe('')
    expect((keyInput as HTMLInputElement).type).toBe('password')
    expect(container.textContent).not.toContain('sk-')
  })

  it('applies and persists the theme choice from the appearance page', async () => {
    const api = makeApi()
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    await screen.findByRole('heading', { name: '常规' })
    gotoTab('外观')
    fireEvent.click(await screen.findByRole('radio', { name: /^深色/ }))
    expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe('dark')
    expect(document.documentElement.dataset.theme).toBe('dark')

    fireEvent.click(screen.getByRole('radio', { name: /^浅色/ }))
    expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe('light')
    expect(document.documentElement.dataset.theme).toBe('light')

    fireEvent.click(screen.getByRole('radio', { name: /^跟随系统/ }))
    expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe('system')
    expect(['dark', 'light']).toContain(document.documentElement.dataset.theme)
  })

  it('saves edited provider fields and submits the canonical settings shape', async () => {
    const onSaved = vi.fn()
    const api = makeApi()
    render(<SettingsPanel open onClose={() => {}} api={api} onSaved={onSaved} />)

    gotoTab('模型设置')
    const modelInput = await screen.findByLabelText('模型')
    fireEvent.change(modelInput, { target: { value: 'edited-model' } })
    fireEvent.click(screen.getByRole('button', { name: '保存设置' }))

    await waitFor(() => {
      expect(api.save).toHaveBeenCalledTimes(1)
    })
    const saved = vi.mocked(api.save).mock.calls[0]?.[0]
    expect(saved?.providers[0]?.model).toBe('edited-model')
    expect(saved?.providers[0]?.protocol).toBe('openai_compatible')
    expect(saved?.active_provider).toBe('local')
    await waitFor(() => {
      expect(onSaved).toHaveBeenCalledTimes(1)
    })
  })

  it('loads and saves the optional embedding model', async () => {
    const settings = makeSettings({
      providers: [{ ...PROVIDER, embedding_model: 'text-embedding-3-small' }],
    })
    const api = makeApi(
      { initialized: true, unlocked: true },
      settings,
      ['local'],
    )
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('模型设置')
    const input = (await screen.findByLabelText(
      'Embedding 模型（可选）',
    )) as HTMLInputElement
    expect(input.value).toBe('text-embedding-3-small')

    fireEvent.change(input, { target: { value: 'text-embedding-3-large' } })
    fireEvent.click(screen.getByRole('button', { name: '保存设置' }))

    await waitFor(() => {
      expect(api.save).toHaveBeenCalledTimes(1)
    })
    const saved = vi.mocked(api.save).mock.calls[0]?.[0]
    expect(saved?.providers[0]?.embedding_model).toBe(
      'text-embedding-3-large',
    )
  })

  it('persists a cleared embedding model as null', async () => {
    const settings = makeSettings({
      providers: [{ ...PROVIDER, embedding_model: 'text-embedding-3-small' }],
    })
    const api = makeApi(
      { initialized: true, unlocked: true },
      settings,
      ['local'],
    )
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('模型设置')
    const input = await screen.findByLabelText('Embedding 模型（可选）')
    fireEvent.change(input, { target: { value: '' } })
    fireEvent.click(screen.getByRole('button', { name: '保存设置' }))

    await waitFor(() => {
      expect(api.save).toHaveBeenCalledTimes(1)
    })
    expect(
      vi.mocked(api.save).mock.calls[0]?.[0]?.providers[0]?.embedding_model,
    ).toBeNull()
  })

  it('does not call onSaved when the host rejects the save', async () => {
    const onSaved = vi.fn()
    const api = makeApi()
    api.save = vi.fn(async () => {
      throw new Error('disk full')
    })
    render(<SettingsPanel open onClose={() => {}} api={api} onSaved={onSaved} />)

    gotoTab('模型设置')
    await screen.findByDisplayValue('test-model')
    fireEvent.click(screen.getByRole('button', { name: '保存设置' }))

    expect(await screen.findByText(/保存失败：disk full/)).toBeTruthy()
    expect(onSaved).not.toHaveBeenCalled()
  })

  it('closes on Escape', async () => {
    const onClose = vi.fn()
    render(<SettingsPanel open onClose={onClose} api={makeApi()} />)

    await screen.findByRole('heading', { name: '常规' })
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('closes from the header close button', async () => {
    const onClose = vi.fn()
    render(<SettingsPanel open onClose={onClose} api={makeApi()} />)

    fireEvent.click(await screen.findByRole('button', { name: '关闭设置' }))
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('returns to the workspace from the sidebar back button', async () => {
    const onClose = vi.fn()
    render(<SettingsPanel open onClose={onClose} api={makeApi()} />)

    fireEvent.click(
      await screen.findByRole('button', { name: '返回工作区' }),
    )
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('filters sections from the local settings search and navigates with Enter', async () => {
    render(<SettingsPanel open onClose={() => {}} api={makeApi()} />)
    await screen.findByRole('heading', { name: '常规' })

    const input = screen.getByRole('searchbox', { name: '搜索设置' })
    fireEvent.change(input, { target: { value: '密钥' } })

    const option = screen.getByRole('option', { name: /密钥库/ })
    expect(option.getAttribute('aria-selected')).toBe('true')

    fireEvent.keyDown(input, { key: 'Enter' })
    expect(
      await screen.findByRole('heading', { name: '密钥库' }),
    ).toBeTruthy()
    expect(screen.getByRole('button', { name: '密钥库' }).getAttribute('aria-current')).toBe('page')
  })

  it('indexes placeholder pages in the local search', async () => {
    render(<SettingsPanel open onClose={() => {}} api={makeApi()} />)
    await screen.findByRole('heading', { name: '常规' })

    const input = screen.getByRole('searchbox', { name: '搜索设置' })
    fireEvent.change(input, { target: { value: '浏览器' } })
    expect(
      screen.getByRole('option', { name: /浏览器控制/ }),
    ).toBeTruthy()

    fireEvent.keyDown(input, { key: 'Enter' })
    expect(
      await screen.findByRole('heading', { name: '浏览器控制' }),
    ).toBeTruthy()
  })

  it('selects a search result with the mouse', async () => {    render(<SettingsPanel open onClose={() => {}} api={makeApi()} />)
    await screen.findByRole('heading', { name: '常规' })

    const input = screen.getByRole('searchbox', { name: '搜索设置' })
    fireEvent.change(input, { target: { value: 'web' } })
    fireEvent.mouseDown(screen.getByRole('option', { name: /分享/ }))

    expect(
      await screen.findByRole('heading', { name: 'Web 只读分享' }),
    ).toBeTruthy()
  })

  it('keeps Escape inside the search before closing the overlay', async () => {
    const onClose = vi.fn()
    render(<SettingsPanel open onClose={onClose} api={makeApi()} />)
    await screen.findByRole('heading', { name: '常规' })

    const input = screen.getByRole('searchbox', { name: '搜索设置' })
    fireEvent.change(input, { target: { value: 'key' } })
    expect(screen.getByRole('listbox', { name: '搜索结果' })).toBeTruthy()

    fireEvent.keyDown(input, { key: 'Escape' })
    expect((input as HTMLInputElement).value).toBe('')
    expect(screen.queryByRole('listbox', { name: '搜索结果' })).toBeNull()
    expect(onClose).not.toHaveBeenCalled()

    fireEvent.keyDown(document, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('groups the left navigation and marks the active section', async () => {
    render(<SettingsPanel open onClose={() => {}} api={makeApi()} />)

    await screen.findByRole('heading', { name: '常规' })
    expect(screen.getByRole('group', { name: '基础设置' })).toBeTruthy()
    expect(screen.getByRole('group', { name: 'Agent 能力' })).toBeTruthy()
    expect(screen.getByRole('group', { name: '数据与统计' })).toBeTruthy()

    const general = screen.getByRole('button', { name: '常规' })
    expect(general.getAttribute('aria-current')).toBe('page')
    expect(general.className).toContain('is-active')

    gotoTab('分享管理')
    expect(
      screen.getByRole('button', { name: '分享管理' }).getAttribute('aria-current'),
    ).toBe('page')
    expect(general.getAttribute('aria-current')).toBeNull()
  })

  it('shows explicit placeholders for unimplemented capabilities', async () => {
    render(<SettingsPanel open onClose={() => {}} api={makeApi()} />)
    await screen.findByRole('heading', { name: '常规' })

    gotoTab('浏览器控制')
    expect(screen.getByRole('heading', { name: '浏览器控制' })).toBeTruthy()
    expect(
      screen.getByRole('heading', { name: '该能力尚未实现' }),
    ).toBeTruthy()
    expect(
      screen.getAllByText('该能力尚未实现（P15+ 浏览器插件）。').length,
    ).toBeGreaterThan(0)
    expect(screen.queryByRole('button', { name: /启用/ })).toBeNull()

    gotoTab('命令')
    expect(screen.getByRole('heading', { name: '命令' })).toBeTruthy()
    expect(
      screen.getByRole('heading', { name: '该能力尚未实现' }),
    ).toBeTruthy()
  })

  it('lists the real shortcuts and the read-only behavior policy', async () => {
    render(<SettingsPanel open onClose={() => {}} api={makeApi()} />)
    await screen.findByRole('heading', { name: '常规' })

    gotoTab('键盘快捷键')
    expect(screen.getByText('折叠 / 展开左侧会话栏')).toBeTruthy()
    expect(screen.getByText('折叠 / 展开右侧详情面板')).toBeTruthy()
    expect(screen.getAllByText('Esc').length).toBeGreaterThan(0)
    expect(screen.getAllByText('Enter').length).toBeGreaterThan(0)

    gotoTab('行为与工具')
    expect(screen.getByText('写入/命令需审批')).toBeTruthy()
    expect(screen.getByText('不可用即拒绝执行')).toBeTruthy()
    expect(screen.queryByRole('checkbox')).toBeNull()
  })

  it('embeds the existing plugin panel without losing its data flow', async () => {
    const pluginApi = makePluginApi()
    render(
      <SettingsPanel
        open
        onClose={() => {}}
        api={makeApi()}
        pluginApi={pluginApi}
      />,
    )
    await screen.findByRole('heading', { name: '常规' })

    gotoTab('插件')
    expect(await screen.findByText('已安装插件 · 0')).toBeTruthy()
    expect(pluginApi.list).toHaveBeenCalledTimes(1)
    expect(pluginApi.slots).toHaveBeenCalledTimes(1)
  })

  it('lists MCP servers and removes one after confirmation', async () => {
    const mcpApi = makeMcpApi()
    render(
      <SettingsPanel
        open
        onClose={() => {}}
        api={makeApi()}
        mcpApi={mcpApi}
      />,
    )
    await screen.findByRole('heading', { name: '常规' })

    gotoTab('MCP 服务器')
    expect(await screen.findByText('Filesystem')).toBeTruthy()
    expect(screen.getByText('已确认')).toBeTruthy()

    fireEvent.click(
      screen.getByRole('button', { name: '移除 MCP 服务器 filesystem' }),
    )
    expect(
      screen.getByRole('alertdialog', {
        name: '确认移除 MCP 服务器 filesystem',
      }),
    ).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '确认移除' }))

    await waitFor(() => {
      expect(mcpApi.remove).toHaveBeenCalledWith('filesystem')
    })
    expect(
      await screen.findByText('尚未配置 MCP 服务器'),
    ).toBeTruthy()
  })

  it('renders usage from the active session and an empty state without one', async () => {
    const sessionDataApi = makeSessionDataApi()
    window.localStorage.setItem(ACTIVE_SESSION_STORAGE_KEY, 'session-usage')
    const { unmount } = render(
      <SettingsPanel
        open
        onClose={() => {}}
        api={makeApi()}
        sessionDataApi={sessionDataApi}
      />,
    )
    await screen.findByRole('heading', { name: '常规' })

    gotoTab('使用统计')
    expect(await screen.findByText('1.2k')).toBeTruthy()
    expect(screen.getByText('567')).toBeTruthy()
    expect(screen.getByText('$0.0123')).toBeTruthy()
    expect(screen.getByText('2 / 5')).toBeTruthy()
    expect(sessionDataApi.fetchUsage).toHaveBeenCalledWith('session-usage')
    unmount()

    window.localStorage.removeItem(ACTIVE_SESSION_STORAGE_KEY)
    render(
      <SettingsPanel
        open
        onClose={() => {}}
        api={makeApi()}
        sessionDataApi={sessionDataApi}
      />,
    )
    await screen.findByRole('heading', { name: '常规' })
    gotoTab('使用统计')
    expect(await screen.findByText('暂无活跃会话')).toBeTruthy()
  })

  it('shows project workspace metadata and sessions', async () => {
    const sessionDataApi = makeSessionDataApi()
    window.localStorage.setItem(ACTIVE_SESSION_STORAGE_KEY, 'session-usage')
    render(
      <SettingsPanel
        open
        onClose={() => {}}
        api={makeApi()}
        sessionDataApi={sessionDataApi}
      />,
    )
    await screen.findByRole('heading', { name: '常规' })

    gotoTab('项目管理')
    expect(await screen.findByText('用量会话')).toBeTruthy()
    expect(screen.getByText('当前')).toBeTruthy()
    expect(screen.getByText('1')).toBeTruthy()
  })

  it('plays the closing state before unmounting', async () => {    const api = makeApi()
    const { container, rerender } = render(
      <SettingsPanel open onClose={() => {}} api={api} />,
    )
    await screen.findByRole('heading', { name: '常规' })
    expect(container.querySelector('.settings-overlay')).toBeTruthy()

    rerender(<SettingsPanel open={false} onClose={() => {}} api={api} />)
    await waitFor(() => {
      expect(container.querySelector('.settings-overlay.is-closing')).toBeTruthy()
    })
    await waitFor(() => {
      expect(container.querySelector('.settings-overlay')).toBeNull()
    })
  })

  it('writes a provider key through the encrypted store and clears the input', async () => {
    const api = makeApi()
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('密钥库')
    await screen.findByPlaceholderText('写入新的 API key')
    const keyInput = screen.getByPlaceholderText('写入新的 API key')
    fireEvent.change(keyInput, { target: { value: 'sk-secret-value' } })
    fireEvent.click(screen.getByRole('button', { name: '写入' }))

    await waitFor(() => {
      expect(api.setApiKey).toHaveBeenCalledWith('local', 'sk-secret-value')
    })
    expect((keyInput as HTMLInputElement).value).toBe('')
  })

  it('requires confirmation before clearing a stored provider key', async () => {
    const api = makeApi()
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('密钥库')
    fireEvent.click(await screen.findByRole('button', { name: '清除' }))
    expect(api.clearApiKey).not.toHaveBeenCalled()
    expect(
      screen.getByRole('alertdialog', { name: '确认清除 API key' }),
    ).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '确认清除' }))
    await waitFor(() => {
      expect(api.clearApiKey).toHaveBeenCalledWith('local')
    })
  })

  it('initializes the secrets store with a confirmed master password', async () => {
    const api = makeApi(
      { initialized: false, unlocked: false },
      makeSettings(),
      [],
    )
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('密钥库')
    fireEvent.change(await screen.findByLabelText('主密码'), {
      target: { value: 'correct horse' },
    })
    fireEvent.change(screen.getByLabelText('确认主密码'), {
      target: { value: 'correct horse' },
    })
    fireEvent.click(screen.getByRole('button', { name: '初始化密钥库' }))

    await waitFor(() => {
      expect(api.initialize).toHaveBeenCalledWith('correct horse')
    })
  })

  it('rejects mismatched master passwords locally', async () => {
    const api = makeApi(
      { initialized: false, unlocked: false },
      makeSettings(),
      [],
    )
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('密钥库')
    fireEvent.change(await screen.findByLabelText('主密码'), {
      target: { value: 'correct horse' },
    })
    fireEvent.change(screen.getByLabelText('确认主密码'), {
      target: { value: 'different' },
    })
    fireEvent.click(screen.getByRole('button', { name: '初始化密钥库' }))

    expect(await screen.findByText('两次输入的主密码不一致')).toBeTruthy()
    expect(api.initialize).not.toHaveBeenCalled()
  })

  it('unlocks and locks the secrets store', async () => {
    const locked = makeApi(
      { initialized: true, unlocked: false },
      makeSettings(),
      [],
    )
    const { unmount } = render(
      <SettingsPanel open onClose={() => {}} api={locked} />,
    )

    gotoTab('密钥库')
    expect(await screen.findByText('已锁定')).toBeTruthy()
    fireEvent.change(screen.getByLabelText('主密码'), {
      target: { value: 'correct horse' },
    })
    fireEvent.click(screen.getByRole('button', { name: '解锁' }))
    await waitFor(() => {
      expect(locked.unlock).toHaveBeenCalledWith('correct horse')
    })
    unmount()

    const unlocked = makeApi()
    render(<SettingsPanel open onClose={() => {}} api={unlocked} />)
    gotoTab('密钥库')
    fireEvent.click(
      await screen.findByRole('button', { name: '锁定密钥库' }),
    )
    await waitFor(() => {
      expect(unlocked.lock).toHaveBeenCalledTimes(1)
    })
  })

  it('warns that a session budget is inert while every price is zero', async () => {
    const api = makeApi(
      { initialized: true, unlocked: true },
      makeSettings({ session_budget_usd: 5 }),
    )
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    expect(
      await screen.findByText(/未配置单价，USD 预算不会生效/),
    ).toBeTruthy()
  })

  it('hides the warning once a non-zero price is supplied and saves pricing', async () => {
    const api = makeApi(
      { initialized: true, unlocked: true },
      makeSettings({ session_budget_usd: 5 }),
    )
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('模型设置')
    const inputPrice = await screen.findByLabelText('输入单价（USD / Mtok）')
    fireEvent.change(inputPrice, { target: { value: '3.5' } })

    gotoTab('常规')
    expect(
      screen.queryByText(/未配置单价，USD 预算不会生效/),
    ).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: '保存设置' }))
    await waitFor(() => {
      expect(api.save).toHaveBeenCalledTimes(1)
    })
    const saved = vi.mocked(api.save).mock.calls[0]?.[0]
    expect(saved?.providers[0]?.pricing.input_per_mtok).toBe(3.5)
    expect(saved?.providers[0]?.pricing.currency).toBe('USD')
    expect(saved?.providers[0]?.pricing.version).toBe('user-v1')
  })

  it('saves and tests a connection from the combined button', async () => {
    const api = makeApi()
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('模型设置')
    await screen.findByDisplayValue('test-model')
    fireEvent.click(screen.getByRole('button', { name: '保存并测试连接' }))

    await waitFor(() => {
      expect(api.save).toHaveBeenCalledTimes(1)
      expect(api.testProvider).toHaveBeenCalledWith('local')
    })
    expect(await screen.findByText(/连接成功 · test-model · 42 ms/)).toBeTruthy()
    expect(
      (screen.getByRole('button', { name: '保存并测试连接' }) as HTMLButtonElement)
        .disabled,
    ).toBe(false)
  })

  it('renders a failed provider test result', async () => {
    const api = makeApi()
    api.testProvider = vi.fn(async () => ({
      ok: false,
      latencyMs: 7,
      model: 'test-model',
      error: '401 unauthorized',
    }))
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('模型设置')
    await screen.findByDisplayValue('test-model')
    fireEvent.click(screen.getByRole('button', { name: '保存并测试连接' }))

    expect(await screen.findByText('连接失败：401 unauthorized')).toBeTruthy()
  })

  it('surfaces a rejected test call instead of leaving the button inert', async () => {
    const api = makeApi()
    api.testProvider = vi.fn(async () => {
      throw new Error('ipc unavailable')
    })
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('模型设置')
    await screen.findByDisplayValue('test-model')
    fireEvent.click(screen.getByRole('button', { name: '保存并测试连接' }))

    expect(
      await screen.findByText(/测试连接失败：ipc unavailable/),
    ).toBeTruthy()
    await waitFor(() => {
      expect(
        (
          screen.getByRole('button', {
            name: '保存并测试连接',
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(false)
    })
  })

  it('opens the Web read-only share page with the active session', async () => {
    const shareApi: ShareApi = {
      mode: 'mock',
      status: vi.fn(async () => inactiveShareStatus()),
      start: vi.fn(async () => {
        throw new Error('unused')
      }),
      stop: vi.fn(async () => inactiveShareStatus()),
    }
    render(
      <SettingsPanel
        open
        onClose={() => {}}
        api={makeApi()}
        shareApi={shareApi}
        sessionId="session-1"
      />,
    )

    gotoTab('分享管理')
    expect(
      await screen.findByRole('heading', { name: 'Web 只读分享' }),
    ).toBeTruthy()
    expect(screen.getByText('session-1')).toBeTruthy()
    expect(
      (screen.getByRole('button', { name: '启动分享' }) as HTMLButtonElement)
        .disabled,
    ).toBe(false)
  })

  it('does not test when saving the draft fails', async () => {
    const api = makeApi()
    api.save = vi.fn(async () => {
      throw new Error('settings.json is read-only')
    })
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    gotoTab('模型设置')
    await screen.findByDisplayValue('test-model')
    fireEvent.click(screen.getByRole('button', { name: '保存并测试连接' }))

    expect(
      await screen.findByText(/保存失败，未执行连接测试/),
    ).toBeTruthy()
    expect(api.testProvider).not.toHaveBeenCalled()
  })
})

// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react'
import { PluginPanel } from './PluginPanel'
import type { PluginApi, PluginHostApi } from './api'
import {
  EMPTY_GRANTS,
  type InstalledPlugin,
  type PluginHostStatus,
  type PluginIndexEntry,
  type SlotContent,
  type SlotView,
} from './types'

const TRUSTED: InstalledPlugin = {
  id: 'hello',
  name: 'Hello',
  version: '0.1.0',
  digest: 'sha256:abcdef1234567890abcdef1234567890',
  path: 'plugins/hello',
  enabled: true,
  executable: false,
  trust: 'trusted',
  consentedRevision: 1,
  consentRevision: 1,
  consentRequired: false,
  installedAt: '2026-12-07T08:00:00Z',
  description: '最小演示插件',
  grants: { ...EMPTY_GRANTS, sessionsRead: true, uiSlots: true },
  signature: 'hmac:abcdef',
  signatureAlgorithm: 'hmac-sha256-local',
  signatureLabel: 'verified',
  integrityOk: true,
}

const PENDING: InstalledPlugin = {
  id: 'legacy',
  name: 'Legacy Notes',
  version: '0.0.9',
  digest: 'sha256:ffffffffffffffffffffffffffffffff',
  path: 'plugins/legacy',
  enabled: true,
  executable: false,
  trust: 'pending',
  consentedRevision: 1,
  consentRevision: 2,
  consentRequired: true,
  installedAt: '2026-12-07T08:10:00Z',
  description: '授权声明已变化',
  grants: { ...EMPTY_GRANTS, notifications: true },
  signature: 'hmac:legacy',
  signatureAlgorithm: 'hmac-sha256-local',
  signatureLabel: 'community',
  integrityOk: true,
}

const DISABLED: InstalledPlugin = {
  id: 'paused',
  name: 'Paused',
  version: '0.2.0',
  digest: 'sha256:11111111111111111111111111111111',
  path: 'plugins/paused',
  enabled: false,
  executable: false,
  trust: 'trusted',
  consentedRevision: 1,
  consentRevision: 1,
  consentRequired: false,
  installedAt: '2026-12-07T08:20:00Z',
  description: '暂停中的示例插件',
  grants: { ...EMPTY_GRANTS, mcp: true },
  signature: null,
  signatureAlgorithm: 'hmac-sha256-local',
  signatureLabel: null,
  integrityOk: true,
}

const EXECUTABLE: InstalledPlugin = {
  id: 'echo',
  name: 'Echo Host',
  version: '0.1.0',
  digest: 'sha256:33333333333333333333333333333333',
  path: 'plugins/echo',
  enabled: true,
  executable: true,
  trust: 'trusted',
  consentedRevision: 1,
  consentRevision: 1,
  consentRequired: false,
  installedAt: '2026-12-07T08:30:00Z',
  description: '独立子进程插件',
  grants: { ...EMPTY_GRANTS, sessionsRead: true },
  signature: 'hmac:echo',
  signatureAlgorithm: 'hmac-sha256-local',
  signatureLabel: 'official',
  integrityOk: true,
}

const INSTALLABLE: PluginIndexEntry = {
  id: 'metrics',
  name: 'Metrics',
  version: '0.2.0',
  description: '只读统计',
  author: 'WitCode',
  license: 'MIT',
  tags: ['stats'],
  enginesWitcode: '^0.1.0',
  source: { kind: 'local', path: 'plugins/metrics', commit: null, package: null },
  integrity: 'sha256:22222222222222222222222222222222',
  consentRevision: 2,
}

const TRUSTED_SLOT: SlotView = {
  id: 'hello.card',
  pluginId: 'hello',
  slot: 'main.sidebar',
  cardinality: 'many',
  scope: 'session',
  title: 'Hello 卡片',
}

const PENDING_SLOT: SlotView = {
  id: 'legacy.card',
  pluginId: 'legacy',
  slot: 'main.sidebar',
  cardinality: 'one',
  scope: 'session',
  title: 'Legacy 卡片',
}

const DISABLED_SLOT: SlotView = {
  id: 'paused.card',
  pluginId: 'paused',
  slot: 'main.sidebar',
  cardinality: 'one',
  scope: 'session',
  title: 'Paused 卡片',
}

const TRUSTED_CONTENT: SlotContent = {
  title: 'Hello 卡片',
  pluginId: 'hello',
  markdown: '安全 Markdown 内容',
}

function declarativeStatus(pluginId: string): PluginHostStatus {
  return {
    pluginId,
    trustTier: 'DeclarativeInProcess',
    executable: false,
    state: 'stopped',
    isolation: '声明式插件在宿主进程内受信加载；无独立进程。',
    lastCrashAt: null,
    lastExitCode: null,
    capabilities: [],
    sandbox: null,
  }
}

function executableStatus(
  pluginId: string,
  overrides: Partial<PluginHostStatus> = {},
): PluginHostStatus {
  return {
    pluginId,
    trustTier: 'ExecutableSandboxed',
    executable: true,
    state: 'ready',
    isolation: '独立子进程 + JSON-RPC 能力桥，必须经沙箱启动。',
    lastCrashAt: null,
    lastExitCode: null,
    capabilities: ['sessions.read', 'echo.ping'],
    sandbox: 'windows-appcontainer',
    ...overrides,
  }
}

function makeHost(overrides: Partial<PluginHostApi> = {}): PluginHostApi {
  return {
    status: vi.fn(async (pluginId: string) => declarativeStatus(pluginId)),
    start: vi.fn(async (pluginId: string) =>
      executableStatus(pluginId, { state: 'ready' }),
    ),
    stop: vi.fn(async (pluginId: string) =>
      executableStatus(pluginId, { state: 'stopped' }),
    ),
    restart: vi.fn(async (pluginId: string) =>
      executableStatus(pluginId, { state: 'ready' }),
    ),
    call: vi.fn(async (pluginId: string, capability: string, payload: unknown) => ({
      requestId: 'req-1',
      ok: true,
      payload: { pluginId, capability, payload },
      error: null,
    })),
    ...overrides,
  }
}

function makeApi(overrides: Partial<PluginApi> = {}): PluginApi {
  return {
    mode: 'mock',
    host: makeHost(),
    listIndex: vi.fn(async () => [INSTALLABLE]),
    install: vi.fn(async () => null),
    list: vi.fn(async () => [TRUSTED, PENDING, DISABLED]),
    trust: vi.fn(async () => {}),
    setGrants: vi.fn(async () => {}),
    enable: vi.fn(async () => {}),
    disable: vi.fn(async () => {}),
    uninstall: vi.fn(async () => {}),
    update: vi.fn(async () => null),
    slots: vi.fn(async () => [TRUSTED_SLOT, PENDING_SLOT, DISABLED_SLOT]),
    renderSlot: vi.fn(async (slotId: string) => ({
      ...TRUSTED_CONTENT,
      pluginId: slotId.split('.')[0] ?? 'hello',
      markdown:
        slotId === TRUSTED_SLOT.id ? TRUSTED_CONTENT.markdown : 'PENDING-SECRET',
    })),
    ...overrides,
  }
}

afterEach(cleanup)

describe('PluginPanel — installed list', () => {
  it('shows version, trust/enabled badges, short digest and consent warning', async () => {
    const api = makeApi()
    render(<PluginPanel api={api} />)

    expect(await screen.findByText('已安装插件 · 3')).toBeTruthy()
    expect(api.list).toHaveBeenCalledTimes(1)

    const hello = screen.getByLabelText('插件 hello')
    expect(within(hello).getByText('已信任')).toBeTruthy()
    expect(within(hello).getByText('已启用')).toBeTruthy()
    expect(within(hello).getByText('v0.1.0')).toBeTruthy()
    expect(within(hello).getByText('abcdef123456…')).toBeTruthy()

    const legacy = screen.getByLabelText('插件 legacy')
    expect(within(legacy).getByText('待信任')).toBeTruthy()
    expect(within(legacy).getByText('待重新授权')).toBeTruthy()
    expect(within(legacy).getByText(/consent revision 1 → 2/)).toBeTruthy()

    const paused = screen.getByLabelText('插件 paused')
    expect(within(paused).getByText('已禁用')).toBeTruthy()
  })

  it('shows signature label/algorithm and flags integrity failures', async () => {
    const tampered: InstalledPlugin = {
      ...TRUSTED,
      id: 'tampered',
      name: 'Tampered',
      signatureLabel: 'community',
      integrityOk: false,
    }
    const api = makeApi({
      list: vi.fn(async () => [TRUSTED, tampered]),
      slots: vi.fn(async () => []),
    })
    render(<PluginPanel api={api} />)

    const hello = await screen.findByLabelText('插件 hello')
    expect(within(hello).getByText('已验证')).toBeTruthy()
    expect(within(hello).getByText('完整性通过')).toBeTruthy()
    expect(within(hello).getByText('hmac-sha256-local')).toBeTruthy()

    const broken = screen.getByLabelText('插件 tampered')
    expect(within(broken).getByText('社区')).toBeTruthy()
    expect(within(broken).getByText('完整性失败')).toBeTruthy()
    expect(
      within(broken).getByText(/信任、启用和更新会被拒绝/),
    ).toBeTruthy()
    // Grants stay editable; the host still enforces the capability gateway.
    const grantButton = within(broken).getByRole('button', {
      name: '授权插件 tampered',
    }) as HTMLButtonElement
    expect(grantButton.disabled).toBe(false)

    fireEvent.click(grantButton)
    const dialog = screen.getByRole('dialog', { name: '插件授权' })
    expect(within(dialog).getByText(/重启后保留/)).toBeTruthy()
  })

  it('surfaces list failures and retries', async () => {
    const list = vi
      .fn<PluginApi['list']>()
      .mockRejectedValueOnce(new Error('ipc unavailable'))
      .mockResolvedValueOnce([TRUSTED])
    const api = makeApi({ list })
    render(<PluginPanel api={api} />)

    expect(
      await screen.findByText('插件列表加载失败：ipc unavailable'),
    ).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '重试' }))

    expect(await screen.findByText('已安装插件 · 1')).toBeTruthy()
    expect(list).toHaveBeenCalledTimes(2)
  })

  it('reopens consent confirmation from the revision warning', async () => {
    const api = makeApi()
    render(<PluginPanel api={api} />)

    const legacy = await screen.findByLabelText('插件 legacy')
    fireEvent.click(
      within(legacy).getByRole('button', { name: '重新确认授权' }),
    )

    const dialog = screen.getByRole('dialog', { name: '插件授权' })
    expect(
      within(dialog).getByText(/consent revision 1 → 2/),
    ).toBeTruthy()
    expect(
      (
        within(dialog).getByRole('checkbox', {
          name: /通知/,
        }) as HTMLInputElement
      ).checked,
    ).toBe(true)
  })
})

describe('PluginPanel — install', () => {
  it('loads a local index and installs the selected plugin', async () => {
    const api = makeApi({
      list: vi.fn(async () => []),
      slots: vi.fn(async () => []),
    })
    render(<PluginPanel api={api} />)

    fireEvent.change(screen.getByLabelText('本地索引路径'), {
      target: { value: 'C:/work/plugins/index.json' },
    })
    fireEvent.click(screen.getByRole('button', { name: '加载索引' }))

    expect(await screen.findByRole('combobox', { name: '插件' })).toBeTruthy()
    expect(screen.getByText('只读统计')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '安装插件' }))

    await waitFor(() => {
      expect(api.install).toHaveBeenCalledWith(
        'C:/work/plugins/index.json',
        'metrics',
      )
    })
    expect(await screen.findByText(/已安装 metrics/)).toBeTruthy()
  })

  it('keeps an index error visible and retries the load', async () => {
    const listIndex = vi
      .fn<PluginApi['listIndex']>()
      .mockRejectedValueOnce(new Error('index not found'))
      .mockResolvedValueOnce([INSTALLABLE])
    const api = makeApi({ listIndex, list: vi.fn(async () => []), slots: vi.fn(async () => []) })
    render(<PluginPanel api={api} />)

    fireEvent.change(screen.getByLabelText('本地索引路径'), {
      target: { value: 'C:/missing/index.json' },
    })
    fireEvent.click(screen.getByRole('button', { name: '加载索引' }))

    expect(
      await screen.findByText('索引加载失败：index not found'),
    ).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '重试' }))

    expect(await screen.findByRole('combobox', { name: '插件' })).toBeTruthy()
    expect(listIndex).toHaveBeenCalledTimes(2)
  })
})

describe('PluginPanel — lifecycle actions', () => {
  it('trusts a pending plugin', async () => {
    const api = makeApi({ list: vi.fn(async () => [PENDING]), slots: vi.fn(async () => []) })
    render(<PluginPanel api={api} />)

    fireEvent.click(
      await screen.findByRole('button', { name: '信任插件 legacy' }),
    )
    await waitFor(() => {
      expect(api.trust).toHaveBeenCalledWith('legacy')
    })
    expect(await screen.findByText('已信任 legacy。')).toBeTruthy()
  })

  it('disables, enables and uninstalls after explicit confirmation', async () => {
    const api = makeApi({
      list: vi.fn(async () => [TRUSTED, DISABLED]),
      slots: vi.fn(async () => []),
    })
    render(<PluginPanel api={api} />)

    fireEvent.click(
      await screen.findByRole('button', { name: '禁用插件 hello' }),
    )
    await waitFor(() => expect(api.disable).toHaveBeenCalledWith('hello'))

    fireEvent.click(
      await screen.findByRole('button', { name: '启用插件 paused' }),
    )
    await waitFor(() => expect(api.enable).toHaveBeenCalledWith('paused'))

    fireEvent.click(
      screen.getByRole('button', { name: '卸载插件 hello' }),
    )
    expect(
      screen.getByRole('alertdialog', { name: '确认卸载插件 hello' }),
    ).toBeTruthy()
    fireEvent.click(
      screen.getByRole('button', { name: '确认卸载插件 hello' }),
    )
    await waitFor(() => expect(api.uninstall).toHaveBeenCalledWith('hello'))
    expect(await screen.findByText('已卸载 hello。')).toBeTruthy()
  })

  it('sends normalized grants including the session tier chain', async () => {
    const api = makeApi({
      list: vi.fn(async () => [{ ...TRUSTED, grants: { ...EMPTY_GRANTS } }]),
      slots: vi.fn(async () => []),
    })
    render(<PluginPanel api={api} />)

    fireEvent.click(
      await screen.findByRole('button', { name: '授权插件 hello' }),
    )
    const dialog = screen.getByRole('dialog', { name: '插件授权' })

    const fullAccess = within(dialog).getByRole('checkbox', {
      name: /完全会话访问/,
    })
    fireEvent.click(fullAccess)
    const read = within(dialog).getByRole('checkbox', { name: /读取会话/ })
    const write = within(dialog).getByRole('checkbox', { name: /写入会话/ })
    expect((read as HTMLInputElement).checked).toBe(true)
    expect((write as HTMLInputElement).checked).toBe(true)
    expect((read as HTMLInputElement).disabled).toBe(true)
    expect((write as HTMLInputElement).disabled).toBe(true)

    fireEvent.click(within(dialog).getByRole('checkbox', { name: /MCP/ }))
    fireEvent.click(within(dialog).getByRole('button', { name: '保存授权' }))

    await waitFor(() => {
      expect(api.setGrants).toHaveBeenCalledWith('hello', {
        sessionsRead: true,
        sessionsWrite: true,
        sessionsFullAccess: true,
        notifications: false,
        uiSlots: false,
        mcp: true,
      })
    })
    expect(screen.queryByRole('dialog', { name: '插件授权' })).toBeNull()
  })
})

describe('PluginPanel — slot cards', () => {
  it('renders trusted slots and never leaks pending/disabled content', async () => {
    const api = makeApi()
    render(<PluginPanel api={api} />)

    expect(await screen.findByText('安全 Markdown 内容')).toBeTruthy()
    expect(screen.getByText('插件待信任，不渲染内容。')).toBeTruthy()
    expect(screen.getByText('插件已禁用，不渲染内容。')).toBeTruthy()
    expect(screen.queryByText('PENDING-SECRET')).toBeNull()

    const trustedSlot = screen.getByLabelText('插件卡片 Hello 卡片')
    expect(within(trustedSlot).getByText('hello')).toBeTruthy()
  })

  it('shows slot render failures and retries', async () => {
    const renderSlot = vi
      .fn<PluginApi['renderSlot']>()
      .mockRejectedValueOnce(new Error('gateway down'))
      .mockResolvedValueOnce(TRUSTED_CONTENT)
    const api = makeApi({
      list: vi.fn(async () => [TRUSTED]),
      slots: vi.fn(async () => [TRUSTED_SLOT]),
      renderSlot,
    })
    render(<PluginPanel api={api} />)

    expect(
      await screen.findByText('卡片渲染失败：gateway down'),
    ).toBeTruthy()

    const slot = screen.getByLabelText('插件卡片 Hello 卡片')
    fireEvent.click(within(slot).getByRole('button', { name: '重试' }))

    expect(await screen.findByText('安全 Markdown 内容')).toBeTruthy()
    expect(renderSlot).toHaveBeenCalledTimes(2)
  })

  it('surfaces slot-list failures and retries', async () => {
    const slots = vi
      .fn<PluginApi['slots']>()
      .mockRejectedValueOnce(new Error('slot backend offline'))
      .mockResolvedValueOnce([])
    const api = makeApi({ list: vi.fn(async () => [TRUSTED]), slots })
    render(<PluginPanel api={api} />)

    expect(
      await screen.findByText('插件卡片加载失败：slot backend offline'),
    ).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '重试' }))

    expect(
      await screen.findByText(/没有可渲染的卡片/),
    ).toBeTruthy()
  })
})

describe('PluginPanel — isolation', () => {
  it('renders declarative plugins without process controls', async () => {
    const api = makeApi({
      list: vi.fn(async () => [TRUSTED]),
      slots: vi.fn(async () => []),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 hello')
    expect(
      await within(card).findByText('DeclarativeInProcess'),
    ).toBeTruthy()
    expect(within(card).getByText('不适用（进程内）')).toBeTruthy()
    expect(
      within(card).queryByRole('button', { name: '启动插件 hello' }),
    ).toBeNull()
    expect(
      within(card).queryByRole('button', { name: '停止插件 hello' }),
    ).toBeNull()
  })

  it('renders executable tier, HostState, sandbox and last crash data', async () => {
    const status = executableStatus('echo', {
      state: 'ready',
      lastCrashAt: '2026-12-07T09:00:00Z',
      lastExitCode: 127,
    })
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({ status: vi.fn(async () => status) }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    expect(await within(card).findByText('ExecutableSandboxed')).toBeTruthy()
    expect(within(card).getByText(/运行中（ready）/)).toBeTruthy()
    expect(within(card).getByText('windows-appcontainer')).toBeTruthy()
    expect(within(card).getByText('127')).toBeTruthy()
    expect(within(card).getByText('最近崩溃')).toBeTruthy()
    expect(
      within(card).getByRole('button', { name: '停止插件 echo' }),
    ).toBeTruthy()
    expect(
      within(card).getByRole('button', { name: '重启插件 echo' }),
    ).toBeTruthy()
  })

  it('starts, restarts and stops the executable host', async () => {
    let current = executableStatus('echo', { state: 'stopped' })
    const status = vi.fn(async () => current)
    const start = vi.fn(async () => {
      current = executableStatus('echo', { state: 'ready' })
      return current
    })
    const stop = vi.fn(async () => {
      current = executableStatus('echo', { state: 'stopped' })
      return current
    })
    const restart = vi.fn(async () => {
      current = executableStatus('echo', { state: 'ready' })
      return current
    })
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({ status, start, stop, restart }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    fireEvent.click(
      await within(card).findByRole('button', { name: '启动插件 echo' }),
    )
    await waitFor(() => expect(start).toHaveBeenCalledWith('echo'))
    expect(await within(card).findByText(/运行中（ready）/)).toBeTruthy()
    expect(await screen.findByText('已启动 echo。')).toBeTruthy()

    fireEvent.click(
      within(card).getByRole('button', { name: '重启插件 echo' }),
    )
    await waitFor(() => expect(restart).toHaveBeenCalledWith('echo'))
    expect(
      await screen.findByText('已重启 echo；请重新确认授权仍有效。'),
    ).toBeTruthy()

    fireEvent.click(
      within(card).getByRole('button', { name: '停止插件 echo' }),
    )
    await waitFor(() => expect(stop).toHaveBeenCalledWith('echo'))
    expect(await within(card).findByText(/已停止（stopped）/)).toBeTruthy()
  })

  it('shows the crash warning and restarts with a reauthorization notice', async () => {
    const restart = vi.fn(async () =>
      executableStatus('echo', { state: 'ready' }),
    )
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({
        status: vi.fn(async () =>
          executableStatus('echo', {
            state: 'crashed',
            lastCrashAt: '2026-12-07T09:10:00Z',
            lastExitCode: 101,
          }),
        ),
        restart,
      }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    expect(
      await within(card).findByText(/重启需重新授权/),
    ).toBeTruthy()
    expect(within(card).getByText(/退出码 101/)).toBeTruthy()

    fireEvent.click(
      within(card).getByRole('button', { name: '重启插件 echo' }),
    )
    await waitFor(() => expect(restart).toHaveBeenCalledWith('echo'))
    expect(
      await screen.findByText('已重启 echo；请重新确认授权仍有效。'),
    ).toBeTruthy()
    expect(await within(card).findByText(/运行中（ready）/)).toBeTruthy()
  })

  it('calls a capability with a parsed JSON payload and shows the result', async () => {
    const call = vi.fn(async (pluginId: string, capability: string, payload: unknown) => ({
      requestId: 'req-9',
      ok: true,
      payload: { pluginId, capability, echo: payload },
      error: null,
    }))
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({
        status: vi.fn(async () => executableStatus('echo')),
        call,
      }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    const select = (await within(card).findByLabelText(
      '调用 capability echo',
    )) as HTMLSelectElement
    fireEvent.change(select, { target: { value: 'echo.ping' } })
    fireEvent.change(within(card).getByLabelText('调用 payload echo'), {
      target: { value: '{"hello":"world"}' },
    })
    fireEvent.click(
      within(card).getByRole('button', { name: '调用插件 echo' }),
    )

    await waitFor(() => {
      expect(call).toHaveBeenCalledWith('echo', 'echo.ping', {
        hello: 'world',
      })
    })
    const result = await within(card).findByLabelText('调用结果 echo')
    expect(within(result).getByText('调用成功')).toBeTruthy()
    expect(result.textContent).toContain('hello')
    expect(result.textContent).toContain('req-9')
  })

  it('keeps call failures visible and rejects invalid JSON before invoking', async () => {
    const call = vi
      .fn<PluginHostApi['call']>()
      .mockRejectedValueOnce(new Error('gateway denied'))
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({
        status: vi.fn(async () => executableStatus('echo')),
        call,
      }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    await within(card).findByLabelText('调用 capability echo')
    fireEvent.click(
      within(card).getByRole('button', { name: '调用插件 echo' }),
    )
    expect(
      await within(card).findByText('调用失败：gateway denied'),
    ).toBeTruthy()

    fireEvent.change(within(card).getByLabelText('调用 payload echo'), {
      target: { value: '{not json' },
    })
    fireEvent.click(
      within(card).getByRole('button', { name: '调用插件 echo' }),
    )
    expect(
      await within(card).findByText('payload 必须是合法 JSON。'),
    ).toBeTruthy()
    expect(call).toHaveBeenCalledTimes(1)
  })

  it('shows Unavailable when the sandbox is not available and offers no controls', async () => {
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({
        status: vi.fn(async () =>
          executableStatus('echo', { state: 'unavailable' }),
        ),
      }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    expect(await within(card).findByText('Unavailable')).toBeTruthy()
    expect(
      within(card).getByText(/沙箱不可用，未启动/),
    ).toBeTruthy()
    expect(
      within(card).queryByRole('button', { name: '启动插件 echo' }),
    ).toBeNull()
    expect(
      within(card).queryByRole('button', { name: '停止插件 echo' }),
    ).toBeNull()
    expect(
      within(card).queryByRole('button', { name: '重启插件 echo' }),
    ).toBeNull()
    expect(
      within(card).queryByLabelText('调用 capability echo'),
    ).toBeNull()
  })

  it('fails closed when an executable plugin is reported as in-process', async () => {
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({
        status: vi.fn(async () =>
          executableStatus('echo', { trustTier: 'DeclarativeInProcess' }),
        ),
      }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    expect(await within(card).findByText('Unavailable')).toBeTruthy()
    expect(
      within(card).getByText(/宿主把可执行插件报告为 DeclarativeInProcess/),
    ).toBeTruthy()
    expect(
      within(card).queryByRole('button', { name: '启动插件 echo' }),
    ).toBeNull()
  })

  it('shows a capability placeholder when the host exposes no schema', async () => {
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({
        status: vi.fn(async () =>
          executableStatus('echo', { capabilities: [] }),
        ),
      }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    expect(
      await within(card).findByText('（无 capability schema）'),
    ).toBeTruthy()
    expect(
      (
        within(card).getByLabelText(
          '调用 capability echo',
        ) as HTMLSelectElement
      ).disabled,
    ).toBe(true)
    expect(
      (
        within(card).getByRole('button', {
          name: '调用插件 echo',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(true)
  })

  it('surfaces isolation status failures and retries', async () => {
    const status = vi
      .fn<PluginHostApi['status']>()
      .mockRejectedValueOnce(new Error('host registry offline'))
      .mockResolvedValueOnce(executableStatus('echo'))
    const api = makeApi({
      list: vi.fn(async () => [EXECUTABLE]),
      slots: vi.fn(async () => []),
      host: makeHost({ status }),
    })
    render(<PluginPanel api={api} />)

    const card = await screen.findByLabelText('插件 echo')
    expect(
      await within(card).findByText(
        '隔离状态不可用：host registry offline',
      ),
    ).toBeTruthy()
    fireEvent.click(
      within(card).getByRole('button', {
        name: '重试刷新隔离状态 echo',
      }),
    )
    expect(
      await within(card).findByText('ExecutableSandboxed', undefined, {
        timeout: 2000,
      }),
    ).toBeTruthy()
    expect(status).toHaveBeenCalledTimes(2)
  })
})

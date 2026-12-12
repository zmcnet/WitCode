// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react'
import type { SessionUsage } from '../app-shell/types'
import type { ProjectedMessage, RecoveryNotice } from '../lib/projection'
import type { ApprovalRequestItem } from '../approval'
import type { PartnerApi } from '../partner/api'
import type { MemoryApi } from '../memory/api'
import type { PluginApi } from '../plugins/api'
import type { RuntimeApi } from '../runtime/api'
import { SidePanel, type SidePanelProps } from './SidePanel'

function baseProps(overrides: Partial<SidePanelProps> = {}): SidePanelProps {
  return {
    open: true,
    sessionId: 'session-abcdef',
    workspace: 'C:/work/demo',
    status: 'idle',
    rev: 3,
    gen: 2,
    createdAt: '2026-12-07T08:00:00Z',
    usage: null,
    messages: [],
    approvals: [],
    recovery: null,
    onApproval: vi.fn(),
    onResync: vi.fn(),
    ...overrides,
  }
}

const USAGE: SessionUsage = {
  inputTokens: 1536,
  cachedInputTokens: 0,
  cacheWriteInputTokens: 32,
  outputTokens: 200,
  costUsd: 0.0123,
  currency: 'USD',
  turns: 2,
  steps: 4,
}

function makeApproval(): ApprovalRequestItem {
  return {
    sessionId: 'session-abcdef',
    model: {
      itemId: 'item-1',
      correlationId: 'corr-1',
      kind: 'command',
      title: '运行测试',
      reason: '模型请求执行命令',
      riskLevel: 'medium',
      command: { argv: ['npm', 'run', 'test'], cwd: 'C:/work/demo' },
      actions: ['approve', 'deny', 'abort'],
      argsHash: 'hash-1',
    },
  }
}

const ACTIVITY_MESSAGES: ProjectedMessage[] = [
  {
    id: 'm1',
    role: 'assistant',
    content: '',
    tool_calls: [{ call_id: 'c1', name: 'read', args: { path: 'a.txt' } }],
  },
  { id: 'm2', role: 'tool', content: 'file contents', tool_call_id: 'c1' },
  {
    id: 'm3',
    role: 'assistant',
    content: '',
    tool_calls: [{ call_id: 'c2', name: 'edit', args: { path: 'src/a.ts' } }],
  },
  {
    id: 'm4',
    role: 'tool',
    content: ['@@ -1 +1 @@', '-old', '+new'].join('\n'),
    tool_call_id: 'c2',
  },
]

function makePartnerApi(): PartnerApi {
  return {
    mode: 'mock',
    list: vi.fn(async () => []),
    consult: vi.fn(async () => {
      throw new Error('unused')
    }),
    panels: vi.fn(async () => []),
  }
}

function makeMemoryApi(): MemoryApi {
  return {
    mode: 'mock',
    list: vi.fn(async () => []),
    candidates: vi.fn(async () => []),
    add: vi.fn(async () => null),
    confirm: vi.fn(async () => null),
    reject: vi.fn(async () => {}),
    forget: vi.fn(async () => {}),
    forgetScope: vi.fn(async () => 0),
    recall: vi.fn(async () => []),
    setIncognito: vi.fn(async () => {}),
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

function makeRuntimeApi(): RuntimeApi {
  return {
    mode: 'mock',
    descriptors: vi.fn(async () => [
      {
        id: 'mock-runtime',
        displayName: 'Mock Runtime',
        tags: ['mock'],
        processNames: [],
        envHint: null,
        detected: true,
        detectReason: null,
        stateSources: ['hook' as const],
        capabilities: {
          canPrompt: true,
          canApprove: false,
          canResume: false,
          canStreamTranscript: true,
        },
        hasResume: false,
        hasTranscript: true,
      },
    ]),
    sessions: vi.fn(async () => []),
    launch: vi.fn(async () => ({
      runtimeId: 'rt-mock',
      paneId: 'pane-mock',
      pid: null,
    })),
    state: vi.fn(async () => ({
      status: 'idle' as const,
      source: 'hook' as const,
      ruleId: null,
      evidence: null,
      fallback: false,
      explain: 'mock ready',
      running: true,
      exited: false,
      pinned: false,
      resumeUnavailable: false,
    })),
    output: vi.fn(async (_runtimeId: string, sinceSeq: number) => ({
      lines: [],
      nextSeq: sinceSeq,
    })),
    sendText: vi.fn(async () => ({
      outcome: 'rejected' as const,
      reason: 'mock',
    })),
    setPinned: vi.fn(async () => {}),
    resume: vi.fn(async (runtimeId: string) => ({
      runtimeId,
      paneId: 'pane-mock',
      status: 'resumed' as const,
      reason: null,
      pid: null,
    })),
    close: vi.fn(async () => {}),
  }
}

afterEach(cleanup)

describe('SidePanel — tabs and approvals', () => {
  it('renders nothing when closed', () => {
    const { container } = render(<SidePanel {...baseProps({ open: false })} />)
    expect(container.firstChild).toBeNull()
  })

  it('defaults to the approvals tab, shows the badge and forwards decisions', () => {
    const onApproval = vi.fn()
    render(
      <SidePanel {...baseProps({ approvals: [makeApproval()], onApproval })} />,
    )

    const tab = screen.getByRole('tab', { name: /审批/ })
    expect(tab.getAttribute('aria-selected')).toBe('true')
    expect(screen.getByLabelText('1 条待审批')).toBeTruthy()
    expect(screen.getByRole('heading', { name: '运行测试' })).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: /^批准/ }))
    expect(onApproval).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'hash-1',
      decision: 'approve',
    })
  })

  it('shows an empty state when there is nothing to approve', () => {
    render(<SidePanel {...baseProps()} />)
    expect(screen.getByText('暂无待审批')).toBeTruthy()
  })

  it('switches tabs with the keyboard', () => {
    render(<SidePanel {...baseProps()} />)
    const approvals = screen.getByRole('tab', { name: /审批/ })
    fireEvent.keyDown(approvals, { key: 'ArrowRight' })
    expect(
      screen.getByRole('tab', { name: /活动/ }).getAttribute('aria-selected'),
    ).toBe('true')
  })

  it('renders the seven tabs in contract order', () => {
    render(<SidePanel {...baseProps()} />)
    expect(
      screen.getAllByRole('tab').map((tab) => tab.textContent),
    ).toEqual(['审批', '活动', '伙伴', '记忆', '会话', '插件', '运行时'])
  })

  it('mounts partner and memory tabs with injected host adapters', async () => {
    const partnerApi = makePartnerApi()
    const memoryApi = makeMemoryApi()
    render(<SidePanel {...baseProps({ partnerApi, memoryApi })} />)

    fireEvent.click(screen.getByRole('tab', { name: /伙伴/ }))
    expect(await screen.findByText('宿主未配置伙伴。')).toBeTruthy()
    expect(partnerApi.list).toHaveBeenCalledTimes(1)
    expect(partnerApi.panels).toHaveBeenCalledWith('session-abcdef')

    fireEvent.click(screen.getByRole('tab', { name: /记忆/ }))
    expect(await screen.findByText('待审核候选 · 0')).toBeTruthy()
    expect(memoryApi.list).toHaveBeenCalledTimes(1)
    expect(memoryApi.candidates).toHaveBeenCalledWith('session-abcdef')
  })

  it('mounts the plugin tab with the injected host adapter', async () => {
    const pluginApi = makePluginApi()
    render(<SidePanel {...baseProps({ pluginApi })} />)

    fireEvent.click(screen.getByRole('tab', { name: /插件/ }))
    expect(await screen.findByText('已安装插件 · 0')).toBeTruthy()
    expect(pluginApi.list).toHaveBeenCalledTimes(1)
    expect(pluginApi.slots).toHaveBeenCalledTimes(1)
  })

  it('mounts the runtime tab with the injected host adapter', async () => {
    const runtimeApi = makeRuntimeApi()
    render(<SidePanel {...baseProps({ runtimeApi })} />)

    fireEvent.click(screen.getByRole('tab', { name: /运行时/ }))
    expect(await screen.findByText('可用运行时 · 1')).toBeTruthy()
    expect(runtimeApi.descriptors).toHaveBeenCalledTimes(1)
    expect(runtimeApi.sessions).toHaveBeenCalledTimes(1)
  })

  it('wraps keyboard navigation across all seven tabs', () => {
    render(<SidePanel {...baseProps()} />)
    fireEvent.keyDown(screen.getByRole('tab', { name: /审批/ }), {
      key: 'ArrowLeft',
    })
    expect(
      screen.getByRole('tab', { name: /运行时/ }).getAttribute('aria-selected'),
    ).toBe('true')
    expect(
      document.activeElement?.textContent?.startsWith('运行时'),
    ).toBe(true)
  })

  it('jumps to the first and last tab with Home / End', () => {
    render(<SidePanel {...baseProps()} />)
    fireEvent.keyDown(screen.getByRole('tab', { name: /审批/ }), {
      key: 'End',
    })
    expect(
      screen.getByRole('tab', { name: /运行时/ }).getAttribute('aria-selected'),
    ).toBe('true')

    fireEvent.keyDown(screen.getByRole('tab', { name: /运行时/ }), {
      key: 'Home',
    })
    expect(
      screen.getByRole('tab', { name: /审批/ }).getAttribute('aria-selected'),
    ).toBe('true')
  })

  it('renders icon tabs and a keyed content view for the active tab', () => {
    const { container } = render(<SidePanel {...baseProps()} />)
    expect(container.querySelectorAll('.panel-tab-icon').length).toBe(7)
    expect(
      container.querySelector('.panel-view')?.getAttribute('data-panel-view'),
    ).toBe('approvals')

    fireEvent.click(screen.getByRole('tab', { name: /活动/ }))
    expect(
      container.querySelector('.panel-view')?.getAttribute('data-panel-view'),
    ).toBe('activity')
  })

  it('keeps the surface mounted briefly for the close animation', async () => {
    const { container, rerender } = render(<SidePanel {...baseProps()} />)
    expect(container.querySelector('.side-panel')).toBeTruthy()

    rerender(<SidePanel {...baseProps({ open: false })} />)
    await waitFor(() => {
      expect(container.querySelector('.side-panel-closing')).toBeTruthy()
    })
    await waitFor(() => {
      expect(container.querySelector('.side-panel')).toBeNull()
    })
  })
})

describe('SidePanel — activity', () => {
  it('lists tool calls newest first and expands the diff', () => {
    const { container } = render(
      <SidePanel {...baseProps({ messages: ACTIVITY_MESSAGES })} />,
    )

    fireEvent.click(screen.getByRole('tab', { name: /活动/ }))

    const names = Array.from(container.querySelectorAll('.panel-activity-name')).map(
      (element) => element.textContent,
    )
    expect(names).toEqual(['edit', 'read'])

    const row = screen.getByRole('button', { name: /edit/ })
    expect(row.getAttribute('aria-expanded')).toBe('false')
    fireEvent.click(row)

    expect(row.getAttribute('aria-expanded')).toBe('true')
    expect(screen.getByText(/"path": "src\/a\.ts"/)).toBeTruthy()
    expect(container.querySelector('.chat-diff-add')).toBeTruthy()
    expect(container.querySelector('.chat-diff-remove')).toBeTruthy()
  })

  it('shows an empty state without tool calls', () => {
    render(<SidePanel {...baseProps()} />)
    fireEvent.click(screen.getByRole('tab', { name: /活动/ }))
    expect(screen.getByText('暂无工具活动')).toBeTruthy()
  })
})

describe('SidePanel — session', () => {
  it('renders workspace, id, revisions and usage', () => {
    render(
      <SidePanel
        {...baseProps({ usage: USAGE, lastSeq: 42 })}
      />,
    )

    fireEvent.click(screen.getByRole('tab', { name: /会话/ }))

    expect(screen.getByText('C:/work/demo')).toBeTruthy()
    expect(screen.getByText('session-abcdef')).toBeTruthy()
    expect(screen.getByText(/rev 3 · gen 2 · last seq 42/)).toBeTruthy()
    expect(screen.getByText('1.5k')).toBeTruthy()
    expect(screen.getByText('200')).toBeTruthy()
    expect(screen.getByText('$0.0123')).toBeTruthy()
    expect(screen.getByText('2 / 4')).toBeTruthy()
  })

  it('copies the session id to the clipboard', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })

    render(<SidePanel {...baseProps()} />)
    fireEvent.click(screen.getByRole('tab', { name: /会话/ }))
    fireEvent.click(screen.getByRole('button', { name: '复制会话 ID' }))

    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith('session-abcdef')
    })
    expect(screen.getByText('已复制')).toBeTruthy()
  })

  it('shows recovery and triggers a resync', () => {
    const onResync = vi.fn()
    const recovery: RecoveryNotice = {
      interrupted: true,
      epoch: 7,
      note: 'tool result missing',
    }

    render(<SidePanel {...baseProps({ recovery, onResync })} />)
    fireEvent.click(screen.getByRole('tab', { name: /会话/ }))

    expect(screen.getByText('上次运行中断，已恢复')).toBeTruthy()
    expect(screen.getByText(/epoch 7/)).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '重新同步投影' }))
    expect(onResync).toHaveBeenCalledTimes(1)
  })

  it('renders placeholders without a session or usage', () => {
    render(
      <SidePanel
        {...baseProps({
          sessionId: null,
          workspace: null,
          createdAt: null,
          usage: null,
        })}
      />,
    )
    fireEvent.click(screen.getByRole('tab', { name: /会话/ }))

    expect(screen.getByText('暂无用量数据。')).toBeTruthy()
    expect(
      (screen.getByRole('button', { name: '复制会话 ID' }) as HTMLButtonElement)
        .disabled,
    ).toBe(true)
  })
})

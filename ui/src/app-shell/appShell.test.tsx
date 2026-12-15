// @vitest-environment jsdom
/**
 * H2 integration: the real App shell driven by the browser mock transport.
 *
 * The transport factory and the approval event channel are mocked so the test
 * exercises the actual manager/shell wiring without a Tauri runtime:
 * new session -> send -> approval card -> switch session -> settings overlay.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import App from '../App'
import { createMockTransport } from '../lib/mockTransport'
import type { ProjectionTransport } from '../lib/transport'

const mockState = vi.hoisted(() => ({
  transport: null as unknown,
  approvalHandler: null as ((payload: unknown) => void) | null,
}))

vi.mock('../lib/tauri', () => ({
  hasTauriRuntime: () => false,
  createProjectionTransport: () => mockState.transport as ProjectionTransport,
}))

vi.mock('../lib/hostCommands', () => ({
  APPROVAL_REQUESTED_EVENT: 'witcode://approval-requested',
  listenApprovalRequests: async (handler: (payload: unknown) => void) => {
    mockState.approvalHandler = handler
    return () => {
      if (mockState.approvalHandler === handler) mockState.approvalHandler = null
    }
  },
  answerApproval: async () => {},
}))

const APPROVAL_PAYLOAD = {
  correlation_id: 'corr-app-shell-1',
  kind: 'command',
  title: '执行只读命令',
  reason: '集成测试审批',
  risk_level: 'medium',
  actions: ['approve', 'deny'],
  command: { argv: ['git', 'status'], cwd: '/repo' },
}

function activeChatSessionId(): string | null {
  return (
    document.querySelector('.chat-view')?.getAttribute('data-session-id') ?? null
  )
}

beforeEach(() => {
  cleanup()
  window.localStorage.clear()
  delete document.documentElement.dataset.theme
  mockState.approvalHandler = null
  // Approval subscription is gated on the transport mode, so the mock
  // transport is exposed as `tauri` while still running in-process.
  mockState.transport = {
    ...createMockTransport({ echoDelayMs: 5 }),
    mode: 'tauri',
  }
})

afterEach(() => {
  cleanup()
  window.localStorage.clear()
  delete document.documentElement.dataset.theme
})

describe('createMockTransport stream channel', () => {
  it('emits contract deltas and a completed end event before the echo message', async () => {
    const transport = createMockTransport({
      echoDelayMs: 200,
      streamIntervalMs: 4,
    })
    const snapshot = (await transport.open('mock-session')) as {
      state: { session_id: string }
    }
    const sessionId = snapshot.state.session_id
    const subscribe = transport.subscribeStream
    if (subscribe === undefined) {
      throw new Error('mock transport is missing subscribeStream')
    }
    const deltas: Array<Record<string, unknown>> = []
    const ends: Array<Record<string, unknown>> = []
    const detach = await subscribe(
      (payload) => deltas.push(payload as Record<string, unknown>),
      (payload) => ends.push(payload as Record<string, unknown>),
    )

    await transport.submitIntent(sessionId, {
      type: 'send_message',
      text: '流式演示',
    })
    await waitFor(() => {
      expect(ends).toHaveLength(1)
    })

    expect(deltas.length).toBeGreaterThan(1)
    for (const delta of deltas) {
      expect(delta['sessionId']).toBe(sessionId)
      expect(typeof delta['turnId']).toBe('string')
      expect(delta['step']).toBe(1)
      expect(typeof delta['textDelta']).toBe('string')
    }
    expect(deltas.map((delta) => delta['textDelta']).join('')).toContain(
      'Mock 回复',
    )
    expect(ends[0]).toMatchObject({
      sessionId,
      turnId: deltas[0]?.['turnId'],
      reason: 'completed',
    })
    detach()
  })
})

describe('AppShell integration (mock transport)', () => {
  it('creates a session, sends, shows approval, switches, and toggles settings', async () => {
    render(<App />)

    // Boot opens the seeded mock session.
    const composer = await screen.findByLabelText('消息输入')
    await waitFor(() => {
      expect(activeChatSessionId()).toBe('mock-session')
      expect((composer as HTMLTextAreaElement).disabled).toBe(false)
    })

    // Single full-width header: the old WindowChrome row is gone, the TopBar
    // is the drag region and mock/web hides the window buttons.
    const topbar = document.querySelector('.topbar')
    expect(topbar?.hasAttribute('data-tauri-drag-region')).toBe(true)
    expect(document.querySelector('.window-chrome')).toBeNull()
    expect(screen.queryByLabelText('最小化')).toBeNull()
    expect(screen.queryByLabelText('最大化')).toBeNull()
    expect(screen.queryByLabelText('关闭')).toBeNull()

    // History arrows render disabled until the shell owns a navigation stack.
    expect((screen.getByLabelText('返回') as HTMLButtonElement).disabled).toBe(true)
    expect((screen.getByLabelText('前进') as HTMLButtonElement).disabled).toBe(true)

    // Three-pane layout contract: expanded rail, closed panel, overlay scrim
    // state driven by the shell.
    const body = document.querySelector('.app-shell-body')
    expect(body?.getAttribute('data-sidebar')).toBe('expanded')
    expect(body?.getAttribute('data-panel')).toBe('closed')
    expect(body?.getAttribute('data-scrim')).toBe('visible')
    expect(document.querySelector('.app-shell-panel-slot')).toBeTruthy()
    expect(document.querySelector('.sidebar')?.getAttribute('data-collapsed')).toBe(
      'false',
    )

    // New session.
    fireEvent.click(
      screen.getAllByRole('button', { name: '新建会话' })[0] as HTMLElement,
    )
    await waitFor(() => {
      expect(activeChatSessionId()).toBe('mock-session-2')
    })
    await waitFor(() => {
      expect(
        (screen.getByLabelText('消息输入') as HTMLTextAreaElement).disabled,
      ).toBe(false)
    })

    // Send: the mock echoes an assistant message and settles the turn.
    fireEvent.change(screen.getByLabelText('消息输入'), {
      target: { value: '集成测试消息' },
    })
    fireEvent.click(screen.getByRole('button', { name: '发送消息' }))
    const log = screen.getByRole('log', { name: '会话消息' })
    await waitFor(() => {
      expect(log.textContent).toContain('集成测试消息')
    })
    await waitFor(() => {
      expect(log.textContent).toContain('Mock 回复')
    })
    expect(
      await screen.findByRole('button', { name: /^集成测试消息/ }),
    ).toBeTruthy()

    // Live approval on the independent host channel.
    await waitFor(() => {
      expect(mockState.approvalHandler).not.toBeNull()
    })
    act(() => {
      mockState.approvalHandler?.(APPROVAL_PAYLOAD)
    })
    expect(await screen.findByText('待审批')).toBeTruthy()
    expect(await screen.findByText('执行只读命令')).toBeTruthy()

    // Switch back to the seeded session: approvals are scoped to one session.
    fireEvent.click(screen.getByRole('button', { name: /^新会话/ }))
    await waitFor(() => {
      expect(activeChatSessionId()).toBe('mock-session')
    })
    await waitFor(() => {
      expect(screen.queryByText('执行只读命令')).toBeNull()
    })

    // Settings overlay opens from the shell, closes with Escape.
    fireEvent.click(
      screen.getAllByRole('button', { name: '设置' })[0] as HTMLElement,
    )
    expect(await screen.findByRole('dialog')).toBeTruthy()
    expect(
      screen.getByRole('heading', { name: '常规' }),
    ).toBeTruthy()
    fireEvent.keyDown(document, { key: 'Escape' })
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull()
    })

    // Reopen and close with the explicit button.
    fireEvent.click(
      screen.getAllByRole('button', { name: '设置' })[0] as HTMLElement,
    )
    fireEvent.click(
      await screen.findByRole('button', { name: '关闭设置' }),
    )
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull()
    })
  })
})

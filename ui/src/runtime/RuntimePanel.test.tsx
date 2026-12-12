// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react'
import { RuntimePanel } from './RuntimePanel'
import type { RuntimeApi, RuntimeLaunchInput } from './api'
import type {
  RuntimeDescriptorEntry,
  RuntimeSessionView,
  RuntimeStateView,
  RuntimeTranscriptLine,
} from './types'

const DESCRIPTOR: RuntimeDescriptorEntry = {
  id: 'claude-code',
  displayName: 'Claude Code',
  tags: ['agent', 'cli'],
  processNames: ['claude', 'claude.exe'],
  envHint: 'CLAUDE_CODE_ENTRYPOINT',
  detected: true,
  detectReason: '检测到 claude 进程',
  stateSources: ['hook', 'osc', 'screen', 'process'],
  capabilities: {
    canPrompt: true,
    canApprove: false,
    canResume: true,
    canStreamTranscript: true,
  },
  hasResume: true,
  hasTranscript: true,
}

const CODEX: RuntimeDescriptorEntry = {
  ...DESCRIPTOR,
  id: 'codex',
  displayName: 'Codex CLI',
  tags: ['openai'],
  processNames: ['codex.exe'],
  envHint: null,
  detected: false,
  detectReason: '未发现 codex 进程',
  stateSources: ['osc', 'screen', 'process'],
}

const STATE_IDLE: RuntimeStateView = {
  status: 'idle',
  source: 'hook',
  ruleId: 'session-ready',
  evidence: '提示符已返回',
  fallback: false,
  explain: 'hook · session-ready · 提示符已返回。',
  running: true,
  exited: false,
  pinned: false,
  resumeUnavailable: false,
}

const STATE_WORKING: RuntimeStateView = {
  status: 'working',
  source: 'screen',
  ruleId: 'prompt-visible',
  evidence: '匹配到流式提示行',
  fallback: false,
  explain: 'screen · prompt-visible · 匹配到流式提示行。',
  running: true,
  exited: false,
  pinned: false,
  resumeUnavailable: false,
}

function line(
  seq: number,
  text: string,
  stream: RuntimeTranscriptLine['stream'] = 'stdout',
): RuntimeTranscriptLine {
  return { seq, text, stream, at: null }
}

function makeApi(overrides: Partial<RuntimeApi> = {}): RuntimeApi {
  const base: RuntimeApi = {
    mode: 'mock',
    descriptors: vi.fn(async () => [DESCRIPTOR, CODEX]),
    sessions: vi.fn(async () => []),
    launch: vi.fn(
      async (input: RuntimeLaunchInput) => ({
        runtimeId: 'rt-1',
        paneId: input.paneId,
        pid: 101,
      }),
    ),
    state: vi.fn(async () => STATE_IDLE),
    output: vi.fn(async (_runtimeId: string, sinceSeq: number) => ({
      lines: [],
      nextSeq: sinceSeq,
    })),
    sendText: vi.fn(async () => ({
      outcome: 'rejected' as const,
      reason: '未获批准',
    })),
    setPinned: vi.fn(async () => {}),
    resume: vi.fn(async (runtimeId: string) => ({
      runtimeId,
      paneId: 'pane-old',
      status: 'resumed' as const,
      reason: null,
      pid: null,
    })),
    close: vi.fn(async () => {}),
  }
  return { ...base, ...overrides }
}

function session(overrides: Partial<RuntimeSessionView> = {}): RuntimeSessionView {
  return {
    runtimeId: 'rt-old',
    paneId: 'pane-old',
    descriptorId: 'claude-code',
    displayName: 'Claude Code',
    status: 'unknown',
    source: null,
    ruleId: null,
    evidence: null,
    fallback: false,
    explain: '尚无状态信号。',
    pinned: false,
    running: false,
    resumeAvailable: false,
    resumeUnavailable: false,
    resumeReason: null,
    cwd: 'C:/work/demo',
    startedAt: '2026-12-07T08:00:00Z',
    pid: null,
    ...overrides,
  }
}

function renderPanel(api: RuntimeApi, workspace: string | null = null) {
  return render(
    <RuntimePanel workspace={workspace} api={api} pollIntervalMs={0} />,
  )
}

async function launchClaude(api: RuntimeApi, workspace: string | null = null) {
  renderPanel(api, workspace)
  fireEvent.click(await screen.findByRole('button', { name: '启动 Claude Code' }))
  await waitFor(() => {
    expect(api.launch).toHaveBeenCalledTimes(1)
  })
  return screen.findByLabelText('外部运行时 Claude Code')
}

afterEach(cleanup)

describe('RuntimePanel — descriptors and launch', () => {
  it('lists detect state/tags and launches without workspace or provider', async () => {
    const api = makeApi({
      state: vi.fn(async () => STATE_WORKING),
      output: vi.fn(async () => ({
        lines: [line(1, 'hello from claude', 'system'), line(2, 'prompt>')],
        nextSeq: 2,
      })),
    })

    renderPanel(api)

    expect(await screen.findByText('Claude Code')).toBeTruthy()
    expect(screen.getByText('Codex CLI')).toBeTruthy()
    expect(screen.getByText('已检测')).toBeTruthy()
    expect(screen.getByText('未检测')).toBeTruthy()
    expect(screen.getAllByText('agent').length).toBeGreaterThan(0)
    expect(screen.getByText(/env: CLAUDE_CODE_ENTRYPOINT/)).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '启动 Claude Code' }))

    await waitFor(() => {
      expect(api.launch).toHaveBeenCalledWith(
        expect.objectContaining({
          descriptorId: 'claude-code',
          workspace: null,
        }),
      )
    })
    const launchArg = vi.mocked(api.launch).mock.calls[0]?.[0]
    expect(launchArg?.paneId).toContain('runtime-pane-claude-code')

    expect(await screen.findByLabelText('外部运行时 Claude Code')).toBeTruthy()
    expect(await screen.findByText('工作中')).toBeTruthy()
    expect(await screen.findByText('hello from claude')).toBeTruthy()
    expect(screen.getByText(/screen · prompt-visible/)).toBeTruthy()
    const badge = screen.getByLabelText(/状态：工作中/)
    expect(badge.getAttribute('title')).toContain('screen · prompt-visible')
    expect(screen.getByText(/seq 2/)).toBeTruthy()
  })

  it('shows blocked with rule id and explain, and supports auto-scroll pause', async () => {
    const blocked: RuntimeStateView = {
      status: 'blocked',
      source: 'screen',
      ruleId: 'visible-approval',
      evidence: 'approval box on screen',
      fallback: false,
      explain: 'screen · visible-approval · approval box on screen',
      running: true,
      exited: false,
      pinned: false,
      resumeUnavailable: false,
    }
    const api = makeApi({ state: vi.fn(async () => blocked) })
    await launchClaude(api)

    expect(await screen.findByText('阻塞')).toBeTruthy()
    expect(screen.getByText(/screen · visible-approval/)).toBeTruthy()
    expect(screen.getByLabelText(/状态：阻塞/).getAttribute('title')).toContain(
      'approval box on screen',
    )

    const toggle = screen.getByRole('button', { name: '自动滚动' })
    expect(toggle.getAttribute('aria-pressed')).toBe('true')
    fireEvent.click(toggle)
    expect(toggle.getAttribute('aria-pressed')).toBe('false')
    expect(toggle.textContent).toContain('关')
  })

  it('shows an empty state and retries descriptor detection', async () => {
    const descriptors = vi
      .fn<() => Promise<RuntimeDescriptorEntry[]>>()
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([DESCRIPTOR])
    const api = makeApi({ descriptors })

    renderPanel(api)

    expect(await screen.findByText('未找到外部运行时描述符。')).toBeTruthy()
    expect(screen.getByText('尚未启动外部运行时。')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '重新检测' }))
    expect(await screen.findByText('Claude Code')).toBeTruthy()
    expect(descriptors).toHaveBeenCalledTimes(2)
  })

  it('keeps a retry path when descriptors fail to load', async () => {
    const descriptors = vi
      .fn<() => Promise<RuntimeDescriptorEntry[]>>()
      .mockRejectedValueOnce(new Error('host not ready'))
      .mockResolvedValueOnce([DESCRIPTOR])
    const api = makeApi({ descriptors })

    renderPanel(api)

    expect(await screen.findByText(/读取描述符失败/)).toBeTruthy()
    expect(screen.getByText(/host not ready/)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '重试列表' }))
    expect(await screen.findByText('Claude Code')).toBeTruthy()
  })
})

describe('RuntimePanel — transcript', () => {
  it('pulls output incrementally with since_seq and deduplicates lines', async () => {
    const output = vi
      .fn<(runtimeId: string, sinceSeq: number) => Promise<{
        lines: RuntimeTranscriptLine[]
        nextSeq: number
      }>>()
      .mockResolvedValueOnce({
        lines: [line(1, 'one'), line(2, 'two')],
        nextSeq: 2,
      })
      .mockResolvedValueOnce({
        lines: [line(2, 'two'), line(3, 'three')],
        nextSeq: 3,
      })
      .mockResolvedValue({
        lines: [line(3, 'three')],
        nextSeq: 3,
      })
    const api = makeApi({ output })
    await launchClaude(api)

    expect(await screen.findByText('one')).toBeTruthy()
    expect(screen.getByText('two')).toBeTruthy()

    fireEvent.click(
      screen.getByRole('button', { name: '刷新 Claude Code 输出' }),
    )
    await waitFor(() => {
      expect(output).toHaveBeenCalledTimes(2)
    })
    expect(output.mock.calls[1]).toEqual(['rt-1', 2])
    expect(await screen.findByText('three')).toBeTruthy()
    expect(screen.getAllByText('three')).toHaveLength(1)

    fireEvent.click(
      screen.getByRole('button', { name: '刷新 Claude Code 输出' }),
    )
    await waitFor(() => {
      expect(output).toHaveBeenCalledTimes(3)
    })
    expect(output.mock.calls[2]).toEqual(['rt-1', 3])
    expect(screen.getAllByText('three')).toHaveLength(1)
    expect(screen.getByText(/seq 3/)).toBeTruthy()
  })
})

describe('RuntimePanel — state provenance', () => {
  it('labels hook state with an uppercase colored source badge', async () => {
    const api = makeApi({ state: vi.fn(async () => STATE_IDLE) })
    await launchClaude(api)

    const source = await screen.findByText(/Hook · session-ready/)
    expect(source.className).toContain('runtime-status-source-hook')
    expect(screen.getByLabelText(/状态：空闲/).getAttribute('aria-label')).toContain(
      '来源 Hook',
    )
  })

  it('labels OSC-sourced sessions and keeps screen/process muted', async () => {
    const osc = session({
      paneId: 'pane-osc',
      status: 'working',
      source: 'osc',
      ruleId: 'osc-working',
      running: false,
    })
    const screenSession = session({
      paneId: 'pane-screen',
      status: 'blocked',
      source: 'screen',
      ruleId: 'visible-approval',
      running: false,
    })
    const api = makeApi({
      sessions: vi.fn(async () => [osc, screenSession]),
    })
    renderPanel(api)

    const oscBadge = await screen.findByText(/OSC · osc-working/)
    expect(oscBadge.className).toContain('runtime-status-source-osc')

    const screenBadge = screen.getByText(/screen · visible-approval/)
    expect(screenBadge.className).not.toContain(
      'runtime-status-source-osc',
    )
    expect(screenBadge.className).toContain('runtime-status-source-screen')
  })
})

describe('RuntimePanel — approval-gated send', () => {
  it('never sends on typing and reports a rejected approval', async () => {
    const api = makeApi({
      sendText: vi.fn(async () => ({
        outcome: 'rejected' as const,
        reason: '审批规则拒绝',
      })),
    })
    await launchClaude(api)

    const input = (await screen.findByLabelText(
      '发送文本',
    )) as HTMLInputElement
    fireEvent.change(input, { target: { value: 'continue please' } })
    expect(api.sendText).not.toHaveBeenCalled()
    expect(screen.getByText('需审批')).toBeTruthy()

    fireEvent.click(
      screen.getByRole('button', { name: '发送文本到 Claude Code' }),
    )

    await waitFor(() => {
      expect(api.sendText).toHaveBeenCalledWith('rt-1', 'continue please')
    })
    expect(await screen.findByText('审批拒绝，未发送')).toBeTruthy()
    expect(screen.getByText('审批规则拒绝')).toBeTruthy()
    expect(input.value).toBe('continue please')
  })

  it('clears the composer after an approved send and refreshes output', async () => {
    const output = vi.fn(async () => ({
      lines: [line(1, 'sent output')],
      nextSeq: 1,
    }))
    const api = makeApi({
      output,
      sendText: vi.fn(async () => ({
        outcome: 'approved' as const,
        reason: null,
      })),
    })
    await launchClaude(api)

    const input = (await screen.findByLabelText(
      '发送文本',
    )) as HTMLInputElement
    fireEvent.change(input, { target: { value: 'go' } })
    fireEvent.click(
      screen.getByRole('button', { name: '发送文本到 Claude Code' }),
    )

    expect(await screen.findByText('审批通过，已发送')).toBeTruthy()
    expect(input.value).toBe('')
    expect(await screen.findByText('sent output')).toBeTruthy()
  })

  it('surfaces transport failures as send errors', async () => {
    const api = makeApi({
      sendText: vi.fn(async () => {
        throw new Error('审批服务不可用')
      }),
    })
    await launchClaude(api)

    const input = await screen.findByLabelText('发送文本')
    fireEvent.change(input, { target: { value: 'hello' } })
    fireEvent.click(
      screen.getByRole('button', { name: '发送文本到 Claude Code' }),
    )

    expect(await screen.findByText('发送失败')).toBeTruthy()
    expect(screen.getByText(/审批服务不可用/)).toBeTruthy()
  })
})

describe('RuntimePanel — resume, pin and close', () => {
  it('applies running/pinned/resume flags from runtime_state', async () => {
    const api = makeApi({
      state: vi.fn(async () => ({
        ...STATE_IDLE,
        status: 'unknown' as const,
        explain: '无活动 pane；上次状态 unknown',
        running: false,
        exited: true,
        pinned: true,
        resumeUnavailable: true,
      })),
    })
    await launchClaude(api)

    expect(await screen.findByText('无法恢复会话')).toBeTruthy()
    expect(
      screen.getByText('宿主报告会话引用不可用（resume_unavailable）。'),
    ).toBeTruthy()
    expect(
      screen
        .getByRole('button', { name: '固定 Claude Code' })
        .getAttribute('aria-pressed'),
    ).toBe('true')
    expect(
      (screen.getByLabelText('发送文本') as HTMLInputElement).disabled,
    ).toBe(true)
  })

  it('keeps a resume-unavailable pane and shows the reason', async () => {
    const api = makeApi({
      sessions: vi.fn(async () => [
        session({
          resumeUnavailable: true,
          resumeReason: 'native session ref 已失效',
        }),
      ]),
    })

    renderPanel(api)

    expect(await screen.findByLabelText('外部运行时 Claude Code')).toBeTruthy()
    expect(screen.getByText('无法恢复会话')).toBeTruthy()
    expect(screen.getByText('native session ref 已失效')).toBeTruthy()
    expect(screen.getByText(/pane 会保留/)).toBeTruthy()
    const resumeButton = screen.getByRole('button', {
      name: '恢复会话',
    }) as HTMLButtonElement
    expect(resumeButton.disabled).toBe(true)
    expect(resumeButton.getAttribute('title')).toBe('native session ref 已失效')
  })

  it('resumes an available pane and hydrates the new runtime', async () => {
    const api = makeApi({
      sessions: vi.fn(async () => [
        session({ resumeAvailable: true, resumeUnavailable: false }),
      ]),
      state: vi.fn(async () => STATE_IDLE),
      output: vi.fn(async () => ({
        lines: [line(1, 'resumed output')],
        nextSeq: 1,
      })),
    })

    renderPanel(api)
    fireEvent.click(
      await screen.findByRole('button', { name: '恢复会话' }),
    )

    await waitFor(() => {
      expect(api.resume).toHaveBeenCalledWith('rt-old')
    })
    expect(
      await screen.findByText('已恢复 Claude Code（pane pane-old）。'),
    ).toBeTruthy()
    expect(await screen.findByText('resumed output')).toBeTruthy()
    expect(api.state).toHaveBeenCalledWith('rt-old')
    expect(screen.getByLabelText('外部运行时 Claude Code')).toBeTruthy()
  })

  it('pins and unpins through the host', async () => {
    const api = makeApi()
    await launchClaude(api)

    const pin = screen.getByRole('button', { name: '固定 Claude Code' })
    expect(pin.getAttribute('aria-pressed')).toBe('false')
    fireEvent.click(pin)
    await waitFor(() => {
      expect(api.setPinned).toHaveBeenCalledWith('rt-1', true)
    })
    expect(pin.getAttribute('aria-pressed')).toBe('true')
    expect(screen.getByText('pinned')).toBeTruthy()

    fireEvent.click(pin)
    await waitFor(() => {
      expect(api.setPinned).toHaveBeenLastCalledWith('rt-1', false)
    })
    expect(pin.getAttribute('aria-pressed')).toBe('false')
  })

  it('closes the runtime and removes the pane', async () => {
    const api = makeApi()
    await launchClaude(api)
    fireEvent.click(
      screen.getByRole('button', { name: '关闭 Claude Code' }),
    )

    await waitFor(() => {
      expect(api.close).toHaveBeenCalledWith('rt-1', true)
    })
    await waitFor(() => {
      expect(screen.queryByLabelText('外部运行时 Claude Code')).toBeNull()
    })
    expect(await screen.findByText('已关闭 Claude Code。')).toBeTruthy()
  })
})

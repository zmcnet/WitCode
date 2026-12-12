// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { ApprovalCard } from './ApprovalCard'
import type {
  ApprovalAction,
  ApprovalCardModel,
  ApprovalScope,
} from './types'

const ALL_ACTIONS: ApprovalAction[] = [
  'approve',
  'deny',
  'abort',
  'approve_for_session',
]

function makeModel(overrides: Partial<ApprovalCardModel> = {}): ApprovalCardModel {
  return {
    itemId: 'item-1',
    correlationId: 'corr-1',
    kind: 'command',
    title: '运行测试',
    reason: '模型请求执行终端命令',
    riskLevel: 'medium',
    actions: [...ALL_ACTIONS],
    argsHash: 'args-hash-1',
    ...overrides,
  }
}

afterEach(cleanup)

describe('ApprovalCard — subject rendering', () => {
  it('renders a command card with argv, cwd and the offered actions', () => {
    render(
      <ApprovalCard
        model={makeModel({
          command: { argv: ['npm', 'run', 'test'], cwd: 'C:/work/demo' },
        })}
        onDecision={vi.fn()}
      />,
    )

    expect(
      screen.getByRole('heading', { level: 3, name: '运行测试' }),
    ).toBeTruthy()
    expect(
      screen.getByText('命令', { selector: '.approval-kind-badge' }),
    ).toBeTruthy()
    expect(screen.getByText('风险 中')).toBeTruthy()
    expect(screen.getByText('npm run test')).toBeTruthy()
    expect(screen.getByText('C:/work/demo')).toBeTruthy()

    expect(screen.getByRole('button', { name: /^批准/ })).toBeTruthy()
    expect(screen.getByRole('button', { name: /^本会话批准/ })).toBeTruthy()
    expect(screen.getByRole('button', { name: /^拒绝/ })).toBeTruthy()
    expect(screen.getByRole('button', { name: /^中止/ })).toBeTruthy()
  })

  it('renders an edit card with path, diff and the unmodified-file note on deny', () => {
    const model = makeModel({
      kind: 'edit',
      title: '编辑配置文件',
      riskLevel: 'high',
      edit: {
        path: 'src/config.ts',
        diff: [
          '--- a/src/config.ts',
          '+++ b/src/config.ts',
          '@@ -1,2 +1,2 @@',
          ' const a = 1',
          '-const b = 2',
          '+const b = 3',
          '',
        ].join('\n'),
      },
    })

    const { container } = render(
      <ApprovalCard model={model} onDecision={vi.fn()} />,
    )

    expect(screen.getByText('风险 高')).toBeTruthy()
    expect(screen.getByText('src/config.ts')).toBeTruthy()

    const kinds = Array.from(
      container.querySelectorAll('[data-diff-kind]'),
    ).map((element) => element.getAttribute('data-diff-kind'))
    expect(kinds).toEqual(['meta', 'meta', 'hunk', 'context', 'remove', 'add'])

    fireEvent.click(screen.getByRole('button', { name: /^拒绝/ }))
    expect(screen.getByText(/文件未修改/)).toBeTruthy()
  })

  it('renders a delete card with every path and critical risk', () => {
    const model = makeModel({
      kind: 'delete',
      title: '删除日志文件',
      riskLevel: 'critical',
      delete: { paths: ['tmp/a.log', 'tmp/b.log'] },
    })

    render(<ApprovalCard model={model} onDecision={vi.fn()} />)

    expect(screen.getByText('风险 严重')).toBeTruthy()
    expect(screen.getByText('待删除文件（2）')).toBeTruthy()
    expect(screen.getByText('tmp/a.log')).toBeTruthy()
    expect(screen.getByText('tmp/b.log')).toBeTruthy()
  })

  it('renders an mcp card with server, tool and formatted args', () => {
    const model = makeModel({
      kind: 'mcp',
      title: '调用 MCP 工具',
      riskLevel: 'low',
      mcp: {
        serverId: 'filesystem',
        toolName: 'write_file',
        args: { path: '/tmp/a.txt', content: 'hi' },
      },
    })

    render(<ApprovalCard model={model} onDecision={vi.fn()} />)

    expect(screen.getByText('风险 低')).toBeTruthy()
    expect(screen.getByText('filesystem')).toBeTruthy()
    expect(screen.getByText('write_file')).toBeTruthy()
    expect(screen.getByText(/"path": "\/tmp\/a.txt"/)).toBeTruthy()
  })
})

describe('ApprovalCard — intents', () => {
  it('submits an approve intent carrying correlationId and argsHash', () => {
    const onDecision = vi.fn()
    const model = makeModel()

    render(<ApprovalCard model={model} onDecision={onDecision} />)
    fireEvent.click(screen.getByRole('button', { name: /^批准/ }))

    expect(onDecision).toHaveBeenCalledTimes(1)
    expect(onDecision).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'args-hash-1',
      decision: 'approve',
    })
  })

  it('does not change approval state locally after submitting', () => {
    const onDecision = vi.fn()
    const model = makeModel()
    const before = JSON.stringify(model)

    render(<ApprovalCard model={model} onDecision={onDecision} />)
    fireEvent.click(screen.getByRole('button', { name: /^批准/ }))

    expect(JSON.stringify(model)).toBe(before)
    expect(screen.queryByText(/已批准|已拒绝|已中止/)).toBeNull()
    const approveButton = screen.getByRole('button', {
      name: /^批准/,
    }) as HTMLButtonElement
    expect(approveButton.disabled).toBe(false)
  })

  it('submits a deny intent with the trimmed rejection reason', () => {
    const onDecision = vi.fn()

    render(<ApprovalCard model={makeModel()} onDecision={onDecision} />)
    fireEvent.click(screen.getByRole('button', { name: /^拒绝/ }))
    fireEvent.change(screen.getByLabelText(/拒绝理由/), {
      target: { value: '  这条命令会删除数据  ' },
    })
    fireEvent.click(screen.getByRole('button', { name: /Confirm deny/ }))

    expect(onDecision).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'args-hash-1',
      decision: 'deny',
      reason: '这条命令会删除数据',
    })
  })

  it('omits the reason key when the rejection reason is blank', () => {
    const onDecision = vi.fn()

    render(<ApprovalCard model={makeModel()} onDecision={onDecision} />)
    fireEvent.click(screen.getByRole('button', { name: /^拒绝/ }))
    fireEvent.change(screen.getByLabelText(/拒绝理由/), {
      target: { value: '   ' },
    })
    fireEvent.click(screen.getByRole('button', { name: /Confirm deny/ }))

    expect(onDecision).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'args-hash-1',
      decision: 'deny',
    })
  })

  it('submits an abort intent', () => {
    const onDecision = vi.fn()

    render(<ApprovalCard model={makeModel()} onDecision={onDecision} />)
    fireEvent.click(screen.getByRole('button', { name: /^中止/ }))

    expect(onDecision).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'args-hash-1',
      decision: 'abort',
    })
  })

  it('drops local panel state and binds new intents when args_hash changes', () => {
    const onDecision = vi.fn()
    const { rerender } = render(
      <ApprovalCard model={makeModel()} onDecision={onDecision} />,
    )

    fireEvent.click(screen.getByRole('button', { name: /^拒绝/ }))
    expect(screen.getByLabelText(/拒绝理由/)).toBeTruthy()

    rerender(
      <ApprovalCard
        model={makeModel({
          correlationId: 'corr-2',
          argsHash: 'args-hash-2',
        })}
        onDecision={onDecision}
      />,
    )

    expect(screen.queryByLabelText(/拒绝理由/)).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: /^批准/ }))
    expect(onDecision).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-2',
      argsHash: 'args-hash-2',
      decision: 'approve',
    })
  })

  it('only renders actions offered by the core', () => {
    const model = makeModel({ actions: ['deny'] })

    render(<ApprovalCard model={model} onDecision={vi.fn()} />)

    expect(screen.getByRole('button', { name: /^拒绝/ })).toBeTruthy()
    expect(screen.queryByRole('button', { name: /^批准/ })).toBeNull()
    expect(screen.queryByRole('button', { name: /^本会话批准/ })).toBeNull()
    expect(screen.queryByRole('button', { name: /^中止/ })).toBeNull()
  })

  it('disables every action while the host is settling an intent', () => {
    render(
      <ApprovalCard model={makeModel()} onDecision={vi.fn()} pending />,
    )

    const buttons = screen.getAllByRole('button')
    expect(buttons.length).toBe(4)
    for (const button of buttons) {
      expect((button as HTMLButtonElement).disabled).toBe(true)
    }
  })
})

describe('ApprovalCard — session scope', () => {
  function openSessionPanel() {
    fireEvent.click(screen.getByRole('button', { name: /^本会话批准/ }))
  }

  it('defaults to session scope and submits it without extra confirmation', () => {
    const onDecision = vi.fn()

    render(<ApprovalCard model={makeModel()} onDecision={onDecision} />)
    openSessionPanel()

    expect(
      screen.getByRole('group', { name: '会话批准确认' }),
    ).toBeTruthy()
    const sessionRadio = screen.getByRole('radio', {
      name: /^会话/,
    }) as HTMLInputElement
    expect(sessionRadio.checked).toBe(true)
    expect(screen.queryByRole('checkbox')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: /^确认批准/ }))

    expect(onDecision).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'args-hash-1',
      decision: 'approve_for_session',
      scope: 'session',
    })
  })

  it('requires a second confirmation before a workspace scope can be granted', () => {
    const onDecision = vi.fn()

    render(<ApprovalCard model={makeModel()} onDecision={onDecision} />)
    openSessionPanel()
    fireEvent.click(screen.getByRole('radio', { name: /^工作区/ }))

    const confirmButton = screen.getByRole('button', {
      name: /^确认批准/,
    }) as HTMLButtonElement
    expect(confirmButton.disabled).toBe(true)

    fireEvent.click(screen.getByRole('checkbox'))
    expect(confirmButton.disabled).toBe(false)

    fireEvent.click(confirmButton)
    expect(onDecision).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'args-hash-1',
      decision: 'approve_for_session',
      scope: 'workspace',
    })
  })

  it('resets the second confirmation when switching to another persistent scope', () => {
    render(<ApprovalCard model={makeModel()} onDecision={vi.fn()} />)
    openSessionPanel()

    fireEvent.click(screen.getByRole('radio', { name: /^工作区/ }))
    fireEvent.click(screen.getByRole('checkbox'))
    expect((screen.getByRole('checkbox') as HTMLInputElement).checked).toBe(true)

    fireEvent.click(screen.getByRole('radio', { name: /^用户/ }))
    expect((screen.getByRole('checkbox') as HTMLInputElement).checked).toBe(
      false,
    )
    const confirmButton = screen.getByRole('button', {
      name: /^确认批准/,
    }) as HTMLButtonElement
    expect(confirmButton.disabled).toBe(true)
  })

  it('keeps the scope payload for the user scope after confirmation', () => {
    const onDecision = vi.fn()

    render(<ApprovalCard model={makeModel()} onDecision={onDecision} />)
    openSessionPanel()
    fireEvent.click(screen.getByRole('radio', { name: /^用户/ }))
    fireEvent.click(screen.getByRole('checkbox'))
    fireEvent.click(screen.getByRole('button', { name: /^确认批准/ }))

    const intent = onDecision.mock.calls[0]?.[0] as {
      scope?: ApprovalScope
      decision?: string
    }
    expect(intent.decision).toBe('approve_for_session')
    expect(intent.scope).toBe('user')
  })
})

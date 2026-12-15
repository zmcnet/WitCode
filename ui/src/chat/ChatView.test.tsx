// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import type { ProjectedMessage } from '../lib/projection'
import type { ApprovalRequestItem } from '../approval'
import { ChatView } from './ChatView'

function baseProps(overrides: Partial<Parameters<typeof ChatView>[0]> = {}) {
  return {
    sessionId: 's1',
    messages: [] as ProjectedMessage[],
    status: 'idle' as const,
    running: false,
    approvals: [] as ApprovalRequestItem[],
    composerMeta: {
      providerLabel: 'mock',
      modelLabel: 'mock-model',
      approvalLabel: '写入需审批',
    },
    canSend: true,
    onSend: vi.fn(),
    onCancel: vi.fn(),
    onApproval: vi.fn(),
    streaming: null,
    ...overrides,
  }
}

function makeApproval(): ApprovalRequestItem {
  return {
    sessionId: 's1',
    model: {
      itemId: 'item-1',
      correlationId: 'corr-1',
      kind: 'command',
      title: '运行测试',
      reason: '模型请求执行命令',
      riskLevel: 'medium',
      command: { argv: ['npm', 'run', 'test'], cwd: 'C:/demo' },
      actions: ['approve', 'deny', 'abort'],
      argsHash: 'hash-1',
    },
  }
}

afterEach(cleanup)

describe('ChatView — timeline and message rendering', () => {
  it('renders user bubbles, assistant prose, lists and fenced code without HTML injection', () => {
    const malicious = '<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>'
    const messages: ProjectedMessage[] = [
      { id: 'm1', role: 'user', content: '看一下这个仓库' },
      {
        id: 'm2',
        role: 'assistant',
        content: [
          '使用 `npm test` 运行。',
          '',
          '- 第一项',
          '- 第二项',
          '',
          '> 一段引用内容',
          '',
          '```ts',
          'const a = 1',
          '```',
          '',
          malicious,
        ].join('\n'),
      },
    ]

    const { container } = render(<ChatView {...baseProps({ messages })} />)

    expect(screen.getByText('看一下这个仓库')).toBeTruthy()
    expect(container.querySelector('.chat-user-bubble')).toBeTruthy()
    expect(screen.getByText('第一项')).toBeTruthy()
    expect(screen.getByText('第二项')).toBeTruthy()
    expect(screen.getByText('npm test', { selector: 'code' })).toBeTruthy()
    expect(container.querySelector('.chat-prose-quote')?.textContent).toBe('一段引用内容')

    const codeBlock = container.querySelector('pre[aria-label="ts 代码块"]')
    expect(codeBlock?.textContent).toContain('const a = 1')

    expect(container.querySelector('script')).toBeNull()
    expect(container.querySelector('img')).toBeNull()
    expect(container.textContent).toContain('<script>alert(1)</script>')
  })

  it('groups messages into turns: right aligned user bubble and bubble-less assistant text', () => {
    const messages: ProjectedMessage[] = [
      { id: 'u1', role: 'user', content: '第一轮' },
      { id: 'a1', role: 'assistant', content: '第一轮回答' },
      { id: 'u2', role: 'user', content: '第二轮' },
      { id: 'a2', role: 'assistant', content: '第二轮回答' },
    ]

    const { container } = render(<ChatView {...baseProps({ messages })} />)

    const turns = container.querySelectorAll('.chat-turn')
    expect(turns).toHaveLength(2)
    expect(turns[0]?.getAttribute('data-turn-index')).toBe('1')
    expect(turns[1]?.getAttribute('data-turn-index')).toBe('2')

    const bubbles = container.querySelectorAll('.chat-user-bubble')
    expect(bubbles).toHaveLength(2)
    expect(bubbles[0]?.textContent).toBe('第一轮')
    expect(container.querySelector('.chat-user-bubble .chat-prose')).toBeNull()
    expect(container.querySelectorAll('.chat-message-assistant')).toHaveLength(2)
  })
})

describe('ChatView — tool cards and summary', () => {
  it('pairs a tool result with its assistant call and colours unified diffs', () => {
    const messages: ProjectedMessage[] = [
      {
        id: 'm1',
        role: 'assistant',
        content: '修改文件',
        tool_calls: [
          { call_id: 'c1', name: 'edit', args: { path: 'src/a.ts' } },
        ],
      },
      {
        id: 'm2',
        role: 'tool',
        content: [
          '--- a/src/a.ts',
          '+++ b/src/a.ts',
          '@@ -1,2 +1,2 @@',
          ' const a = 1',
          '-const b = 2',
          '+const b = 3',
        ].join('\n'),
        tool_call_id: 'c1',
      },
    ]

    const { container } = render(<ChatView {...baseProps({ messages })} />)

    expect(container.querySelectorAll('.chat-tool-card')).toHaveLength(1)
    expect(container.querySelector('.chat-tool-glyph-ok')).toBeTruthy()
    // One-tool groups start open; the card itself is collapsed.
    const header = screen.getByRole('button', { name: /edit/ })
    expect(header.getAttribute('aria-expanded')).toBe('false')
    expect(screen.getByText('完成')).toBeTruthy()

    fireEvent.click(header)
    expect(header.getAttribute('aria-expanded')).toBe('true')
    expect(screen.getByText(/"path": "src\/a\.ts"/)).toBeTruthy()

    const kinds = Array.from(container.querySelectorAll('[data-diff-kind]')).map(
      (element) => element.getAttribute('data-diff-kind'),
    )
    expect(kinds).toEqual(['meta', 'meta', 'hunk', 'context', 'remove', 'add'])
    expect(container.querySelector('.chat-diff-add')).toBeTruthy()
    expect(container.querySelector('.chat-diff-remove')).toBeTruthy()
    expect(container.querySelector('.chat-tool-diffstat')?.textContent).toContain('+1')
    expect(container.querySelector('.chat-tool-diffstat')?.textContent).toContain('−1')
  })

  it('folds consecutive tool calls into an expandable command/file summary', () => {
    const messages: ProjectedMessage[] = [
      { id: 'u1', role: 'user', content: '跑一下并改文件' },
      {
        id: 'a1',
        role: 'assistant',
        content: '',
        tool_calls: [{ call_id: 'c1', name: 'shell_exec', args: { command: 'npm test' } }],
      },
      { id: 't1', role: 'tool', content: 'ok', tool_call_id: 'c1' },
      {
        id: 'a2',
        role: 'assistant',
        content: '',
        tool_calls: [{ call_id: 'c2', name: 'write_file', args: { path: 'src/a.ts' } }],
      },
      { id: 't2', role: 'tool', content: 'ok', tool_call_id: 'c2' },
      { id: 'a3', role: 'assistant', content: '完成' },
    ]

    const { container } = render(<ChatView {...baseProps({ messages })} />)

    expect(screen.getByText('已执行 1 命令，已修改 1 文件')).toBeTruthy()
    const group = screen.getByRole('button', {
      name: /已执行 1 命令，已修改 1 文件/,
    })
    expect(group.getAttribute('aria-expanded')).toBe('false')
    // Aria-hidden bodies are excluded from role queries until expanded.
    expect(screen.queryByRole('button', { name: /shell_exec/ })).toBeNull()

    fireEvent.click(group)
    expect(group.getAttribute('aria-expanded')).toBe('true')
    expect(screen.getByRole('button', { name: /shell_exec/ })).toBeTruthy()
    expect(screen.getByRole('button', { name: /write_file/ })).toBeTruthy()
    expect(container.querySelectorAll('.chat-tool-card')).toHaveLength(2)
  })

  it('shows a status glyph and indeterminate progress while a tool runs', () => {
    const messages: ProjectedMessage[] = [
      {
        id: 'm1',
        role: 'assistant',
        content: '',
        tool_calls: [{ call_id: 'c1', name: 'read_file', args: { path: 'a.txt' } }],
      },
    ]
    const props = baseProps({ messages, status: 'running', running: true })
    const { container } = render(<ChatView {...props} />)

    expect(container.querySelector('.chat-tool-glyph-running')).toBeTruthy()
    expect(
      screen.getByRole('progressbar', { name: '本轮工具执行进度' }),
    ).toBeTruthy()
    expect(screen.getByRole('progressbar', { name: '工具执行进度' })).toBeTruthy()
    expect(screen.getAllByText('运行中').length).toBeGreaterThanOrEqual(2)
  })

  it('hides the synthetic interrupted result while running and shows it as 中断 afterwards', () => {
    const messages: ProjectedMessage[] = [
      {
        id: 'm1',
        role: 'assistant',
        content: '',
        tool_calls: [{ call_id: 'c1', name: 'read', args: { path: 'a.txt' } }],
      },
      {
        id: 'm2',
        role: 'tool',
        content: 'tool result missing (interrupted)',
        tool_call_id: 'c1',
      },
    ]

    const props = baseProps({ messages, status: 'running', running: true })
    const { container, rerender } = render(<ChatView {...props} />)

    expect(screen.queryByText('tool result missing (interrupted)')).toBeNull()
    expect(screen.getAllByText('运行中').length).toBeGreaterThan(0)
    expect(container.querySelector('.chat-tool-card')).toBeTruthy()

    rerender(<ChatView {...props} status="idle" running={false} />)

    expect(screen.getByText('中断')).toBeTruthy()
    expect(container.querySelector('.chat-tool-card-interrupted')).toBeTruthy()
    expect(screen.queryByText('tool result missing (interrupted)')).toBeNull()
  })

  it('hides a standalone synthetic tool message while running', () => {
    const messages: ProjectedMessage[] = [
      {
        id: 'm1',
        role: 'tool',
        content: 'tool result missing (interrupted)',
        tool_call_id: 'c1',
      },
    ]
    const props = baseProps({ messages, status: 'running', running: true })
    const { container, rerender } = render(<ChatView {...props} />)

    expect(container.querySelector('.chat-tool-card')).toBeNull()
    expect(screen.queryByText('tool result missing (interrupted)')).toBeNull()

    rerender(<ChatView {...props} status="idle" running={false} />)
    expect(container.querySelector('.chat-tool-card-interrupted')).toBeTruthy()
    expect(screen.getByText('中断')).toBeTruthy()
  })
})

describe('ChatView — live stream tail', () => {
  const liveMessages: ProjectedMessage[] = [
    { id: 'u1', role: 'user', content: '讲个故事' },
  ]

  it('renders the streaming tail with reveal and hides the working dots', () => {
    const streaming = {
      turnId: 'turn-1',
      step: 1,
      text: '逐词出现的回复',
      toolCalls: [],
    }
    const { container } = render(
      <ChatView
        {...baseProps({
          messages: liveMessages,
          status: 'running',
          running: true,
          streaming,
        })}
      />,
    )

    const tail = container.querySelector('.chat-message-streaming')
    expect(tail).toBeTruthy()
    expect(tail?.getAttribute('data-streaming')).toBe('true')
    expect(tail?.getAttribute('data-turn-id')).toBe('turn-1')
    expect(tail?.textContent).toContain('逐词出现的回复')
    expect(tail?.querySelector('[data-chat-reveal="new"]')).toBeTruthy()
    expect(container.querySelector('.chat-working')).toBeNull()
  })

  it('renders nothing without a tail and keeps the working dots', () => {
    const { container } = render(
      <ChatView
        {...baseProps({
          messages: liveMessages,
          status: 'running',
          running: true,
        })}
      />,
    )

    expect(container.querySelector('.chat-message-streaming')).toBeNull()
    expect(container.querySelector('.chat-working')).toBeTruthy()
  })

  it('keeps the working dots while the tail has no text yet', () => {
    const streaming = { turnId: 'turn-1', step: 1, text: '', toolCalls: [] }
    const { container } = render(
      <ChatView
        {...baseProps({
          messages: liveMessages,
          status: 'running',
          running: true,
          streaming,
        })}
      />,
    )

    expect(container.querySelector('.chat-message-streaming')).toBeNull()
    expect(container.querySelector('.chat-working')).toBeTruthy()
  })

  it('shows a truncated line for tool arguments being generated', () => {
    const args = `{"path":"${'a'.repeat(300)}"}`
    const streaming = {
      turnId: 'turn-1',
      step: 1,
      text: '',
      toolCalls: [{ index: 0, name: 'fs.read', args }],
    }
    const { container } = render(
      <ChatView
        {...baseProps({
          messages: liveMessages,
          status: 'running',
          running: true,
          streaming,
        })}
      />,
    )

    const line = container.querySelector('.chat-stream-tool')
    expect(line?.textContent).toContain('正在生成工具调用')
    expect(line?.textContent).toContain('fs.read')
    expect(line?.textContent?.length).toBeLessThan(args.length)
    expect(line?.textContent).toContain('…')
  })
})

describe('ChatView — working indicator visibility', () => {
  it('shows the working dots while running and waiting on a user message', () => {
    const messages: ProjectedMessage[] = [
      { id: 'u1', role: 'user', content: '开始工作' },
    ]
    const { container } = render(
      <ChatView
        {...baseProps({ messages, status: 'running', running: true })}
      />,
    )

    expect(container.querySelector('.chat-working')).toBeTruthy()
  })

  it('hides the working dots once the final assistant reply has landed', () => {
    const messages: ProjectedMessage[] = [
      { id: 'u1', role: 'user', content: '开始工作' },
      { id: 'a1', role: 'assistant', content: '最终回复' },
    ]
    const { container } = render(
      <ChatView
        {...baseProps({ messages, status: 'running', running: true })}
      />,
    )

    expect(container.querySelector('.chat-working')).toBeNull()
    expect(container.querySelector('.chat-message-assistant')?.textContent).toContain(
      '最终回复',
    )
  })

  it('keeps the working dots while the last assistant message has tool calls', () => {
    const messages: ProjectedMessage[] = [
      { id: 'u1', role: 'user', content: '开始工作' },
      {
        id: 'a1',
        role: 'assistant',
        content: '',
        tool_calls: [{ call_id: 'c1', name: 'run', args: { cmd: 'ls' } }],
      },
    ]
    const { container } = render(
      <ChatView
        {...baseProps({ messages, status: 'running', running: true })}
      />,
    )

    expect(container.querySelector('.chat-working')).toBeTruthy()
  })
})

describe('ChatView — streaming and navigation', () => {
  it('reveals the newest assistant tail while streaming and settles the rest', () => {
    const stable =
      '这是一段已经渲染完成的较长正文，用来确认旧内容保持稳定，不会再触发一次淡入。'
    const props = baseProps({
      messages: [{ id: 'a1', role: 'assistant', content: stable }],
      status: 'running',
      running: true,
    })
    const { container, rerender } = render(<ChatView {...props} />)

    rerender(
      <ChatView
        {...props}
        messages={[{ id: 'a1', role: 'assistant', content: `${stable}新的结尾` }]}
      />,
    )

    const fresh = Array.from(container.querySelectorAll('[data-chat-reveal="new"]'))
    expect(fresh.length).toBeGreaterThan(0)
    expect(fresh.map((element) => element.textContent).join('')).toContain('新的结尾')
    expect(container.querySelectorAll('[data-chat-reveal="settled"]').length).toBeGreaterThan(0)

    rerender(
      <ChatView
        {...props}
        status="idle"
        running={false}
        messages={[{ id: 'a1', role: 'assistant', content: `${stable}新的结尾` }]}
      />,
    )
    expect(container.querySelectorAll('[data-chat-reveal]')).toHaveLength(0)
  })

  it('renders a turn navigator and jumps to the selected turn', () => {
    const messages: ProjectedMessage[] = [
      { id: 'u1', role: 'user', content: '第一轮' },
      { id: 'a1', role: 'assistant', content: '回答一' },
      { id: 'u2', role: 'user', content: '第二轮' },
      { id: 'a2', role: 'assistant', content: '回答二' },
    ]
    render(<ChatView {...baseProps({ messages })} />)

    const dots = screen.getAllByRole('button', { name: /跳转到第 \d 轮对话/ })
    expect(dots).toHaveLength(2)

    fireEvent.click(dots[0]!)
    expect(dots[0]?.getAttribute('aria-current')).toBe('location')
    expect(dots[0]?.getAttribute('data-active')).toBe('true')
  })

  it('shows the back-to-bottom button after scrolling away and hides it on click', () => {
    const messages: ProjectedMessage[] = [
      { id: 'u1', role: 'user', content: '你好' },
      { id: 'a1', role: 'assistant', content: '你好，有什么可以帮你？' },
    ]
    const { container } = render(<ChatView {...baseProps({ messages })} />)
    const scroll = container.querySelector('.chat-messages') as HTMLDivElement

    Object.defineProperty(scroll, 'scrollHeight', { configurable: true, value: 1200 })
    Object.defineProperty(scroll, 'clientHeight', { configurable: true, value: 400 })
    scroll.scrollTop = 100
    fireEvent.scroll(scroll)

    const button = screen.getByRole('button', { name: '回到底部' })
    expect(button).toBeTruthy()

    fireEvent.click(button)
    expect(screen.queryByRole('button', { name: '回到底部' })).toBeNull()
  })
})

describe('ChatView — approvals and empty state', () => {
  it('renders inline approvals even without messages and forwards the closed intent', () => {
    const onApproval = vi.fn()
    render(
      <ChatView
        {...baseProps({ messages: [], approvals: [makeApproval()], onApproval })}
      />,
    )

    expect(screen.getByRole('heading', { name: '运行测试' })).toBeTruthy()
    expect(screen.getByRole('heading', { name: '待审批' })).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: /^批准/ }))
    expect(onApproval).toHaveBeenCalledWith({
      type: 'approval_decision',
      correlationId: 'corr-1',
      argsHash: 'hash-1',
      decision: 'approve',
    })
  })

  it('fills the composer from a quick prompt without sending', () => {
    const onSend = vi.fn()
    render(<ChatView {...baseProps({ onSend })} />)

    fireEvent.click(
      screen.getByRole('button', { name: /解释这个仓库/ }),
    )

    const textarea = screen.getByLabelText('消息输入') as HTMLTextAreaElement
    expect(textarea.value).toContain('解释这个仓库')
    expect(onSend).not.toHaveBeenCalled()
  })
})

describe('ChatView — composer behavior', () => {
  it('sends with Enter and clears the draft', () => {
    const onSend = vi.fn()
    render(<ChatView {...baseProps({ onSend })} />)

    const textarea = screen.getByLabelText('消息输入')
    fireEvent.change(textarea, { target: { value: '你好' } })
    fireEvent.keyDown(textarea, { key: 'Enter' })

    expect(onSend).toHaveBeenCalledWith('你好')
    expect((textarea as HTMLTextAreaElement).value).toBe('')
  })

  it('keeps a newline on Shift+Enter and sends on Ctrl+Enter', () => {
    const onSend = vi.fn()
    render(<ChatView {...baseProps({ onSend })} />)

    const textarea = screen.getByLabelText('消息输入')
    fireEvent.change(textarea, { target: { value: '第一行' } })
    fireEvent.keyDown(textarea, { key: 'Enter', shiftKey: true })
    expect(onSend).not.toHaveBeenCalled()

    fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true })
    expect(onSend).toHaveBeenCalledWith('第一行')
  })

  it('disables sending for empty text and when canSend is false', () => {
    const { rerender } = render(<ChatView {...baseProps()} />)
    const button = screen.getByRole('button', { name: '发送消息' }) as HTMLButtonElement
    expect(button.disabled).toBe(true)

    const textarea = screen.getByLabelText('消息输入')
    fireEvent.change(textarea, { target: { value: '内容' } })
    expect(button.disabled).toBe(false)

    rerender(<ChatView {...baseProps({ canSend: false })} />)
    expect((screen.getByRole('button', { name: '发送消息' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
  })

  it('turns the send button into cancel while running and handles Esc', () => {
    const onCancel = vi.fn()
    render(
      <ChatView
        {...baseProps({ status: 'running', running: true, onCancel })}
      />,
    )

    fireEvent.click(screen.getByRole('button', { name: '取消运行' }))
    expect(onCancel).toHaveBeenCalledTimes(1)

    const textarea = screen.getByLabelText('消息输入')
    fireEvent.keyDown(textarea, { key: 'Escape' })
    expect(onCancel).toHaveBeenCalledTimes(2)
  })

  it('shows the attachment placeholder, provider/model and approval mode in the toolbar', () => {
    render(<ChatView {...baseProps()} />)

    const attach = screen.getByRole('button', { name: '添加附件（即将支持）' })
    expect((attach as HTMLButtonElement).disabled).toBe(true)
    expect(screen.getByText('mock')).toBeTruthy()
    expect(screen.getByText('mock-model')).toBeTruthy()
    expect(screen.getByText('写入需审批')).toBeTruthy()
  })
})

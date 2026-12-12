import { describe, expect, it } from 'vitest'
import type { ProjectedMessage } from '../lib/projection'
import { buildTurns, isNavigableTurn } from './turns'

function message(overrides: Partial<ProjectedMessage>): ProjectedMessage {
  return { id: 'm', role: 'user', content: '', ...overrides }
}

describe('buildTurns', () => {
  it('starts a turn per user message and keeps assistant text and tools in order', () => {
    const messages: ProjectedMessage[] = [
      message({ id: 'u1', role: 'user', content: '第一轮' }),
      message({ id: 'a1', role: 'assistant', content: '文字' }),
      message({
        id: 'a2',
        role: 'assistant',
        content: '',
        tool_calls: [{ call_id: 'c1', name: 'read_file', args: { path: 'a.txt' } }],
      }),
      message({ id: 'u2', role: 'user', content: '第二轮' }),
      message({ id: 'a3', role: 'assistant', content: '结束' }),
    ]
    const results = new Map<string, ProjectedMessage>([
      ['c1', message({ id: 't1', role: 'tool', content: 'ok', tool_call_id: 'c1' })],
    ])

    const turns = buildTurns(messages, results, false)

    expect(turns).toHaveLength(2)
    expect(turns[0]?.key).toBe('turn:u1')
    expect(turns[0]?.items.map((item) => item.kind)).toEqual([
      'assistant',
      'tool',
    ])
    const tool = turns[0]?.items[1]
    expect(tool?.kind === 'tool' ? tool.result?.content : undefined).toBe('ok')
    expect(turns[0]?.assistantPreview).toBe('文字')
    expect(turns[1]?.items.map((item) => item.kind)).toEqual(['assistant'])
    expect(turns.every(isNavigableTurn)).toBe(true)
  })

  it('keeps orphan tool results and marks only the last turn as running', () => {
    const messages: ProjectedMessage[] = [
      message({ id: 'u1', role: 'user', content: '你好' }),
      message({ id: 't1', role: 'tool', content: 'orphan', tool_call_id: 'c9' }),
    ]
    const turns = buildTurns(messages, new Map(), true)

    expect(turns).toHaveLength(1)
    expect(turns[0]?.items).toHaveLength(1)
    expect(turns[0]?.items[0]?.kind).toBe('tool')
    expect(turns[0]?.running).toBe(true)
  })

  it('creates a non-navigable preamble turn when the session starts with assistant text', () => {
    const messages: ProjectedMessage[] = [
      message({ id: 'a1', role: 'assistant', content: '欢迎' }),
    ]
    const turns = buildTurns(messages, new Map(), false)

    expect(turns).toHaveLength(1)
    expect(turns[0]?.user).toBeNull()
    expect(isNavigableTurn(turns[0]!)).toBe(false)
  })
})

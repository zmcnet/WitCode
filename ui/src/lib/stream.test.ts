import { describe, expect, it } from 'vitest'
import {
  applyDelta,
  normalizeStreamDelta,
  normalizeStreamEnd,
  type StreamDelta,
  type StreamingTail,
} from './stream'

function delta(overrides: Partial<StreamDelta> = {}): StreamDelta {
  return { sessionId: 's1', turnId: 't1', step: 1, ...overrides }
}

describe('normalizeStreamDelta', () => {
  it('accepts a valid text delta and keeps optional fields optional', () => {
    expect(
      normalizeStreamDelta({
        sessionId: 's1',
        turnId: 't1',
        step: 2,
        textDelta: '你好',
      }),
    ).toEqual({ sessionId: 's1', turnId: 't1', step: 2, textDelta: '你好' })

    expect(
      normalizeStreamDelta({
        sessionId: 's1',
        turnId: 't1',
        step: 1,
        toolCallIndex: 0,
        toolName: 'fs.read',
        toolArgsDelta: '{"pa',
      }),
    ).toEqual({
      sessionId: 's1',
      turnId: 't1',
      step: 1,
      toolCallIndex: 0,
      toolName: 'fs.read',
      toolArgsDelta: '{"pa',
    })
  })

  it('rejects malformed payloads instead of rendering garbage', () => {
    for (const payload of [
      null,
      'text',
      [],
      {},
      { sessionId: '', turnId: 't1', step: 1 },
      { sessionId: 's1', turnId: '   ', step: 1 },
      { sessionId: 's1', turnId: 't1', step: 0 },
      { sessionId: 's1', turnId: 't1', step: -1 },
      { sessionId: 's1', turnId: 't1', step: 1.5 },
      { sessionId: 's1', turnId: 't1', step: '1' },
      { sessionId: 's1', turnId: 't1', step: 1, textDelta: 42 },
      { sessionId: 's1', turnId: 't1', step: 1, toolArgsDelta: {} },
      { sessionId: 's1', turnId: 't1', step: 1, toolName: 7 },
      { sessionId: 's1', turnId: 't1', step: 1, toolCallIndex: -2 },
      { sessionId: 's1', turnId: 't1', step: 1, toolCallIndex: 0.5 },
    ]) {
      expect(normalizeStreamDelta(payload)).toBeNull()
    }
  })

  it('treats null optionals as absent (Rust Option serialisation)', () => {
    expect(
      normalizeStreamDelta({
        sessionId: 's1',
        turnId: 't1',
        step: 1,
        textDelta: null,
        toolCallIndex: null,
        toolName: null,
        toolArgsDelta: null,
      }),
    ).toEqual({ sessionId: 's1', turnId: 't1', step: 1 })
  })
})

describe('normalizeStreamEnd', () => {
  it('accepts known and unknown reasons', () => {
    expect(
      normalizeStreamEnd({ sessionId: 's1', turnId: 't1', reason: 'completed' }),
    ).toEqual({ sessionId: 's1', turnId: 't1', reason: 'completed' })
    expect(
      normalizeStreamEnd({ sessionId: 's1', turnId: 't1', reason: 'future' }),
    ).toEqual({ sessionId: 's1', turnId: 't1', reason: 'future' })
  })

  it('rejects missing ids or reason', () => {
    expect(normalizeStreamEnd(null)).toBeNull()
    expect(normalizeStreamEnd({ turnId: 't1', reason: 'completed' })).toBeNull()
    expect(normalizeStreamEnd({ sessionId: 's1', reason: 'completed' })).toBeNull()
    expect(normalizeStreamEnd({ sessionId: 's1', turnId: 't1' })).toBeNull()
  })
})

describe('applyDelta', () => {
  it('starts a tail and accumulates text for the same step', () => {
    const first = applyDelta(null, delta({ textDelta: 'Hello' }))
    expect(first).toEqual({ turnId: 't1', step: 1, text: 'Hello', toolCalls: [] })

    const second = applyDelta(first, delta({ textDelta: ', world' }))
    expect(second.text).toBe('Hello, world')
    expect(second.turnId).toBe('t1')
    expect(second.step).toBe(1)
  })

  it('does not mutate the input tail', () => {
    const tail: StreamingTail = { turnId: 't1', step: 1, text: 'a', toolCalls: [] }
    const next = applyDelta(tail, delta({ textDelta: 'b' }))
    expect(tail.text).toBe('a')
    expect(next.text).toBe('ab')
    expect(next).not.toBe(tail)
  })

  it('opens a new tail when the step changes within the same turn', () => {
    const stepOne = applyDelta(null, delta({ step: 1, textDelta: 'first' }))
    const stepTwo = applyDelta(stepOne, delta({ step: 2, textDelta: 'second' }))
    expect(stepTwo).toEqual({
      turnId: 't1',
      step: 2,
      text: 'second',
      toolCalls: [],
    })
  })

  it('resets when the turn changes', () => {
    const first = applyDelta(null, delta({ turnId: 't1', textDelta: 'one' }))
    const next = applyDelta(first, delta({ turnId: 't2', textDelta: 'two' }))
    expect(next.turnId).toBe('t2')
    expect(next.text).toBe('two')
  })

  it('appends tool arguments per index and records the name once', () => {
    let tail = applyDelta(
      null,
      delta({ toolCallIndex: 0, toolName: 'fs.read', toolArgsDelta: '{"pa' }),
    )
    tail = applyDelta(tail, delta({ toolCallIndex: 0, toolArgsDelta: 'th":"a"}' }))
    tail = applyDelta(
      tail,
      delta({ toolCallIndex: 1, toolName: 'shell', toolArgsDelta: '{"cmd"' }),
    )
    // A later chunk repeats the name; the first non-empty name wins.
    tail = applyDelta(
      tail,
      delta({ toolCallIndex: 0, toolName: 'ignored', toolArgsDelta: '' }),
    )

    expect(tail.toolCalls).toEqual([
      { index: 0, name: 'fs.read', args: '{"path":"a"}' },
      { index: 1, name: 'shell', args: '{"cmd"' },
    ])
  })

  it('creates a tool entry for args-only deltas and fills the name later', () => {
    let tail = applyDelta(null, delta({ toolCallIndex: 0, toolArgsDelta: '{' }))
    expect(tail.toolCalls).toEqual([{ index: 0, name: null, args: '{' }])

    tail = applyDelta(tail, delta({ toolCallIndex: 0, toolName: 'grep' }))
    expect(tail.toolCalls).toEqual([{ index: 0, name: 'grep', args: '{' }])
  })

  it('ignores tool fields without an index and text-less deltas keep the tail', () => {
    const base = applyDelta(null, delta({ textDelta: 'abc' }))
    const noop = applyDelta(base, delta({ toolName: 'x', toolArgsDelta: 'y' }))
    expect(noop).toBe(base)
  })
})

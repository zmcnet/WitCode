import { describe, expect, it } from 'vitest'
import type { SessionSummary, SessionUsage } from './types'
import type { ProjectedMessage, SessionStatus } from '../lib/projection'
import type { ProjectionTransport } from '../lib/transport'
import {
  ACTIVE_SESSION_STORAGE_KEY,
  createSessionManager,
  readStoredActiveSessionId,
} from '../lib/sessionManager'

interface FakeSession {
  id: string
  title: string
  messages: ProjectedMessage[]
  status: SessionStatus
}

function summaryOf(session: FakeSession, index: number): SessionSummary {
  return {
    id: session.id,
    title: session.title,
    workspace: 'fake-workspace',
    createdAt: `2026-12-07T10:00:0${index}.000Z`,
    updatedAt: `2026-12-07T11:00:0${index}.000Z`,
    status: 'active',
    lastSeq: session.messages.length,
    running: session.status === 'running',
  }
}

function snapshotOf(session: FakeSession): unknown {
  return {
    type: 'snapshot',
    gen: 1,
    rev: 0,
    state: {
      session_id: session.id,
      status: session.status,
      messages: session.messages,
      inbox: [],
      last_seq: session.messages.length,
    },
  }
}

const USAGE: SessionUsage = {
  inputTokens: 100,
  cachedInputTokens: 20,
  cacheWriteInputTokens: 0,
  outputTokens: 50,
  costUsd: 0.001,
  currency: 'USD',
  turns: 1,
  steps: 1,
}

interface FakeTransport {
  transport: ProjectionTransport
  events: string[]
  /** Pushes a delta/end through the subscribed stream handlers (if any). */
  streamDelta: (payload: unknown) => void
  streamEnd: (payload: unknown) => void
  streamSubscribers: number
  /** Replaces a session's projected messages, as the host would on a delta. */
  setMessages: (sessionId: string, messages: ProjectedMessage[], status?: SessionStatus) => void
  /** Pushes one raw projection message to the active session subscription. */
  pushProjection: (sessionId: string, message: unknown) => void
}

function fakeTransport(
  initial: FakeSession[],
  usage: SessionUsage = USAGE,
  options: { withStream?: boolean } = {},
): FakeTransport {
  const sessions = new Map(initial.map((session) => [session.id, session]))
  const events: string[] = []
  const messageHandlers = new Map<string, Set<(message: unknown) => void>>()
  let nextId = 1
  let deltaHandler: ((payload: unknown) => void) | null = null
  let endHandler: ((payload: unknown) => void) | null = null
  let streamSubscribers = 0

  const transport: ProjectionTransport = {
    mode: 'mock',

    open: async (sessionId) => {
      events.push(`open:${sessionId ?? 'new'}`)
      let id = sessionId
      if (id === null) {
        id = `new-${nextId}`
        nextId += 1
        sessions.set(id, {
          id,
          title: '新会话',
          messages: [],
          status: 'idle',
        })
      }
      const session = sessions.get(id)
      if (!session) throw new Error(`unknown session ${id}`)
      return snapshotOf(session)
    },

    fetchSnapshot: async (sessionId) => {
      events.push(`snapshot:${sessionId}`)
      const session = sessions.get(sessionId)
      if (!session) throw new Error(`unknown session ${sessionId}`)
      return snapshotOf(session)
    },

    subscribe: async (sessionId, onMessage) => {
      events.push(`subscribe:${sessionId}`)
      const handlers = messageHandlers.get(sessionId) ?? new Set()
      handlers.add(onMessage)
      messageHandlers.set(sessionId, handlers)
      return () => {
        events.push(`detach:${sessionId}`)
        handlers.delete(onMessage)
      }
    },

    submitIntent: async (sessionId) => {
      events.push(`intent:${sessionId}`)
    },

    listSessions: async () => {
      events.push('list')
      return [...sessions.values()].map(summaryOf)
    },

    fetchUsage: async (sessionId) => {
      events.push(`usage:${sessionId}`)
      return { ...usage }
    },
  }

  if (options.withStream === true) {
    transport.subscribeStream = async (onDelta, onEnd) => {
      events.push('stream:subscribe')
      deltaHandler = onDelta
      endHandler = onEnd
      streamSubscribers += 1
      return () => {
        events.push('stream:detach')
        streamSubscribers -= 1
        deltaHandler = null
        endHandler = null
      }
    }
  }

  return {
    transport,
    events,
    streamDelta: (payload) => deltaHandler?.(payload),
    streamEnd: (payload) => endHandler?.(payload),
    get streamSubscribers() {
      return streamSubscribers
    },
    setMessages: (sessionId, messages, status) => {
      const session = sessions.get(sessionId)
      if (!session) throw new Error(`unknown session ${sessionId}`)
      session.messages = messages
      if (status !== undefined) session.status = status
    },
    pushProjection: (sessionId, message) => {
      for (const handler of [...(messageHandlers.get(sessionId) ?? [])]) {
        handler(message)
      }
    },
  }
}

/** Mirrors the host delta payloads (camelCase, decision 0022). */
function deltaPayload(
  sessionId: string,
  overrides: { turnId?: string; step?: number; textDelta?: string } = {},
): unknown {
  return {
    sessionId,
    turnId: overrides.turnId ?? 'turn-1',
    step: overrides.step ?? 1,
    ...(overrides.textDelta !== undefined
      ? { textDelta: overrides.textDelta }
      : {}),
  }
}

function createStorage(initial: Record<string, string> = {}) {
  const values = new Map(Object.entries(initial))
  return {
    getItem: (key: string): string | null => values.get(key) ?? null,
    setItem: (key: string, value: string): void => {
      values.set(key, value)
    },
    removeItem: (key: string): void => {
      values.delete(key)
    },
    read: (key: string): string | null => values.get(key) ?? null,
  }
}

const SESSIONS: FakeSession[] = [
  {
    id: 'session-a',
    title: '会话 A',
    status: 'idle',
    messages: [{ id: 'm-a', role: 'assistant', content: 'A' }],
  },
  {
    id: 'session-b',
    title: '会话 B',
    status: 'idle',
    messages: [{ id: 'm-b', role: 'assistant', content: 'B' }],
  },
]

describe('createSessionManager', () => {
  it('boots the session persisted in localStorage', async () => {
    const { transport } = fakeTransport(SESSIONS)
    const storage = createStorage({
      [ACTIVE_SESSION_STORAGE_KEY]: 'session-b',
    })
    const manager = createSessionManager({ transport, storage })

    await manager.start()

    expect(manager.getState().activeId).toBe('session-b')
    expect(manager.getState().view.state?.messages[0]?.content).toBe('B')
    expect(manager.getState().connection).toBe('connected')
    expect(manager.getState().canSend).toBe(true)

    manager.dispose()
  })

  it('creates a session when the host has none and selects it', async () => {
    const { transport, events } = fakeTransport([])
    const storage = createStorage()
    const manager = createSessionManager({ transport, storage })

    await manager.start()
    await manager.refreshSessions()

    expect(manager.getState().activeId).toBe('new-1')
    expect(manager.getState().sessions.map((session) => session.id)).toEqual([
      'new-1',
    ])
    expect(readStoredActiveSessionId(storage)).toBe('new-1')
    expect(events).toContain('open:new')
    expect(events).toContain('subscribe:new-1')

    manager.dispose()
  })

  it('detaches the old channel before opening the next session', async () => {
    const { transport, events } = fakeTransport(SESSIONS)
    const storage = createStorage()
    const manager = createSessionManager({ transport, storage })

    await manager.start()
    expect(manager.getState().activeId).toBe('session-a')

    events.length = 0
    await manager.selectSession('session-b')

    const detachIndex = events.indexOf('detach:session-a')
    const openIndex = events.indexOf('open:session-b')
    const subscribeIndex = events.indexOf('subscribe:session-b')

    expect(detachIndex).toBeGreaterThanOrEqual(0)
    expect(openIndex).toBeGreaterThan(detachIndex)
    expect(subscribeIndex).toBeGreaterThan(openIndex)
    expect(manager.getState().activeId).toBe('session-b')
    expect(manager.getState().view.state?.messages[0]?.content).toBe('B')
    expect(storage.read(ACTIVE_SESSION_STORAGE_KEY)).toBe('session-b')
    expect(events).toContain('usage:session-b')

    manager.dispose()
  })

  it('creates a new session on demand and refreshes the list', async () => {
    const { transport } = fakeTransport(SESSIONS)
    const storage = createStorage()
    const manager = createSessionManager({ transport, storage })

    await manager.start()
    await manager.createSession()

    expect(manager.getState().activeId).toBe('new-1')
    expect(
      manager.getState().sessions.map((session) => session.id).sort(),
    ).toEqual(['new-1', 'session-a', 'session-b'])
    expect(storage.read(ACTIVE_SESSION_STORAGE_KEY)).toBe('new-1')

    manager.dispose()
  })

  it('surfaces a list failure and recovers on the next start', async () => {
    const base = fakeTransport(SESSIONS)
    let failing = true
    const transport: ProjectionTransport = {
      ...base.transport,
      listSessions: async () => {
        if (failing) {
          failing = false
          throw new Error('host unavailable')
        }
        return base.transport.listSessions()
      },
    }
    const storage = createStorage()
    const manager = createSessionManager({ transport, storage })

    await manager.start()
    expect(manager.getState().sessionsError).toContain('会话列表加载失败')
    expect(manager.getState().connection).toBe('error')

    await manager.start()
    expect(manager.getState().sessionsError).toBeNull()
    expect(manager.getState().activeId).toBe('session-a')

    manager.dispose()
  })

  it('dispose drops the current channel and further updates', async () => {
    const { transport, events } = fakeTransport(SESSIONS)
    const storage = createStorage()
    const manager = createSessionManager({ transport, storage })

    await manager.start()
    manager.dispose()

    expect(events).toContain('detach:session-a')
  })
})

describe('createSessionManager — streaming tail', () => {
  const STREAM_SESSIONS: FakeSession[] = [
    {
      id: 'session-a',
      title: '会话 A',
      status: 'running',
      messages: [{ id: 'm-a', role: 'assistant', content: 'A' }],
    },
    {
      id: 'session-b',
      title: '会话 B',
      status: 'idle',
      messages: [{ id: 'm-b', role: 'assistant', content: 'B' }],
    },
  ]

  async function bootStreaming(
    initial: FakeSession[] = STREAM_SESSIONS,
  ): Promise<{ fake: FakeTransport; manager: ReturnType<typeof createSessionManager> }> {
    const fake = fakeTransport(initial, USAGE, { withStream: true })
    const manager = createSessionManager({
      transport: fake.transport,
      storage: createStorage(),
    })
    await manager.start()
    return { fake, manager }
  }

  it('subscribes to the stream channel and detaches on dispose', async () => {
    const { fake, manager } = await bootStreaming()
    expect(fake.events).toContain('stream:subscribe')
    expect(fake.streamSubscribers).toBe(1)

    manager.dispose()
    expect(fake.events).toContain('stream:detach')
    expect(fake.streamSubscribers).toBe(0)
  })

  it('accumulates deltas into one tail for the active session', async () => {
    const { fake, manager } = await bootStreaming()

    fake.streamDelta(deltaPayload('session-a', { textDelta: '你好' }))
    fake.streamDelta(deltaPayload('session-a', { textDelta: '，世界' }))

    expect(manager.getState().streaming).toEqual({
      turnId: 'turn-1',
      step: 1,
      text: '你好，世界',
      toolCalls: [],
    })

    manager.dispose()
  })

  it('ignores deltas for another session and malformed payloads', async () => {
    const { fake, manager } = await bootStreaming()

    fake.streamDelta(deltaPayload('session-b', { textDelta: 'leak' }))
    fake.streamDelta({ sessionId: 'session-a', turnId: '', step: 1 })
    fake.streamDelta(null)

    expect(manager.getState().streaming).toBeNull()

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'ok' }))
    expect(manager.getState().streaming?.text).toBe('ok')

    manager.dispose()
  })

  it('keeps the tail on a matching completed stream-end but clears it on cancelled/error', async () => {
    const { fake, manager } = await bootStreaming()

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'hello' }))
    expect(manager.getState().streaming?.text).toBe('hello')

    // A different turn id does not clear it.
    fake.streamEnd({ sessionId: 'session-a', turnId: 'turn-9', reason: 'completed' })
    expect(manager.getState().streaming?.text).toBe('hello')

    // A matching completed end keeps the finished tail until the projection lands.
    fake.streamEnd({ sessionId: 'session-a', turnId: 'turn-1', reason: 'completed' })
    expect(manager.getState().streaming?.text).toBe('hello')

    // Cancelled / error ends still clear immediately.
    fake.streamEnd({ sessionId: 'session-a', turnId: 'turn-1', reason: 'cancelled' })
    expect(manager.getState().streaming).toBeNull()

    fake.streamDelta(deltaPayload('session-a', { step: 2, textDelta: 'next' }))
    expect(manager.getState().streaming).toMatchObject({ step: 2, text: 'next' })

    fake.streamEnd({ sessionId: 'session-a', turnId: 'turn-1', reason: 'error' })
    expect(manager.getState().streaming).toBeNull()

    // A different session id never touches the active tail either.
    fake.streamDelta(deltaPayload('session-a', { step: 3, textDelta: 'third' }))
    fake.streamEnd({ sessionId: 'session-b', turnId: 'turn-1', reason: 'cancelled' })
    expect(manager.getState().streaming?.text).toBe('third')

    manager.dispose()
  })

  it('clears a completed tail when the projected assistant message lands', async () => {
    const { fake, manager } = await bootStreaming()

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'final text' }))
    fake.streamEnd({ sessionId: 'session-a', turnId: 'turn-1', reason: 'completed' })
    expect(manager.getState().streaming?.text).toBe('final text')

    fake.pushProjection('session-a', {
      type: 'delta',
      gen: 1,
      base_rev: 0,
      patch: [
        {
          op: 'add',
          path: '/messages/-',
          value: { id: 'm-a2', role: 'assistant', content: 'final text' },
        },
      ],
    })

    expect(manager.getState().streaming).toBeNull()
    expect(manager.getState().view.state?.messages).toHaveLength(2)
    expect(manager.getState().view.state?.messages[1]?.content).toBe('final text')

    manager.dispose()
  })

  it('clears a completed tail when the session status leaves running', async () => {
    const { fake, manager } = await bootStreaming()

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'final text' }))
    fake.streamEnd({ sessionId: 'session-a', turnId: 'turn-1', reason: 'completed' })
    expect(manager.getState().streaming?.text).toBe('final text')

    fake.pushProjection('session-a', {
      type: 'delta',
      gen: 1,
      base_rev: 0,
      patch: [{ op: 'replace', path: '/status', value: 'idle' }],
    })

    expect(manager.getState().streaming).toBeNull()

    manager.dispose()
  })

  it('clears the tail once the assistant message lands in the projection', async () => {
    const { fake, manager } = await bootStreaming()

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'draft' }))
    expect(manager.getState().streaming?.text).toBe('draft')

    // Host persists the final assistant message and projects it.
    fake.pushProjection('session-a', {
      type: 'delta',
      gen: 1,
      base_rev: 0,
      patch: [
        {
          op: 'add',
          path: '/messages/-',
          value: { id: 'm-a2', role: 'assistant', content: 'draft' },
        },
      ],
    })

    expect(manager.getState().streaming).toBeNull()
    expect(manager.getState().view.state?.messages).toHaveLength(2)

    manager.dispose()
  })

  it('clears the tail when the session status leaves running', async () => {
    const running: FakeSession[] = [
      {
        id: 'session-a',
        title: '会话 A',
        status: 'running',
        messages: [{ id: 'm-a', role: 'assistant', content: 'A' }],
      },
    ]
    const { fake, manager } = await bootStreaming(running)

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'live' }))
    expect(manager.getState().streaming?.text).toBe('live')

    fake.pushProjection('session-a', {
      type: 'delta',
      gen: 1,
      base_rev: 0,
      patch: [{ op: 'replace', path: '/status', value: 'idle' }],
    })

    expect(manager.getState().streaming).toBeNull()

    manager.dispose()
  })

  it('clears the tail on session switch and resync', async () => {
    const { fake, manager } = await bootStreaming()

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'one' }))
    expect(manager.getState().streaming?.text).toBe('one')

    await manager.selectSession('session-b')
    expect(manager.getState().streaming).toBeNull()

    fake.streamDelta(deltaPayload('session-b', { textDelta: 'two' }))
    expect(manager.getState().streaming?.text).toBe('two')

    await manager.resync()
    expect(manager.getState().streaming).toBeNull()

    manager.dispose()
  })

  it('keeps streaming as a display-only path without extra host calls', async () => {
    const { fake, manager } = await bootStreaming()
    const before = fake.events.filter((event) => event.startsWith('intent:')).length

    fake.streamDelta(deltaPayload('session-a', { textDelta: 'x' }))
    fake.streamEnd({ sessionId: 'session-a', turnId: 'turn-1', reason: 'completed' })

    expect(
      fake.events.filter((event) => event.startsWith('intent:')).length,
    ).toBe(before)

    manager.dispose()
  })
})

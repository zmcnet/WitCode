/**
 * Browser-only mock transport used by plain `vite dev` (no Tauri runtime).
 *
 * It acts as a tiny multi-session projection server: each session owns its
 * messages, generation/revision counters, listeners and usage counters, and
 * every mutation is emitted as one RFC 6902 delta. The UI still renders
 * exclusively from the projection cache.
 */
import { compare } from 'fast-json-patch'
import type { SessionSummary, SessionUsage } from '../app-shell/types'
import {
  MAX_MESSAGE_CHARS,
  type ProjectedMessage,
  type ProjectionMessage,
  type ProjectionState,
  type SessionStatus,
  type UserIntent,
} from './projection'
import type { ProjectionTransport } from './transport'

const MOCK_WORKSPACE = 'mock-workspace'
const DEMO_DELAY_MS = 8_000
const ECHO_DELAY_MS = 600
const TITLE_MAX_CHARS = 60

interface MockSession {
  id: string
  order: number
  createdAt: number
  updatedAt: number
  status: SessionStatus
  messages: ProjectedMessage[]
  lastSeq: number
  gen: number
  rev: number
  usage: SessionUsage
  listeners: Set<(message: unknown) => void>
  echoTimer: number | null
  demoTimer: number | null
  demoStep: number
  messageCounter: number
}

function emptyUsage(): SessionUsage {
  return {
    inputTokens: 0,
    cachedInputTokens: 0,
    cacheWriteInputTokens: 0,
    outputTokens: 0,
    costUsd: 0,
    currency: 'USD',
    turns: 0,
    steps: 0,
  }
}

/** Rough token estimate; the mock only needs plausible numbers. */
function estimateTokens(text: string): number {
  return Math.max(1, Math.ceil(text.length / 4))
}

function updateCost(session: MockSession): void {
  const usage = session.usage
  usage.costUsd =
    (usage.inputTokens * 3 + usage.outputTokens * 15) / 1_000_000
}

export function createMockTransport(options: { echoDelayMs?: number } = {}): ProjectionTransport {
  const echoDelayMs = options.echoDelayMs ?? ECHO_DELAY_MS
  const sessions = new Map<string, MockSession>()
  let nextSessionNumber = 2
  let nextOrder = 1

  function createSession(id: string): MockSession {
    const now = Date.now()
    const session: MockSession = {
      id,
      order: nextOrder,
      createdAt: now,
      updatedAt: now,
      status: 'idle',
      messages: [],
      lastSeq: 0,
      gen: 1,
      rev: 0,
      usage: emptyUsage(),
      listeners: new Set(),
      echoTimer: null,
      demoTimer: null,
      demoStep: 0,
      messageCounter: 0,
    }
    nextOrder += 1
    sessions.set(id, session)
    return session
  }

  function seedSession(): void {
    const session = createSession('mock-session')
    session.messages = [
      {
        id: 'm:0',
        role: 'assistant',
        content:
          'Mock 模式：当前未连接 Tauri 核心。此处的消息与工具调用均由前端 mock 注入，仅用于 UI 开发；真实会话状态只存在于 Rust 侧投影中。',
        tool_calls: [
          {
            call_id: 'mock-call-1',
            name: 'fs.read',
            args: { path: 'README.md' },
          },
        ],
      },
      {
        id: 'm:1',
        role: 'tool',
        content: '# WitCode\n（Mock 工具结果，仅用于演示可折叠的工具调用。）',
        tool_call_id: 'mock-call-1',
      },
    ]
    session.lastSeq = 2
    session.messageCounter = 2
  }

  seedSession()

  function stateOf(session: MockSession): ProjectionState {
    return {
      session_id: session.id,
      status: session.status,
      messages: session.messages,
      inbox: [],
      last_seq: session.lastSeq,
    }
  }

  function snapshotMessage(session: MockSession): ProjectionMessage {
    return { type: 'snapshot', gen: session.gen, rev: session.rev, state: stateOf(session) }
  }

  function broadcast(session: MockSession, message: ProjectionMessage): void {
    for (const listener of [...session.listeners]) listener(message)
  }

  /** Mutates one session and emits the resulting state change as one delta. */
  function applyChange(session: MockSession, mutate: () => void): void {
    const previous = stateOf(session)
    mutate()
    session.updatedAt = Date.now()
    const next = stateOf(session)
    const patch = compare(previous, next)
    if (patch.length === 0) return
    const baseRev = session.rev
    session.rev += 1
    broadcast(session, { type: 'delta', gen: session.gen, base_rev: baseRev, patch })
  }

  function nextMessageId(session: MockSession): string {
    const id = `m:${session.messageCounter}`
    session.messageCounter += 1
    return id
  }

  function appendMessage(
    session: MockSession,
    message: ProjectedMessage,
    status?: SessionStatus,
  ): void {
    applyChange(session, () => {
      session.messages = [...session.messages, message]
      session.lastSeq += 1
      if (status !== undefined) session.status = status
    })
  }

  function scheduleEcho(session: MockSession, text: string): void {
    if (session.echoTimer !== null) window.clearTimeout(session.echoTimer)
    session.echoTimer = window.setTimeout(() => {
      session.echoTimer = null
      if (session.status !== 'running') return
      const preview = text.length > 200 ? `${text.slice(0, 200)}…` : text
      const reply = `Mock 回复（仅演示）：已通过 send_message intent 收到「${preview}」。真实回复将由 Rust 投影为 delta。`
      session.usage.outputTokens += estimateTokens(reply)
      session.usage.steps += 1
      updateCost(session)
      appendMessage(
        session,
        { id: nextMessageId(session), role: 'assistant', content: reply },
        'idle',
      )
    }, echoDelayMs)
  }

  const demoSteps: Array<(session: MockSession) => void> = [
    (session) => {
      appendMessage(session, {
        id: nextMessageId(session),
        role: 'assistant',
        content:
          'Mock 定时 delta：这条消息由 mock 服务端追加，UI 仅应用 patch 后渲染。',
      })
    },
    (session) => {
      appendMessage(session, {
        id: nextMessageId(session),
        role: 'assistant',
        content: 'Mock 工具调用示例：读取 README。',
        tool_calls: [
          { call_id: 'mock-call-2', name: 'fs.read', args: { path: 'README.md' } },
        ],
      })
      appendMessage(session, {
        id: nextMessageId(session),
        role: 'tool',
        content: '# WitCode\n（第二条 Mock 工具结果。）',
        tool_call_id: 'mock-call-2',
      })
    },
    (session) => {
      appendMessage(session, {
        id: nextMessageId(session),
        role: 'assistant',
        content:
          'Mock 演示结束。真实环境中，消息只会来自 Rust 的 projection snapshot/delta。',
      })
    },
  ]

  function scheduleDemo(session: MockSession): void {
    if (
      session.id !== 'mock-session' ||
      session.demoTimer !== null ||
      session.demoStep >= demoSteps.length ||
      session.listeners.size === 0
    ) {
      return
    }
    session.demoTimer = window.setTimeout(() => {
      session.demoTimer = null
      const step = demoSteps[session.demoStep]
      session.demoStep += 1
      step?.(session)
      scheduleDemo(session)
    }, DEMO_DELAY_MS)
  }

  function stopDemo(session: MockSession): void {
    if (session.demoTimer !== null) {
      window.clearTimeout(session.demoTimer)
      session.demoTimer = null
    }
  }

  function requireSession(sessionId: string): MockSession {
    const session = sessions.get(sessionId)
    if (!session) throw new Error(`Mock 模式未知会话：${sessionId}`)
    return session
  }

  function titleOf(session: MockSession): string {
    const firstUser = session.messages.find((message) => message.role === 'user')
    if (!firstUser) return '新会话'
    const text = firstUser.content.trim().replace(/\s+/g, ' ')
    if (text.length === 0) return '新会话'
    return text.length > TITLE_MAX_CHARS ? `${text.slice(0, TITLE_MAX_CHARS)}…` : text
  }

  function summaryOf(session: MockSession): SessionSummary {
    return {
      id: session.id,
      title: titleOf(session),
      workspace: MOCK_WORKSPACE,
      createdAt: new Date(session.createdAt).toISOString(),
      updatedAt: new Date(session.updatedAt).toISOString(),
      status: session.status === 'closed' ? 'closed' : 'active',
      lastSeq: session.lastSeq,
      running: session.status === 'running',
    }
  }

  return {
    mode: 'mock',

    open: async (sessionId) => {
      if (sessionId === null) {
        const session = createSession(`mock-session-${nextSessionNumber}`)
        nextSessionNumber += 1
        return snapshotMessage(session)
      }
      return snapshotMessage(requireSession(sessionId))
    },

    fetchSnapshot: async (sessionId) => snapshotMessage(requireSession(sessionId)),

    subscribe: async (sessionId, onMessage) => {
      const session = requireSession(sessionId)
      session.listeners.add(onMessage)
      scheduleDemo(session)
      return () => {
        session.listeners.delete(onMessage)
        if (session.listeners.size === 0) stopDemo(session)
      }
    },

    submitIntent: async (sessionId, intent: UserIntent) => {
      const session = requireSession(sessionId)

      switch (intent.type) {
        case 'send_message': {
          if (session.status === 'closed') {
            throw new Error('会话已关闭，无法发送消息')
          }
          if (intent.text.trim().length === 0) {
            throw new Error('消息不能为空')
          }
          if (intent.text.length > MAX_MESSAGE_CHARS) {
            throw new Error(`消息超过 ${MAX_MESSAGE_CHARS} 字符上限`)
          }
          session.usage.turns += 1
          session.usage.inputTokens += estimateTokens(intent.text)
          updateCost(session)
          applyChange(session, () => {
            session.messages = [
              ...session.messages,
              { id: nextMessageId(session), role: 'user', content: intent.text },
            ]
            session.lastSeq += 1
            session.status = 'running'
          })
          scheduleEcho(session, intent.text)
          return
        }
        case 'cancel_run': {
          if (session.status !== 'running') return
          if (session.echoTimer !== null) {
            window.clearTimeout(session.echoTimer)
            session.echoTimer = null
          }
          applyChange(session, () => {
            session.status = 'idle'
            session.lastSeq += 1
          })
          return
        }
        case 'resync': {
          session.gen += 1
          session.rev = 0
          broadcast(session, {
            type: 'resync_required',
            gen: session.gen,
            reason: 'mock_resync',
          })
          return
        }
      }
    },

    listSessions: async () =>
      [...sessions.values()]
        .sort((a, b) => b.updatedAt - a.updatedAt || b.order - a.order)
        .map(summaryOf),

    fetchUsage: async (sessionId) => ({ ...requireSession(sessionId).usage }),
  }
}

/**
 * Multi-session projection state for the H2 shell (decision 0015 §5).
 *
 * One manager owns: the session list, the active session's projection client
 * and channel subscription, its usage counters, and the status shown in the
 * shell. Switching always detaches the old channel before opening the next
 * session so deltas cannot leak across sessions.
 *
 * The manager is transport-agnostic and React-free; the hook at the bottom
 * only mirrors it through `useSyncExternalStore`.
 */
import { useEffect, useState, useSyncExternalStore } from 'react'
import type { SessionSummary, SessionUsage } from '../app-shell/types'
import {
  MAX_MESSAGE_CHARS,
  createProjectionClient,
  type ProjectionClient,
  type ProjectionView,
  type UserIntent,
} from './projection'
import { SESSION_STORAGE_KEY, readStoredSessionId } from './sessionOpen'
import {
  applyDelta,
  normalizeStreamDelta,
  normalizeStreamEnd,
  type StreamingTail,
} from './stream'
import { createProjectionTransport } from './tauri'
import { formatError, type ProjectionTransport, type TransportMode } from './transport'

/** Persisted active-session id (session id validity is checked against the list). */
export const ACTIVE_SESSION_STORAGE_KEY = 'witcode.session.active'

/** How often the sidebar list is refreshed while the app is open. */
export const SESSION_LIST_REFRESH_MS = 10_000

export type ConnectionState = 'connecting' | 'connected' | 'resyncing' | 'error'

export interface SessionManagerStorage {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

export interface SessionManagerState {
  mode: TransportMode
  sessions: SessionSummary[]
  sessionsLoading: boolean
  sessionsError: string | null
  activeId: string | null
  view: ProjectionView
  connection: ConnectionState
  error: string | null
  usage: SessionUsage | null
  /** True while opening/subscribing a session; composer stays disabled. */
  switching: boolean
  canSend: boolean
  /**
   * Display-only assistant tail from the host stream channel (decision 0022).
   * Never persisted; cleared as soon as the projection, status, session or
   * stream-end makes it stale.
   */
  streaming: StreamingTail | null
}

export interface SessionManager {
  getState: () => SessionManagerState
  subscribe: (listener: (state: SessionManagerState) => void) => () => void
  start: () => Promise<void>
  dispose: () => void
  selectSession: (id: string) => Promise<void>
  createSession: () => Promise<void>
  refreshSessions: () => Promise<void>
  refreshUsage: (sessionId?: string | null) => Promise<void>
  sendMessage: (text: string) => Promise<void>
  cancelRun: () => Promise<void>
  resync: () => Promise<void>
  clearError: () => void
  /** Applies one raw `witcode://stream-delta` payload (invalid ones are ignored). */
  applyStreamDelta: (payload: unknown) => void
  /** Applies one raw `witcode://stream-end` payload (invalid ones are ignored). */
  applyStreamEnd: (payload: unknown) => void
}

export interface SessionManagerOptions {
  transport: ProjectionTransport
  storage?: SessionManagerStorage | null
}

const EMPTY_VIEW: ProjectionView = {
  gen: null,
  rev: null,
  state: null,
  status: 'idle',
  resyncReason: null,
}

function browserStorage(): SessionManagerStorage | null {
  if (typeof window === 'undefined') return null
  try {
    return window.localStorage
  } catch {
    return null
  }
}

export function readStoredActiveSessionId(
  storage: SessionManagerStorage | null,
): string | null {
  if (!storage) return null
  try {
    const value = storage.getItem(ACTIVE_SESSION_STORAGE_KEY)?.trim() ?? ''
    return value.length > 0 ? value : null
  } catch {
    return null
  }
}

export function writeStoredActiveSessionId(
  storage: SessionManagerStorage | null,
  sessionId: string | null,
): void {
  if (!storage) return
  try {
    if (sessionId === null) storage.removeItem(ACTIVE_SESSION_STORAGE_KEY)
    else storage.setItem(ACTIVE_SESSION_STORAGE_KEY, sessionId)
  } catch {
    // Private mode/quota: the selection still works for this page lifetime.
  }
}

function initialState(mode: TransportMode): SessionManagerState {
  return {
    mode,
    sessions: [],
    sessionsLoading: true,
    sessionsError: null,
    activeId: null,
    view: EMPTY_VIEW,
    connection: 'connecting',
    error: null,
    usage: null,
    switching: false,
    canSend: false,
    streaming: null,
  }
}

export function createSessionManager(options: SessionManagerOptions): SessionManager {
  const transport = options.transport
  const storage = options.storage === undefined ? browserStorage() : options.storage

  let state = initialState(transport.mode)
  const listeners = new Set<(state: SessionManagerState) => void>()

  let lifecycle = 0
  let booting: Promise<void> | null = null
  let creating: Promise<void> | null = null
  let client: ProjectionClient | null = null
  let detachView: (() => void) | null = null
  let detachSubscription: (() => void) | null = null
  let detachStream: (() => void) | null = null
  /**
   * Assistant-message count when the current tail started. When the projection
   * grows past it, the authoritative message has landed and the tail is stale.
   */
  let streamBaseline: number | null = null
  let refreshSeq = 0
  let usageSeq = 0
  let syncing = false
  let newSessionPromise: Promise<unknown> | null = null
  let lastCreatedId: string | null = null

  function emit(patch: Partial<SessionManagerState>): void {
    const next: SessionManagerState = { ...state, ...patch }
    next.canSend =
      next.view.status === 'ready' &&
      next.view.state !== null &&
      next.view.state.status !== 'closed' &&
      !next.switching
    state = next
    for (const listener of [...listeners]) listener(state)
  }

  /** Drops the streaming tail without touching the projection or the network. */
  function clearStreaming(): boolean {
    streamBaseline = null
    if (state.streaming === null) return false
    emit({ streaming: null })
    return true
  }

  function assistantCount(view: ProjectionView): number {
    const messages = view.state?.messages ?? []
    return messages.filter((message) => message.role === 'assistant').length
  }

  function detachCurrent(): void {
    detachView?.()
    detachView = null
    const detach = detachSubscription
    detachSubscription = null
    detach?.()
    const detachStreamFn = detachStream
    detachStream = null
    detachStreamFn?.()
    client = null
    clearStreaming()
  }

  function openNewSession(): Promise<unknown> {
    if (!newSessionPromise) {
      // StrictMode boots the app twice; share the in-flight create so the first
      // run does not leave an orphan session behind.
      newSessionPromise = transport.open(null).finally(() => {
        newSessionPromise = null
      })
    }
    return newSessionPromise
  }

  async function syncSnapshot(): Promise<void> {
    const sessionId = state.activeId
    const activeClient = client
    if (!sessionId || !activeClient) return
    if (syncing) return
    syncing = true
    const token = lifecycle
    // A resync may have lost stream frames; drop the tail before refetching.
    clearStreaming()
    emit({ connection: 'resyncing' })
    try {
      const snapshot = await transport.fetchSnapshot(sessionId)
      if (token !== lifecycle || client !== activeClient) return
      activeClient.applyMessage(snapshot)
      if (activeClient.getView().status !== 'ready') {
        throw new Error('快照无效，无法恢复投影')
      }
      emit({ connection: 'connected', error: null })
    } catch (err) {
      if (token !== lifecycle) return
      emit({ connection: 'error', error: `重新同步失败：${formatError(err)}` })
    } finally {
      syncing = false
    }
  }

  function publishView(view: ProjectionView): void {
    const previousViewStatus = state.view.status
    const previousSessionStatus = state.view.state?.status ?? null
    const nextSessionStatus = view.state?.status ?? null
    const patch: Partial<SessionManagerState> = { view }

    if (view.status === 'resync_required') {
      patch.connection = 'resyncing'
    } else if (
      view.status === 'ready' &&
      previousViewStatus === 'resync_required' &&
      state.connection === 'resyncing'
    ) {
      patch.connection = 'connected'
    }

    // The stream tail is display-only; drop it as soon as the projection or the
    // session status makes it stale (decision 0022). Clearing never fetches.
    if (
      state.streaming !== null &&
      (view.status === 'resync_required' ||
        nextSessionStatus !== 'running' ||
        (streamBaseline !== null && assistantCount(view) > streamBaseline))
    ) {
      streamBaseline = null
      patch.streaming = null
    }

    emit(patch)

    if (view.status === 'resync_required' && previousViewStatus !== 'resync_required') {
      void syncSnapshot()
    }

    // A turn just settled: refresh list ordering and usage once.
    if (
      previousSessionStatus === 'running' &&
      nextSessionStatus !== 'running' &&
      state.activeId !== null
    ) {
      void refreshSessions()
      void refreshUsage(state.activeId)
    }
  }

  async function refreshUsage(sessionId: string | null = state.activeId): Promise<void> {
    if (!sessionId) return
    const seq = ++usageSeq
    try {
      const usage = await transport.fetchUsage(sessionId)
      if (seq !== usageSeq || state.activeId !== sessionId) return
      emit({ usage })
    } catch {
      // Usage is optional metadata (host command may be absent on older cores);
      // never break the shell because of it.
    }
  }

  async function refreshSessions(): Promise<void> {
    const seq = ++refreshSeq
    try {
      const sessions = await transport.listSessions()
      if (seq !== refreshSeq) return
      emit({ sessions, sessionsLoading: false, sessionsError: null })
    } catch (err) {
      if (seq !== refreshSeq) return
      emit({
        sessionsLoading: false,
        sessionsError: `会话列表加载失败：${formatError(err)}`,
      })
    }
  }

  async function openSession(sessionId: string | null): Promise<void> {
    const token = ++lifecycle
    detachCurrent()
    emit({
      switching: true,
      connection: 'connecting',
      error: null,
      usage: null,
      streaming: null,
    })

    const activeClient = createProjectionClient()
    client = activeClient

    try {
      const snapshot =
        sessionId === null ? await openNewSession() : await transport.open(sessionId)
      if (token !== lifecycle || client !== activeClient) return

      activeClient.applyMessage(snapshot)
      const view = activeClient.getView()
      if (view.status !== 'ready' || view.state === null) {
        throw new Error('projection_open 未返回有效 snapshot')
      }
      const actualId = view.state.session_id

      const detach = await transport.subscribe(actualId, (message) => {
        if (client === activeClient) activeClient.applyMessage(message)
      })
      if (token !== lifecycle || client !== activeClient) {
        detach()
        return
      }

      detachSubscription = detach
      detachView = activeClient.subscribe(publishView)
      // Stream events are host-global; the manager filters by active session.
      if (typeof transport.subscribeStream === 'function') {
        try {
          const detachStreamFn = await transport.subscribeStream(
            applyStreamDelta,
            applyStreamEnd,
          )
          if (token !== lifecycle || client !== activeClient) {
            detachStreamFn()
          } else {
            detachStream = detachStreamFn
          }
        } catch {
          // Streaming is a display enhancement: without it the projection still
          // renders the final assistant message.
        }
      }
      if (sessionId === null) lastCreatedId = actualId
      writeStoredActiveSessionId(storage, actualId)
      emit({
        activeId: actualId,
        switching: false,
        connection: 'connected',
        error: null,
        view: activeClient.getView(),
      })
      void refreshUsage(actualId)
      void refreshSessions()
    } catch (err) {
      if (token !== lifecycle) return
      emit({
        switching: false,
        connection: 'error',
        error: `投影连接失败：${formatError(err)}`,
      })
    }
  }

  async function boot(): Promise<void> {
    const token = ++lifecycle
    emit({ sessionsLoading: true, sessionsError: null })

    let sessions: SessionSummary[]
    try {
      sessions = await transport.listSessions()
    } catch (err) {
      if (token !== lifecycle) return
      emit({
        sessionsLoading: false,
        sessionsError: `会话列表加载失败：${formatError(err)}`,
        connection: 'error',
      })
      return
    }
    if (token !== lifecycle) return

    emit({ sessions, sessionsLoading: false, sessionsError: null })

    const storedActive = readStoredActiveSessionId(storage)
    const legacy = readStoredSessionId(storage)
    const candidates = [storedActive, legacy]
    const target =
      candidates.find(
        (id): id is string => id !== null && sessions.some((session) => session.id === id),
      ) ??
      sessions[0]?.id ??
      lastCreatedId

    await openSession(target ?? null)
  }

  function start(): Promise<void> {
    if (booting) {
      return booting.then(() => {
        // dispose() in between interrupts the shared boot; retry for the new
        // lifecycle (StrictMode mounts twice in development).
        if (detachSubscription !== null && client !== null) return
        return start()
      })
    }
    if (detachSubscription !== null && client !== null) return Promise.resolve()
    booting = boot().finally(() => {
      booting = null
    })
    return booting
  }

  function dispose(): void {
    lifecycle += 1
    detachCurrent()
  }

  async function selectSession(id: string): Promise<void> {
    if (id === state.activeId && client !== null) return
    await openSession(id)
  }

  function createSession(): Promise<void> {
    if (creating) return creating
    creating = (async () => {
      await openSession(null)
      if (state.activeId !== null) {
        await refreshSessions()
      }
    })().finally(() => {
      creating = null
    })
    return creating
  }

  async function submit(intent: UserIntent): Promise<void> {
    const sessionId = state.activeId
    if (!sessionId) throw new Error('会话尚未就绪')
    await transport.submitIntent(sessionId, intent)
  }

  async function sendMessage(text: string): Promise<void> {
    if (!state.activeId) throw new Error('会话尚未就绪')
    if (text.trim().length === 0) throw new Error('消息不能为空')
    if (text.length > MAX_MESSAGE_CHARS) {
      throw new Error(`消息超过 ${MAX_MESSAGE_CHARS} 字符上限`)
    }
    emit({ error: null })
    try {
      await submit({ type: 'send_message', text })
    } catch (err) {
      const message = `发送失败：${formatError(err)}`
      emit({ error: message })
      throw new Error(message, { cause: err })
    }
  }

  async function cancelRun(): Promise<void> {
    if (!state.activeId) return
    try {
      await submit({ type: 'cancel_run' })
    } catch (err) {
      emit({ error: `中断失败：${formatError(err)}` })
    }
  }

  async function resync(): Promise<void> {
    if (!state.activeId) return
    emit({ error: null })
    try {
      // Bumps the server generation and broadcasts resync_required.
      await submit({ type: 'resync' })
    } catch {
      // Older hosts may reject the intent; a direct snapshot fetch still works.
    }
    await syncSnapshot()
  }

  function clearError(): void {
    if (state.error !== null) emit({ error: null })
  }

  function applyStreamDelta(payload: unknown): void {
    const delta = normalizeStreamDelta(payload)
    if (delta === null) return
    if (state.activeId === null || delta.sessionId !== state.activeId) return
    // Each new tail (first delta, or a new turn/step) snapshots the projected
    // assistant count so the rule "message landed -> clear" compares against
    // the moment this tail actually started.
    const current = state.streaming
    if (
      current === null ||
      current.turnId !== delta.turnId ||
      current.step !== delta.step
    ) {
      streamBaseline = assistantCount(state.view)
    }
    const streaming = applyDelta(current, delta)
    emit({ streaming })
  }

  function applyStreamEnd(payload: unknown): void {
    const end = normalizeStreamEnd(payload)
    if (end === null) return
    if (state.activeId === null || end.sessionId !== state.activeId) return
    if (state.streaming !== null && state.streaming.turnId !== end.turnId) return
    // A completed step's final assistant message is projected immediately after
    // the stream end (decision 0022), often ~100ms later. Keep the finished tail
    // visible until the projection, a status change or the session lifecycle
    // clears it (see publishView) so the chat does not blink empty in between.
    if (end.reason === 'completed') return
    clearStreaming()
  }

  return {
    getState: () => state,
    subscribe: (listener) => {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    start,
    dispose,
    selectSession,
    createSession,
    refreshSessions,
    refreshUsage,
    sendMessage,
    cancelRun,
    resync,
    clearError,
    applyStreamDelta,
    applyStreamEnd,
  }
}

export interface UseSessionManagerOptions {
  /** Injectable for tests; defaults to the Tauri/mock adapter. */
  transport?: ProjectionTransport
  storage?: SessionManagerStorage | null
}

export type UseSessionManagerResult = SessionManagerState &
  Pick<
    SessionManager,
    | 'start'
    | 'dispose'
    | 'selectSession'
    | 'createSession'
    | 'refreshSessions'
    | 'refreshUsage'
    | 'sendMessage'
    | 'cancelRun'
    | 'resync'
    | 'clearError'
  >

/** Mounts one manager for the app shell and mirrors its state into React. */
export function useSessionManager(
  options: UseSessionManagerOptions = {},
): UseSessionManagerResult {
  const [manager] = useState<SessionManager>(() => {
    const managerOptions: SessionManagerOptions = {
      transport: options.transport ?? createProjectionTransport(),
    }
    if (options.storage !== undefined) managerOptions.storage = options.storage
    return createSessionManager(managerOptions)
  })

  const state = useSyncExternalStore(
    manager.subscribe,
    manager.getState,
    manager.getState,
  )

  useEffect(() => {
    void manager.start()
    return () => manager.dispose()
  }, [manager])

  useEffect(() => {
    if (typeof window === 'undefined') return
    const interval = window.setInterval(() => {
      if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
        return
      }
      void manager.refreshSessions()
    }, SESSION_LIST_REFRESH_MS)
    return () => window.clearInterval(interval)
  }, [manager])

  return {
    ...state,
    start: manager.start,
    dispose: manager.dispose,
    selectSession: manager.selectSession,
    createSession: manager.createSession,
    refreshSessions: manager.refreshSessions,
    refreshUsage: manager.refreshUsage,
    sendMessage: manager.sendMessage,
    cancelRun: manager.cancelRun,
    resync: manager.resync,
    clearError: manager.clearError,
  }
}

/** Re-exported for callers that only need the legacy storage key. */
export { SESSION_STORAGE_KEY }

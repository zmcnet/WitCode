import type { SessionSummary, SessionUsage } from '../app-shell/types'
import type { UserIntent } from './projection'

export type TransportMode = 'tauri' | 'mock'

/**
 * Boundary between the projection client and the host. Implementations return
 * raw payloads so the client remains the single place that validates and
 * applies projection messages.
 */
export interface ProjectionTransport {
  readonly mode: TransportMode
  /**
   * Opens an existing session or creates one when `sessionId` is null and
   * returns its first snapshot.
   */
  open: (sessionId: string | null) => Promise<unknown>
  /** Requests a fresh snapshot after a projection gap. */
  fetchSnapshot: (sessionId: string) => Promise<unknown>
  /**
   * Subscribes to projection messages. Resolves with a detach function.
   * The backend sends a snapshot first; the session manager also opens before
   * subscribing.
   */
  subscribe: (
    sessionId: string,
    onMessage: (message: unknown) => void,
  ) => Promise<() => void>
  /** Submits a user intent; never returns or mutates session state. */
  submitIntent: (sessionId: string, intent: UserIntent) => Promise<void>
  /** Lists persisted sessions, newest first (host sorts already). */
  listSessions: () => Promise<SessionSummary[]>
  /** Aggregated usage/cost counters for one session. */
  fetchUsage: (sessionId: string) => Promise<SessionUsage>
  /**
   * Optional non-persistent stream channel (decision 0022). Implementations
   * forward raw `witcode://stream-delta` / `witcode://stream-end` payloads and
   * resolve with a detach that removes both listeners. Transports without a
   * stream channel simply omit it; the session manager then renders only the
   * projection.
   */
  subscribeStream?: (
    onDelta: (payload: unknown) => void,
    onEnd: (payload: unknown) => void,
  ) => Promise<() => void>
}

export function formatError(error: unknown): string {
  if (error instanceof Error) return error.message
  if (typeof error === 'string') return error
  try {
    const serialized = JSON.stringify(error)
    return serialized ?? String(error)
  } catch {
    return String(error)
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** Reads the first defined string among protocol spelling aliases. */
function readString(
  source: Record<string, unknown>,
  ...keys: string[]
): string | null {
  for (const key of keys) {
    const value = source[key]
    if (typeof value === 'string') return value
  }
  return null
}

function readNumber(
  source: Record<string, unknown>,
  ...keys: string[]
): number {
  for (const key of keys) {
    const value = source[key]
    if (typeof value === 'number' && Number.isFinite(value)) return value
  }
  return 0
}

function nonNegativeInt(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 0
  return Math.trunc(value)
}

function nonNegativeNumber(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 0
  return value
}

/**
 * Normalizes one host `session_list` row. Accepts snake_case (Rust serde) and
 * camelCase (mock/hand-written payloads); invalid rows are dropped.
 */
export function normalizeSessionSummary(value: unknown): SessionSummary | null {
  if (!isRecord(value)) return null
  const id = readString(value, 'id')?.trim() ?? ''
  if (id.length === 0) return null

  const title = readString(value, 'title')?.trim() ?? ''
  const workspace = readString(value, 'workspace', 'workspace_path', 'workspacePath')?.trim() ?? ''
  const createdAt = readString(value, 'created_at', 'createdAt') ?? ''
  const updatedAt = readString(value, 'updated_at', 'updatedAt') ?? createdAt
  const status = readString(value, 'status') ?? 'active'

  return {
    id,
    title: title.length > 0 ? title : '新会话',
    workspace,
    createdAt,
    updatedAt,
    status,
    lastSeq: nonNegativeInt(readNumber(value, 'last_seq', 'lastSeq')),
    running: value.running === true,
  }
}

/** Parses a `session_list` response and sorts newest-first. */
export function normalizeSessionList(value: unknown): SessionSummary[] {
  const rows = Array.isArray(value)
    ? value
    : isRecord(value) && Array.isArray(value.sessions)
      ? value.sessions
      : []
  const seen = new Set<string>()
  const sessions: SessionSummary[] = []
  for (const row of rows) {
    const session = normalizeSessionSummary(row)
    if (!session || seen.has(session.id)) continue
    seen.add(session.id)
    sessions.push(session)
  }
  const timestamp = (iso: string): number => {
    const parsed = Date.parse(iso)
    return Number.isFinite(parsed) ? parsed : 0
  }
  return sessions.sort((a, b) => timestamp(b.updatedAt) - timestamp(a.updatedAt))
}

/** Parses `session_usage`; every missing counter is zero. */
export function normalizeSessionUsage(value: unknown): SessionUsage {
  if (!isRecord(value)) return emptySessionUsage()
  return {
    inputTokens: nonNegativeInt(readNumber(value, 'input_tokens', 'inputTokens')),
    cachedInputTokens: nonNegativeInt(
      readNumber(value, 'cached_input_tokens', 'cachedInputTokens'),
    ),
    cacheWriteInputTokens: nonNegativeInt(
      readNumber(value, 'cache_write_input_tokens', 'cacheWriteInputTokens'),
    ),
    outputTokens: nonNegativeInt(readNumber(value, 'output_tokens', 'outputTokens')),
    costUsd: nonNegativeNumber(readNumber(value, 'cost_usd', 'costUsd')),
    currency: (readString(value, 'currency') ?? '').toUpperCase(),
    turns: nonNegativeInt(readNumber(value, 'turns')),
    steps: nonNegativeInt(readNumber(value, 'steps')),
  }
}

export function emptySessionUsage(): SessionUsage {
  return {
    inputTokens: 0,
    cachedInputTokens: 0,
    cacheWriteInputTokens: 0,
    outputTokens: 0,
    costUsd: 0,
    currency: '',
    turns: 0,
    steps: 0,
  }
}

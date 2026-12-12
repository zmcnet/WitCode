/**
 * Web read-only share transport (decision 0017 §8).
 *
 * Core returns `ShareStatus`/`ShareInfo` with camelCase fields; parsers also
 * accept snake_case for safety while C lands. The share is always loopback +
 * token only: the UI never exposes an execute route.
 */
import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'
import { ACTIVE_SESSION_STORAGE_KEY } from '../lib/sessionManager'

export const SHARE_COMMANDS = {
  start: 'web_share_start',
  stop: 'web_share_stop',
  status: 'web_share_status',
} as const

export const SHARE_EXECUTION_LOCATION = '本机 · 只读'

export interface ShareStatus {
  running: boolean
  url: string | null
  token: string | null
  port: number | null
  sessionId: string | null
  executionLocation: string
}

export interface ShareApi {
  readonly mode: 'tauri' | 'mock'
  status: () => Promise<ShareStatus>
  start: (sessionId: string) => Promise<ShareStatus>
  stop: () => Promise<ShareStatus>
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    return null
  }
  return value as Record<string, unknown>
}

function pick(record: Record<string, unknown>, ...keys: string[]): unknown {
  for (const key of keys) {
    if (Object.prototype.hasOwnProperty.call(record, key)) return record[key]
  }
  return undefined
}

function optionalText(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value : null
}

function optionalPort(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value)) return null
  const port = Math.trunc(value)
  return port > 0 && port <= 65_535 ? port : null
}

export function inactiveShareStatus(): ShareStatus {
  return {
    running: false,
    url: null,
    token: null,
    port: null,
    sessionId: null,
    executionLocation: SHARE_EXECUTION_LOCATION,
  }
}

export function normalizeShareStatus(value: unknown): ShareStatus {
  const record = asRecord(value)
  if (record === null) return inactiveShareStatus()
  const url = optionalText(pick(record, 'url'))
  const token = optionalText(pick(record, 'token'))
  const runningRaw = pick(record, 'running', 'active', 'started')
  const running =
    typeof runningRaw === 'boolean'
      ? runningRaw
      : url !== null
        ? true
        : false
  return {
    running,
    url,
    token,
    port: optionalPort(pick(record, 'port')),
    sessionId: optionalText(pick(record, 'session_id', 'sessionId')),
    executionLocation:
      optionalText(
        pick(record, 'execution_location', 'executionLocation'),
      ) ?? SHARE_EXECUTION_LOCATION,
  }
}

/** `web_share_start` returns `{url, token, port}`; fill the session id in. */
export function normalizeStartedShare(
  value: unknown,
  sessionId: string,
): ShareStatus {
  const status = normalizeShareStatus(value)
  return {
    ...status,
    running: true,
    sessionId: status.sessionId ?? sessionId,
    executionLocation: status.executionLocation,
  }
}

/** Recovers the token from `.../share/<token>/<session>/` when needed. */
export function tokenFromShareUrl(url: string | null): string | null {
  if (url === null) return null
  const match = /\/share\/([^/]+)\//.exec(url)
  return match?.[1] ?? null
}

/** Masks a token for display; the full value stays in the URL field. */
export function maskShareToken(token: string | null): string {
  if (token === null || token.length === 0) return '—'
  if (token.length <= 8) return '••••••'
  return `${token.slice(0, 4)}…${token.slice(-4)}`
}

/** Active session persisted by the H2 shell; empty before the first session. */
export function readActiveSessionId(): string | null {
  if (typeof window === 'undefined') return null
  try {
    const value = window.localStorage
      .getItem(ACTIVE_SESSION_STORAGE_KEY)
      ?.trim()
    return value !== undefined && value.length > 0 ? value : null
  } catch {
    return null
  }
}

function createTauriShareApi(): ShareApi {
  return {
    mode: 'tauri',

    status: async () =>
      normalizeShareStatus(await invoke<unknown>(SHARE_COMMANDS.status)),

    start: async (sessionId) =>
      normalizeStartedShare(
        await invoke<unknown>(SHARE_COMMANDS.start, { sessionId }),
        sessionId,
      ),

    stop: async () => {
      await invoke<void>(SHARE_COMMANDS.stop)
      return inactiveShareStatus()
    },
  }
}

function createMockShareApi(): ShareApi {
  let running: ShareStatus | null = null

  const build = (sessionId: string): ShareStatus => {
    const bytes: string[] = []
    for (let index = 0; index < 32; index += 1) {
      bytes.push(
        Math.floor(Math.random() * 256)
          .toString(16)
          .padStart(2, '0'),
      )
    }
    const token = bytes.join('')
    const port = 40_000 + Math.floor(Math.random() * 20_000)
    return {
      running: true,
      url: `http://127.0.0.1:${port}/share/${token}/${sessionId}/`,
      token,
      port,
      sessionId,
      executionLocation: SHARE_EXECUTION_LOCATION,
    }
  }

  return {
    mode: 'mock',

    status: async () =>
      running === null ? inactiveShareStatus() : { ...running },

    start: async (sessionId) => {
      if (running !== null) {
        throw new Error(`已有分享在运行：${running.url ?? ''}（请先停止）`)
      }
      if (sessionId.trim().length === 0) {
        throw new Error('会话尚未就绪')
      }
      running = build(sessionId)
      return { ...running }
    },

    stop: async () => {
      running = null
      return inactiveShareStatus()
    },
  }
}

export function createShareApi(): ShareApi {
  return hasTauriRuntime() ? createTauriShareApi() : createMockShareApi()
}

/** Normalizes share command failures for the settings panel. */
export function shareErrorMessage(error: unknown): string {
  return formatError(error)
}

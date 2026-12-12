/**
 * Read-only transport for the Web share.
 *
 * The token is part of the URL path. We extract it explicitly so the request
 * is built from the current share route rather than from a broad relative URL
 * (which would break on the slash-free page form). There is deliberately one
 * endpoint and one method: `GET .../api/session`.
 */
import { parseSharePayload, type SharePayload } from './types'

export type Fetcher = (input: string, init?: RequestInit) => Promise<Response>

export interface ShareLocation {
  token: string
  sessionId: string
}

/** Matches `/share/<64 hex token>/<session id>/` with or without a trailing slash. */
export function parseSharePath(pathname: string): ShareLocation | null {
  const match = /^\/share\/([0-9a-fA-F]{64})\/([0-9a-fA-F-]{36})\/?$/.exec(pathname)
  if (match === null) return null
  const token = match[1]
  const sessionId = match[2]
  if (token === undefined || sessionId === undefined) return null
  return { token, sessionId }
}

/** Masks the token for display; the full token never leaves the URL path. */
export function maskShareToken(token: string): string {
  if (token.length <= 8) return token
  return `${token.slice(0, 4)}…${token.slice(-4)}`
}

/**
 * Builds the one read-only endpoint. The explicit share-route form is used
 * when the URL matches; otherwise a trailing slash is added so `api/session`
 * resolves under the session, not under its parent.
 */
export function sessionApiUrl(
  pathname: string = window.location.pathname,
  origin: string = window.location.origin,
): string {
  const share = parseSharePath(pathname)
  if (share !== null) {
    return `${origin}/share/${share.token}/${share.sessionId}/api/session`
  }
  const base = pathname.endsWith('/') ? pathname : `${pathname}/`
  return new URL('api/session', `${origin}${base}`).toString()
}

/** Fetches and validates the snapshot; every failure is a readable error. */
export async function fetchShareSession(
  fetcher: Fetcher = (input, init) => fetch(input, init),
  pathname: string = window.location.pathname,
  origin: string = window.location.origin,
): Promise<SharePayload> {
  let response: Response
  try {
    response = await fetcher(sessionApiUrl(pathname, origin), {
      method: 'GET',
      headers: { Accept: 'application/json' },
      cache: 'no-store',
      credentials: 'same-origin',
      referrerPolicy: 'no-referrer',
    })
  } catch {
    throw new Error('无法连接本机分享服务')
  }
  if (!response.ok) {
    throw new Error(
      response.status === 404
        ? '分享链接无效或已停止'
        : `读取分享失败（HTTP ${response.status}）`,
    )
  }
  let value: unknown
  try {
    value = await response.json()
  } catch {
    throw new Error('分享数据不是有效的 JSON')
  }
  return parseSharePayload(value)
}

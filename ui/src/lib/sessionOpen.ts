/**
 * Session-open coordination for the desktop transport.
 *
 * `projection_open` without a session id creates a new session. React
 * StrictMode mounts effects twice and HMR can remount the app, so the UI must:
 *
 * 1. share a single in-flight open promise per page (module-level closure),
 * 2. persist the first returned `session_id`, and
 * 3. pass it back on later opens so reloads/remounts reuse the same session.
 *
 * The opener is transport-agnostic and testable with an injected storage.
 */
import { normalizeProjectionMessage } from './projection'

/** Canonical hyphenated UUID, matching `is_valid_session_id` in core. */
const SESSION_ID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/

export const SESSION_STORAGE_KEY = 'witcode.projection.session_id'

export interface SessionIdStorage {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

/**
 * Reads a stored session id, discarding values the Rust command would reject.
 * Storage failures are treated as "no stored id".
 */
export function readStoredSessionId(
  storage: SessionIdStorage | null,
): string | null {
  if (!storage) return null
  try {
    const value = storage.getItem(SESSION_STORAGE_KEY)
    if (value === null) return null
    if (SESSION_ID_PATTERN.test(value)) return value
    // A stale/malformed id would make `projection_open` fail; drop it.
    storage.removeItem(SESSION_STORAGE_KEY)
    return null
  } catch {
    return null
  }
}

/** Persists `state.session_id` from a snapshot returned by `projection_open`. */
export function rememberSessionId(
  storage: SessionIdStorage | null,
  snapshot: unknown,
): void {
  if (!storage) return
  const message = normalizeProjectionMessage(snapshot)
  if (!message || message.type !== 'snapshot') return
  try {
    storage.setItem(SESSION_STORAGE_KEY, message.state.session_id)
  } catch {
    // Storage can be unavailable (private mode); the session still works for
    // this page lifetime.
  }
}

/**
 * Creates an opener with a single in-flight request. Concurrent callers
 * (StrictMode's double effect, remounts during startup) receive the same
 * promise; once it settles the next call opens with the persisted id.
 */
export function createSessionOpener(
  open: (sessionId: string | null) => Promise<unknown>,
  storage: SessionIdStorage | null,
): () => Promise<unknown> {
  let inFlight: Promise<unknown> | null = null

  return () => {
    if (inFlight) return inFlight

    const storedSessionId = readStoredSessionId(storage)
    const request = open(storedSessionId)
    inFlight = request

    const settle = (): void => {
      if (inFlight === request) inFlight = null
    }

    void request
      .then((snapshot) => {
        rememberSessionId(storage, snapshot)
        settle()
      })
      .catch(settle)

    return request
  }
}

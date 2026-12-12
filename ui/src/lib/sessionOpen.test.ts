import { describe, expect, it, vi } from 'vitest'
import {
  SESSION_STORAGE_KEY,
  createSessionOpener,
  readStoredSessionId,
  rememberSessionId,
  type SessionIdStorage,
} from './sessionOpen'

const SESSION_ID = '0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b'

function makeStorage(
  initial: Record<string, string> = {},
): SessionIdStorage & { entries: Map<string, string> } {
  const entries = new Map(Object.entries(initial))
  return {
    entries,
    getItem: (key) => entries.get(key) ?? null,
    setItem: (key, value) => {
      entries.set(key, value)
    },
    removeItem: (key) => {
      entries.delete(key)
    },
  }
}

function snapshot(sessionId: string): unknown {
  return {
    type: 'snapshot',
    gen: 1,
    rev: 0,
    state: {
      session_id: sessionId,
      status: 'idle',
      messages: [],
      inbox: [],
      last_seq: 0,
    },
  }
}

describe('session opener', () => {
  it('shares one in-flight projection_open between concurrent callers', async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const open = vi.fn(async (sessionId: string | null) => {
      expect(sessionId).toBeNull()
      await gate
      return snapshot(SESSION_ID)
    })
    const opener = createSessionOpener(open, makeStorage())

    const first = opener()
    const second = opener()

    expect(open).toHaveBeenCalledTimes(1)
    expect(second).toBe(first)

    release()
    await expect(first).resolves.toEqual(snapshot(SESSION_ID))
  })

  it('persists the returned session id and passes it to the next open', async () => {
    const storage = makeStorage()
    const open = vi.fn(async () => snapshot(SESSION_ID))
    const opener = createSessionOpener(open, storage)

    await opener()
    expect(storage.getItem(SESSION_STORAGE_KEY)).toBe(SESSION_ID)

    await Promise.resolve()
    await opener()

    expect(open).toHaveBeenNthCalledWith(1, null)
    expect(open).toHaveBeenNthCalledWith(2, SESSION_ID)
    expect(open).toHaveBeenCalledTimes(2)
  })

  it('reuses an already-stored id on the first call after a reload', async () => {
    const storage = makeStorage({ [SESSION_STORAGE_KEY]: SESSION_ID })
    const open = vi.fn(async () => snapshot(SESSION_ID))
    const opener = createSessionOpener(open, storage)

    await opener()

    expect(open).toHaveBeenCalledTimes(1)
    expect(open).toHaveBeenCalledWith(SESSION_ID)
  })

  it('drops malformed stored ids instead of sending them to Rust', async () => {
    const storage = makeStorage({ [SESSION_STORAGE_KEY]: 'not-a-uuid' })

    expect(readStoredSessionId(storage)).toBeNull()
    expect(storage.getItem(SESSION_STORAGE_KEY)).toBeNull()

    const open = vi.fn(async () => snapshot(SESSION_ID))
    await createSessionOpener(open, storage)()

    expect(open).toHaveBeenCalledWith(null)
  })

  it('retries after a rejected open instead of caching the failure', async () => {
    const storage = makeStorage()
    const open = vi
      .fn<(sessionId: string | null) => Promise<unknown>>()
      .mockRejectedValueOnce(new Error('core unavailable'))
      .mockResolvedValueOnce(snapshot(SESSION_ID))
    const opener = createSessionOpener(open, storage)

    await expect(opener()).rejects.toThrow('core unavailable')
    await Promise.resolve()
    await expect(opener()).resolves.toEqual(snapshot(SESSION_ID))

    expect(open).toHaveBeenCalledTimes(2)
    expect(open).toHaveBeenNthCalledWith(1, null)
    expect(open).toHaveBeenNthCalledWith(2, null)
  })

  it('only persists a real snapshot session id', async () => {
    const storage = makeStorage()

    rememberSessionId(storage, { type: 'delta', gen: 1, base_rev: 0, patch: [] })
    expect(storage.getItem(SESSION_STORAGE_KEY)).toBeNull()

    rememberSessionId(storage, snapshot(SESSION_ID))
    expect(storage.getItem(SESSION_STORAGE_KEY)).toBe(SESSION_ID)
  })

  it('keeps working when storage is unavailable', async () => {
    const open = vi.fn(async () => snapshot(SESSION_ID))
    const opener = createSessionOpener(open, null)

    await expect(opener()).resolves.toEqual(snapshot(SESSION_ID))
    await Promise.resolve()
    await expect(opener()).resolves.toEqual(snapshot(SESSION_ID))

    expect(open).toHaveBeenCalledTimes(2)
    expect(open).toHaveBeenLastCalledWith(null)
  })
})

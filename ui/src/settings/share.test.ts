// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from 'vitest'
import { ACTIVE_SESSION_STORAGE_KEY } from '../lib/sessionManager'
import {
  maskShareToken,
  normalizeShareStatus,
  normalizeStartedShare,
  readActiveSessionId,
  tokenFromShareUrl,
} from './share'

beforeEach(() => {
  window.localStorage.clear()
})

describe('share status normalizers', () => {
  it('reads camelCase running status from core', () => {
    const status = normalizeShareStatus({
      running: true,
      url: 'http://127.0.0.1:4000/share/token/session-1/',
      token: 'token',
      port: 4000,
      sessionId: 'session-1',
      executionLocation: '本机 · 只读',
    })
    expect(status).toMatchObject({
      running: true,
      sessionId: 'session-1',
      port: 4000,
      executionLocation: '本机 · 只读',
    })
  })

  it('accepts snake_case and treats an URL as running', () => {
    const status = normalizeShareStatus({
      session_id: 'session-1',
      url: 'http://127.0.0.1:4000/share/token/session-1/',
    })
    expect(status.running).toBe(true)
    expect(status.sessionId).toBe('session-1')
  })

  it('returns an inactive status for null or stopped payloads', () => {
    expect(normalizeShareStatus(null).running).toBe(false)
    expect(normalizeShareStatus({ running: false }).running).toBe(false)
  })

  it('fills the session id into a start result', () => {
    const status = normalizeStartedShare(
      { url: 'http://127.0.0.1:4000/share/token/session-1/', token: 'token', port: 4000 },
      'session-1',
    )
    expect(status.running).toBe(true)
    expect(status.sessionId).toBe('session-1')
  })

  it('extracts and masks the URL token', () => {
    const url = 'http://127.0.0.1:4000/share/abcdef0123456789/session-1/'
    expect(tokenFromShareUrl(url)).toBe('abcdef0123456789')
    expect(tokenFromShareUrl(null)).toBeNull()
    expect(maskShareToken('abcdef0123456789')).toBe('abcd…6789')
    expect(maskShareToken(null)).toBe('—')
  })

  it('reads the persisted active session id', () => {
    expect(readActiveSessionId()).toBeNull()
    window.localStorage.setItem(ACTIVE_SESSION_STORAGE_KEY, ' session-9 ')
    expect(readActiveSessionId()).toBe('session-9')
  })
})

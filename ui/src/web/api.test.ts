// @vitest-environment jsdom
import { describe, expect, it } from 'vitest'

import {
  fetchShareSession,
  maskShareToken,
  parseSharePath,
  sessionApiUrl,
  type Fetcher,
} from './api'
import { groupTurns, parseSharePayload } from './types'

const TOKEN = 'a'.repeat(64)
const SESSION = '0199c0f0-0000-7000-8000-0000000000aa'
const ORIGIN = 'http://127.0.0.1:41234'

const payload = {
  sessionId: SESSION,
  title: '只读会话',
  workspace: 'C:/work/witcode',
  status: 'idle',
  lastSeq: 9,
  executionLocation: '本机 · 只读',
  messages: [
    { role: 'user', content: '请检查构建' },
    { role: 'assistant', content: '已检查' },
    { role: 'tool', content: 'ok' },
  ],
}

describe('share location and endpoint', () => {
  it('extracts the token from the share path with or without a trailing slash', () => {
    expect(parseSharePath(`/share/${TOKEN}/${SESSION}/`)).toEqual({
      token: TOKEN,
      sessionId: SESSION,
    })
    expect(parseSharePath(`/share/${TOKEN}/${SESSION}`)).toEqual({
      token: TOKEN,
      sessionId: SESSION,
    })
  })

  it('rejects a wrong token length, extra segments and unrelated paths', () => {
    expect(parseSharePath(`/share/${'a'.repeat(63)}/${SESSION}/`)).toBeNull()
    expect(parseSharePath(`/share/${TOKEN}/${SESSION}/api/session`)).toBeNull()
    expect(parseSharePath('/share/token/session/')).toBeNull()
    expect(parseSharePath('/')).toBeNull()
  })

  it('builds the one read-only endpoint from the extracted route', () => {
    expect(sessionApiUrl(`/share/${TOKEN}/${SESSION}/`, ORIGIN)).toBe(
      `${ORIGIN}/share/${TOKEN}/${SESSION}/api/session`,
    )
    // The slash-free page form still resolves under the session.
    expect(sessionApiUrl(`/share/${TOKEN}/${SESSION}`, ORIGIN)).toBe(
      `${ORIGIN}/share/${TOKEN}/${SESSION}/api/session`,
    )
    expect(sessionApiUrl('/fallback', ORIGIN)).toBe(`${ORIGIN}/fallback/api/session`)
  })

  it('masks tokens for display', () => {
    expect(maskShareToken(TOKEN)).toBe('aaaa…aaaa')
    expect(maskShareToken('short')).toBe('short')
  })
})

describe('read-only fetch', () => {
  it('issues exactly one GET to api/session and validates the payload', async () => {
    const calls: { input: string; init: RequestInit | undefined }[] = []
    const fetcher: Fetcher = async (input, init) => {
      calls.push({ input, init })
      return {
        ok: true,
        status: 200,
        json: async () => payload,
      } as unknown as Response
    }

    const result = await fetchShareSession(fetcher, `/share/${TOKEN}/${SESSION}/`, ORIGIN)
    expect(result.sessionId).toBe(SESSION)
    expect(result.messages).toHaveLength(3)
    expect(calls).toHaveLength(1)
    expect(calls[0]?.input).toBe(`${ORIGIN}/share/${TOKEN}/${SESSION}/api/session`)
    expect(calls[0]?.init?.method).toBe('GET')
    expect(calls[0]?.init?.body).toBeUndefined()
    expect(calls[0]?.init?.cache).toBe('no-store')
  })

  it('turns 404 and malformed responses into readable errors', async () => {
    const notFound: Fetcher = async () =>
      ({ ok: false, status: 404, json: async () => ({}) }) as unknown as Response
    await expect(fetchShareSession(notFound, `/share/${TOKEN}/${SESSION}/`, ORIGIN)).rejects.toThrow(
      '分享链接无效或已停止',
    )

    const broken: Fetcher = async () =>
      ({
        ok: true,
        status: 200,
        json: async () => {
          throw new Error('bad json')
        },
      }) as unknown as Response
    await expect(fetchShareSession(broken, `/share/${TOKEN}/${SESSION}/`, ORIGIN)).rejects.toThrow(
      '分享数据不是有效的 JSON',
    )
  })
})

describe('payload contract', () => {
  it('groups each user message into a turn and keeps tool records with it', () => {
    const parsed = parseSharePayload(payload)
    const turns = groupTurns(parsed.messages)
    expect(turns).toHaveLength(1)
    expect(turns[0]?.index).toBe(1)
    expect(turns[0]?.messages.map(item => item.message.role)).toEqual([
      'user',
      'assistant',
      'tool',
    ])
  })

  it('starts a new turn for every user message', () => {
    const parsed = parseSharePayload({
      ...payload,
      messages: [
        { role: 'user', content: '一' },
        { role: 'assistant', content: '答' },
        { role: 'user', content: '二' },
      ],
    })
    expect(groupTurns(parsed.messages).map(turn => turn.index)).toEqual([1, 2])
  })

  it('rejects malformed message rows instead of silently dropping them', () => {
    expect(() => parseSharePayload({ messages: [{ role: 'user' }] })).toThrow(
      '第 1 条消息缺少 role 或 content',
    )
    expect(() => parseSharePayload({ messages: 'nope' })).toThrow('分享数据缺少消息列表')
    expect(() => parseSharePayload(null)).toThrow('分享数据格式无效')
  })
})

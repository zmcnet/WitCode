// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react'
import { ShareSection } from './ShareSection'
import {
  inactiveShareStatus,
  type ShareApi,
  type ShareStatus,
} from './share'

const URL =
  'http://127.0.0.1:41234/share/abcd1234efgh5678/session-1/'

const RUNNING: ShareStatus = {
  running: true,
  url: URL,
  token: 'abcd1234efgh5678',
  port: 41_234,
  sessionId: 'session-1',
  executionLocation: '本机 · 只读',
}

function makeApi(overrides: Partial<ShareApi> = {}): ShareApi {
  return {
    mode: 'mock',
    status: vi.fn(async () => inactiveShareStatus()),
    start: vi.fn(async () => RUNNING),
    stop: vi.fn(async () => inactiveShareStatus()),
    ...overrides,
  }
}

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

describe('ShareSection — read-only web share', () => {
  it('disables starting without an active session', async () => {
    const api = makeApi()
    render(<ShareSection api={api} sessionId={null} />)

    expect(await screen.findByText('未启动')).toBeTruthy()
    expect(screen.getByText('打开会话后才能启动分享。')).toBeTruthy()
    expect(
      (screen.getByRole('button', { name: '启动分享' }) as HTMLButtonElement)
        .disabled,
    ).toBe(true)
  })

  it('starts sharing, marks it local/read-only, masks the token and copies the URL', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    const start = vi.fn(async () => RUNNING)
    const api = makeApi({ start })
    render(<ShareSection api={api} sessionId="session-1" />)

    fireEvent.click(
      await screen.findByRole('button', { name: '启动分享' }),
    )
    await waitFor(() => {
      expect(start).toHaveBeenCalledWith('session-1')
    })

    expect(await screen.findByText('运行中')).toBeTruthy()
    expect(screen.getByText('本机 · 只读')).toBeTruthy()
    expect(
      (screen.getByLabelText('分享 URL') as HTMLInputElement).value,
    ).toBe(URL)
    expect(screen.getByText('abcd…5678')).toBeTruthy()
    expect(
      (screen.getByRole('button', { name: '启动分享' }) as HTMLButtonElement)
        .disabled,
    ).toBe(true)

    fireEvent.click(screen.getByRole('button', { name: '复制链接' }))
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(URL)
    })
    expect(screen.getByText('已复制')).toBeTruthy()
  })

  it('stops a running share and clears the URL', async () => {
    const stop = vi.fn(async () => inactiveShareStatus())
    const api = makeApi({
      status: vi.fn(async () => RUNNING),
      stop,
    })
    render(<ShareSection api={api} sessionId="session-1" />)

    expect(await screen.findByText('运行中')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '停止分享' }))

    await waitFor(() => expect(stop).toHaveBeenCalledTimes(1))
    expect(await screen.findByText('未启动')).toBeTruthy()
    expect(screen.queryByLabelText('分享 URL')).toBeNull()
  })

  it('shows a status error and retries the load', async () => {
    const status = vi
      .fn<ShareApi['status']>()
      .mockRejectedValueOnce(new Error('ipc unavailable'))
      .mockResolvedValueOnce(inactiveShareStatus())
    const api = makeApi({ status })
    render(<ShareSection api={api} sessionId="session-1" />)

    expect(
      await screen.findByText('分享操作失败：ipc unavailable'),
    ).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '重试' }))

    expect(await screen.findByText('未启动')).toBeTruthy()
    expect(status).toHaveBeenCalledTimes(2)
  })

  it('offers a retry that repeats the failed start', async () => {
    const start = vi
      .fn<ShareApi['start']>()
      .mockRejectedValueOnce(new Error('bind failed'))
      .mockResolvedValueOnce(RUNNING)
    const api = makeApi({ start })
    render(<ShareSection api={api} sessionId="session-1" />)

    fireEvent.click(
      await screen.findByRole('button', { name: '启动分享' }),
    )
    expect(
      await screen.findByText('分享操作失败：bind failed'),
    ).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '重试' }))
    await waitFor(() => expect(start).toHaveBeenCalledTimes(2))
    expect(await screen.findByText('运行中')).toBeTruthy()
  })

  it('derives and masks the token from the URL when status omits it', async () => {
    const api = makeApi({
      status: vi.fn(async () => ({
        ...RUNNING,
        url: 'http://127.0.0.1:41234/share/deadbeefcafe/session-1/',
        token: null,
      })),
    })
    render(<ShareSection api={api} sessionId="session-1" />)

    expect(await screen.findByText('dead…cafe')).toBeTruthy()
  })
})

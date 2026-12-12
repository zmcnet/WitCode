/**
 * Read-only Web share application: fetch the snapshot, own the local theme,
 * then hand everything to the presentational [`WebShell`].
 *
 * There is exactly one request (`GET api/session`). Loading and error states do
 * not expose any input or execution affordance.
 */
import { useEffect, useMemo, useState } from 'react'

import { BrandMark, IconLock, ThemeIcon } from './Icons'
import { fetchShareSession, parseSharePath, type Fetcher } from './api'
import type { SharePayload } from './types'
import {
  applyWebTheme,
  cycleTheme,
  initialTheme,
  persistTheme,
  safeStorage,
  themeLabel,
  type ThemeChoice,
} from './webTheme'
import { WebShell } from './WebShell'

export interface WebAppProps {
  initialTheme?: ThemeChoice
  fetcher?: Fetcher
  pathname?: string
  origin?: string
}

type LoadState =
  | { status: 'loading' }
  | { status: 'error'; message: string }
  | { status: 'ready'; payload: SharePayload }

export function WebApp({ initialTheme: initial, fetcher, pathname, origin }: WebAppProps) {
  const storage = useMemo(() => safeStorage(), [])
  const search = typeof window === 'undefined' ? '' : window.location.search
  const [theme, setTheme] = useState<ThemeChoice>(() => initial ?? initialTheme(search, storage))
  const [state, setState] = useState<LoadState>({ status: 'loading' })

  useEffect(() => {
    applyWebTheme(theme)
    persistTheme(theme, storage)
  }, [theme, storage])

  // `system` follows the OS after the first paint without a reload.
  useEffect(() => {
    if (theme !== 'system' || typeof window === 'undefined') return
    if (typeof window.matchMedia !== 'function') return
    const query = window.matchMedia('(prefers-color-scheme: light)')
    const onChange = () => applyWebTheme('system')
    query.addEventListener?.('change', onChange)
    return () => query.removeEventListener?.('change', onChange)
  }, [theme])

  useEffect(() => {
    let cancelled = false
    fetchShareSession(fetcher, pathname, origin)
      .then(payload => {
        if (!cancelled) setState({ status: 'ready', payload })
      })
      .catch((error: unknown) => {
        if (!cancelled) {
          setState({
            status: 'error',
            message: error instanceof Error ? error.message : '读取分享失败',
          })
        }
      })
    return () => {
      cancelled = true
    }
  }, [fetcher, origin, pathname])

  const themeButton = (
    <button
      type="button"
      className="web-icon-button"
      aria-label={`切换主题（当前：${themeLabel(theme)}）`}
      title={`主题：${themeLabel(theme)}`}
      onClick={() => setTheme(cycleTheme(theme))}
    >
      <ThemeIcon choice={theme} />
    </button>
  )

  if (state.status === 'loading') {
    return (
      <div className="web-state-page">
        <div className="web-state-brand">
          <BrandMark size={26} />
          <strong>WitCode</strong>
          <span>只读分享</span>
        </div>
        <div className="web-state-card" role="status">
          <span className="web-spinner" aria-hidden="true" />
          <h1>正在读取只读会话…</h1>
          <p>分享快照来自本机服务。</p>
        </div>
        <div className="web-state-utility">{themeButton}</div>
      </div>
    )
  }

  if (state.status === 'error') {
    return (
      <div className="web-state-page">
        <div className="web-state-brand">
          <BrandMark size={26} />
          <strong>WitCode</strong>
          <span>只读分享</span>
        </div>
        <div className="web-state-card web-state-error" role="alert">
          <span className="web-state-error-icon">
            <IconLock size={22} />
          </span>
          <h1>无法打开这个分享</h1>
          <p>{state.message}</p>
          <p className="web-state-hint">请确认分享仍在运行，并从 WitCode 重新复制链接。</p>
          <button type="button" className="web-state-action" onClick={() => window.location.reload()}>
            重新加载
          </button>
        </div>
        <div className="web-state-utility">{themeButton}</div>
      </div>
    )
  }

  const shareToken =
    parseSharePath(pathname ?? (typeof window === 'undefined' ? '' : window.location.pathname))
      ?.token ?? ''
  return (
    <WebShell
      payload={state.payload}
      theme={theme}
      onCycleTheme={() => setTheme(cycleTheme(theme))}
      shareToken={shareToken}
    />
  )
}

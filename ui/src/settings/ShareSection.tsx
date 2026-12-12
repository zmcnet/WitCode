import { useEffect, useRef, useState } from 'react'
import {
  inactiveShareStatus,
  maskShareToken,
  shareErrorMessage,
  tokenFromShareUrl,
  type ShareApi,
  type ShareStatus,
} from './share'

export interface ShareSectionProps {
  sessionId: string | null
  api: ShareApi
}

type ShareAction = 'start' | 'stop' | 'load'
type CopyState = 'idle' | 'copied' | 'error'

function legacyCopy(text: string): void {
  const element = document.createElement('textarea')
  element.value = text
  element.setAttribute('readonly', '')
  element.style.position = 'fixed'
  element.style.opacity = '0'
  document.body.appendChild(element)
  element.select()
  const copied = document.execCommand('copy')
  document.body.removeChild(element)
  if (!copied) throw new Error('copy failed')
}

/**
 * Settings page for the localhost read-only share (decision 0017 §8).
 * Starting requires an active session; the URL carries the access token and
 * is explicitly marked "本机 · 只读" so it cannot be mistaken for a remote app.
 */
export function ShareSection({ sessionId, api }: ShareSectionProps) {
  const [status, setStatus] = useState<ShareStatus>(inactiveShareStatus)
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState<ShareAction | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [lastAction, setLastAction] = useState<ShareAction>('load')
  const [reload, setReload] = useState(0)
  const [copyState, setCopyState] = useState<CopyState>('idle')
  const copyTimer = useRef<number | null>(null)

  useEffect(() => {
    let cancelled = false
    void api
      .status()
      .then((next) => {
        if (!cancelled) setStatus(next)
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(shareErrorMessage(err))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [api, reload])

  useEffect(() => {
    return () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current)
    }
  }, [])

  const scheduleCopyReset = () => {
    if (copyTimer.current !== null) window.clearTimeout(copyTimer.current)
    copyTimer.current = window.setTimeout(() => setCopyState('idle'), 1_600)
  }

  const copyUrl = async (url: string) => {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(url)
      } else {
        legacyCopy(url)
      }
      setCopyState('copied')
    } catch {
      setCopyState('error')
    }
    scheduleCopyReset()
  }

  const startShare = async () => {
    if (sessionId === null) {
      setError('没有可分享的会话；请先打开会话。')
      return
    }
    setBusy('start')
    setLastAction('start')
    setError(null)
    try {
      setStatus(await api.start(sessionId))
    } catch (err: unknown) {
      setError(shareErrorMessage(err))
    } finally {
      setBusy(null)
    }
  }

  const stopShare = async () => {
    setBusy('stop')
    setLastAction('stop')
    setError(null)
    try {
      setStatus(await api.stop())
    } catch (err: unknown) {
      setError(shareErrorMessage(err))
    } finally {
      setBusy(null)
    }
  }

  const refreshStatus = () => {
    setLoading(true)
    setError(null)
    setReload((value) => value + 1)
  }

  const retry = () => {
    if (lastAction === 'start') {
      void startShare()
      return
    }
    if (lastAction === 'stop') {
      void stopShare()
      return
    }
    refreshStatus()
  }

  const token = status.token ?? tokenFromShareUrl(status.url)
  const targetSession = status.sessionId ?? sessionId
  const active = status.running

  return (
    <section className="settings-page" aria-label="Web 只读分享">
      <div className="settings-card">
        <div className="settings-card-head">
          <h2 className="settings-card-title">分享状态</h2>
          <span
            className={`settings-share-badge ${
              active ? 'is-active' : 'is-idle'
            }`}
          >
            {loading ? '检查中…' : active ? '运行中' : '未启动'}
          </span>
        </div>

        <p className="settings-share-location">
          <span className="settings-share-location-badge">
            {status.executionLocation || '本机 · 只读'}
          </span>
          仅绑定 127.0.0.1，只提供 GET 只读页面与 /api/session；没有 intent 或执行路由。
        </p>

        <div className="settings-share-session">
          <span className="settings-label">目标会话</span>
          <code className="settings-share-code">{targetSession ?? '未选择会话'}</code>
        </div>

        {sessionId === null && !active && (
          <p className="settings-hint">打开会话后才能启动分享。</p>
        )}

        {active && status.url !== null && (
          <>
            <div className="settings-field">
              <label className="settings-label" htmlFor="settings-share-url">
                分享 URL
              </label>
              <div className="settings-key-row">
                <input
                  id="settings-share-url"
                  className="settings-input"
                  value={status.url}
                  readOnly
                  spellCheck={false}
                  onFocus={(event) => event.currentTarget.select()}
                />
                <button
                  type="button"
                  className="btn btn-ghost btn-small"
                  onClick={() => void copyUrl(status.url ?? '')}
                  disabled={status.url === null}
                >
                  {copyState === 'copied'
                    ? '已复制'
                    : copyState === 'error'
                      ? '复制失败'
                      : '复制链接'}
                </button>
              </div>
            </div>
            <p className="settings-hint">
              访问 token：<code className="settings-share-code">{maskShareToken(token)}</code>
              （完整 token 已嵌入 URL，仅接受本机访问）。任何拿到链接的人都能读取该会话，
              请勿外传；token 只在本进程内存中显示。
            </p>
          </>
        )}

        {active && status.url === null && (
          <p className="settings-warning" role="status">
            宿主报告的分享状态缺少 URL；请刷新状态或停止后重新启动。
          </p>
        )}

        {error !== null && (
          <div className="settings-error" role="alert">
            <span>分享操作失败：{error}</span>
            <button type="button" className="settings-inline-link" onClick={retry}>
              重试
            </button>
          </div>
        )}

        <div className="settings-actions">
          <button
            type="button"
            className="btn btn-primary"
            disabled={sessionId === null || active || busy !== null || loading}
            onClick={() => void startShare()}
          >
            {busy === 'start' ? '启动中…' : '启动分享'}
          </button>
          <button
            type="button"
            className="btn btn-ghost"
            disabled={!active || busy !== null || loading}
            onClick={() => void stopShare()}
          >
            {busy === 'stop' ? '停止中…' : '停止分享'}
          </button>
          <button
            type="button"
            className="settings-inline-link"
            disabled={loading || busy !== null}
            onClick={refreshStatus}
          >
            刷新状态
          </button>
        </div>
      </div>
    </section>
  )
}

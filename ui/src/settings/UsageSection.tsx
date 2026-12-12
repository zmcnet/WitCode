import { useEffect, useState } from 'react'
import type { SessionUsage } from '../app-shell/types'
import { formatCost, formatTokenCount } from '../panels/panelUtils'
import { readActiveSessionId } from './share'
import type { SettingsSessionDataApi } from './sessionDataApi'

interface UsageSectionProps {
  api: SettingsSessionDataApi
  /** Override for tests; defaults to the persisted active session id. */
  sessionId?: string | null
}

interface UsageState {
  sessionId: string | null
  status: 'loading' | 'ready' | 'error'
  usage: SessionUsage | null
  error: string | null
}

export function UsageSection({ api, sessionId }: UsageSectionProps) {
  const activeSessionId =
    sessionId !== undefined ? sessionId : readActiveSessionId()
  const [state, setState] = useState<UsageState>({
    sessionId: null,
    status: 'loading',
    usage: null,
    error: null,
  })
  const [reload, setReload] = useState(0)

  useEffect(() => {
    if (activeSessionId === null) return
    let cancelled = false
    void api
      .fetchUsage(activeSessionId)
      .then((next) => {
        if (!cancelled) {
          setState({
            sessionId: activeSessionId,
            status: 'ready',
            usage: next,
            error: null,
          })
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setState({
            sessionId: activeSessionId,
            status: 'error',
            usage: null,
            error: reason instanceof Error ? reason.message : String(reason),
          })
        }
      })
    return () => {
      cancelled = true
    }
  }, [api, activeSessionId, reload])

  if (activeSessionId === null) {
    return (
      <section className="settings-page" aria-label="使用统计">
        <div className="settings-placeholder" role="status">
          <h2 className="settings-placeholder-title">暂无活跃会话</h2>
          <p className="settings-placeholder-hint">
            打开一个会话后，这里会显示该会话的 token、成本与轮次统计。
          </p>
        </div>
      </section>
    )
  }

  const current =
    state.sessionId === activeSessionId
      ? state
      : {
          sessionId: activeSessionId,
          status: 'loading' as const,
          usage: null,
          error: null,
        }
  const loading = current.status === 'loading'
  const usage = current.usage
  const error = current.error

  const reloadUsage = () => {
    setState((previous) => ({ ...previous, status: 'loading', error: null }))
    setReload((value) => value + 1)
  }

  return (
    <section className="settings-page" aria-label="使用统计">
      <div className="settings-card">
        <div className="settings-card-head">
          <h2 className="settings-card-title">当前会话用量</h2>
          <button
            type="button"
            className="settings-inline-link"
            onClick={reloadUsage}
            disabled={loading}
          >
            {loading ? '读取中…' : '刷新'}
          </button>
        </div>
        <p className="settings-hint">
          会话：<code className="settings-code">{activeSessionId}</code>
        </p>

        {error !== null && (
          <div className="settings-banner settings-banner-error" role="alert">
            <span>读取会话用量失败：{error}</span>
            <button
              type="button"
              className="settings-inline-link"
              onClick={reloadUsage}
            >
              重试
            </button>
          </div>
        )}

        {usage === null && loading && (
          <p className="settings-hint">正在读取会话用量…</p>
        )}

        {usage !== null && (
          <>
            <div className="settings-usage-grid">
              <div className="settings-usage-item">
                <span className="settings-usage-label">输入 tokens</span>
                <span className="settings-usage-value">
                  {formatTokenCount(usage.inputTokens)}
                </span>
              </div>
              <div className="settings-usage-item">
                <span className="settings-usage-label">输出 tokens</span>
                <span className="settings-usage-value">
                  {formatTokenCount(usage.outputTokens)}
                </span>
              </div>
              <div className="settings-usage-item">
                <span className="settings-usage-label">缓存读取</span>
                <span className="settings-usage-value">
                  {formatTokenCount(usage.cachedInputTokens)}
                </span>
              </div>
              <div className="settings-usage-item">
                <span className="settings-usage-label">缓存写入</span>
                <span className="settings-usage-value">
                  {formatTokenCount(usage.cacheWriteInputTokens)}
                </span>
              </div>
              <div className="settings-usage-item">
                <span className="settings-usage-label">成本</span>
                <span className="settings-usage-value">{formatCost(usage)}</span>
              </div>
              <div className="settings-usage-item">
                <span className="settings-usage-label">轮次 / 步数</span>
                <span className="settings-usage-value">
                  {usage.turns} / {usage.steps}
                </span>
              </div>
            </div>
            <p className="settings-hint">
              统计来自宿主会话投影，设置页只读。
            </p>
          </>
        )}
      </div>
    </section>
  )
}

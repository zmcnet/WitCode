import { useEffect, useRef, useState } from 'react'
import type { SessionUsage } from '../app-shell/types'
import type { RecoveryNotice, SessionStatus } from '../lib/projection'
import { RecoveryBanner } from '../recovery'
import {
  SESSION_STATUS_LABELS,
  formatCost,
  formatTimestamp,
  formatTokenCount,
} from './panelUtils'

export interface SessionPanelProps {
  sessionId: string | null
  workspace: string | null
  status: SessionStatus
  rev: number | null
  gen: number | null
  createdAt: string | null
  /** Projection last_seq; optional until the shell wires it through. */
  lastSeq?: number | undefined
  usage: SessionUsage | null
  recovery: RecoveryNotice | null
  onResync: () => void
}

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
 * Session metadata tab: identity, projection revisions, usage and recovery.
 * Copy/resync are UI actions only; the host remains the source of truth.
 */
export function SessionPanel({
  sessionId,
  workspace,
  status,
  rev,
  gen,
  createdAt,
  lastSeq,
  usage,
  recovery,
  onResync,
}: SessionPanelProps) {
  const [copyState, setCopyState] = useState<CopyState>('idle')
  const timer = useRef<number | null>(null)

  useEffect(() => {
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current)
    }
  }, [])

  const scheduleReset = () => {
    if (timer.current !== null) window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => setCopyState('idle'), 1600)
  }

  const handleCopy = async () => {
    if (sessionId === null) return
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(sessionId)
      } else {
        legacyCopy(sessionId)
      }
      setCopyState('copied')
    } catch {
      setCopyState('error')
    }
    scheduleReset()
  }

  return (
    <div className="panel-session">
      <section className="panel-section" aria-label="会话信息">
        <h3 className="panel-section-title">会话</h3>
        <dl className="panel-kv">
          <dt>状态</dt>
          <dd>
            <span
              className={`panel-status panel-status-${status}`}
              data-session-status={status}
            >
              <span className="panel-status-dot" aria-hidden="true" />
              {SESSION_STATUS_LABELS[status]}
            </span>
          </dd>

          <dt>工作区</dt>
          <dd>
            {workspace !== null && workspace.length > 0 ? (
              <code className="panel-code">{workspace}</code>
            ) : (
              '—'
            )}
          </dd>

          <dt>会话 ID</dt>
          <dd>
            <span className="panel-copy-row">
              <code className="panel-code panel-session-id" title={sessionId ?? undefined}>
                {sessionId ?? '—'}
              </code>
              <button
                type="button"
                className="panel-copy-button"
                aria-label="复制会话 ID"
                title={copyState === 'copied' ? '已复制' : '复制会话 ID'}
                disabled={sessionId === null}
                onClick={() => void handleCopy()}
              >
                {copyState === 'copied' ? '已复制' : copyState === 'error' ? '复制失败' : '复制'}
              </button>
            </span>
          </dd>

          <dt>创建时间</dt>
          <dd>{formatTimestamp(createdAt)}</dd>

          <dt>投影</dt>
          <dd>
            <span className="panel-mono-inline">
              rev {rev ?? '—'} · gen {gen ?? '—'} · last seq {lastSeq ?? '—'}
            </span>
          </dd>
        </dl>
      </section>

      <section className="panel-section" aria-label="用量">
        <h3 className="panel-section-title">用量</h3>
        {usage === null ? (
          <p className="panel-hint">暂无用量数据。</p>
        ) : (
          <>
            <div className="panel-usage-grid">
              <div className="panel-usage-item">
                <span className="panel-usage-label">输入</span>
                <span className="panel-usage-value">{formatTokenCount(usage.inputTokens)}</span>
              </div>
              <div className="panel-usage-item">
                <span className="panel-usage-label">输出</span>
                <span className="panel-usage-value">{formatTokenCount(usage.outputTokens)}</span>
              </div>
              <div className="panel-usage-item">
                <span className="panel-usage-label">缓存读取</span>
                <span className="panel-usage-value">
                  {formatTokenCount(usage.cachedInputTokens)}
                </span>
              </div>
              <div className="panel-usage-item">
                <span className="panel-usage-label">缓存写入</span>
                <span className="panel-usage-value">
                  {formatTokenCount(usage.cacheWriteInputTokens)}
                </span>
              </div>
              <div className="panel-usage-item">
                <span className="panel-usage-label">成本</span>
                <span className="panel-usage-value">{formatCost(usage)}</span>
              </div>
              <div className="panel-usage-item">
                <span className="panel-usage-label">轮次 / 步数</span>
                <span className="panel-usage-value">
                  {usage.turns} / {usage.steps}
                </span>
              </div>
            </div>
          </>
        )}
      </section>

      {recovery !== null && (
        <section className="panel-section" aria-label="恢复提示">
          <RecoveryBanner recovery={recovery} />
        </section>
      )}

      <section className="panel-section" aria-label="投影操作">
        <button type="button" className="panel-action-button" onClick={onResync}>
          重新同步投影
        </button>
        <p className="panel-hint">
          重新同步会向宿主请求新的快照；本地缓存不会重放事件。
        </p>
      </section>
    </div>
  )
}

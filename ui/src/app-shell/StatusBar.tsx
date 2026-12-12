/**
 * 28px status bar: session id, projection counters, usage/cost and the active
 * provider/model (decision 0015 §4).
 */
import { formatCost, formatTokens, shortSessionId } from './format'
import type { StatusBarProps, SyncState } from './types'

const STATUS_LABELS: Record<StatusBarProps['status'], string> = {
  idle: '空闲',
  running: '运行中',
  closed: '已关闭',
}

const SYNC_LABELS: Record<SyncState, string> = {
  connecting: '连接中',
  connected: '已同步',
  resyncing: '重新同步中',
  error: '连接异常',
}

export function StatusBar({
  status,
  rev,
  gen,
  sessionId,
  providerLabel,
  modelLabel,
  usage,
  lastSeq,
  connection,
  mode,
}: StatusBarProps) {
  const totalTokens = usage ? usage.inputTokens + usage.outputTokens : 0

  return (
    <footer className="statusbar" aria-label="会话状态栏">
      <span className={`statusbar-dot statusbar-dot-${status}`} aria-hidden="true" />
      <span className="statusbar-item">{STATUS_LABELS[status]}</span>

      {sessionId !== null && (
        <span className="statusbar-item statusbar-session" title={sessionId}>
          {shortSessionId(sessionId)}
        </span>
      )}
      {lastSeq !== null && (
        <span className="statusbar-item">seq {lastSeq}</span>
      )}
      <span className="statusbar-item statusbar-counters">
        rev {rev ?? '—'} · gen {gen ?? '—'}
      </span>

      {connection && (
        <span className={`statusbar-item statusbar-sync statusbar-sync-${connection}`}>
          {SYNC_LABELS[connection]}
        </span>
      )}
      {mode === 'mock' && <span className="statusbar-item statusbar-mode">Mock</span>}

      <span className="statusbar-spacer" />

      {usage && (
        <span
          className="statusbar-item"
          title={`输入 ${usage.inputTokens}（缓存命中 ${usage.cachedInputTokens}，缓存写入 ${usage.cacheWriteInputTokens}） · 输出 ${usage.outputTokens} · ${usage.turns} 轮 / ${usage.steps} 步`}
        >
          {formatTokens(totalTokens)} tokens
        </span>
      )}
      {usage && (
        <span className="statusbar-item statusbar-cost">{formatCost(usage)}</span>
      )}
      <span
        className="statusbar-item statusbar-model"
        title={`${providerLabel} / ${modelLabel}`}
      >
        {providerLabel} · {modelLabel}
      </span>
    </footer>
  )
}

/**
 * 26px ZCode-style status bar: run state, session id, projection counters,
 * sync health, Mock marker, usage/cost and the active provider/model
 * (decision 0015 §4).
 *
 * Legacy `.statusbar*` classes stay as behavior/test hooks; visuals are
 * Tailwind utilities over ZCode semantic tokens.
 */
import { cn } from '../components/lib/utils'
import { formatCost, formatTokens, shortSessionId } from './format'
import type { StatusBarProps, SyncState } from './types'

const STATUS_LABELS: Record<StatusBarProps['status'], string> = {
  idle: '空闲',
  running: '运行中',
  closed: '已关闭',
}

const STATUS_DOT_CLASSES: Record<StatusBarProps['status'], string> = {
  idle: 'bg-foreground-subtlest',
  running: 'bg-success',
  closed: 'bg-destructive',
}

const SYNC_LABELS: Record<SyncState, string> = {
  connecting: '连接中',
  connected: '已同步',
  resyncing: '重新同步中',
  error: '连接异常',
}

const SYNC_CLASSES: Record<SyncState, string> = {
  connected: 'text-success',
  connecting: 'text-warning',
  resyncing: 'text-warning',
  error: 'text-destructive',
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
    <footer
      className="statusbar flex h-[26px] shrink-0 select-none items-center gap-2.5 overflow-hidden border-t border-border/50 bg-background px-3 text-ui-xs whitespace-nowrap text-foreground-subtle"
      aria-label="会话状态栏"
    >
      <span className="statusbar-item inline-flex shrink-0 items-center gap-1.5">
        <span
          className={cn(
            'statusbar-dot size-1.5 shrink-0 rounded-full',
            `statusbar-dot-${status}`,
            STATUS_DOT_CLASSES[status],
          )}
          aria-hidden="true"
        />
        {STATUS_LABELS[status]}
      </span>

      {sessionId !== null && (
        <span
          className="statusbar-item statusbar-session shrink-0 font-mono text-foreground-subtle"
          title={sessionId}
        >
          {shortSessionId(sessionId)}
        </span>
      )}
      {lastSeq !== null && (
        <span className="statusbar-item shrink-0 font-mono">seq {lastSeq}</span>
      )}
      <span className="statusbar-item statusbar-counters shrink-0 font-mono max-[1099px]:hidden">
        rev {rev ?? '—'} · gen {gen ?? '—'}
      </span>

      {connection && (
        <span
          className={cn(
            'statusbar-item statusbar-sync shrink-0',
            `statusbar-sync-${connection}`,
            SYNC_CLASSES[connection],
          )}
        >
          {SYNC_LABELS[connection]}
        </span>
      )}
      {mode === 'mock' && (
        <span className="statusbar-item statusbar-mode inline-flex h-4 shrink-0 items-center rounded-sm border border-warning/30 bg-warning-surface px-1 text-ui-xs font-medium leading-none text-warning-surface-foreground">
          Mock
        </span>
      )}

      <span className="statusbar-spacer min-w-2 flex-1" />

      {usage && (
        <span
          className="statusbar-item shrink-0 font-mono"
          title={`输入 ${usage.inputTokens}（缓存命中 ${usage.cachedInputTokens}，缓存写入 ${usage.cacheWriteInputTokens}） · 输出 ${usage.outputTokens} · ${usage.turns} 轮 / ${usage.steps} 步`}
        >
          {formatTokens(totalTokens)} tokens
        </span>
      )}
      {usage && (
        <span className="statusbar-item statusbar-cost shrink-0 font-mono text-foreground-subtle">
          {formatCost(usage)}
        </span>
      )}
      <span
        className="statusbar-item statusbar-model max-w-80 shrink-0 truncate text-foreground-subtle max-[899px]:hidden"
        title={`${providerLabel} / ${modelLabel}`}
      >
        {providerLabel} · {modelLabel}
      </span>
    </footer>
  )
}

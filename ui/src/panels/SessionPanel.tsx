import { useEffect, useRef, useState } from 'react'
import {
  Check,
  Clock,
  Copy,
  Info,
  RotateCcw,
  X,
  Zap,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import type { SessionUsage } from '../app-shell/types'
import type { RecoveryNotice, SessionStatus } from '../lib/projection'
import { RecoveryBanner } from '../recovery'
import {
  SESSION_STATUS_LABELS,
  formatCost,
  formatTimestamp,
  formatTokenCount,
} from './panelUtils'
import {
  codeClass,
  hintClass,
  neutralChipClass,
  successChipClass,
  dangerChipClass,
  sectionCardClass,
  sectionTitleClass,
} from './fieldStyles'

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

const STATUS_TONE: Record<SessionStatus, string> = {
  idle: neutralChipClass,
  running: successChipClass,
  closed: dangerChipClass,
}

const STATUS_DOT: Record<SessionStatus, string> = {
  idle: 'bg-foreground-subtlest',
  running: 'bg-success',
  closed: 'bg-destructive',
}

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

function Metric({
  label,
  value,
}: {
  label: string
  value: string
}) {
  return (
    <div className="panel-usage-item flex min-w-0 flex-col gap-0.5 rounded-lg border border-border/60 bg-surface px-2.5 py-1.5">
      <span className="panel-usage-label text-ui-xs text-foreground-subtle">
        {label}
      </span>
      <span className="panel-usage-value truncate font-mono text-ui-sm text-foreground">
        {value}
      </span>
    </div>
  )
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
    <div className="panel-session flex min-w-0 flex-col gap-2.5">
      <section
        className={cn('panel-section', sectionCardClass)}
        aria-label="会话信息"
      >
        <h3 className={cn('panel-section-title', sectionTitleClass)}>
          <Info
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          会话
        </h3>
        <dl className="panel-kv grid grid-cols-[64px_minmax(0,1fr)] items-start gap-x-3 gap-y-2 text-ui-sm">
          <dt className="text-ui-sm text-foreground-subtle">状态</dt>
          <dd className="min-w-0">
            <span
              className={cn(
                'panel-status inline-flex h-5 items-center gap-1.5 rounded-full border px-2 text-ui-xs font-medium',
                `panel-status-${status}`,
                STATUS_TONE[status],
              )}
              data-session-status={status}
            >
              <span
                className={cn(
                  'panel-status-dot size-1.5 rounded-full',
                  STATUS_DOT[status],
                )}
                aria-hidden="true"
              />
              {SESSION_STATUS_LABELS[status]}
            </span>
          </dd>

          <dt className="text-ui-sm text-foreground-subtle">工作区</dt>
          <dd className="min-w-0">
            {workspace !== null && workspace.length > 0 ? (
              <code className={cn('panel-code', codeClass)}>{workspace}</code>
            ) : (
              <span className="text-foreground-subtlest">—</span>
            )}
          </dd>

          <dt className="text-ui-sm text-foreground-subtle">会话 ID</dt>
          <dd className="min-w-0">
            <span className="panel-copy-row flex min-w-0 flex-wrap items-center gap-1.5">
              <code
                className={cn(
                  'panel-code panel-session-id',
                  codeClass,
                  'inline-block max-w-full',
                )}
                title={sessionId ?? undefined}
              >
                {sessionId ?? '—'}
              </code>
              <Button
                type="button"
                variant="outline"
                size="xs"
                className="panel-copy-button h-6 gap-1 px-1.5 text-ui-xs"
                aria-label="复制会话 ID"
                title={copyState === 'copied' ? '已复制' : '复制会话 ID'}
                disabled={sessionId === null}
                onClick={() => void handleCopy()}
              >
                {copyState === 'copied' ? (
                  <Check className="size-3" aria-hidden="true" />
                ) : copyState === 'error' ? (
                  <X className="size-3" aria-hidden="true" />
                ) : (
                  <Copy className="size-3" aria-hidden="true" />
                )}
                {copyState === 'copied'
                  ? '已复制'
                  : copyState === 'error'
                    ? '复制失败'
                    : '复制'}
              </Button>
            </span>
          </dd>

          <dt className="text-ui-sm text-foreground-subtle">创建时间</dt>
          <dd className="min-w-0 text-ui-sm text-foreground">
            {formatTimestamp(createdAt)}
          </dd>

          <dt className="text-ui-sm text-foreground-subtle">投影</dt>
          <dd className="min-w-0">
            <span className="panel-mono-inline font-mono text-ui-xs text-foreground-subtle">
              rev {rev ?? '—'} · gen {gen ?? '—'} · last seq {lastSeq ?? '—'}
            </span>
          </dd>
        </dl>
      </section>

      <section
        className={cn('panel-section', sectionCardClass)}
        aria-label="用量"
      >
        <h3 className={cn('panel-section-title', sectionTitleClass)}>
          <Zap
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          用量
        </h3>
        {usage === null ? (
          <p className={cn('panel-hint', hintClass)}>暂无用量数据。</p>
        ) : (
          <div className="panel-usage-grid grid grid-cols-2 gap-1.5">
            <Metric label="输入" value={formatTokenCount(usage.inputTokens)} />
            <Metric label="输出" value={formatTokenCount(usage.outputTokens)} />
            <Metric
              label="缓存读取"
              value={formatTokenCount(usage.cachedInputTokens)}
            />
            <Metric
              label="缓存写入"
              value={formatTokenCount(usage.cacheWriteInputTokens)}
            />
            <Metric label="成本" value={formatCost(usage)} />
            <Metric
              label="轮次 / 步数"
              value={`${usage.turns} / ${usage.steps}`}
            />
          </div>
        )}
      </section>

      {recovery !== null && (
        <section
          className={cn('panel-section', sectionCardClass)}
          aria-label="恢复提示"
        >
          <RecoveryBanner recovery={recovery} />
        </section>
      )}

      <section
        className={cn('panel-section', sectionCardClass)}
        aria-label="投影操作"
      >
        <div className="flex items-center gap-1.5">
          <Clock
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          <span className="text-ui-xs font-medium text-foreground-subtle">
            快照与同步
          </span>
        </div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="panel-action-button h-7 gap-1.5 self-start px-2.5 text-ui-xs"
          onClick={onResync}
        >
          <RotateCcw className="size-3.5" aria-hidden="true" />
          重新同步投影
        </Button>
        <p className={cn('panel-hint', hintClass)}>
          重新同步会向宿主请求新的快照；本地缓存不会重放事件。
        </p>
      </section>
    </div>
  )
}

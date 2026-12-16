import { useMemo, useState } from 'react'
import {
  Activity,
  AlertTriangle,
  Check,
  ChevronRight,
  CircleDashed,
  LoaderCircle,
  X,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
import type { ProjectedMessage } from '../lib/projection'
import {
  TOOL_STATUS_LABELS,
  collectToolActivity,
  extractUnifiedDiff,
  formatToolPayload,
  toolDetail,
  type ToolStatus,
} from '../chat/pairing'
import { ToolResultBody } from '../chat/ToolCard'
import { PanelEmpty } from './PanelEmpty'
import { fieldLabelClass } from './fieldStyles'

export interface ActivityPanelProps {
  messages: ProjectedMessage[]
  running: boolean
}

function StatusGlyph({ status }: { status: ToolStatus }) {
  switch (status) {
    case 'running':
      return <LoaderCircle className="size-3 motion-safe:animate-spin" />
    case 'ok':
      return <Check className="size-3" />
    case 'error':
      return <X className="size-3" />
    case 'interrupted':
      return <AlertTriangle className="size-3" />
    case 'missing':
      return <CircleDashed className="size-3" />
  }
}

const GLYPH_TONE: Record<ToolStatus, string> = {
  running:
    'border-transparent bg-interaction-ask-surface text-interaction-ask-foreground motion-safe:animate-pulse',
  ok: 'border-transparent bg-success-surface text-success-surface-foreground',
  error:
    'border-transparent bg-destructive-surface text-destructive-surface-foreground',
  interrupted:
    'border-transparent bg-destructive-surface text-destructive-surface-foreground',
  missing: 'border-border bg-surface text-foreground-subtle',
}

const CHIP_TONE: Record<ToolStatus, string> = {
  running:
    'border-transparent bg-interaction-ask-surface text-interaction-ask-foreground',
  ok: 'border-transparent bg-success-surface text-success-surface-foreground',
  error:
    'border-transparent bg-destructive-surface text-destructive-surface-foreground',
  interrupted:
    'border-transparent bg-destructive-surface text-destructive-surface-foreground',
  missing: 'border-border bg-surface text-foreground-subtle',
}

/**
 * Chronological (newest first) tool activity derived from projected messages.
 * Expansion is local view state; results are never re-fetched or re-run.
 */
export function ActivityPanel({ messages, running }: ActivityPanelProps) {
  const activity = useMemo(
    () => collectToolActivity(messages, running),
    [messages, running],
  )
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set())

  const toggle = (key: string) => {
    setExpanded((current) => {
      const next = new Set(current)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }

  if (activity.length === 0) {
    return (
      <PanelEmpty
        title="暂无工具活动"
        hint="模型调用工具后，这里会按时间倒序列出调用与结果。"
        icon={<Activity />}
      />
    )
  }

  return (
    <div className="panel-activity flex min-w-0 flex-col gap-2.5">
      <div className="panel-activity-head flex items-center justify-between gap-2">
        <h3 className="panel-section-title flex items-center gap-1.5 text-ui-base font-medium text-foreground">
          <Activity
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          工具活动
        </h3>
        <span
          className="panel-count-chip inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-surface px-1.5 text-ui-xs font-medium tabular-nums text-foreground-subtle"
          aria-label={`${activity.length} 条工具活动`}
        >
          {activity.length}
        </span>
      </div>
      <ul className="panel-activity-list flex min-w-0 flex-col gap-1.5">
        {activity.map((entry) => {
          const open = expanded.has(entry.key)
          const detail = toolDetail(entry.name, entry.args)
          const diff = extractUnifiedDiff(entry.name, entry.args, entry.result)
          const content = entry.result?.content ?? ''
          const bodyId = `panel-activity-body-${entry.key}`
          return (
            <li
              key={entry.key}
              className="panel-activity-item overflow-hidden rounded-lg border border-border bg-card transition-colors hover:border-border-hover"
              data-status={entry.status}
            >
              <button
                type="button"
                className="panel-activity-row flex w-full min-w-0 items-center gap-2 px-2.5 py-2 text-left outline-none transition-colors hover:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                aria-expanded={open}
                aria-controls={bodyId}
                onClick={() => toggle(entry.key)}
              >
                <span
                  className={cn(
                    'panel-activity-glyph inline-flex size-5 flex-none items-center justify-center rounded-md border',
                    `panel-activity-glyph-${entry.status}`,
                    GLYPH_TONE[entry.status],
                  )}
                  aria-hidden="true"
                >
                  <StatusGlyph status={entry.status} />
                </span>
                <span className="panel-activity-name flex-none font-mono text-ui-xs font-semibold text-foreground">
                  {entry.name}
                </span>
                {detail !== null && (
                  <span
                    className="panel-activity-detail min-w-0 flex-1 truncate font-mono text-ui-2xs text-foreground-subtle"
                    title={detail}
                  >
                    {detail}
                  </span>
                )}
                <span
                  className={cn(
                    'panel-activity-chip inline-flex h-5 flex-none items-center rounded-full border px-1.5 text-ui-2xs font-medium whitespace-nowrap',
                    `panel-activity-chip-${entry.status}`,
                    CHIP_TONE[entry.status],
                  )}
                >
                  {TOOL_STATUS_LABELS[entry.status]}
                </span>
                <span
                  className={cn(
                    'panel-activity-chevron flex size-4 flex-none items-center justify-center text-foreground-subtlest transition-transform',
                    open && 'is-open rotate-90',
                  )}
                  aria-hidden="true"
                >
                  <ChevronRight className="size-3.5" />
                </span>
              </button>

              {open && (
                <div
                  id={bodyId}
                  className="panel-activity-body flex min-w-0 flex-col gap-2.5 border-t border-border/50 bg-surface p-2.5"
                >
                  <div className="panel-activity-callid min-w-0">
                    <code
                      className="font-mono text-ui-2xs text-foreground-subtle break-all"
                      title={entry.callId}
                    >
                      {entry.callId}
                    </code>
                  </div>
                  {entry.args !== undefined && (
                    <section className="panel-activity-section flex min-w-0 flex-col gap-1">
                      <span className={cn('panel-field-label', fieldLabelClass)}>
                        参数
                      </span>
                      <pre
                        className="panel-pre m-0 max-h-56 overflow-auto rounded-md border border-border bg-terminal-bg p-2 font-mono text-ui-xs leading-5 break-words whitespace-pre-wrap text-terminal-fg"
                        tabIndex={0}
                      >
                        {formatToolPayload(entry.args)}
                      </pre>
                    </section>
                  )}
                  <section className="panel-activity-section flex min-w-0 flex-col gap-1">
                    <span className={cn('panel-field-label', fieldLabelClass)}>
                      结果
                    </span>
                    <ToolResultBody
                      status={entry.status}
                      content={content}
                      diff={diff}
                    />
                  </section>
                </div>
              )}
            </li>
          )
        })}
      </ul>
    </div>
  )
}

import { useMemo, useState } from 'react'
import type { ProjectedMessage } from '../lib/projection'
import {
  TOOL_STATUS_LABELS,
  collectToolActivity,
  extractUnifiedDiff,
  formatToolPayload,
  toolDetail,
} from '../chat/pairing'
import { ToolResultBody } from '../chat/ToolCard'
import '../chat/chat.css'
import { PanelEmpty } from './PanelEmpty'

export interface ActivityPanelProps {
  messages: ProjectedMessage[]
  running: boolean
}

const STATUS_GLYPHS: Record<string, string> = {
  running: '◌',
  ok: '✓',
  error: '✕',
  interrupted: '!',
  missing: '·',
}

function statusGlyph(status: string): string {
  return STATUS_GLYPHS[status] ?? '·'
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
        icon={
          <svg
            width="18"
            height="18"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            focusable="false"
          >
            <path d="M3 12h4l2.5-6 4 12 2.5-6H21" />
          </svg>
        }
      />
    )
  }

  return (
    <div className="panel-activity">
      <div className="panel-activity-head">
        <p className="panel-section-title">工具活动</p>
        <span className="panel-count-chip" aria-label={`${activity.length} 条工具活动`}>
          {activity.length}
        </span>
      </div>
      <ul className="panel-activity-list">
        {activity.map((entry) => {
          const open = expanded.has(entry.key)
          const detail = toolDetail(entry.name, entry.args)
          const diff = extractUnifiedDiff(entry.name, entry.args, entry.result)
          const content = entry.result?.content ?? ''
          const bodyId = `panel-activity-body-${entry.key}`
          return (
            <li key={entry.key} className="panel-activity-item" data-status={entry.status}>
              <button
                type="button"
                className="panel-activity-row"
                aria-expanded={open}
                aria-controls={bodyId}
                onClick={() => toggle(entry.key)}
              >
                <span
                  className={`panel-activity-glyph panel-activity-glyph-${entry.status}`}
                  aria-hidden="true"
                >
                  {statusGlyph(entry.status)}
                </span>
                <span className="panel-activity-name">{entry.name}</span>
                {detail !== null && (
                  <span className="panel-activity-detail" title={detail}>
                    {detail}
                  </span>
                )}
                <span
                  className={`panel-activity-chip panel-activity-chip-${entry.status}`}
                >
                  {TOOL_STATUS_LABELS[entry.status]}
                </span>
                <span
                  className={`panel-activity-chevron ${open ? 'is-open' : ''}`}
                  aria-hidden="true"
                >
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    focusable="false"
                  >
                    <path d="M9 6l6 6-6 6" />
                  </svg>
                </span>
              </button>

              {open && (
                <div id={bodyId} className="panel-activity-body">
                  <div className="panel-activity-callid">
                    <code title={entry.callId}>{entry.callId}</code>
                  </div>
                  {entry.args !== undefined && (
                    <section className="panel-activity-section">
                      <span className="panel-field-label">参数</span>
                      <pre className="panel-pre" tabIndex={0}>
                        {formatToolPayload(entry.args)}
                      </pre>
                    </section>
                  )}
                  <section className="panel-activity-section">
                    <span className="panel-field-label">结果</span>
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

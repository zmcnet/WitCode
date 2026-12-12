import { useEffect, useId, useRef, useState } from 'react'
import { CollapsibleSection } from '../components/CollapsibleSection'
import { IconChevron, IconWrench } from '../components/icons'
import { ToolCard } from './ToolCard'
import {
  activeToolDetail,
  formatToolSummary,
  summarizeTools,
} from './toolSummary'
import type { TurnToolItem } from './turns'

export interface ToolGroupProps {
  tools: TurnToolItem[]
  /** True only when the owning turn is the live run. */
  running: boolean
  defaultOpen?: boolean
}

/**
 * Collapsed "已执行 N 命令 / 已修改 M 文件" summary card. Expanding reveals the
 * individual tool cards without re-running anything.
 */
export function ToolGroup({ tools, running, defaultOpen }: ToolGroupProps) {
  const summary = summarizeTools(tools, running)
  const [open, setOpen] = useState<boolean>(
    defaultOpen ?? (summary.hasActive || tools.length === 1),
  )
  const wasActive = useRef(summary.hasActive)
  const bodyId = useId()

  useEffect(() => {
    if (summary.hasActive && !wasActive.current) setOpen(true)
    wasActive.current = summary.hasActive
  }, [summary.hasActive])

  const summaryText = formatToolSummary(summary, !running)
  const activeDetail = activeToolDetail(summary.active)

  return (
    <section
      className={`chat-tool-group ${running ? 'chat-tool-group-running' : ''}`}
      data-tool-count={tools.length}
      data-tool-group-open={open ? 'true' : 'false'}
      aria-label="工具调用汇总"
    >
      <button
        type="button"
        className="chat-tool-group-head"
        aria-expanded={open}
        aria-controls={bodyId}
        onClick={() => setOpen((current) => !current)}
      >
        <span
          className={`chat-tool-group-icon ${summary.hasActive ? 'chat-tool-group-icon-active' : ''}`}
          aria-hidden="true"
        >
          <IconWrench />
        </span>
        <span
          className={`chat-tool-group-summary ${
            summary.hasActive && !open ? 'chat-tool-group-summary-active' : ''
          }`}
        >
          {summaryText}
        </span>
        {running && (
          <span className="chat-tool-group-live">
            <span className="chat-tool-pulse" aria-hidden="true" />
            运行中
          </span>
        )}
        <span
          className={`chat-tool-group-chevron ${open ? 'chat-tool-group-chevron-open' : ''}`}
          aria-hidden="true"
        >
          <IconChevron />
        </span>
      </button>

      {running && (
        <div
          className="chat-tool-progress chat-tool-group-progress"
          role="progressbar"
          aria-label="本轮工具执行进度"
          aria-valuetext={activeDetail ?? '运行中'}
        >
          <span className="chat-tool-progress-bar chat-tool-progress-indeterminate" />
        </div>
      )}

      {summary.hasActive && activeDetail !== null && (
        <p className="chat-tool-group-active-detail" aria-live="polite">
          正在执行 <code>{activeDetail}</code>
        </p>
      )}

      <CollapsibleSection open={open} id={bodyId} className="chat-tool-group-body">
        <div className="chat-tool-group-list">
          {tools.map((tool) => (
            <ToolCard
              key={tool.key}
              callId={tool.callId}
              name={tool.name}
              args={tool.args}
              result={tool.result}
              running={running}
            />
          ))}
        </div>
      </CollapsibleSection>
    </section>
  )
}

import { useEffect, useId, useRef, useState } from 'react'
import { ChevronRight, Wrench } from 'lucide-react'
import { CollapsibleSection } from '../components/CollapsibleSection'
import { cn } from '../components/lib/utils'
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
      className={cn(
        'chat-tool-group flex w-full min-w-0 flex-col',
        running && 'chat-tool-group-running',
      )}
      data-tool-count={tools.length}
      data-tool-group-open={open ? 'true' : 'false'}
      aria-label="工具调用汇总"
    >
      <button
        type="button"
        className="chat-tool-group-head group/toolgroup inline-flex w-fit max-w-full items-center gap-2 self-start rounded-lg px-2 py-1.5 text-left text-ui-sm text-foreground-subtle transition-colors hover:bg-hover hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused"
        aria-expanded={open}
        aria-controls={bodyId}
        onClick={() => setOpen((current) => !current)}
      >
        <span
          className={cn(
            'chat-tool-group-icon inline-flex size-4 shrink-0 items-center justify-center text-foreground-subtlest',
            summary.hasActive &&
              'chat-tool-group-icon-active text-brand motion-safe:animate-[chat-breathe_1.4s_ease-in-out_infinite]',
          )}
          aria-hidden="true"
        >
          <Wrench className="size-3.5" />
        </span>
        <span
          className={cn(
            'chat-tool-group-summary min-w-0 truncate font-medium',
            summary.hasActive && !open && 'chat-tool-group-summary-active animated-gradient-text',
          )}
        >
          {summaryText}
        </span>
        {running && (
          <span className="chat-tool-group-live inline-flex shrink-0 items-center gap-1 rounded-full bg-progress-surface px-1.5 py-0.5 text-ui-xs font-medium text-progress-surface-foreground">
            <span
              className="chat-tool-pulse size-1 rounded-full bg-current motion-safe:animate-[chat-breathe_1.2s_ease-in-out_infinite]"
              aria-hidden="true"
            />
            运行中
          </span>
        )}
        <span
          className={cn(
            'chat-tool-group-chevron inline-flex shrink-0 text-foreground-subtlest transition-[opacity,transform] duration-150',
            open
              ? 'chat-tool-group-chevron-open rotate-90 opacity-100'
              : 'opacity-0 group-hover/toolgroup:opacity-100 group-focus-visible/toolgroup:opacity-100',
          )}
          aria-hidden="true"
        >
          <ChevronRight className="size-4" />
        </span>
      </button>

      {running && (
        <div
          className="chat-tool-progress chat-tool-group-progress relative mx-2 mb-1.5 h-0.5 max-w-md overflow-hidden rounded-full bg-surface"
          role="progressbar"
          aria-label="本轮工具执行进度"
          aria-valuetext={activeDetail ?? '运行中'}
        >
          <span className="chat-tool-progress-bar chat-tool-progress-indeterminate absolute inset-y-0 block w-1/3 rounded-full bg-brand motion-safe:animate-[chat-progress-indeterminate_1.2s_ease-in-out_infinite]" />
        </div>
      )}

      {summary.hasActive && activeDetail !== null && (
        <p
          className="chat-tool-group-active-detail mx-2 mb-1 flex min-w-0 items-center gap-1 text-ui-sm text-foreground-subtle"
          aria-live="polite"
        >
          正在执行{' '}
          <code className="min-w-0 truncate font-mono text-ui-sm text-foreground">
            {activeDetail}
          </code>
        </p>
      )}

      <CollapsibleSection open={open} id={bodyId} className="chat-tool-group-body">
        <div className="chat-tool-group-list ml-2.5 mt-1 flex min-w-0 flex-col gap-1.5 border-l border-border pl-3">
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

import { useId, useState } from 'react'
import {
  Check,
  ChevronRight,
  CircleHelp,
  CirclePause,
  FileText,
  LoaderCircle,
  Pencil,
  Search,
  Terminal,
  Wrench,
  X,
} from 'lucide-react'
import { CollapsibleSection } from '../components/CollapsibleSection'
import { cn } from '../components/lib/utils'
import { parseUnifiedDiff, type DiffLineKind } from '../approval/diff'
import type { ProjectedMessage } from '../lib/projection'
import {
  MISSING_TOOL_RESULT_BODY,
  TOOL_STATUS_LABELS,
  diffStats,
  extractUnifiedDiff,
  formatToolPayload,
  toolDetail,
  toolStatus,
  type ToolStatus,
} from './pairing'

export interface ToolCardProps {
  callId: string
  name: string
  args: unknown
  result: ProjectedMessage | null
  running: boolean
  /** Start expanded (used by tests/deep links); defaults to collapsed. */
  defaultOpen?: boolean
}

const DIFF_LINE_CLASS: Record<DiffLineKind, string> = {
  add: 'bg-diff-added/15 text-diff-added',
  remove: 'bg-diff-removed/15 text-diff-removed',
  hunk: 'bg-progress-surface text-progress-surface-foreground',
  meta: 'text-foreground-subtlest',
  context: 'text-foreground-subtle',
}

const TOOL_CARD_BORDER_CLASS: Record<ToolStatus, string> = {
  running: 'border-border',
  ok: 'border-border',
  error: 'border-destructive/40',
  interrupted: 'border-destructive/40',
  missing: 'border-border',
}

const TOOL_GLYPH_CLASS: Record<ToolStatus, string> = {
  running: 'text-progress-surface-foreground',
  ok: 'text-success',
  error: 'text-destructive',
  interrupted: 'text-destructive',
  missing: 'text-foreground-subtlest',
}

const TOOL_STATUS_CLASS: Record<ToolStatus, string> = {
  running: 'bg-progress-surface text-progress-surface-foreground',
  ok: 'text-foreground-subtle',
  error: 'bg-destructive-surface text-destructive-surface-foreground',
  interrupted: 'bg-destructive-surface text-destructive-surface-foreground',
  missing: 'bg-tag text-foreground-subtle',
}

const TOOL_PRE_CLASS =
  'chat-tool-pre m-0 max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-md border border-border bg-background px-2.5 py-2 font-mono text-ui-sm leading-relaxed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused'

export function DiffBody({ diff }: { diff: string }) {
  const lines = parseUnifiedDiff(diff)
  if (lines.length === 0) {
    return <p className="chat-tool-note text-ui-sm text-foreground-subtle">（无差异内容）</p>
  }
  return (
    <pre
      className="chat-diff m-0 max-h-80 overflow-auto rounded-md border border-border bg-background py-1 font-mono text-ui-sm leading-relaxed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused"
      aria-label="unified diff"
      tabIndex={0}
    >
      <code className="block min-w-max">
        {lines.map((line, index) => (
          <span
            key={`${index}:${line.text}`}
            className={cn(
              'chat-diff-line block whitespace-pre px-2.5',
              `chat-diff-${line.kind}`,
              DIFF_LINE_CLASS[line.kind],
            )}
            data-diff-kind={line.kind}
          >
            {line.text}
            {'\n'}
          </span>
        ))}
      </code>
    </pre>
  )
}

export function ToolResultBody({
  status,
  content,
  diff,
}: {
  status: ToolStatus
  content: string
  diff: string | null
}) {
  if (status === 'running') {
    return (
      <p className="chat-tool-note chat-tool-note-running text-ui-sm text-progress-surface-foreground">
        等待工具返回结果…
      </p>
    )
  }
  if (status === 'interrupted') {
    return (
      <p className="chat-tool-note chat-tool-note-danger rounded-md border border-destructive/30 bg-destructive-surface px-2.5 py-2 text-ui-sm leading-relaxed text-destructive-surface-foreground">
        工具结果缺失：运行中断时未收到结果，文件可能已被部分修改。
      </p>
    )
  }
  if (status === 'missing') {
    return (
      <p className="chat-tool-note text-ui-sm text-foreground-subtle">
        没有记录到该工具的结果。
      </p>
    )
  }

  return (
    <div className="chat-tool-result min-w-0">
      {diff !== null ? (
        <DiffBody diff={diff} />
      ) : (
        <pre
          className={cn(
            TOOL_PRE_CLASS,
            status === 'error'
              ? 'chat-tool-pre-error border-destructive/40 text-destructive-surface-foreground'
              : 'text-foreground-subtle',
          )}
          tabIndex={0}
        >
          {content}
        </pre>
      )}
    </div>
  )
}

function StatusGlyph({ status }: { status: ToolStatus }) {
  switch (status) {
    case 'running':
      return <LoaderCircle className="size-4 motion-safe:animate-spin" aria-hidden="true" />
    case 'ok':
      return <Check className="size-3.5" aria-hidden="true" />
    case 'error':
      return <X className="size-3.5" aria-hidden="true" />
    case 'interrupted':
      return <CirclePause className="size-4" aria-hidden="true" />
    case 'missing':
      return <CircleHelp className="size-4" aria-hidden="true" />
  }
}

function toolKindLabel(name: string): string {
  const key = name.toLowerCase()
  if (
    key === 'shell' ||
    key === 'shell_exec' ||
    key === 'sandbox_exec' ||
    key === 'exec' ||
    key === 'bash' ||
    key === 'terminal' ||
    key === 'powershell'
  ) {
    return '命令'
  }
  if (key === 'read_file' || key === 'view_file' || key === 'cat' || key === 'open_file') {
    return '读取'
  }
  if (key === 'write_file' || key === 'edit' || key === 'patch' || key === 'apply_patch') {
    return '修改'
  }
  if (key === 'grep' || key === 'glob' || key === 'search' || key === 'list') {
    return '搜索'
  }
  return '工具'
}

function ToolKindIcon({ kind }: { kind: string }) {
  switch (kind) {
    case '命令':
      return <Terminal className="size-3.5" aria-hidden="true" />
    case '读取':
      return <FileText className="size-3.5" aria-hidden="true" />
    case '修改':
      return <Pencil className="size-3.5" aria-hidden="true" />
    case '搜索':
      return <Search className="size-3.5" aria-hidden="true" />
    default:
      return <Wrench className="size-3.5" aria-hidden="true" />
  }
}

/**
 * Collapsible tool card. State chips reflect the projected call/result pair;
 * nothing here retries or re-executes a tool.
 */
export function ToolCard({
  callId,
  name,
  args,
  result,
  running,
  defaultOpen = false,
}: ToolCardProps) {
  const [open, setOpen] = useState(defaultOpen)
  const bodyId = useId()
  const status = toolStatus(result, running)
  const detail = toolDetail(name, args)
  const diff = extractUnifiedDiff(name, args, result)
  const content = result?.content ?? ''
  const showSentinel = content === MISSING_TOOL_RESULT_BODY
  const stats = diff === null ? null : diffStats(diff)
  const kind = toolKindLabel(name)

  return (
    <article
      className={cn(
        `chat-tool-card chat-tool-card-${status}`,
        'overflow-hidden rounded-lg border bg-card text-foreground transition-colors',
        TOOL_CARD_BORDER_CLASS[status],
      )}
      data-call-id={callId}
      data-tool-status={status}
    >
      <button
        type="button"
        className="chat-tool-head flex w-full items-center gap-2 px-2.5 py-2 text-left text-ui-sm text-foreground transition-colors hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-input-border-focused"
        aria-expanded={open}
        aria-controls={bodyId}
        aria-label={`${TOOL_STATUS_LABELS[status]}：${name}${detail === null ? '' : ` ${detail}`}`}
        onClick={() => setOpen((current) => !current)}
      >
        <span
          className={cn(
            `chat-tool-glyph chat-tool-glyph-${status}`,
            'inline-flex size-4 shrink-0 items-center justify-center',
            TOOL_GLYPH_CLASS[status],
          )}
          title={TOOL_STATUS_LABELS[status]}
          aria-hidden="true"
        >
          <StatusGlyph status={status} />
        </span>
        <span
          className="chat-tool-kind inline-flex size-4 shrink-0 items-center justify-center text-foreground-subtlest"
          title={kind}
          aria-hidden="true"
        >
          <ToolKindIcon kind={kind} />
        </span>
        <span className="chat-tool-name max-w-40 shrink-0 truncate font-mono text-ui-sm font-medium text-foreground">
          {name}
        </span>
        {detail !== null ? (
          <span className="chat-tool-detail min-w-0 flex-1 truncate font-mono text-ui-sm text-foreground-subtle">
            {detail}
          </span>
        ) : (
          <span className="min-w-0 flex-1" />
        )}
        {stats !== null && (
          <span
            className="chat-tool-diffstat inline-flex shrink-0 items-center gap-1.5 font-mono text-ui-xs tabular-nums"
            aria-label={`新增 ${stats.added} 行，删除 ${stats.removed} 行`}
          >
            <span className="chat-tool-diffstat-add text-diff-added">+{stats.added}</span>
            <span className="chat-tool-diffstat-del text-diff-removed">−{stats.removed}</span>
          </span>
        )}
        <span
          className={cn(
            `chat-tool-status chat-tool-status-${status}`,
            'inline-flex shrink-0 items-center gap-1 rounded-full px-1.5 py-0.5 text-ui-xs font-medium',
            TOOL_STATUS_CLASS[status],
          )}
        >
          {status === 'running' && (
            <span
              className="chat-tool-pulse size-1.5 rounded-full bg-current motion-safe:animate-[chat-breathe_1.2s_ease-in-out_infinite]"
              aria-hidden="true"
            />
          )}
          {TOOL_STATUS_LABELS[status]}
        </span>
        <span
          className={cn(
            `chat-tool-chevron ${open ? 'chat-tool-chevron-open' : ''}`,
            'inline-flex shrink-0 text-foreground-subtlest transition-transform duration-150',
            open && 'rotate-90',
          )}
          aria-hidden="true"
        >
          <ChevronRight className="size-3.5" />
        </span>
      </button>

      {status === 'running' && (
        <div
          className="chat-tool-progress relative mx-2.5 mb-2 h-0.5 overflow-hidden rounded-full bg-surface"
          role="progressbar"
          aria-label="工具执行进度"
          aria-valuetext="运行中"
        >
          <span className="chat-tool-progress-bar chat-tool-progress-indeterminate absolute inset-y-0 block w-1/3 rounded-full bg-brand motion-safe:animate-[chat-progress-indeterminate_1.2s_ease-in-out_infinite]" />
        </div>
      )}

      <CollapsibleSection open={open} id={bodyId} className="chat-tool-body">
        <div className="chat-tool-body-inner flex min-w-0 flex-col gap-3 border-t border-border bg-surface px-3 py-2.5">
          <section className="chat-tool-section flex min-w-0 flex-col gap-1" aria-label="工具参数">
            <span className="chat-tool-label text-ui-xs font-medium text-foreground-subtlest">
              参数
            </span>
            <pre className={TOOL_PRE_CLASS} tabIndex={open ? 0 : -1}>
              {formatToolPayload(args)}
            </pre>
          </section>
          <section className="chat-tool-section flex min-w-0 flex-col gap-1" aria-label="工具结果">
            <span className="chat-tool-label text-ui-xs font-medium text-foreground-subtlest">
              结果
            </span>
            {showSentinel && status === 'running' ? (
              <p className="chat-tool-note chat-tool-note-running text-ui-sm text-progress-surface-foreground">
                工具仍在运行，尚未收到结果。
              </p>
            ) : (
              <ToolResultBody status={status} content={content} diff={diff} />
            )}
          </section>
        </div>
      </CollapsibleSection>
    </article>
  )
}

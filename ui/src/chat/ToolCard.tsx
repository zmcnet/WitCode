import { useId, useState } from 'react'
import { CollapsibleSection } from '../components/CollapsibleSection'
import {
  IconAlert,
  IconCheck,
  IconChevron,
  IconPause,
  IconSpinner,
  IconX,
} from '../components/icons'
import { parseUnifiedDiff } from '../approval/diff'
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

export function DiffBody({ diff }: { diff: string }) {
  const lines = parseUnifiedDiff(diff)
  if (lines.length === 0) {
    return <p className="chat-tool-note">（无差异内容）</p>
  }
  return (
    <pre className="chat-diff" aria-label="unified diff" tabIndex={0}>
      <code>
        {lines.map((line, index) => (
          <span
            key={`${index}:${line.text}`}
            className={`chat-diff-line chat-diff-${line.kind}`}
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
    return <p className="chat-tool-note chat-tool-note-running">等待工具返回结果…</p>
  }
  if (status === 'interrupted') {
    return (
      <p className="chat-tool-note chat-tool-note-danger">
        工具结果缺失：运行中断时未收到结果，文件可能已被部分修改。
      </p>
    )
  }
  if (status === 'missing') {
    return <p className="chat-tool-note">没有记录到该工具的结果。</p>
  }

  return (
    <div className="chat-tool-result">
      {diff !== null ? (
        <DiffBody diff={diff} />
      ) : (
        <pre
          className={`chat-tool-pre ${
            status === 'error' ? 'chat-tool-pre-error' : ''
          }`}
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
      return <IconSpinner className="chat-status-spinner" />
    case 'ok':
      return <IconCheck />
    case 'error':
      return <IconX />
    case 'interrupted':
      return <IconPause />
    case 'missing':
      return <IconAlert />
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

  return (
    <article
      className={`chat-tool-card chat-tool-card-${status}`}
      data-call-id={callId}
      data-tool-status={status}
    >
      <button
        type="button"
        className="chat-tool-head"
        aria-expanded={open}
        aria-controls={bodyId}
        aria-label={`${TOOL_STATUS_LABELS[status]}：${name}${detail === null ? '' : ` ${detail}`}`}
        onClick={() => setOpen((current) => !current)}
      >
        <span
          className={`chat-tool-glyph chat-tool-glyph-${status}`}
          title={TOOL_STATUS_LABELS[status]}
          aria-hidden="true"
        >
          <StatusGlyph status={status} />
        </span>
        <span className="chat-tool-kind">{toolKindLabel(name)}</span>
        <span className="chat-tool-name">{name}</span>
        {detail !== null && <span className="chat-tool-detail">{detail}</span>}
        {stats !== null && (
          <span className="chat-tool-diffstat" aria-label={`新增 ${stats.added} 行，删除 ${stats.removed} 行`}>
            <span className="chat-tool-diffstat-add">+{stats.added}</span>
            <span className="chat-tool-diffstat-del">−{stats.removed}</span>
          </span>
        )}
        <span className={`chat-tool-status chat-tool-status-${status}`}>
          {status === 'running' && <span className="chat-tool-pulse" aria-hidden="true" />}
          {TOOL_STATUS_LABELS[status]}
        </span>
        <span
          className={`chat-tool-chevron ${open ? 'chat-tool-chevron-open' : ''}`}
          aria-hidden="true"
        >
          <IconChevron />
        </span>
      </button>

      {status === 'running' && (
        <div
          className="chat-tool-progress"
          role="progressbar"
          aria-label="工具执行进度"
          aria-valuetext="运行中"
        >
          <span className="chat-tool-progress-bar chat-tool-progress-indeterminate" />
        </div>
      )}

      <CollapsibleSection open={open} id={bodyId} className="chat-tool-body">
        <div className="chat-tool-body-inner">
          <section className="chat-tool-section" aria-label="工具参数">
            <span className="chat-tool-label">参数</span>
            <pre className="chat-tool-pre" tabIndex={open ? 0 : -1}>
              {formatToolPayload(args)}
            </pre>
          </section>
          <section className="chat-tool-section" aria-label="工具结果">
            <span className="chat-tool-label">结果</span>
            {showSentinel && status === 'running' ? (
              <p className="chat-tool-note chat-tool-note-running">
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

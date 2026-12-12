/**
 * Center transcript: turn groups, right-aligned user bubbles, full-width
 * assistant text, collapsible tool rows and the empty/running states.
 *
 * Every dynamic body is rendered as a React text node inside a `pre`/`div`
 * with `white-space: pre-wrap`; no HTML or Markdown is interpreted.
 */
import type { RefObject } from 'react'

import { BrandMark, IconArrowDown, IconChevronDown, IconFolder, IconLock, IconSpark, IconTool } from './Icons'
import {
  contentSize,
  roleLabel,
  statusLabel,
  statusTone,
  summarize,
  type IndexedMessage,
  type ShareMessage,
  type SharePayload,
  type TurnGroup,
} from './types'

function anchorId(index: number): string {
  return `web-message-${index}`
}

export interface WebTimelineProps {
  payload: SharePayload
  turns: readonly TurnGroup[]
  selectedIndex: number | null
  expandedTools: ReadonlySet<number>
  atBottom: boolean
  scrollRef: RefObject<HTMLDivElement | null>
  onScroll: () => void
  onSelectMessage: (index: number) => void
  onToggleTool: (index: number) => void
  onScrollToBottom: () => void
}

export function WebTimeline({
  payload,
  turns,
  selectedIndex,
  expandedTools,
  atBottom,
  scrollRef,
  onScroll,
  onSelectMessage,
  onToggleTool,
  onScrollToBottom,
}: WebTimelineProps) {
  return (
    <div className="web-timeline-wrap">
      <div
        ref={scrollRef}
        className="web-timeline"
        onScroll={onScroll}
        data-empty={payload.messages.length === 0 ? 'true' : 'false'}
      >
        <div className="web-column">
          {turns.length === 0 ? (
            <EmptyState payload={payload} />
          ) : (
            turns.map(turn => (
              <TurnView
                key={turn.index}
                turn={turn}
                selectedIndex={selectedIndex}
                expandedTools={expandedTools}
                onSelectMessage={onSelectMessage}
                onToggleTool={onToggleTool}
              />
            ))
          )}
          {turns.length > 0 && payload.status === 'running' && (
            <div className="web-running" role="status">
              <span className="web-running-dot" aria-hidden="true" />
              <span>会话仍在运行 · 当前页面是只读快照</span>
            </div>
          )}
          <div className="web-tail-spacer" aria-hidden="true" />
        </div>
      </div>
      {!atBottom && turns.length > 0 && (
        <button
          type="button"
          className="web-to-bottom"
          aria-label="回到底部"
          title="回到底部"
          onClick={onScrollToBottom}
        >
          <IconArrowDown />
        </button>
      )}
    </div>
  )
}

interface TurnViewProps {
  turn: TurnGroup
  selectedIndex: number | null
  expandedTools: ReadonlySet<number>
  onSelectMessage: (index: number) => void
  onToggleTool: (index: number) => void
}

function TurnView({
  turn,
  selectedIndex,
  expandedTools,
  onSelectMessage,
  onToggleTool,
}: TurnViewProps) {
  const toolCount = turn.messages.filter(item => item.message.role === 'tool').length
  return (
    <section className="web-turn" data-turn={turn.index} aria-label={`第 ${turn.index} 轮`}>
      {turn.messages.map(item => (
        <MessageRow
          key={item.index}
          item={item}
          selected={selectedIndex === item.index}
          expanded={expandedTools.has(item.index)}
          onSelect={onSelectMessage}
          onToggleTool={onToggleTool}
        />
      ))}
      {toolCount > 0 && (
        <div className="web-turn-summary">
          <IconTool size={13} />
          <span>本回合 {toolCount} 条工具结果</span>
          <span className="web-turn-summary-sep" aria-hidden="true">
            ·
          </span>
          <span>只读记录</span>
        </div>
      )}
    </section>
  )
}

function MessageRow({
  item,
  selected,
  expanded,
  onSelect,
  onToggleTool,
}: {
  item: IndexedMessage
  selected: boolean
  expanded: boolean
  onSelect: (index: number) => void
  onToggleTool: (index: number) => void
}) {
  const { index, message } = item
  if (message.role === 'user') {
    return (
      <article
        className="web-message web-message-user"
        data-message-index={index}
        data-selected={selected ? 'true' : 'false'}
        id={anchorId(index)}
      >
        <div className="web-user-stack">
          <div className="web-user-bubble">{message.content.trim() === '' ? '（空消息）' : message.content}</div>
          <MessageMeta index={index} role={message.role} align="end" onSelect={onSelect} />
        </div>
      </article>
    )
  }
  if (message.role === 'assistant') {
    return (
      <article
        className="web-message web-message-assistant"
        data-message-index={index}
        data-selected={selected ? 'true' : 'false'}
        id={anchorId(index)}
      >
        <div className="web-assistant-body">
          {message.content.trim() === '' ? (
            <span className="web-empty-text">（空回复）</span>
          ) : (
            message.content
          )}
        </div>
        <MessageMeta index={index} role={message.role} align="start" onSelect={onSelect} />
      </article>
    )
  }
  if (message.role === 'tool') {
    return (
      <ToolRow
        index={index}
        message={message}
        selected={selected}
        expanded={expanded}
        onSelect={onSelect}
        onToggle={onToggleTool}
      />
    )
  }
  return (
    <article
      className="web-message web-message-record"
      data-message-index={index}
      data-selected={selected ? 'true' : 'false'}
      id={anchorId(index)}
    >
      <div className="web-record-heading">
        <IconSpark size={14} />
        <span>{roleLabel(message.role)}</span>
      </div>
      <pre className="web-record-body">{message.content}</pre>
      <MessageMeta index={index} role={message.role} align="start" onSelect={onSelect} />
    </article>
  )
}

function MessageMeta({
  index,
  role,
  align,
  onSelect,
}: {
  index: number
  role: string
  align: 'start' | 'end'
  onSelect: (index: number) => void
}) {
  return (
    <div className="web-message-meta" data-align={align}>
      <span>
        {roleLabel(role)} · #{index + 1}
      </span>
      <button type="button" className="web-message-detail" onClick={() => onSelect(index)}>
        详情
      </button>
    </div>
  )
}

function ToolRow({
  index,
  message,
  selected,
  expanded,
  onSelect,
  onToggle,
}: {
  index: number
  message: ShareMessage
  selected: boolean
  expanded: boolean
  onSelect: (index: number) => void
  onToggle: (index: number) => void
}) {
  const summary = summarize(message.content, 72)
  return (
    <article
      className="web-tool"
      data-message-index={index}
      data-selected={selected ? 'true' : 'false'}
      data-expanded={expanded ? 'true' : 'false'}
      id={anchorId(index)}
    >
      <button
        type="button"
        className="web-tool-toggle"
        aria-expanded={expanded}
        onClick={() => onToggle(index)}
      >
        <span className="web-tool-glyph">
          <IconTool size={14} />
        </span>
        <span className="web-tool-title">工具结果</span>
        <span className="web-tool-sep" aria-hidden="true">
          ·
        </span>
        <span className="web-tool-summary">{summary}</span>
        <span className="web-tool-size">{contentSize(message.content)}</span>
        <span className="web-tool-chevron" data-expanded={expanded ? 'true' : 'false'}>
          <IconChevronDown size={14} />
        </span>
      </button>
      {expanded && (
        <div className="web-tool-expanded">
          <pre className="web-tool-body">{message.content.trim() === '' ? '（无输出）' : message.content}</pre>
          <div className="web-tool-actions">
            <span>只读工具输出</span>
            <button type="button" className="web-message-detail" onClick={() => onSelect(index)}>
              在详情中查看
            </button>
          </div>
        </div>
      )}
    </article>
  )
}

function EmptyState({ payload }: { payload: SharePayload }) {
  const title = payload.title.trim() === '' ? '未命名会话' : payload.title.trim()
  return (
    <div className="web-empty">
      <div className="web-empty-mark">
        <BrandMark size={44} />
      </div>
      <h1 className="web-empty-title">该会话暂无消息</h1>
      <p className="web-empty-copy">分享快照生成时还没有可审阅的内容。</p>
      <div className="web-empty-meta">
        <span className="web-empty-chip">
          <IconLock size={13} />
          只读快照
        </span>
        <span className="web-empty-chip">
          <IconFolder size={13} />
          {payload.workspace.trim() === '' ? '未记录工作区' : payload.workspace}
        </span>
        <span className="web-empty-chip">
          <span className="web-status-dot" data-tone={statusTone(payload.status)} aria-hidden="true" />
          {statusLabel(payload.status)}
        </span>
      </div>
      <p className="web-empty-session" title={title}>
        {title}
      </p>
    </div>
  )
}

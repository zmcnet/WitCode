import type { ProjectedMessage } from '../lib/projection'
import { MarkdownText } from './markdown'

export interface MessageItemProps {
  message: ProjectedMessage
  /** True only while the owning turn is streaming. */
  running: boolean
}

/**
 * One projected message row. User text is a right-aligned bubble; assistant
 * text is plain, bubble-less prose. While streaming, the newest text units fade
 * in (see markdown.tsx).
 */
export function MessageItem({ message, running }: MessageItemProps) {
  if (message.role === 'user') {
    return (
      <div
        className="chat-message chat-message-user flex min-w-0 flex-col items-end"
        data-message-id={message.id}
        data-role="user"
      >
        <div className="chat-user-bubble max-w-xl whitespace-pre-wrap rounded-xl rounded-tr-xs border border-border bg-surface px-4 py-3 text-ui-base leading-relaxed text-foreground [overflow-wrap:anywhere]">
          {message.content}
        </div>
      </div>
    )
  }

  if (message.role !== 'assistant') return null
  if (message.content.length === 0) return null

  return (
    <div
      className="chat-message chat-message-assistant flex min-w-0 flex-col items-start text-ui-base leading-relaxed text-foreground motion-safe:animate-[chat-message-enter_240ms_ease-out]"
      data-message-id={message.id}
      data-role="assistant"
      data-streaming={running ? 'true' : 'false'}
    >
      <MarkdownText text={message.content} reveal={running} />
    </div>
  )
}

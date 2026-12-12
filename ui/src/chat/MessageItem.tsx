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
        className="chat-message chat-message-user"
        data-message-id={message.id}
        data-role="user"
      >
        <div className="chat-user-bubble">{message.content}</div>
      </div>
    )
  }

  if (message.role !== 'assistant') return null
  if (message.content.length === 0) return null

  return (
    <div
      className="chat-message chat-message-assistant"
      data-message-id={message.id}
      data-role="assistant"
      data-streaming={running ? 'true' : 'false'}
    >
      <MarkdownText text={message.content} reveal={running} />
    </div>
  )
}

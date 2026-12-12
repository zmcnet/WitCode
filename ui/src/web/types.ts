/**
 * Data contract for the read-only Web share (P19).
 *
 * The payload mirrors `crates/core/src/web::ShareContent` plus
 * `executionLocation`. Nothing here is mutable: the client only reads and
 * groups the snapshot that the Host already captured.
 */

export interface ShareMessage {
  /** `user`, `assistant`, `tool` or an unknown forward-compatible label. */
  role: string
  /** Plain text; never interpreted as HTML or Markdown. */
  content: string
}

export interface SharePayload {
  sessionId: string
  title: string
  workspace: string
  status: string
  lastSeq: number
  executionLocation: string
  messages: ShareMessage[]
}

export interface IndexedMessage {
  index: number
  message: ShareMessage
}

export interface TurnGroup {
  /** 1-based display index. */
  index: number
  messages: IndexedMessage[]
}

export interface RoleCounts {
  user: number
  assistant: number
  tool: number
  total: number
}

function stringField(record: Record<string, unknown>, key: string): string {
  const value = record[key]
  return typeof value === 'string' ? value : ''
}

/**
 * Validates the minimum shape needed to render. Unknown fields are dropped and
 * missing display fields fall back to safe empty values; a malformed message
 * row is a hard error because silently dropping it would misrepresent the
 * shared transcript.
 */
export function parseSharePayload(value: unknown): SharePayload {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('分享数据格式无效')
  }
  const record = value as Record<string, unknown>
  if (!Array.isArray(record.messages)) {
    throw new Error('分享数据缺少消息列表')
  }
  const messages = record.messages.map((item, index) => {
    if (typeof item !== 'object' || item === null || Array.isArray(item)) {
      throw new Error(`第 ${index + 1} 条消息格式无效`)
    }
    const row = item as Record<string, unknown>
    if (typeof row.role !== 'string' || typeof row.content !== 'string') {
      throw new Error(`第 ${index + 1} 条消息缺少 role 或 content`)
    }
    return { role: row.role, content: row.content }
  })
  const rawLastSeq = record.lastSeq
  const lastSeq =
    typeof rawLastSeq === 'number' && Number.isFinite(rawLastSeq) && rawLastSeq >= 0
      ? Math.trunc(rawLastSeq)
      : 0
  return {
    sessionId: stringField(record, 'sessionId'),
    title: stringField(record, 'title'),
    workspace: stringField(record, 'workspace'),
    status: stringField(record, 'status') || 'idle',
    lastSeq,
    executionLocation: stringField(record, 'executionLocation'),
    messages,
  }
}

/** Groups messages into turns: every user message opens a new turn. */
export function groupTurns(messages: readonly ShareMessage[]): TurnGroup[] {
  const turns: TurnGroup[] = []
  messages.forEach((message, index) => {
    let current = turns[turns.length - 1]
    if (message.role === 'user' || current === undefined) {
      current = { index: turns.length + 1, messages: [] }
      turns.push(current)
    }
    current.messages.push({ index, message })
  })
  return turns
}

export function countRoles(messages: readonly ShareMessage[]): RoleCounts {
  const counts: RoleCounts = { user: 0, assistant: 0, tool: 0, total: messages.length }
  for (const message of messages) {
    if (message.role === 'user') counts.user += 1
    else if (message.role === 'assistant') counts.assistant += 1
    else if (message.role === 'tool') counts.tool += 1
  }
  return counts
}

/** First non-empty line, collapsed and bounded for sidebars and tool rows. */
export function summarize(text: string, limit = 88): string {
  const line = text
    .split(/\r?\n/)
    .map(part => part.trim())
    .find(part => part.length > 0)
  if (line === undefined) return '（空记录）'
  return line.length <= limit ? line : `${line.slice(0, limit - 1)}…`
}

export function contentSize(text: string): string {
  if (text.length < 1_000) return `${text.length} 字符`
  return `${(text.length / 1_000).toFixed(1)}k 字符`
}

export function roleLabel(role: string): string {
  if (role === 'user') return '用户'
  if (role === 'assistant') return '助手'
  if (role === 'tool') return '工具'
  return role.trim() === '' ? '记录' : role
}

export function statusLabel(status: string): string {
  if (status === 'idle') return '空闲'
  if (status === 'running') return '运行中'
  if (status === 'closed') return '已结束'
  return status.trim() === '' ? '未知' : status
}

export function statusTone(status: string): 'running' | 'idle' | 'closed' | 'unknown' {
  if (status === 'running') return 'running'
  if (status === 'idle') return 'idle'
  if (status === 'closed') return 'closed'
  return 'unknown'
}

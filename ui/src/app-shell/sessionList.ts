/** Pure session-list formatting helpers for the sidebar (tested directly). */
import type { SessionSummary } from './types'

const UNGROUPED_LABEL = '未指定工作区'

/** Last path segment, accepting both Windows and POSIX separators. */
export function workspaceLabel(workspace: string): string {
  const trimmed = workspace.trim()
  if (trimmed.length === 0) return UNGROUPED_LABEL
  const parts = trimmed.split(/[\\/]+/).filter((part) => part.length > 0)
  return parts.length > 0 ? (parts[parts.length - 1] ?? trimmed) : trimmed
}

/** Human relative time for a session row (decision 0015 §5.4). */
export function formatRelativeTime(iso: string, now: number = Date.now()): string {
  if (iso.length === 0) return ''
  const timestamp = Date.parse(iso)
  if (!Number.isFinite(timestamp)) return ''
  const diff = Math.max(0, now - timestamp)
  const minutes = Math.floor(diff / 60_000)
  if (minutes < 1) return '刚刚'
  if (minutes < 60) return `${minutes} 分钟前`
  const hours = Math.floor(minutes / 60)
  if (hours < 24) return `${hours} 小时前`
  const days = Math.floor(hours / 24)
  if (days === 1) return '昨天'
  if (days < 7) return `${days} 天前`

  const date = new Date(timestamp)
  const pad = (value: number): string => String(value).padStart(2, '0')
  const monthDay = `${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
  const currentYear = new Date(now).getFullYear()
  return date.getFullYear() === currentYear
    ? monthDay
    : `${date.getFullYear()}-${monthDay}`
}

export interface SessionGroup {
  workspace: string
  label: string
  sessions: SessionSummary[]
}

/** Preserves the host order inside each group and the first-seen group order. */
export function groupSessions(sessions: SessionSummary[]): SessionGroup[] {
  const groups = new Map<string, SessionGroup>()
  for (const session of sessions) {
    const key = session.workspace.trim()
    let group = groups.get(key)
    if (!group) {
      group = { workspace: key, label: workspaceLabel(key), sessions: [] }
      groups.set(key, group)
    }
    group.sessions.push(session)
  }
  return [...groups.values()]
}

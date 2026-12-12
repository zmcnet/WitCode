import type { SessionUsage } from '../app-shell/types'
import type { SessionStatus } from '../lib/projection'

export const SESSION_STATUS_LABELS: Record<SessionStatus, string> = {
  idle: '空闲',
  running: '运行中',
  closed: '已关闭',
}

/** Formats an RFC3339 timestamp for the session panel; invalid input is shown as-is. */
export function formatTimestamp(value: string | null): string {
  if (value === null || value.length === 0) return '—'
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return date.toLocaleString('zh-CN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  })
}

/** Compact token counter: 1234 -> 1.2k, 1234567 -> 1.23M. */
export function formatTokenCount(value: number): string {
  if (!Number.isFinite(value) || value < 0) return '—'
  if (value >= 1_000_000) {
    return `${(value / 1_000_000).toFixed(2)}M`
  }
  if (value >= 1_000) {
    return `${(value / 1_000).toFixed(1)}k`
  }
  return String(Math.round(value))
}

/** Cost string respecting the host currency; USD is rendered as a dollar sign. */
export function formatCost(usage: SessionUsage): string {
  const value = Number.isFinite(usage.costUsd) ? usage.costUsd : 0
  const currency = usage.currency.trim().toUpperCase()
  if (currency.length === 0 || currency === 'USD') {
    return `$${value.toFixed(4)}`
  }
  return `${value.toFixed(4)} ${currency}`
}

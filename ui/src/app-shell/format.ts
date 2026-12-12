/** Pure status-bar formatting helpers (tested through the component). */
import type { SessionUsage } from './types'

export function shortSessionId(sessionId: string): string {
  const compact = sessionId.replace(/-/g, '')
  if (compact.length <= 8) return compact
  return `${compact.slice(0, 8)}…`
}

export function formatTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return '0'
  if (tokens < 1_000) return String(Math.trunc(tokens))
  if (tokens < 1_000_000) {
    const scaled = tokens / 1_000
    return `${scaled < 10 ? scaled.toFixed(1) : Math.round(scaled)}k`
  }
  return `${(tokens / 1_000_000).toFixed(1)}M`
}

export function formatCost(usage: SessionUsage): string {
  const amount = usage.costUsd
  if (!Number.isFinite(amount) || amount <= 0) return '—'
  const currency = usage.currency.length > 0 ? usage.currency : 'USD'
  const digits = amount < 0.01 ? 5 : 4
  return currency === 'USD'
    ? `$${amount.toFixed(digits)}`
    : `${currency} ${amount.toFixed(digits)}`
}

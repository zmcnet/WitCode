/**
 * Shared tool-call/result pairing used by the conversation and the activity
 * panel. Pure display helpers; no tool is ever executed or retried here.
 */
import type { ProjectedMessage, ToolCall } from '../lib/projection'

/** Mirrors `crates/core::session::derive::MISSING_TOOL_RESULT_BODY`. */
export const MISSING_TOOL_RESULT_BODY = 'tool result missing (interrupted)'

export type ToolStatus = 'running' | 'ok' | 'error' | 'interrupted' | 'missing'

export interface ToolActivity {
  /** Stable row key: call id, or the orphan tool message id. */
  key: string
  callId: string
  name: string
  args: unknown
  result: ProjectedMessage | null
  status: ToolStatus
}

export const TOOL_STATUS_LABELS: Record<ToolStatus, string> = {
  running: '运行中',
  ok: '完成',
  error: '失败',
  interrupted: '中断',
  missing: '无结果',
}

const DIFF_TOOL_NAMES: ReadonlySet<string> = new Set([
  'write',
  'write_file',
  'edit',
  'edit_file',
  'patch',
  'patch_file',
  'apply_patch',
])

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** Pairs tool messages with the call id they answer (last result wins). */
export function pairToolResults(
  messages: ProjectedMessage[],
): Map<string, ProjectedMessage> {
  const results = new Map<string, ProjectedMessage>()
  for (const message of messages) {
    if (message.role !== 'tool') continue
    if (typeof message.tool_call_id !== 'string') continue
    results.set(message.tool_call_id, message)
  }
  return results
}

/** All projected tool calls, keyed by call id. */
export function collectToolCalls(
  messages: ProjectedMessage[],
): Map<string, ToolCall> {
  const calls = new Map<string, ToolCall>()
  for (const message of messages) {
    if (message.role !== 'assistant' || message.tool_calls === undefined) continue
    for (const call of message.tool_calls) {
      calls.set(call.call_id, call)
    }
  }
  return calls
}

/** Strong-prefix error detection; tool results carry no status in projection. */
export function isErrorResult(content: string): boolean {
  const text = content.trim()
  if (text.length === 0) return false
  if (text.startsWith('已拒绝，不要重试')) return true
  if (/^(error|failed|failure|err)\b/i.test(text)) return true
  if (/^\[(error|failed)\]/i.test(text)) return true
  if (/^tool\b.*\b(failed|error)\b/i.test(text)) return true
  if (text.startsWith('{')) {
    try {
      const value: unknown = JSON.parse(text)
      if (isRecord(value)) {
        if (value.is_error === true || value.isError === true) return true
        if (value.status === 'error' || value.status === 'failed') return true
        if (value.error !== undefined && value.error !== null) return true
      }
    } catch {
      return false
    }
  }
  return false
}

/** Maps one call/result pair to the chip shown on its card. */
export function toolStatus(
  result: ProjectedMessage | null,
  running: boolean,
): ToolStatus {
  if (result !== null) {
    if (result.content === MISSING_TOOL_RESULT_BODY) {
      return running ? 'running' : 'interrupted'
    }
    return isErrorResult(result.content) ? 'error' : 'ok'
  }
  return running ? 'running' : 'missing'
}

export function isDiffTool(name: string): boolean {
  return DIFF_TOOL_NAMES.has(name.toLowerCase())
}

export interface DiffStats {
  added: number
  removed: number
}

/** Counts body lines (headers excluded) for the compact +n −m chip. */
export function diffStats(diff: string): DiffStats {
  let added = 0
  let removed = 0
  for (const line of diff.split('\n')) {
    if (line.startsWith('+++') || line.startsWith('---')) continue
    if (line.startsWith('+')) added += 1
    else if (line.startsWith('-')) removed += 1
  }
  return { added, removed }
}

/** True when text looks like a unified diff with at least one hunk/header. */
export function isUnifiedDiff(text: string): boolean {
  if (text.length === 0) return false
  if (/^@@ /m.test(text)) return true
  if (/^diff --git /m.test(text)) return true
  return /^--- .+$/m.test(text) && /^\+\+\+ .+$/m.test(text)
}

/**
 * Extracts the unified diff for write/edit/patch calls. The core puts the diff
 * in the tool result body; `args.diff`/`args.patch` is supported defensively.
 */
export function extractUnifiedDiff(
  name: string,
  args: unknown,
  result: ProjectedMessage | null,
): string | null {
  if (!isDiffTool(name)) return null

  const body = result?.content ?? ''
  if (isUnifiedDiff(body)) return body

  if (isRecord(args)) {
    for (const key of ['diff', 'unified_diff', 'patch']) {
      const value = args[key]
      if (typeof value === 'string' && isUnifiedDiff(value)) return value
    }
  }
  return null
}

/** Short primary argument shown next to the tool name. */
export function toolDetail(name: string, args: unknown): string | null {
  if (!isRecord(args)) return null
  const keys = [
    'path',
    'file_path',
    'file',
    'filename',
    'target',
    'command',
    'cmd',
    'query',
    'pattern',
    'url',
    'name',
  ]
  for (const key of keys) {
    const value = args[key]
    if (typeof value === 'string' && value.trim().length > 0) {
      return clamp(value.trim(), 90)
    }
    if (Array.isArray(value) && value.every((item) => typeof item === 'string')) {
      const joined = value.join(' ').trim()
      if (joined.length > 0) return clamp(joined, 90)
    }
  }
  // Unknown tool shape: do not leak a full JSON blob into the header.
  void name
  return null
}

function clamp(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, max)}…` : text
}

/**
 * Chronological tool activity for the activity panel. Paired tool messages are
 * folded into their call; orphan results still get a row so nothing is hidden.
 */
export function collectToolActivity(
  messages: ProjectedMessage[],
  running: boolean,
): ToolActivity[] {
  const results = pairToolResults(messages)
  const calls = collectToolCalls(messages)
  const pairedMessageIds = new Set<string>()
  for (const [callId, result] of results) {
    if (calls.has(callId)) pairedMessageIds.add(result.id)
  }

  const activity: ToolActivity[] = []
  for (const message of messages) {
    if (message.role === 'assistant' && message.tool_calls !== undefined) {
      for (const call of message.tool_calls) {
        const result = results.get(call.call_id) ?? null
        activity.push({
          key: `${message.id}:${call.call_id}`,
          callId: call.call_id,
          name: call.name,
          args: call.args,
          result,
          status: toolStatus(result, running),
        })
      }
      continue
    }

    if (message.role !== 'tool') continue
    if (pairedMessageIds.has(message.id)) continue

    const callId = message.tool_call_id ?? message.id
    const call = typeof message.tool_call_id === 'string'
      ? calls.get(message.tool_call_id)
      : undefined
    activity.push({
      key: message.id,
      callId,
      name: call?.name ?? 'tool',
      args: call?.args,
      result: message,
      status: toolStatus(message, running),
    })
  }

  return activity.reverse()
}

/** JSON formatting with a defensive fallback for circular/opaque values. */
export function formatToolPayload(value: unknown): string {
  if (value === undefined) return '{}'
  try {
    return JSON.stringify(value, null, 2) ?? String(value)
  } catch {
    return String(value)
  }
}

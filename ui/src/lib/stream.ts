/**
 * Streaming tail state for the desktop chat (decision 0022, route B).
 *
 * The host forwards per-token deltas on `witcode://stream-delta` and a single
 * `witcode://stream-end` per streamed step. Deltas are a display-only channel:
 * they never enter the event log or the projection cache. This module is pure
 * so the accumulation rules can be unit tested without React or Tauri.
 *
 * Fail-closed: any payload that does not match the frozen contract is dropped
 * (`normalize*` returns null) instead of being rendered.
 */

/** Event names emitted by the desktop host. */
export const STREAM_DELTA_EVENT = 'witcode://stream-delta'
export const STREAM_END_EVENT = 'witcode://stream-end'

/** One host `witcode://stream-delta` payload. */
export interface StreamDelta {
  sessionId: string
  turnId: string
  step: number
  textDelta?: string
  toolCallIndex?: number
  toolName?: string | null
  toolArgsDelta?: string
}

/** One host `witcode://stream-end` payload; `reason` is open-ended. */
export interface StreamEnd {
  sessionId: string
  turnId: string
  reason: string
}

/** Accumulated tool-call arguments for one streamed step. */
export interface StreamingToolCall {
  index: number
  name: string | null
  args: string
}

/** The in-memory assistant tail rendered after the projected turns. */
export interface StreamingTail {
  turnId: string
  step: number
  text: string
  toolCalls: StreamingToolCall[]
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function readNonEmptyString(value: unknown): string | null {
  if (typeof value !== 'string') return null
  return value.trim().length > 0 ? value : null
}

function isPositiveInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0
}

function isNonNegativeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

/**
 * Validates one stream delta. Optional fields accept `undefined`/`null` (Rust
 * serializes absent `Option`s as null); any other type rejects the payload.
 */
export function normalizeStreamDelta(payload: unknown): StreamDelta | null {
  if (!isRecord(payload)) return null

  const sessionId = readNonEmptyString(payload['sessionId'])
  const turnId = readNonEmptyString(payload['turnId'])
  if (sessionId === null || turnId === null) return null
  if (!isPositiveInteger(payload['step'])) return null

  const rawText = payload['textDelta']
  if (rawText !== undefined && rawText !== null && typeof rawText !== 'string') {
    return null
  }

  const rawArgs = payload['toolArgsDelta']
  if (rawArgs !== undefined && rawArgs !== null && typeof rawArgs !== 'string') {
    return null
  }

  const rawName = payload['toolName']
  if (rawName !== undefined && rawName !== null && typeof rawName !== 'string') {
    return null
  }

  const rawIndex = payload['toolCallIndex']
  if (
    rawIndex !== undefined &&
    rawIndex !== null &&
    !isNonNegativeInteger(rawIndex)
  ) {
    return null
  }

  return {
    sessionId,
    turnId,
    step: payload['step'],
    ...(typeof rawText === 'string' ? { textDelta: rawText } : {}),
    ...(isNonNegativeInteger(rawIndex) ? { toolCallIndex: rawIndex } : {}),
    ...(typeof rawName === 'string' ? { toolName: rawName } : {}),
    ...(typeof rawArgs === 'string' ? { toolArgsDelta: rawArgs } : {}),
  }
}

/**
 * Validates one stream-end payload. Unknown `reason` values are tolerated: the
 * tail is cleared regardless of why the stream stopped.
 */
export function normalizeStreamEnd(payload: unknown): StreamEnd | null {
  if (!isRecord(payload)) return null
  const sessionId = readNonEmptyString(payload['sessionId'])
  const turnId = readNonEmptyString(payload['turnId'])
  if (sessionId === null || turnId === null) return null
  if (typeof payload['reason'] !== 'string') return null
  return { sessionId, turnId, reason: payload['reason'] }
}

function sameTail(tail: StreamingTail | null, delta: StreamDelta): boolean {
  return tail !== null && tail.turnId === delta.turnId && tail.step === delta.step
}

/**
 * Accumulates one delta into the tail.
 *
 * A different turn or step starts a fresh tail (each step streams its own
 * assistant message). Text is appended; tool arguments are appended per
 * `toolCallIndex`, and a tool name is written the first time it is non-empty.
 * The input tail is never mutated.
 */
export function applyDelta(
  tail: StreamingTail | null,
  delta: StreamDelta,
): StreamingTail {
  const base: StreamingTail =
    tail !== null && sameTail(tail, delta)
      ? tail
      : { turnId: delta.turnId, step: delta.step, text: '', toolCalls: [] }

  const text =
    delta.textDelta === undefined ? base.text : base.text + delta.textDelta

  let toolCalls = base.toolCalls
  const hasToolName =
    typeof delta.toolName === 'string' && delta.toolName.length > 0
  if (
    delta.toolCallIndex !== undefined &&
    (delta.toolArgsDelta !== undefined || hasToolName)
  ) {
    const index = delta.toolCallIndex
    const existing = toolCalls.find((call) => call.index === index)
    if (existing === undefined) {
      toolCalls = [
        ...toolCalls,
        {
          index,
          name: delta.toolName ?? null,
          args: delta.toolArgsDelta ?? '',
        },
      ]
    } else {
      const incomingName =
        typeof delta.toolName === 'string' ? delta.toolName : null
      const name =
        existing.name !== null
          ? existing.name
          : incomingName !== null && incomingName.length > 0
            ? incomingName
            : null
      const args =
        delta.toolArgsDelta === undefined
          ? existing.args
          : existing.args + delta.toolArgsDelta
      toolCalls = toolCalls.map((call) =>
        call.index === index ? { index, name, args } : call,
      )
    }
  }

  if (text === base.text && toolCalls === base.toolCalls) return base
  return { turnId: delta.turnId, step: delta.step, text, toolCalls }
}

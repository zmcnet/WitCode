/**
 * Streaming tail accumulator.
 *
 * Rust emits `witcode://stream-delta` while a provider stream is in flight and
 * `witcode://stream-end` when a step settles. The projection log only receives
 * the final messages, so the tail is kept in memory as a short-lived overlay
 * until the authoritative projection grows past the stream baseline.
 */
import { isRecord, readFiniteNumber, readNonEmptyString, readNonNegativeInt, readString } from "./util.js";

export interface StreamToolCallDraft {
  index: number;
  name: string | null;
  args: string;
}

export interface StreamingTail {
  turnId: string;
  step: number;
  text: string;
  toolCalls: StreamToolCallDraft[];
  /** Number of non-user projection messages present when this tail started. */
  baselineMessageCount: number;
  /** True after `stream-end(completed)`; kept until the projection catches up. */
  completed: boolean;
}

export interface StreamDelta {
  sessionId: string;
  turnId: string;
  step: number;
  textDelta?: string;
  toolCallIndex?: number;
  toolName?: string | null;
  toolArgsDelta?: string;
}

export interface StreamEnd {
  sessionId: string;
  turnId: string;
  reason: string;
}

export function normalizeStreamDelta(raw: unknown): StreamDelta | null {
  if (!isRecord(raw)) return null;
  const sessionId = readNonEmptyString(raw.sessionId) ?? readNonEmptyString(raw.session_id);
  const turnId = readNonEmptyString(raw.turnId) ?? readNonEmptyString(raw.turn_id);
  if (!sessionId || !turnId) return null;
  const step = readNonNegativeInt(raw.step, 0);
  const textDelta = typeof raw.textDelta === "string" ? raw.textDelta : undefined;
  const toolArgsDelta = typeof raw.toolArgsDelta === "string" ? raw.toolArgsDelta : undefined;
  const toolCallIndex = readFiniteNumber(raw.toolCallIndex ?? raw.tool_call_index);
  const normalizedToolIndex =
    toolCallIndex !== undefined && toolCallIndex >= 0 ? Math.trunc(toolCallIndex) : undefined;
  let toolName: string | null | undefined;
  if (typeof raw.toolName === "string") toolName = raw.toolName;
  else if (raw.toolName === null) toolName = null;
  if (textDelta === undefined && toolArgsDelta === undefined && toolName === undefined) {
    return null;
  }
  return {
    sessionId,
    turnId,
    step,
    ...(textDelta !== undefined ? { textDelta } : {}),
    ...(normalizedToolIndex !== undefined ? { toolCallIndex: normalizedToolIndex } : {}),
    ...(toolName !== undefined ? { toolName } : {}),
    ...(toolArgsDelta !== undefined ? { toolArgsDelta } : {}),
  };
}

export function normalizeStreamEnd(raw: unknown): StreamEnd | null {
  if (!isRecord(raw)) return null;
  const sessionId = readNonEmptyString(raw.sessionId) ?? readNonEmptyString(raw.session_id);
  const turnId = readNonEmptyString(raw.turnId) ?? readNonEmptyString(raw.turn_id);
  if (!sessionId || !turnId) return null;
  const reason = readString(raw.reason) ?? "unknown";
  return { sessionId, turnId, reason };
}

function cloneToolCalls(calls: StreamToolCallDraft[]): StreamToolCallDraft[] {
  return calls.map((call) => ({ ...call }));
}

/**
 * Applies one stream delta. A delta for a different turn or step starts a fresh
 * tail (the previous step is considered settled) and resets the text buffer.
 */
export function applyStreamDelta(
  current: StreamingTail | null,
  delta: StreamDelta,
  baselineMessageCount: number,
): StreamingTail {
  const sameStep =
    current !== null && current.turnId === delta.turnId && current.step === delta.step;
  const next: StreamingTail = sameStep
    ? {
        turnId: current.turnId,
        step: current.step,
        text: current.text,
        toolCalls: cloneToolCalls(current.toolCalls),
        baselineMessageCount: current.baselineMessageCount,
        // A continuation chunk after a completed marker means the step reopened.
        completed: false,
      }
    : {
        turnId: delta.turnId,
        step: delta.step,
        text: "",
        toolCalls: [],
        baselineMessageCount: Math.max(0, Math.trunc(baselineMessageCount)),
        completed: false,
      };

  if (delta.textDelta !== undefined) {
    next.text += delta.textDelta;
  }

  if (delta.toolCallIndex !== undefined) {
    const index = delta.toolCallIndex;
    let entry = next.toolCalls.find((call) => call.index === index);
    if (!entry && (delta.toolArgsDelta !== undefined || typeof delta.toolName === "string")) {
      entry = { index, name: null, args: "" };
      next.toolCalls.push(entry);
    }
    if (entry) {
      if (typeof delta.toolName === "string" && delta.toolName.trim().length > 0) {
        entry.name = delta.toolName;
      }
      if (delta.toolArgsDelta !== undefined) {
        entry.args += delta.toolArgsDelta;
      }
    }
  }
  return next;
}

/**
 * Applies `stream-end`.
 * - `completed` keeps the tail visible (marked completed) until the projection
 *   delivers the final assistant message.
 * - `cancelled` / `error` / unknown reasons drop the tail immediately.
 */
export function applyStreamEnd(
  current: StreamingTail | null,
  end: StreamEnd,
): StreamingTail | null {
  if (!current || current.turnId !== end.turnId) return current;
  if (end.reason.trim().toLowerCase() === "completed") {
    if (current.completed) return current;
    return { ...current, completed: true };
  }
  return null;
}

export function hasVisibleTailContent(tail: StreamingTail | null): boolean {
  if (!tail) return false;
  if (tail.text.length > 0) return true;
  return tail.toolCalls.some((call) => call.args.length > 0 || (call.name ?? "").length > 0);
}

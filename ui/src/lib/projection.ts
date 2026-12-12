/**
 * P4 projection client.
 *
 * The Rust core owns the session state; this module only keeps the latest
 * snapshot/delta projection cache. It never creates or edits session messages
 * locally. Any gap (generation mismatch, revision gap, malformed patch) drops
 * the cache and asks the host for a fresh snapshot through `onResync`.
 *
 * Contract: data/decisions/0004-p4-projection-contract.md §2/§3.
 */
import { applyPatch, type Operation } from 'fast-json-patch'

export type { Operation } from 'fast-json-patch'

/** Maximum accepted user message length, mirrored by the Rust intent handler. */
export const MAX_MESSAGE_CHARS = 32 * 1024

export type MessageRole = 'user' | 'assistant' | 'tool'
export type SessionStatus = 'idle' | 'running' | 'closed'

export interface ToolCall {
  call_id: string
  name: string
  args: unknown
}

export interface ProjectedMessage {
  id: string
  role: MessageRole
  content: string
  tool_calls?: ToolCall[]
  /** Rust serialises `None` as `null`; absent is also tolerated. */
  tool_call_id?: string | null
}

/** P4 keeps the inbox empty; P9 fills approval/question entries. */
export type InboxEntry = unknown

/**
 * Optional P11 recovery hint (decision 0011 §5). It is informational only:
 * recovery settles interrupted step/tool state, but never restores files.
 */
export interface RecoveryNotice {
  interrupted: boolean
  /** Recovery epoch reported by `session/resumed`; increases per recovery. */
  epoch: number
  /** Human-readable detail derived by the core. */
  note: string
}

/** Projection state shape fixed by decision 0004 §1. */
export interface ProjectionState {
  session_id: string
  status: SessionStatus
  messages: ProjectedMessage[]
  inbox: InboxEntry[]
  last_seq: number
  /**
   * Present only when the session was resumed after an interruption. Older
   * cores and untouched P4 sessions omit the key entirely.
   */
  recovery?: RecoveryNotice
}

/** Snapshot body, matching the Rust `Snapshot` struct. */
export interface Snapshot {
  gen: number
  rev: number
  state: ProjectionState
}

/** Delta body, matching the Rust `Delta` struct. */
export interface Delta {
  gen: number
  base_rev: number
  patch: Operation[]
}

/**
 * Serde representation of `projection::ProjectionMessage` (internally tagged
 * with `type`). The normalizer below also accepts the untagged Snapshot body
 * and externally tagged variants for defensive integration.
 */
export type ProjectionMessage =
  | ({ type: 'snapshot' } & Snapshot)
  | ({ type: 'delta' } & Delta)
  | { type: 'resync_required'; gen: number; reason: string }

export type UserIntent =
  | { type: 'send_message'; text: string }
  | { type: 'cancel_run' }
  | { type: 'resync' }

export type ProjectionStatus = 'idle' | 'ready' | 'resync_required'

export type ResyncReason =
  | 'gen_mismatch'
  | 'rev_gap'
  | 'patch_invalid'
  | 'decode_error'
  | 'delta_without_snapshot'
  | 'server_request'

/** Read-only view of the local projection cache. */
export interface ProjectionView {
  gen: number | null
  rev: number | null
  state: ProjectionState | null
  status: ProjectionStatus
  resyncReason: string | null
}

export interface ProjectionClientOptions {
  /**
   * Called once per outage after the cache is cleared. The host is expected to
   * request a new snapshot. Returning to `ready` re-arms the callback.
   */
  onResync?: (reason: string) => void
}

export interface ProjectionClient {
  getView: () => ProjectionView
  /** Applies a snapshot, delta or resync notice received from the core. */
  applyMessage: (message: unknown) => void
  subscribe: (listener: (view: ProjectionView) => void) => () => void
}

const EMPTY_VIEW: ProjectionView = {
  gen: null,
  rev: null,
  state: null,
  status: 'idle',
  resyncReason: null,
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isSafeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function isMessageRole(value: unknown): value is MessageRole {
  return value === 'user' || value === 'assistant' || value === 'tool'
}

function isSessionStatus(value: unknown): value is SessionStatus {
  return value === 'idle' || value === 'running' || value === 'closed'
}

function normalizeToolCall(value: unknown): ToolCall | null {
  if (!isRecord(value)) return null
  const { call_id: callId, name } = value
  if (typeof callId !== 'string' || typeof name !== 'string') return null
  return { call_id: callId, name, args: value.args }
}

function normalizeMessage(value: unknown): ProjectedMessage | null {
  if (!isRecord(value)) return null
  const { id, content } = value
  if (typeof id !== 'string' || typeof content !== 'string') return null
  if (!isMessageRole(value.role)) return null

  let toolCalls: ToolCall[] | undefined
  if (value.tool_calls !== undefined) {
    if (!Array.isArray(value.tool_calls)) return null
    const calls: ToolCall[] = []
    for (const item of value.tool_calls) {
      const call = normalizeToolCall(item)
      if (!call) return null
      calls.push(call)
    }
    toolCalls = calls
  }

  let toolCallId: string | null | undefined
  if (value.tool_call_id === null) {
    toolCallId = null
  } else if (typeof value.tool_call_id === 'string') {
    toolCallId = value.tool_call_id
  } else if (value.tool_call_id !== undefined) {
    return null
  }

  return {
    id,
    role: value.role,
    content,
    ...(toolCalls !== undefined ? { tool_calls: toolCalls } : {}),
    ...(toolCallId !== undefined ? { tool_call_id: toolCallId } : {}),
  }
}

/**
 * Validates the optional P11 recovery notice.
 *
 * Returns `undefined` when the field is absent (or `null`, which Rust never
 * emits), the notice when valid, and `null` when the payload is malformed. The
 * caller rejects the whole state on `null` instead of silently dropping data.
 */
function normalizeRecoveryNotice(
  value: unknown,
): RecoveryNotice | null | undefined {
  if (value === undefined || value === null) return undefined
  if (!isRecord(value)) return null
  const { interrupted, epoch, note } = value
  if (typeof interrupted !== 'boolean') return null
  if (!isSafeInteger(epoch)) return null
  if (typeof note !== 'string') return null
  return { interrupted, epoch, note }
}

/**
 * Validates a projected state payload. Returning `null` (rather than repairing
 * it) keeps the client honest: a malformed snapshot triggers resync instead of
 * silently rendering a locally invented state.
 */
export function normalizeProjectionState(value: unknown): ProjectionState | null {
  if (!isRecord(value)) return null
  if (typeof value.session_id !== 'string') return null
  if (!isSessionStatus(value.status)) return null
  if (!Array.isArray(value.messages)) return null
  if (!Array.isArray(value.inbox)) return null
  if (!isSafeInteger(value.last_seq)) return null

  const recovery = normalizeRecoveryNotice(value.recovery)
  if (recovery === null) return null

  const messages: ProjectedMessage[] = []
  for (const item of value.messages) {
    const message = normalizeMessage(item)
    if (!message) return null
    messages.push(message)
  }

  return {
    session_id: value.session_id,
    status: value.status,
    messages,
    inbox: value.inbox,
    last_seq: value.last_seq,
    ...(recovery !== undefined ? { recovery } : {}),
  }
}

function isPatchOperation(value: unknown): value is Operation {
  if (!isRecord(value)) return false
  if (typeof value.op !== 'string' || typeof value.path !== 'string') return false
  switch (value.op) {
    case 'add':
    case 'replace':
    case 'test':
      return 'value' in value
    case 'remove':
      return true
    case 'move':
    case 'copy':
      return typeof value.from === 'string'
    default:
      return false
  }
}

function normalizePatch(value: unknown): Operation[] | null {
  if (!Array.isArray(value)) return null
  const patch: Operation[] = []
  for (const item of value) {
    if (!isPatchOperation(item)) return null
    patch.push(item)
  }
  return patch
}

function parseSnapshot(value: unknown): ProjectionMessage | null {
  if (!isRecord(value)) return null
  const { gen, rev } = value
  if (!isSafeInteger(gen) || !isSafeInteger(rev)) return null
  const state = normalizeProjectionState(value.state)
  if (!state) return null
  return { type: 'snapshot', gen, rev, state }
}

function parseDelta(value: unknown): ProjectionMessage | null {
  if (!isRecord(value)) return null
  const { gen, base_rev: baseRev } = value
  if (!isSafeInteger(gen) || !isSafeInteger(baseRev)) return null
  const patch = normalizePatch(value.patch)
  if (!patch) return null
  return { type: 'delta', gen, base_rev: baseRev, patch }
}

function parseResync(value: unknown): ProjectionMessage | null {
  if (!isRecord(value)) return null
  if (!isSafeInteger(value.gen)) return null
  const reason = typeof value.reason === 'string' ? value.reason : 'server_request'
  return { type: 'resync_required', gen: value.gen, reason }
}

/**
 * Accepts the canonical `{type:...}` serde output plus untagged/externally
 * tagged forms. Returns `null` when the payload cannot be trusted.
 */
export function normalizeProjectionMessage(value: unknown): ProjectionMessage | null {
  if (!isRecord(value)) return null

  if (typeof value.type === 'string') {
    switch (value.type) {
      case 'snapshot':
        return parseSnapshot(value)
      case 'delta':
        return parseDelta(value)
      case 'resync_required':
        return parseResync(value)
      default:
        return null
    }
  }

  if (isRecord(value.snapshot)) return parseSnapshot(value.snapshot)
  if (isRecord(value.delta)) return parseDelta(value.delta)
  if (isRecord(value.resync_required)) return parseResync(value.resync_required)

  // `projection_open` / `projection_snapshot` may return the bare Snapshot body.
  if ('gen' in value && 'rev' in value && 'state' in value) return parseSnapshot(value)

  return null
}

function normalizeResyncReason(reason: string): string {
  return reason.length > 0 ? reason : 'server_request'
}

/** Applies a patch atomically to a copy; `null` means the patch was rejected. */
function applyPatchToState(
  state: ProjectionState,
  patch: Operation[],
): ProjectionState | null {
  try {
    // validateOperation=true, mutateDocument=false.
    const result = applyPatch(state, patch, true, false)
    return normalizeProjectionState(result.newDocument)
  } catch {
    return null
  }
}

/**
 * Creates a projection cache. All rendering reads from this client; the UI
 * must never maintain a second copy of session data.
 */
export function createProjectionClient(options: ProjectionClientOptions = {}): ProjectionClient {
  let view: ProjectionView = EMPTY_VIEW
  const listeners = new Set<(view: ProjectionView) => void>()

  function publish(next: ProjectionView): void {
    view = next
    for (const listener of listeners) listener(view)
  }

  function enterResync(reason: string): void {
    const wasResyncing = view.status === 'resync_required'
    const nextReason = normalizeResyncReason(reason)
    publish({
      gen: view.gen,
      rev: null,
      state: null,
      status: 'resync_required',
      resyncReason: nextReason,
    })
    if (!wasResyncing) options.onResync?.(nextReason)
  }

  function applySnapshot(snapshot: Snapshot): void {
    publish({
      gen: snapshot.gen,
      rev: snapshot.rev,
      state: snapshot.state,
      status: 'ready',
      resyncReason: null,
    })
  }

  function applyDelta(delta: Delta): void {
    if (view.status !== 'ready' || view.state === null || view.gen === null || view.rev === null) {
      enterResync('delta_without_snapshot')
      return
    }
    if (delta.gen !== view.gen) {
      enterResync('gen_mismatch')
      return
    }
    if (delta.base_rev !== view.rev) {
      enterResync('rev_gap')
      return
    }

    const nextState = applyPatchToState(view.state, delta.patch)
    if (!nextState) {
      enterResync('patch_invalid')
      return
    }

    publish({
      gen: view.gen,
      rev: view.rev + 1,
      state: nextState,
      status: 'ready',
      resyncReason: null,
    })
  }

  function applyMessage(input: unknown): void {
    const message = normalizeProjectionMessage(input)
    if (!message) {
      enterResync('decode_error')
      return
    }

    switch (message.type) {
      case 'snapshot':
        applySnapshot(message)
        return
      case 'delta':
        applyDelta(message)
        return
      case 'resync_required':
        // The server already moved to a new generation; keep its gen visible.
        if (view.gen !== message.gen) {
          publish({ ...view, gen: message.gen })
        }
        enterResync(message.reason)
        return
    }
  }

  return {
    getView: () => view,
    applyMessage,
    subscribe: (listener) => {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
  }
}

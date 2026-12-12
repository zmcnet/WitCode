/**
 * Conversation turn projection for the timeline.
 *
 * The host projects a flat message list; the UI groups it into turns without
 * inventing any state. A turn starts at a user message, assistant text becomes
 * a plain text row and tool calls become tool rows that consecutive-groups can
 * fold into a summary card. Orphan tool results (no matching call) stay visible
 * so nothing silently disappears.
 */
import type { ProjectedMessage } from '../lib/projection'

export interface TurnToolItem {
  kind: 'tool'
  key: string
  callId: string
  name: string
  args: unknown
  result: ProjectedMessage | null
}

export interface TurnAssistantItem {
  kind: 'assistant'
  key: string
  message: ProjectedMessage
}

export type TurnItem = TurnAssistantItem | TurnToolItem

export interface ConversationTurn {
  key: string
  /** 1-based index among all turns (used only for accessible labels). */
  index: number
  user: ProjectedMessage | null
  items: TurnItem[]
  /** True only for the turn that owns the live run. */
  running: boolean
  userPreview: string
  assistantPreview: string
}

const PREVIEW_USER_MAX = 90
const PREVIEW_ASSISTANT_MAX = 140

function clamp(text: string, max: number): string {
  const flat = text.replace(/\s+/g, ' ').trim()
  return flat.length > max ? `${flat.slice(0, max)}…` : flat
}

function assistantPreview(items: TurnItem[]): string {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index]
    if (item === undefined || item.kind !== 'assistant') continue
    const text = clamp(item.message.content, PREVIEW_ASSISTANT_MAX)
    if (text.length > 0) return text
  }
  return ''
}

/**
 * Groups visible messages into turns.
 *
 * `results` folds paired tool results into their call row; callers pass the
 * already filtered message list, so paired tool messages are not present.
 * `running` marks the last turn as live.
 */
export function buildTurns(
  messages: readonly ProjectedMessage[],
  results: ReadonlyMap<string, ProjectedMessage>,
  running: boolean,
): ConversationTurn[] {
  const turns: ConversationTurn[] = []
  let current: ConversationTurn | null = null

  const ensureTurn = (): ConversationTurn => {
    if (current !== null) return current
    current = {
      key: 'turn:preamble',
      index: 0,
      user: null,
      items: [],
      running: false,
      userPreview: '',
      assistantPreview: '',
    }
    turns.push(current)
    return current
  }

  const startTurn = (user: ProjectedMessage): ConversationTurn => {
    const turn: ConversationTurn = {
      key: `turn:${user.id}`,
      index: 0,
      user,
      items: [],
      running: false,
      userPreview: clamp(user.content, PREVIEW_USER_MAX),
      assistantPreview: '',
    }
    turns.push(turn)
    current = turn
    return turn
  }

  for (const message of messages) {
    if (message.role === 'user') {
      startTurn(message)
      continue
    }

    const turn = ensureTurn()

    if (message.role === 'assistant') {
      if (message.content.trim().length > 0) {
        turn.items.push({
          kind: 'assistant',
          key: `${message.id}:text`,
          message,
        })
      }
      for (const call of message.tool_calls ?? []) {
        turn.items.push({
          kind: 'tool',
          key: `${message.id}:${call.call_id}`,
          callId: call.call_id,
          name: call.name,
          args: call.args,
          result: results.get(call.call_id) ?? null,
        })
      }
      continue
    }

    // Orphan tool result: ChatView removed paired rows, so this observation has
    // no call card and must still be rendered.
    turn.items.push({
      kind: 'tool',
      key: message.id,
      callId: message.tool_call_id ?? message.id,
      name: 'tool',
      args: undefined,
      result: message,
    })
  }

  // Drop an empty leading shell (e.g. messages only contained paired results).
  const compact = turns.filter((turn) => turn.user !== null || turn.items.length > 0)
  compact.forEach((turn, index) => {
    turn.index = index + 1
    turn.assistantPreview = assistantPreview(turn.items)
    turn.running = running && index === compact.length - 1
  })
  return compact
}

/** True when the turn has at least one navigable user query. */
export function isNavigableTurn(turn: ConversationTurn): boolean {
  return turn.user !== null
}

import type { ReactNode } from 'react'
import { cn } from '../components/lib/utils'
import { MessageItem } from './MessageItem'
import { ToolGroup } from './ToolGroup'
import type { ConversationTurn, TurnItem } from './turns'

export interface TurnGroupProps {
  turn: ConversationTurn
  /** Session is running; only the last turn receives `turn.running`. */
  sessionRunning: boolean
}

function isToolItem(item: TurnItem): boolean {
  return item.kind === 'tool'
}

/**
 * One conversation turn: right-aligned user bubble followed by assistant prose
 * and consecutive tool calls folded into a summary card. `data-turn-key` is the
 * anchor used by the navigator and scroll tracking.
 */
export function TurnGroup({ turn, sessionRunning }: TurnGroupProps) {
  const nodes: ReactNode[] = []
  let index = 0

  while (index < turn.items.length) {
    const item = turn.items[index]
    if (item === undefined) break

    if (item.kind === 'assistant') {
      nodes.push(
        <MessageItem key={item.key} message={item.message} running={turn.running} />,
      )
      index += 1
      continue
    }

    const tools = []
    while (index < turn.items.length) {
      const next = turn.items[index]
      if (next === undefined || !isToolItem(next) || next.kind !== 'tool') break
      tools.push(next)
      index += 1
    }
    const first = tools[0]
    if (first !== undefined) {
      nodes.push(
        <ToolGroup
          key={`tools:${first.key}`}
          tools={tools}
          running={turn.running && sessionRunning}
        />,
      )
    }
  }

  return (
    <section
      className={cn(
        'chat-turn flex min-w-0 flex-col gap-3',
        turn.running && 'chat-turn-running',
      )}
      data-turn-key={turn.key}
      data-turn-index={turn.index}
      data-navigable={turn.user !== null ? 'true' : 'false'}
      aria-label={`第 ${turn.index} 轮对话`}
    >
      {turn.user !== null && (
        <MessageItem message={turn.user} running={false} />
      )}
      {nodes.length > 0 && (
        <div className="chat-turn-body flex min-w-0 flex-col gap-3">{nodes}</div>
      )}
    </section>
  )
}

import type { ConversationTurn } from './turns'

export interface TurnNavigatorProps {
  turns: ConversationTurn[]
  activeKey: string | null
  onJump: (key: string) => void
}

/**
 * Right-side dot rail for the conversation. One bar per user turn; the active
 * bar tracks scroll position and clicking jumps to the turn anchor. Native
 * titles provide the preview without shipping a popover dependency.
 */
export function TurnNavigator({ turns, activeKey, onJump }: TurnNavigatorProps) {
  const items = turns.filter((turn) => turn.user !== null)
  if (items.length < 2) return null

  return (
    <nav
      className="chat-turn-nav"
      aria-label="对话导航"
      data-turn-count={items.length}
    >
      <div className="chat-turn-nav-rail">
        {items.map((turn) => {
          const active = activeKey === turn.key
          const preview = [turn.userPreview, turn.assistantPreview]
            .filter((part) => part.length > 0)
            .join('\n')
          return (
            <button
              key={turn.key}
              type="button"
              className={`chat-turn-nav-item ${active ? 'chat-turn-nav-item-active' : ''}`}
              aria-label={`跳转到第 ${turn.index} 轮对话`}
              aria-current={active ? 'location' : undefined}
              title={preview}
              data-turn-key={turn.key}
              data-running={turn.running ? 'true' : 'false'}
              data-active={active ? 'true' : 'false'}
              onClick={() => onJump(turn.key)}
            >
              <span
                className={`chat-turn-nav-bar ${turn.running ? 'chat-turn-nav-bar-running' : ''}`}
                aria-hidden="true"
              />
            </button>
          )
        })}
      </div>
    </nav>
  )
}

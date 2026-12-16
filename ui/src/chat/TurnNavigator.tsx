import { cn } from '../components/lib/utils'
import type { ConversationTurn } from './turns'

export interface TurnNavigatorProps {
  turns: ConversationTurn[]
  activeKey: string | null
  onJump: (key: string) => void
}

/**
 * Right-side bar rail for the conversation (ZCode navigator style). One bar
 * per user turn; the active bar tracks scroll position and clicking jumps to
 * the turn anchor. Native titles provide the preview without shipping a
 * popover dependency.
 */
export function TurnNavigator({ turns, activeKey, onJump }: TurnNavigatorProps) {
  const items = turns.filter((turn) => turn.user !== null)
  if (items.length < 2) return null

  return (
    <nav
      className="chat-turn-nav opacity-50 transition-opacity duration-150 hover:opacity-100 focus-within:opacity-100"
      aria-label="对话导航"
      data-turn-count={items.length}
    >
      <div className="chat-turn-nav-rail scrollbar-hide flex flex-col items-center gap-1.5 py-1.5">
        {items.map((turn) => {
          const active = activeKey === turn.key
          const preview = [turn.userPreview, turn.assistantPreview]
            .filter((part) => part.length > 0)
            .join('\n')
          return (
            <button
              key={turn.key}
              type="button"
              className={cn(
                'chat-turn-nav-item group flex h-2.5 w-4 items-center justify-end rounded-sm p-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused focus-visible:ring-offset-1 focus-visible:ring-offset-background',
                active && 'chat-turn-nav-item-active',
              )}
              aria-label={`跳转到第 ${turn.index} 轮对话`}
              aria-current={active ? 'location' : undefined}
              title={preview}
              data-turn-key={turn.key}
              data-running={turn.running ? 'true' : 'false'}
              data-active={active ? 'true' : 'false'}
              onClick={() => onJump(turn.key)}
            >
              <span
                className={cn(
                  'chat-turn-nav-bar block h-0.5 rounded-full transition-all duration-150',
                  active
                    ? 'w-4 bg-foreground opacity-90'
                    : 'w-2.5 bg-foreground-subtlest group-hover:w-3.5 group-hover:bg-foreground-subtle',
                  turn.running &&
                    'chat-turn-nav-bar-running bg-brand motion-safe:animate-[chat-breathe_1.4s_ease-in-out_infinite]',
                )}
                aria-hidden="true"
              />
            </button>
          )
        })}
      </div>
    </nav>
  )
}

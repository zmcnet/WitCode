import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { ApprovalDecisionIntent } from '../lib/approvalIntent'
import type { ChatViewProps } from '../app-shell/types'
import {
  ApprovalInbox,
  type ApprovalRequestItem,
} from '../approval'
import { IconArrowDown, IconSpark } from '../components/icons'
import { usePrefersReducedMotion } from '../components/usePrefersReducedMotion'
import { Composer } from './Composer'
import { MarkdownText } from './markdown'
import { TurnGroup } from './TurnGroup'
import { TurnNavigator } from './TurnNavigator'
import { buildTurns } from './turns'
import {
  MISSING_TOOL_RESULT_BODY,
  collectToolCalls,
  pairToolResults,
} from './pairing'
import './chat.css'

export type { ChatViewProps }

const QUICK_PROMPTS: readonly string[] = [
  '解释这个仓库的结构与主要模块',
  '找出并修复当前失败的测试',
  '为这个模块补一份 README',
]

const BOTTOM_THRESHOLD_PX = 64

function EmptyState({
  disabled,
  onPick,
}: {
  disabled: boolean
  onPick: (prompt: string) => void
}) {
  return (
    <div className="chat-empty">
      <div className="chat-empty-mark" aria-hidden="true">
        W
      </div>
      <h2 className="chat-empty-title">开始新的对话</h2>
      <p className="chat-empty-hint">
        消息只提交给宿主执行，界面只读渲染投影。工具调用与审批会显示在对话中。
      </p>
      <div className="chat-empty-prompts">
        {QUICK_PROMPTS.map((prompt) => (
          <button
            key={prompt}
            type="button"
            className="chat-empty-prompt"
            disabled={disabled}
            onClick={() => onPick(prompt)}
          >
            <span className="chat-empty-prompt-icon" aria-hidden="true">
              <IconSpark />
            </span>
            <span>{prompt}</span>
          </button>
        ))}
      </div>
    </div>
  )
}

/**
 * Conversation surface: turn-grouped timeline, inline approvals and composer.
 *
 * This component owns only ephemeral view state (scroll position, draft,
 * active turn and card expansion). Session data comes exclusively from
 * `messages`/`approvals`; user intent is forwarded to the host through the
 * callbacks.
 */
export function ChatView({
  sessionId,
  messages,
  status,
  running,
  approvals,
  composerMeta,
  canSend,
  onSend,
  onCancel,
  onApproval,
  streaming,
}: ChatViewProps) {
  // The draft is tagged with its session so switching sessions shows an empty
  // composer without a setState-in-effect round trip. Switching back is not
  // preserved (H2 accepts an in-memory draft per current session only).
  const [draftState, setDraftState] = useState<{ sessionId: string; text: string }>(
    () => ({ sessionId, text: '' }),
  )
  const draft = draftState.sessionId === sessionId ? draftState.text : ''
  const setDraft = useCallback(
    (text: string) => setDraftState({ sessionId, text }),
    [sessionId],
  )
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const viewRef = useRef<HTMLElement | null>(null)
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const composerObserver = useRef<ResizeObserver | null>(null)
  const stickToBottom = useRef(true)
  // Tagged with the session so switching sessions starts following again
  // without a setState-in-effect round trip.
  const [followState, setFollowState] = useState<{ sessionId: string; value: boolean }>(
    () => ({ sessionId, value: true }),
  )
  const following = followState.sessionId === sessionId ? followState.value : true
  const setFollowing = useCallback(
    (value: boolean) => setFollowState({ sessionId, value }),
    [sessionId],
  )
  const [activeTurnKey, setActiveTurnKey] = useState<string | null>(null)
  const reducedMotion = usePrefersReducedMotion()

  const isRunning = running || status === 'running'
  const closed = status === 'closed'

  const results = useMemo(() => pairToolResults(messages), [messages])
  const calls = useMemo(() => collectToolCalls(messages), [messages])
  const pairedMessageIds = useMemo(() => {
    const ids = new Set<string>()
    for (const [callId, result] of results) {
      if (calls.has(callId)) ids.add(result.id)
    }
    return ids
  }, [results, calls])

  const visibleMessages = useMemo(
    () =>
      messages.filter((message) => {
        if (message.role !== 'tool') return true
        if (pairedMessageIds.has(message.id)) return false
        // A synthetic recovery body is not a real observation: keep it hidden
        // while the turn is alive, then surface it as "interrupted".
        if (isRunning && message.content === MISSING_TOOL_RESULT_BODY) return false
        return true
      }),
    [messages, pairedMessageIds, isRunning],
  )

  const turns = useMemo(
    () => buildTurns(visibleMessages, results, isRunning),
    [visibleMessages, results, isRunning],
  )

  const streamText = streaming?.text ?? ''
  const hasStreamText = streamText.length > 0
  // A final assistant reply (no tool calls) has already replaced the stream
  // tail; the engine only records usage and emits turn/completed next, so hide
  // the working dots during that short window instead of flashing them.
  const lastVisibleMessage = visibleMessages[visibleMessages.length - 1]
  const finalAssistantLanded =
    lastVisibleMessage?.role === 'assistant' &&
    (lastVisibleMessage.tool_calls?.length ?? 0) === 0
  // Only show the newest non-empty tool arguments; older partial fragments add
  // noise without information.
  const streamTool = useMemo(() => {
    if (!streaming) return null
    for (let index = streaming.toolCalls.length - 1; index >= 0; index -= 1) {
      const call = streaming.toolCalls[index]
      if (call !== undefined && call.args.length > 0) return call
    }
    return null
  }, [streaming])

  const scrollToBottom = useCallback((behavior: ScrollBehavior) => {
    const element = scrollRef.current
    if (!element) return
    // jsdom has no layout; skip the smooth API when there is nothing to scroll.
    if (element.clientHeight > 0 && typeof element.scrollTo === 'function') {
      try {
        element.scrollTo({ top: element.scrollHeight, behavior })
        return
      } catch {
        // Fall through to the plain scrollTop assignment in partial DOMs.
      }
    }
    element.scrollTop = element.scrollHeight
  }, [])

  const updateActiveTurn = useCallback(() => {
    const container = scrollRef.current
    if (!container) return
    const nodes = Array.from(container.querySelectorAll<HTMLElement>('[data-turn-key]'))
    const navigable = nodes.filter((node) => node.dataset['navigable'] === 'true')
    if (navigable.length === 0) {
      setActiveTurnKey(null)
      return
    }
    const threshold = container.getBoundingClientRect().top + 32
    const distance =
      container.scrollHeight - container.scrollTop - container.clientHeight
    let active: string | null = null
    if (distance < BOTTOM_THRESHOLD_PX) {
      active = navigable[navigable.length - 1]?.dataset['turnKey'] ?? null
    } else {
      for (const node of navigable) {
        if (node.getBoundingClientRect().top <= threshold) {
          active = node.dataset['turnKey'] ?? null
        }
      }
    }
    if (active === null) active = navigable[0]?.dataset['turnKey'] ?? null
    setActiveTurnKey((current) => (current === active ? current : active))
  }, [])

  // Focus moves to the composer when the user switches sessions; no state is
  // written here beyond scroll bookkeeping.
  useEffect(() => {
    stickToBottom.current = true
    textareaRef.current?.focus()
  }, [sessionId])

  useEffect(() => {
    const element = scrollRef.current
    if (!element) return
    if (stickToBottom.current) {
      element.scrollTop = element.scrollHeight
    }
    updateActiveTurn()
  }, [visibleMessages, approvals.length, streaming?.text, updateActiveTurn])

  // A growing composer (or window resize) changes the viewport height without a
  // message delta; keep the anchored bottom instead of hiding the last reply.
  useEffect(() => {
    const element = scrollRef.current
    if (!element || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(() => {
      if (stickToBottom.current) element.scrollTop = element.scrollHeight
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

  const handleScroll = useCallback(() => {
    const element = scrollRef.current
    if (!element) return
    const distance = element.scrollHeight - element.scrollTop - element.clientHeight
    const atBottom = distance < BOTTOM_THRESHOLD_PX
    stickToBottom.current = atBottom
    setFollowing(atBottom)
    updateActiveTurn()
  }, [setFollowing, updateActiveTurn])

  const handleJumpToBottom = useCallback(() => {
    stickToBottom.current = true
    setFollowing(true)
    scrollToBottom(reducedMotion ? 'auto' : 'smooth')
    updateActiveTurn()
  }, [reducedMotion, scrollToBottom, setFollowing, updateActiveTurn])

  const handleJumpToTurn = useCallback(
    (key: string) => {
      const container = scrollRef.current
      if (!container) return
      const target = Array.from(
        container.querySelectorAll<HTMLElement>('[data-turn-key]'),
      ).find((node) => node.dataset['turnKey'] === key)
      if (target === undefined) return
      const top =
        target.getBoundingClientRect().top -
        container.getBoundingClientRect().top +
        container.scrollTop -
        12
      stickToBottom.current = false
      setFollowing(false)
      setActiveTurnKey(key)
      if (container.clientHeight > 0 && typeof container.scrollTo === 'function') {
        try {
          container.scrollTo({
            top: Math.max(0, top),
            behavior: reducedMotion ? 'auto' : 'smooth',
          })
        } catch {
          container.scrollTop = Math.max(0, top)
        }
      } else {
        container.scrollTop = Math.max(0, top)
      }
    },
    [reducedMotion, setFollowing],
  )

  const handleSend = useCallback(
    (text: string) => {
      if (text.trim().length === 0) return
      stickToBottom.current = true
      setFollowing(true)
      scrollToBottom('auto')
      try {
        const result: unknown = onSend(text)
        const thenable = result as { then?: unknown } | null | undefined
        if (thenable !== null && thenable !== undefined && typeof thenable.then === 'function') {
          // The frozen contract types onSend as void, but the shell may pass an
          // async host call. Keep the draft until it settles, and keep it on
          // failure so the user can retry.
          void (result as Promise<unknown>).then(
            () => setDraft(''),
            () => undefined,
          )
        } else {
          setDraft('')
        }
      } catch {
        // The parent surfaces the failure; keep the draft for a retry.
      }
    },
    [onSend, scrollToBottom, setDraft, setFollowing],
  )

  const handlePickPrompt = useCallback(
    (prompt: string) => {
      setDraft(prompt)
      textareaRef.current?.focus()
    },
    [setDraft],
  )

  const handleTextareaReady = useCallback((element: HTMLTextAreaElement | null) => {
    textareaRef.current = element
  }, [])

  // Publish the composer height as a CSS variable so the floating jump button
  // stays above a multi-row composer instead of covering it.
  const handleComposerReady = useCallback((element: HTMLFormElement | null) => {
    composerObserver.current?.disconnect()
    composerObserver.current = null
    if (element === null) return
    // Child refs attach before the parent section ref, so fall back to the
    // closest ancestor for the first measurement.
    const root = viewRef.current ?? (element.closest('.chat-view') as HTMLElement | null)
    const apply = () => {
      root?.style.setProperty('--chat-composer-height', `${element.offsetHeight}px`)
    }
    apply()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(apply)
    observer.observe(element)
    composerObserver.current = observer
  }, [])

  useEffect(
    () => () => {
      composerObserver.current?.disconnect()
      composerObserver.current = null
    },
    [],
  )

  const handleApprovalAnswer = useCallback(
    async (_item: ApprovalRequestItem, intent: ApprovalDecisionIntent) => {
      // Keep the card pending until a thenable host answer settles; a void
      // callback resolves immediately.
      await (onApproval(intent) as unknown)
    },
    [onApproval],
  )

  return (
    <section
      ref={viewRef}
      className={`chat-view ${closed ? 'chat-view-closed' : ''}`}
      aria-label="对话"
      data-session-id={sessionId}
    >
      <div
        className="chat-messages"
        ref={scrollRef}
        role="log"
        aria-label="会话消息"
        aria-live="polite"
        onScroll={handleScroll}
      >
        {messages.length === 0 && approvals.length === 0 ? (
          <EmptyState disabled={closed} onPick={handlePickPrompt} />
        ) : (
          <>
            {turns.map((turn) => (
              <TurnGroup
                key={turn.key}
                turn={turn}
                sessionRunning={isRunning}
              />
            ))}

            {streaming !== null && hasStreamText && (
              <div
                className="chat-message chat-message-assistant chat-message-streaming"
                data-streaming="true"
                data-turn-id={streaming.turnId}
              >
                <MarkdownText text={streamText} reveal />
              </div>
            )}

            {streamTool !== null && (
              <p className="chat-stream-tool" role="status" aria-live="polite">
                <span className="chat-stream-tool-label">正在生成工具调用：</span>
                <code className="chat-stream-tool-name">
                  {streamTool.name ?? 'tool'}
                </code>{' '}
                <span className="chat-stream-tool-args">
                  {streamTool.args.length > 200
                    ? `${streamTool.args.slice(0, 200)}…`
                    : streamTool.args}
                </span>
              </p>
            )}

            {visibleMessages.length === 0 && approvals.length === 0 && (
              <p className="chat-empty-line">
                {isRunning ? '正在运行，等待工具结果…' : '暂无消息。'}
              </p>
            )}

            {isRunning && !hasStreamText && !finalAssistantLanded && (
              <div className="chat-working" role="status" aria-live="polite">
                <span className="chat-working-dots" aria-hidden="true">
                  <span />
                  <span />
                  <span />
                </span>
                <span>WitCode 正在工作…</span>
              </div>
            )}
          </>
        )}

        {approvals.length > 0 && (
          <div className="chat-approvals">
            <ApprovalInbox
              items={approvals}
              onAnswer={handleApprovalAnswer}
              title="待审批"
            />
          </div>
        )}
      </div>

      <TurnNavigator
        turns={turns}
        activeKey={activeTurnKey}
        onJump={handleJumpToTurn}
      />

      {!following && (
        <button
          type="button"
          className="chat-jump-bottom"
          aria-label="回到底部"
          onClick={handleJumpToBottom}
        >
          <IconArrowDown />
          <span>回到底部</span>
        </button>
      )}

      <Composer
        value={draft}
        onChange={setDraft}
        onSend={handleSend}
        onCancel={onCancel}
        canSend={canSend}
        running={isRunning}
        status={status}
        meta={composerMeta}
        onTextareaReady={handleTextareaReady}
        onFormReady={handleComposerReady}
        autoFocus
      />
    </section>
  )
}

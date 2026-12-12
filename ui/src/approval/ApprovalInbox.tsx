import { useId, useState } from 'react'
import { formatError } from '../lib/transport'
import type { ApprovalDecisionIntent } from '../lib/approvalIntent'
import { ApprovalCard } from './ApprovalCard'
import type { ApprovalRequestItem } from './request'
import './approval.css'

interface ApprovalInboxProps {
  items: ApprovalRequestItem[]
  /** Host answer call; the item is only removed after this resolves. */
  onAnswer: (item: ApprovalRequestItem, intent: ApprovalDecisionIntent) => Promise<void>
  /** Optional heading; the shell uses "待审批" in both surfaces. */
  title?: string
  /** Extra class for surface-specific density (chat vs. side panel). */
  className?: string
}

/**
 * Renders live H1 approval requests next to the conversation.
 *
 * Requests arrive through `witcode://approval-requested`, not through the
 * projection cache. Each card keeps its P9 semantics: the answer is submitted
 * to the host and the card stays visible until the host accepted the answer.
 */
export function ApprovalInbox({
  items,
  onAnswer,
  title = '待审批',
  className,
}: ApprovalInboxProps) {
  const titleId = useId()
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [errors, setErrors] = useState<Record<string, string>>({})

  if (items.length === 0) return null

  const handleDecision = async (
    item: ApprovalRequestItem,
    intent: ApprovalDecisionIntent,
  ): Promise<void> => {
    const id = item.model.correlationId
    setPending((current) => ({ ...current, [id]: true }))
    setErrors((current) => {
      const next = { ...current }
      delete next[id]
      return next
    })
    try {
      await onAnswer(item, intent)
    } catch (err) {
      setErrors((current) => ({
        ...current,
        [id]: `提交审批结果失败：${formatError(err)}`,
      }))
    } finally {
      setPending((current) => {
        const next = { ...current }
        delete next[id]
        return next
      })
    }
  }

  return (
    <section
      className={`approval-inbox ${className ?? ''}`.trim()}
      aria-labelledby={titleId}
    >
      <div className="approval-inbox-head">
        <h2 id={titleId}>{title}</h2>
        <span className="count-badge">{items.length}</span>
      </div>
      {items.map((item) => {
        const id = item.model.correlationId
        return (
          <div key={id} className="approval-inbox-item">
            {errors[id] && (
              <div className="banner banner-error" role="alert">
                {errors[id]}
              </div>
            )}
            <ApprovalCard
              model={item.model}
              pending={pending[id] === true}
              onDecision={(intent) => {
                void handleDecision(item, intent)
              }}
            />
          </div>
        )
      })}
    </section>
  )
}

import type {
  ApprovalAction,
  ApprovalCardModel,
  ApprovalScope,
} from '../approval/types'

/**
 * Intent submitted when the user decides an approval request.
 *
 * The UI never applies the decision locally: the host must echo it through the
 * projection (`approval/decided`) before any visual state changes. Rejections
 * carry the optional user reason back to the model; the scope is only
 * meaningful for `approve_for_session`.
 */
export interface ApprovalDecisionIntent {
  type: 'approval_decision'
  correlationId: string
  argsHash: string
  decision: ApprovalAction
  reason?: string
  scope?: ApprovalScope
}

export type ApprovalIntentModel = Pick<
  ApprovalCardModel,
  'itemId' | 'correlationId' | 'argsHash' | 'actions'
>

const SCOPES: readonly ApprovalScope[] = ['session', 'workspace', 'user']

/**
 * Builds the closed-set approval intent. Pure: it only reads the projected
 * model and never mutates local or host state.
 *
 * @throws Error if the decision was not offered for this card (stale UI) or
 *   if an unknown scope value sneaks past the type system.
 */
export function approvalDecisionIntent(
  model: ApprovalIntentModel,
  decision: ApprovalAction,
  reason?: string,
  scope?: ApprovalScope,
): ApprovalDecisionIntent {
  if (!model.actions.includes(decision)) {
    throw new Error(
      `approval decision "${decision}" is not offered for item "${model.itemId}"`,
    )
  }

  const intent: ApprovalDecisionIntent = {
    type: 'approval_decision',
    correlationId: model.correlationId,
    argsHash: model.argsHash,
    decision,
  }

  const trimmedReason = reason?.trim()
  if (trimmedReason) {
    intent.reason = trimmedReason
  }

  if (scope !== undefined) {
    if (!SCOPES.includes(scope)) {
      throw new Error(`unknown approval scope "${String(scope)}"`)
    }
    intent.scope = scope
  }

  return intent
}

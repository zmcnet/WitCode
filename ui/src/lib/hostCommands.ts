/** Host commands introduced by H1 (decision 0014 §6). */
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { ApprovalDecisionIntent } from './approvalIntent'

/** Independent event channel for live approval requests. */
export const APPROVAL_REQUESTED_EVENT = 'witcode://approval-requested'

/**
 * Sends a closed-set approval answer. The host pairs it with the pending
 * `ApprovalService` request by correlation id; there is no local fallback.
 */
export async function answerApproval(
  intent: ApprovalDecisionIntent,
): Promise<void> {
  await invoke<void>('approval_answer', {
    correlationId: intent.correlationId,
    decision: intent.decision,
    reason: intent.reason,
    scope: intent.scope,
  })
}

/** Subscribes to `witcode://approval-requested`; resolves with a detach fn. */
export async function listenApprovalRequests(
  handler: (payload: unknown) => void,
): Promise<UnlistenFn> {
  return listen<unknown>(APPROVAL_REQUESTED_EVENT, (event) => {
    handler(event.payload)
  })
}

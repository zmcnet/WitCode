import { describe, expect, it } from 'vitest'
import { approvalDecisionIntent } from './approvalIntent'
import type { ApprovalAction, ApprovalScope } from '../approval/types'

const ALL_ACTIONS: ApprovalAction[] = [
  'approve',
  'deny',
  'abort',
  'approve_for_session',
]

const MODEL = {
  itemId: 'item-9',
  correlationId: 'corr-9',
  argsHash: 'sha256:deadbeef',
  actions: ALL_ACTIONS,
}

describe('approvalDecisionIntent', () => {
  it('preserves correlationId and argsHash for every decision', () => {
    for (const decision of ALL_ACTIONS) {
      const intent = approvalDecisionIntent(MODEL, decision)

      expect(intent.type).toBe('approval_decision')
      expect(intent.correlationId).toBe('corr-9')
      expect(intent.argsHash).toBe('sha256:deadbeef')
      expect(intent.decision).toBe(decision)
      expect(intent).not.toHaveProperty('reason')
      expect(intent).not.toHaveProperty('scope')
    }
  })

  it('trims and includes a non-empty rejection reason', () => {
    const intent = approvalDecisionIntent(
      MODEL,
      'deny',
      '  policy forbids this command  ',
    )

    expect(intent).toEqual({
      type: 'approval_decision',
      correlationId: 'corr-9',
      argsHash: 'sha256:deadbeef',
      decision: 'deny',
      reason: 'policy forbids this command',
    })
  })

  it('omits a blank rejection reason instead of sending whitespace', () => {
    const intent = approvalDecisionIntent(MODEL, 'deny', ' \n\t ')

    expect(intent).not.toHaveProperty('reason')
  })

  it('carries the session grant scope', () => {
    const intent = approvalDecisionIntent(
      MODEL,
      'approve_for_session',
      undefined,
      'workspace',
    )

    expect(intent).toEqual({
      type: 'approval_decision',
      correlationId: 'corr-9',
      argsHash: 'sha256:deadbeef',
      decision: 'approve_for_session',
      scope: 'workspace',
    })
  })

  it('rejects decisions that the card did not offer', () => {
    expect(() =>
      approvalDecisionIntent(
        { ...MODEL, actions: ['deny'] },
        'approve',
      ),
    ).toThrow(/not offered/)
  })

  it('rejects unknown scope values at runtime', () => {
    expect(() =>
      approvalDecisionIntent(
        MODEL,
        'approve_for_session',
        undefined,
        'global' as ApprovalScope,
      ),
    ).toThrow(/unknown approval scope/)
  })

  it('does not mutate the projected model', () => {
    const model = {
      ...MODEL,
      actions: [...ALL_ACTIONS],
    }
    const before = JSON.stringify(model)

    approvalDecisionIntent(model, 'approve_for_session', undefined, 'user')

    expect(JSON.stringify(model)).toBe(before)
  })
})

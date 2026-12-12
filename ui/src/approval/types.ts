/**
 * P9 approval card contract.
 *
 * Mirrors `data/decisions/0009-p9-approval-contract.md` §8. The UI only renders
 * requests and submits intents; the Rust core owns outcomes, grants and audit.
 */

export type ApprovalKind = 'command' | 'edit' | 'delete' | 'mcp'

export type RiskLevel = 'low' | 'medium' | 'high' | 'critical'

/**
 * Closed action set offered by the core for one card. The host maps these to
 * `Approved | ApprovedForSession | Denied | Abort` on the Rust side.
 */
export type ApprovalAction =
  | 'approve'
  | 'deny'
  | 'abort'
  | 'approve_for_session'

/**
 * Grant scope for `approve_for_session`. `session` is the default; workspace
 * and user scopes persist across sessions and require a second confirmation.
 */
export type ApprovalScope = 'session' | 'workspace' | 'user'

export interface ApprovalCommandSubject {
  argv: string[]
  cwd: string
}

export interface ApprovalEditSubject {
  path: string
  diff: string
}

export interface ApprovalDeleteSubject {
  paths: string[]
}

export interface ApprovalMcpSubject {
  serverId: string
  toolName: string
  args: unknown
}

/** One pending approval as projected by the host. */
export interface ApprovalCardModel {
  itemId: string
  correlationId: string
  kind: ApprovalKind
  title: string
  reason: string
  riskLevel: RiskLevel
  command?: ApprovalCommandSubject
  edit?: ApprovalEditSubject
  delete?: ApprovalDeleteSubject
  mcp?: ApprovalMcpSubject
  actions: ApprovalAction[]
  argsHash: string
}

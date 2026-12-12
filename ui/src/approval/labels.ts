import type {
  ApprovalAction,
  ApprovalKind,
  ApprovalScope,
  RiskLevel,
} from './types'

export const KIND_LABELS: Record<ApprovalKind, string> = {
  command: '命令',
  edit: '文件编辑',
  delete: '删除',
  mcp: 'MCP 调用',
}

export const RISK_LABELS: Record<RiskLevel, string> = {
  low: '低',
  medium: '中',
  high: '高',
  critical: '严重',
}

export const ACTION_LABELS: Record<ApprovalAction, string> = {
  approve: '批准',
  deny: '拒绝',
  abort: '中止',
  approve_for_session: '本会话批准',
}

/** English action names kept visible for keyboard/screen-reader parity. */
export const ACTION_EN_LABELS: Record<ApprovalAction, string> = {
  approve: 'Approve',
  deny: 'Deny',
  abort: 'Abort',
  approve_for_session: 'Approve for session',
}

export const SCOPE_LABELS: Record<ApprovalScope, string> = {
  session: '会话',
  workspace: '工作区',
  user: '用户',
}

export const SCOPE_DESCRIPTIONS: Record<ApprovalScope, string> = {
  session: '仅当前会话，会话结束即失效。',
  workspace: '记住此工作区，后续会话仍生效。',
  user: '对所有工作区生效。',
}

export const SCOPE_ORDER: readonly ApprovalScope[] = [
  'session',
  'workspace',
  'user',
]

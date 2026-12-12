/**
 * Normalizes the host `witcode://approval-requested` payload into the existing
 * P9 `ApprovalCardModel`. The host owns the request; this module never decides
 * anything and returns `null` for malformed payloads (fail closed: no card, no
 * answer is possible).
 */
import type {
  ApprovalAction,
  ApprovalCardModel,
  ApprovalKind,
  ApprovalScope,
  RiskLevel,
} from './types'

export interface ApprovalRequestItem {
  model: ApprovalCardModel
  sessionId: string | null
}

const ACTIONS: readonly ApprovalAction[] = [
  'approve',
  'approve_for_session',
  'deny',
  'abort',
]

const KINDS: readonly ApprovalKind[] = ['command', 'edit', 'delete', 'mcp']
const RISKS: readonly RiskLevel[] = ['low', 'medium', 'high', 'critical']
const SCOPES: readonly ApprovalScope[] = ['session', 'workspace', 'user']

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function readString(source: Record<string, unknown>, ...keys: string[]): string | null {
  for (const key of keys) {
    const value = source[key]
    if (typeof value === 'string') return value
  }
  return null
}

function readArray(source: Record<string, unknown>, ...keys: string[]): unknown[] | null {
  for (const key of keys) {
    const value = source[key]
    if (Array.isArray(value)) return value
  }
  return null
}

function normalizeActions(value: unknown): ApprovalAction[] {
  if (!Array.isArray(value)) return [...ACTIONS]
  const result: ApprovalAction[] = []
  for (const item of value) {
    if (typeof item === 'string' && (ACTIONS as readonly string[]).includes(item)) {
      result.push(item as ApprovalAction)
    }
  }
  return result
}

export function normalizeApprovalRequest(
  payload: unknown,
): ApprovalRequestItem | null {
  if (!isRecord(payload)) return null

  const correlationId = readString(payload, 'correlation_id', 'correlationId')
  if (correlationId === null || correlationId.length === 0) return null

  const rawKind = readString(payload, 'kind')
  const kind: ApprovalKind =
    rawKind !== null && (KINDS as readonly string[]).includes(rawKind)
      ? (rawKind as ApprovalKind)
      : 'mcp'

  const rawRisk = readString(payload, 'risk_level', 'riskLevel')
  const riskLevel: RiskLevel =
    rawRisk !== null && (RISKS as readonly string[]).includes(rawRisk)
      ? (rawRisk as RiskLevel)
      : 'medium'

  const model: ApprovalCardModel = {
    itemId: readString(payload, 'item_id', 'itemId') ?? correlationId,
    correlationId,
    kind,
    title:
      readString(payload, 'title') ??
      `审批请求：${readString(payload, 'tool_name', 'toolName') ?? kind}`,
    reason: readString(payload, 'reason') ?? '宿主请求审批',
    riskLevel,
    actions: normalizeActions(readArray(payload, 'actions')),
    argsHash:
      readString(payload, 'args_hash', 'argsHash') ??
      readString(payload, 'correlation_id', 'correlationId') ??
      '',
  }

  const command = payload.command
  if (isRecord(command)) {
    const argvValue = command.argv
    const argv = Array.isArray(argvValue)
      ? argvValue.filter((item): item is string => typeof item === 'string')
      : []
    model.command = {
      argv,
      cwd: readString(command, 'cwd') ?? '',
    }
  }

  const edit = payload.edit
  if (isRecord(edit)) {
    model.edit = {
      path: readString(edit, 'path') ?? '',
      diff: readString(edit, 'diff') ?? '',
    }
  }

  const deleteSubject = payload.delete
  if (isRecord(deleteSubject)) {
    const pathsValue = deleteSubject.paths
    model.delete = {
      paths: Array.isArray(pathsValue)
        ? pathsValue.filter((item): item is string => typeof item === 'string')
        : [],
    }
  }

  const mcp = payload.mcp
  if (isRecord(mcp)) {
    model.mcp = {
      serverId: readString(mcp, 'server_id', 'serverId') ?? 'tool',
      toolName: readString(mcp, 'tool_name', 'toolName') ?? '',
      args: mcp.args,
    }
  }

  // Ensure the selected kind has a subject; otherwise the card would render an
  // empty "missing details" state with no way to judge the request.
  const hasSubject =
    (kind === 'command' && model.command !== undefined) ||
    (kind === 'edit' && model.edit !== undefined) ||
    (kind === 'delete' && model.delete !== undefined) ||
    (kind === 'mcp' && model.mcp !== undefined)
  if (!hasSubject) return null

  const sessionId = readString(payload, 'session_id', 'sessionId')
  return { model, sessionId }
}

/** Validates the optional scope sent with a decision. */
export function normalizeScope(value: string | undefined): ApprovalScope | undefined {
  if (value === undefined) return undefined
  return (SCOPES as readonly string[]).includes(value)
    ? (value as ApprovalScope)
    : undefined
}

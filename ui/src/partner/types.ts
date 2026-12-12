/**
 * Partner consult views (decision 0016 §1/§3).
 *
 * The Tauri host is expected to return camelCase view fields, but the core
 * structs are snake_case and C may expose them before the view projection is
 * finished. Parsers accept both spellings and drop malformed entries instead
 * of rendering half-valid cards.
 */

export type PartnerVerdict =
  | 'approve'
  | 'reject'
  | 'conditional'
  | 'insufficient_info'

export type RiskSeverity = 'low' | 'medium' | 'high'

export type ConsultStatus =
  | 'ok'
  | 'timeout'
  | 'unavailable'
  | 'invalid_output'
  | 'budget_exhausted'
  | 'cancelled'

export type TransportKind = 'primary' | 'fallback'

export type QuorumKind = 'any' | 'majority' | 'all'

export type ProjectionVerbosity = 'min' | 'std' | 'deep'

export interface PartnerProfileView {
  id: string
  displayName: string
  description: string
  model: string
  tags: string[]
  verbosity: ProjectionVerbosity
  enabled: boolean
}

export interface EvidenceRefView {
  path: string
  startLine: number | null
  endLine: number | null
  excerpt: string | null
  snapshotDigest: string
}

export interface PartnerRiskView {
  description: string
  severity: RiskSeverity
  evidence: EvidenceRefView[]
}

export interface PartnerConsultResultView {
  verdict: PartnerVerdict
  guidance: string
  risks: PartnerRiskView[]
  confidence: number | null
  assumptions: string[]
  blocking: boolean
  requestedInfo: string[]
}

export interface ConsultEnvelopeView {
  partnerId: string
  profileId: string
  transport: TransportKind
  attempt: number
  status: ConsultStatus
  result: PartnerConsultResultView | null
  validationErrors: string[]
  startedAt: string | null
  endedAt: string | null
}

export interface ConsultSynthesisView {
  verdict: PartnerVerdict
  guidance: string
  dissent: string[]
  blockingRisks: PartnerRiskView[]
}

export interface ConsultQuorumView {
  kind: QuorumKind
  min: number
}

export interface ConsultPanelView {
  decisionPointId: string
  quorum: ConsultQuorumView
  quorumMet: boolean
  envelopes: ConsultEnvelopeView[]
  synthesis: ConsultSynthesisView | null
  /** Optional consult timestamp carried by `partner_panels` reconstructions. */
  createdAt: string | null
}

export const PARTNER_VERDICT_LABELS: Record<PartnerVerdict, string> = {
  approve: '批准',
  reject: '拒绝',
  conditional: '有条件批准',
  insufficient_info: '信息不足',
}

export const CONSULT_STATUS_LABELS: Record<ConsultStatus, string> = {
  ok: '完成',
  timeout: '超时',
  unavailable: '不可用',
  invalid_output: '输出无效',
  budget_exhausted: '预算耗尽',
  cancelled: '已取消',
}

export const TRANSPORT_LABELS: Record<TransportKind, string> = {
  primary: '主调用',
  fallback: '顺延',
}

export const QUORUM_LABELS: Record<QuorumKind, string> = {
  any: '任一',
  majority: '多数',
  all: '全部',
}

export const VERBOSITY_LABELS: Record<ProjectionVerbosity, string> = {
  min: '精简',
  std: '标准',
  deep: '深入',
}

export const RISK_SEVERITY_LABELS: Record<RiskSeverity, string> = {
  low: '低',
  medium: '中',
  high: '高',
}

const VERDICTS: readonly PartnerVerdict[] = [
  'approve',
  'reject',
  'conditional',
  'insufficient_info',
]

const SEVERITIES: readonly RiskSeverity[] = ['low', 'medium', 'high']

const STATUSES: readonly ConsultStatus[] = [
  'ok',
  'timeout',
  'unavailable',
  'invalid_output',
  'budget_exhausted',
  'cancelled',
]

const TRANSPORTS: readonly TransportKind[] = ['primary', 'fallback']

const QUORUM_KINDS: readonly QuorumKind[] = ['any', 'majority', 'all']

const VERBOSITIES: readonly ProjectionVerbosity[] = ['min', 'std', 'deep']

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    return null
  }
  return value as Record<string, unknown>
}

function pick(
  record: Record<string, unknown>,
  ...keys: string[]
): unknown {
  for (const key of keys) {
    if (Object.prototype.hasOwnProperty.call(record, key)) return record[key]
  }
  return undefined
}

function text(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback
}

function optionalText(value: unknown): string | null {
  return typeof value === 'string' ? value : null
}

function bool(value: unknown, fallback: boolean): boolean {
  return typeof value === 'boolean' ? value : fallback
}

function optionalNumber(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null
}

function positiveInteger(value: unknown, fallback: number): number {
  const parsed = optionalNumber(value)
  if (parsed === null) return fallback
  const rounded = Math.trunc(parsed)
  return rounded > 0 ? rounded : fallback
}

function textList(value: unknown): string[] {
  if (!Array.isArray(value)) return []
  const result: string[] = []
  for (const item of value) {
    if (typeof item !== 'string') continue
    const trimmed = item.trim()
    if (trimmed.length > 0 && !result.includes(trimmed)) result.push(trimmed)
  }
  return result
}

function oneOf<T extends string>(
  value: unknown,
  allowed: readonly T[],
): T | null {
  return typeof value === 'string' && (allowed as readonly string[]).includes(value)
    ? (value as T)
    : null
}

export function parsePartnerVerdict(value: unknown): PartnerVerdict | null {
  return oneOf(value, VERDICTS)
}

export function parseRiskSeverity(value: unknown): RiskSeverity | null {
  return oneOf(value, SEVERITIES)
}

export function parseConsultStatus(value: unknown): ConsultStatus | null {
  return oneOf(value, STATUSES)
}

export function parseTransportKind(value: unknown): TransportKind | null {
  return oneOf(value, TRANSPORTS)
}

export function parseQuorumKind(value: unknown): QuorumKind | null {
  return oneOf(value, QUORUM_KINDS)
}

export function parseVerbosity(
  value: unknown,
): ProjectionVerbosity | null {
  return oneOf(value, VERBOSITIES)
}

export function normalizePartnerProfiles(value: unknown): PartnerProfileView[] {
  if (!Array.isArray(value)) return []
  const profiles: PartnerProfileView[] = []
  const seen = new Set<string>()
  for (const item of value) {
    const record = asRecord(item)
    if (record === null) continue
    const id = text(pick(record, 'id', 'partner_id', 'partnerId')).trim()
    if (id.length === 0 || seen.has(id)) continue
    seen.add(id)
    profiles.push({
      id,
      displayName: text(
        pick(record, 'display_name', 'displayName'),
        id,
      ),
      description: text(pick(record, 'description')),
      model: text(pick(record, 'model')),
      tags: textList(pick(record, 'tags')),
      verbosity:
        parseVerbosity(pick(record, 'projection', 'verbosity')) ?? 'std',
      enabled: bool(pick(record, 'enabled'), true),
    })
  }
  return profiles
}

export function normalizeEvidence(value: unknown): EvidenceRefView | null {
  const record = asRecord(value)
  if (record === null) return null
  const path = text(pick(record, 'path')).trim()
  if (path.length === 0) return null
  return {
    path,
    startLine: optionalNumber(pick(record, 'start_line', 'startLine')),
    endLine: optionalNumber(pick(record, 'end_line', 'endLine')),
    excerpt: optionalText(pick(record, 'excerpt')),
    snapshotDigest: text(pick(record, 'snapshot_digest', 'snapshotDigest')),
  }
}

export function normalizePartnerRisk(value: unknown): PartnerRiskView | null {
  const record = asRecord(value)
  if (record === null) return null
  const description = text(pick(record, 'description')).trim()
  if (description.length === 0) return null
  const evidence: EvidenceRefView[] = []
  for (const item of Array.isArray(record.evidence) ? record.evidence : []) {
    const parsed = normalizeEvidence(item)
    if (parsed !== null) evidence.push(parsed)
  }
  return {
    description,
    severity: parseRiskSeverity(pick(record, 'severity')) ?? 'medium',
    evidence,
  }
}

export function normalizeConsultResult(
  value: unknown,
): PartnerConsultResultView | null {
  const record = asRecord(value)
  if (record === null) return null
  const verdict = parsePartnerVerdict(pick(record, 'verdict'))
  if (verdict === null) return null
  const guidance = text(pick(record, 'guidance')).trim()
  if (guidance.length === 0) return null
  const risks: PartnerRiskView[] = []
  for (const item of Array.isArray(record.risks) ? record.risks : []) {
    const parsed = normalizePartnerRisk(item)
    if (parsed !== null) risks.push(parsed)
  }
  return {
    verdict,
    guidance,
    risks,
    confidence: optionalNumber(pick(record, 'confidence')),
    assumptions: textList(pick(record, 'assumptions')),
    blocking: bool(pick(record, 'blocking'), false),
    requestedInfo: textList(pick(record, 'requested_info', 'requestedInfo')),
  }
}

export function normalizeEnvelope(value: unknown): ConsultEnvelopeView | null {
  const record = asRecord(value)
  if (record === null) return null
  return {
    partnerId: text(pick(record, 'partner_id', 'partnerId')).trim(),
    profileId: text(pick(record, 'profile_id', 'profileId')).trim(),
    transport: parseTransportKind(pick(record, 'transport')) ?? 'primary',
    attempt: positiveInteger(pick(record, 'attempt'), 1),
    status: parseConsultStatus(pick(record, 'status')) ?? 'unavailable',
    result: normalizeConsultResult(pick(record, 'result')),
    validationErrors: textList(
      pick(record, 'validation_errors', 'validationErrors'),
    ),
    startedAt: optionalText(pick(record, 'started_at', 'startedAt')),
    endedAt: optionalText(pick(record, 'ended_at', 'endedAt')),
  }
}

export function normalizeSynthesis(
  value: unknown,
): ConsultSynthesisView | null {
  const record = asRecord(value)
  if (record === null) return null
  const verdict = parsePartnerVerdict(pick(record, 'verdict'))
  if (verdict === null) return null
  const blockingRisks: PartnerRiskView[] = []
  for (const item of Array.isArray(record.blocking_risks)
    ? record.blocking_risks
    : Array.isArray(record.blockingRisks)
      ? record.blockingRisks
      : []) {
    const parsed = normalizePartnerRisk(item)
    if (parsed !== null) blockingRisks.push(parsed)
  }
  return {
    verdict,
    guidance: text(pick(record, 'guidance')),
    dissent: textList(pick(record, 'dissent')),
    blockingRisks,
  }
}

export function normalizeConsultPanel(value: unknown): ConsultPanelView {
  const record = asRecord(value) ?? {}
  const envelopes: ConsultEnvelopeView[] = []
  for (const item of Array.isArray(record.envelopes) ? record.envelopes : []) {
    const parsed = normalizeEnvelope(item)
    if (parsed !== null) envelopes.push(parsed)
  }
  const quorumRecord = asRecord(pick(record, 'quorum'))
  const quorum: ConsultQuorumView = {
    kind:
      (quorumRecord !== null
        ? parseQuorumKind(pick(quorumRecord, 'kind'))
        : null) ?? 'any',
    min:
      quorumRecord !== null
        ? positiveInteger(pick(quorumRecord, 'min'), 1)
        : 1,
  }
  const synthesis = normalizeSynthesis(pick(record, 'synthesis'))
  const quorumMetValue = pick(record, 'quorum_met', 'quorumMet')
  return {
    decisionPointId: text(
      pick(record, 'decision_point_id', 'decisionPointId', 'panel_id', 'panelId'),
    ).trim(),
    quorum,
    quorumMet:
      typeof quorumMetValue === 'boolean'
        ? quorumMetValue
        : synthesis !== null ||
          envelopes.filter((envelope) => envelope.status === 'ok').length >=
            quorum.min,
    envelopes,
    synthesis,
    createdAt: optionalText(
      pick(record, 'created_at', 'createdAt', 'consulted_at', 'consultedAt'),
    ),
  }
}

export function normalizeConsultPanels(value: unknown): ConsultPanelView[] {
  if (!Array.isArray(value)) return []
  return value.map((item) => normalizeConsultPanel(item))
}

/** Stable React key for a panel even when the host omits the decision point. */
export function panelKey(panel: ConsultPanelView, index: number): string {
  return panel.decisionPointId.length > 0
    ? panel.decisionPointId
    : `panel-${index}`
}

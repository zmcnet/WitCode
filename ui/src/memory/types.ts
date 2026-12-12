/**
 * Long-term memory views (SPEC §10.7, decision 0016 §2/§3).
 *
 * `MemoryPolicy` lives here because the memory domain owns its defaults and
 * validation; settings/types.ts mirrors the same shape into `Settings`.
 * Parsers accept camelCase view fields and snake_case core structs.
 */

export type MemoryScope = 'user' | 'project' | 'workspace' | 'local'

export type MemoryKind =
  | 'preference'
  | 'fact'
  | 'decision'
  | 'convention'
  | 'episode'

export type MemoryDurability = 'permanent' | 'long' | 'session'

export type MemoryStatus = 'pending' | 'active' | 'forgotten'

export type AutoExtractMode = 'off' | 'ask' | 'auto'

export interface MemoryPolicy {
  auto_extract: AutoExtractMode
  require_review: boolean
  inject_top_k: number
  min_score: number
  incognito_default: boolean
  scopes_enabled: MemoryScope[]
}

export interface MemorySourceView {
  sessionId: string | null
  messageIds: string[]
  artifactRef: string | null
}

export interface MemoryRecordView {
  memoryId: string
  scope: MemoryScope
  scopeKey: string | null
  kind: MemoryKind
  content: string
  tags: string[]
  importance: number
  durability: MemoryDurability
  source: MemorySourceView
  supersedes: string[]
  supersededBy: string | null
  accessCount: number
  lastAccessedAt: string | null
  createdAt: string
  forgottenAt: string | null
  status: MemoryStatus
}

export interface MemoryCandidateView {
  candidateId: string
  record: MemoryRecordView
  confidence: number
  reason: string
}

export interface RecalledMemoryView {
  record: MemoryRecordView
  score: number
  matchedTerms: string[]
  vectorRef: string | null
}

/** Editable fields accepted by `memory_add`. */
export interface MemoryDraft {
  scope: MemoryScope
  scopeKey: string | null
  kind: MemoryKind
  durability: MemoryDurability
  importance: number
  tags: string[]
  content: string
}

/** A draft plus the optional supersede chain (editing writes a new version). */
export interface MemoryWriteInput extends MemoryDraft {
  supersedes: string[]
}

/** Filter accepted by `memory_list`; every field is optional. */
export interface MemoryFilter {
  scope?: MemoryScope
  kind?: MemoryKind
  status?: MemoryStatus
  query?: string
}

export const MEMORY_SCOPES: readonly MemoryScope[] = [
  'user',
  'project',
  'workspace',
  'local',
]

export const MEMORY_KINDS: readonly MemoryKind[] = [
  'preference',
  'fact',
  'decision',
  'convention',
  'episode',
]

export const MEMORY_DURABILITIES: readonly MemoryDurability[] = [
  'permanent',
  'long',
  'session',
]

export const AUTO_EXTRACT_MODES: readonly AutoExtractMode[] = [
  'off',
  'ask',
  'auto',
]

export const MEMORY_SCOPE_LABELS: Record<MemoryScope, string> = {
  user: '用户',
  project: '项目',
  workspace: '工作区',
  local: '本地',
}

export const MEMORY_KIND_LABELS: Record<MemoryKind, string> = {
  preference: '偏好',
  fact: '事实',
  decision: '决策',
  convention: '约定',
  episode: '片段',
}

export const MEMORY_DURABILITY_LABELS: Record<MemoryDurability, string> = {
  permanent: '永久',
  long: '长期',
  session: '会话',
}

export const AUTO_EXTRACT_LABELS: Record<AutoExtractMode, string> = {
  off: '关闭',
  ask: '生成待审核候选',
  auto: '直接写入',
}

export const MEMORY_TOP_K_MAX = 50
export const MEMORY_CONTENT_MAX = 8_000

export function defaultMemoryPolicy(): MemoryPolicy {
  // Mirrors `witcode_core::memory::MemoryPolicy::default()`: `ask` only creates
  // candidates, and an empty scopes list means "all scopes".
  return {
    auto_extract: 'ask',
    require_review: false,
    inject_top_k: 10,
    min_score: 0.7,
    incognito_default: false,
    scopes_enabled: [...MEMORY_SCOPES],
  }
}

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

function numberInRange(
  value: unknown,
  fallback: number,
  min: number,
  max: number,
): number {
  const parsed = optionalNumber(value)
  if (parsed === null) return fallback
  return Math.min(max, Math.max(min, parsed))
}

function intInRange(
  value: unknown,
  fallback: number,
  min: number,
  max: number,
): number {
  const parsed = optionalNumber(value)
  if (parsed === null) return fallback
  const rounded = Math.trunc(parsed)
  return Math.min(max, Math.max(min, rounded))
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

export function parseMemoryScope(value: unknown): MemoryScope | null {
  return oneOf(value, MEMORY_SCOPES)
}

export function parseMemoryKind(value: unknown): MemoryKind | null {
  return oneOf(value, MEMORY_KINDS)
}

export function parseDurability(value: unknown): MemoryDurability | null {
  return oneOf(value, MEMORY_DURABILITIES)
}

export function parseMemoryStatus(value: unknown): MemoryStatus | null {
  return oneOf(value, ['pending', 'active', 'forgotten'])
}

export function parseAutoExtractMode(value: unknown): AutoExtractMode | null {
  return oneOf(value, AUTO_EXTRACT_MODES)
}

/** project/workspace memory must carry a repo/workspace identifier. */
export function requiresScopeKey(scope: MemoryScope): boolean {
  return scope === 'project' || scope === 'workspace'
}

export function normalizeMemoryPolicy(value: unknown): MemoryPolicy {
  const base = defaultMemoryPolicy()
  const record = asRecord(value)
  if (record === null) return base

  const rawScopes = pick(record, 'scopes_enabled', 'scopesEnabled')
  let scopes = base.scopes_enabled
  if (Array.isArray(rawScopes)) {
    scopes = []
    for (const item of rawScopes) {
      const parsed = parseMemoryScope(item)
      if (parsed !== null && !scopes.includes(parsed)) scopes.push(parsed)
    }
    // Core semantics: an empty list enables every scope, so the form shows all
    // checked instead of an invalid empty selection.
    if (scopes.length === 0) scopes = [...MEMORY_SCOPES]
  }

  return {
    auto_extract:
      parseAutoExtractMode(
        pick(record, 'auto_extract', 'autoExtract'),
      ) ?? base.auto_extract,
    require_review: bool(
      pick(record, 'require_review', 'requireReview'),
      base.require_review,
    ),
    inject_top_k: intInRange(
      pick(record, 'inject_top_k', 'injectTopK'),
      base.inject_top_k,
      1,
      MEMORY_TOP_K_MAX,
    ),
    min_score: numberInRange(
      pick(record, 'min_score', 'minScore'),
      base.min_score,
      0,
      1,
    ),
    incognito_default: bool(
      pick(record, 'incognito_default', 'incognitoDefault'),
      base.incognito_default,
    ),
    scopes_enabled: scopes,
  }
}

/** Local form validation; the Rust MemoryPolicy validation stays authoritative. */
export function memoryPolicyError(policy: MemoryPolicy): string | null {
  if (parseAutoExtractMode(policy.auto_extract) === null) {
    return '自动抽取模式只能是 off/ask/auto。'
  }
  if (
    !Number.isInteger(policy.inject_top_k) ||
    policy.inject_top_k < 1 ||
    policy.inject_top_k > MEMORY_TOP_K_MAX
  ) {
    return `注入 top-k 必须是 1–${MEMORY_TOP_K_MAX} 的整数。`
  }
  if (
    !Number.isFinite(policy.min_score) ||
    policy.min_score < 0 ||
    policy.min_score > 1
  ) {
    return '最低召回分必须在 0–1 之间。'
  }
  if (policy.scopes_enabled.length === 0) {
    return '至少启用一个记忆作用域。'
  }
  for (const scope of policy.scopes_enabled) {
    if (parseMemoryScope(scope) === null) {
      return `未知的记忆作用域：${String(scope)}`
    }
  }
  return null
}

export function normalizeMemoryRecord(value: unknown): MemoryRecordView | null {
  const record = asRecord(value)
  if (record === null) return null
  const memoryId = text(
    pick(record, 'memory_id', 'memoryId', 'id'),
  ).trim()
  if (memoryId.length === 0) return null
  const content = text(pick(record, 'content'))
  if (content.trim().length === 0) return null

  const sourceRecord = asRecord(pick(record, 'source'))
  const forgottenAt = optionalText(
    pick(record, 'forgotten_at', 'forgottenAt'),
  )
  const supersededBy = optionalText(
    pick(record, 'superseded_by', 'supersededBy'),
  )
  const status =
    parseMemoryStatus(pick(record, 'status')) ??
    (forgottenAt !== null ? 'forgotten' : 'active')

  return {
    memoryId,
    scope: parseMemoryScope(pick(record, 'scope')) ?? 'local',
    scopeKey: optionalText(pick(record, 'scope_key', 'scopeKey')),
    kind: parseMemoryKind(pick(record, 'kind')) ?? 'fact',
    content,
    tags: textList(pick(record, 'tags')),
    importance: numberInRange(pick(record, 'importance'), 0.5, 0, 1),
    durability:
      parseDurability(pick(record, 'durability')) ?? 'long',
    source: {
      sessionId:
        sourceRecord === null
          ? null
          : optionalText(pick(sourceRecord, 'session_id', 'sessionId')),
      messageIds:
        sourceRecord === null
          ? []
          : textList(pick(sourceRecord, 'message_ids', 'messageIds')),
      artifactRef:
        sourceRecord === null
          ? null
          : optionalText(pick(sourceRecord, 'artifact_ref', 'artifactRef')),
    },
    supersedes: textList(pick(record, 'supersedes')),
    supersededBy,
    accessCount: intInRange(
      pick(record, 'access_count', 'accessCount'),
      0,
      0,
      Number.MAX_SAFE_INTEGER,
    ),
    lastAccessedAt: optionalText(
      pick(record, 'last_accessed_at', 'lastAccessedAt'),
    ),
    createdAt: text(pick(record, 'created_at', 'createdAt')),
    forgottenAt,
    status,
  }
}

export function normalizeMemoryRecords(value: unknown): MemoryRecordView[] {
  if (!Array.isArray(value)) return []
  const records: MemoryRecordView[] = []
  for (const item of value) {
    const parsed = normalizeMemoryRecord(item)
    if (parsed !== null) records.push(parsed)
  }
  return records
}

export function normalizeMemoryCandidate(
  value: unknown,
): MemoryCandidateView | null {
  const record = asRecord(value)
  if (record === null) return null
  const candidateId = text(
    pick(record, 'candidate_id', 'candidateId', 'id'),
  ).trim()
  if (candidateId.length === 0) return null
  const memory = normalizeMemoryRecord(pick(record, 'record'))
  if (memory === null) return null
  return {
    candidateId,
    record: memory,
    confidence: numberInRange(pick(record, 'confidence'), 0.5, 0, 1),
    reason: text(pick(record, 'reason')),
  }
}

export function normalizeMemoryCandidates(
  value: unknown,
): MemoryCandidateView[] {
  if (!Array.isArray(value)) return []
  const candidates: MemoryCandidateView[] = []
  for (const item of value) {
    const parsed = normalizeMemoryCandidate(item)
    if (parsed !== null) candidates.push(parsed)
  }
  return candidates
}

export function normalizeRecalledMemory(
  value: unknown,
): RecalledMemoryView | null {
  const record = asRecord(value)
  if (record === null) return null
  const memory = normalizeMemoryRecord(pick(record, 'record'))
  if (memory === null) return null
  return {
    record: memory,
    score: numberInRange(pick(record, 'score'), 0, 0, 1),
    matchedTerms: textList(pick(record, 'matched_terms', 'matchedTerms')),
    vectorRef: optionalText(pick(record, 'vector_ref', 'vectorRef')),
  }
}

export function normalizeRecalledMemories(value: unknown): RecalledMemoryView[] {
  if (!Array.isArray(value)) return []
  const recalled: RecalledMemoryView[] = []
  for (const item of value) {
    const parsed = normalizeRecalledMemory(item)
    if (parsed !== null) recalled.push(parsed)
  }
  return recalled
}

/** Comma-separated tag input -> trimmed, de-duplicated tags (max 32). */
export function parseTagsInput(value: string): string[] {
  const tags: string[] = []
  for (const part of value.split(/[,，]/)) {
    const trimmed = part.trim()
    if (trimmed.length > 0 && !tags.includes(trimmed)) tags.push(trimmed)
    if (tags.length >= 32) break
  }
  return tags
}

export function memoryDraftFromRecord(record: MemoryRecordView): MemoryDraft {
  return {
    scope: record.scope,
    scopeKey: record.scopeKey,
    kind: record.kind,
    durability: record.durability,
    importance: record.importance,
    tags: [...record.tags],
    content: record.content,
  }
}

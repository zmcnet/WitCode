/**
 * External runtime views (decision 0018 §1–§5).
 *
 * The Rust host is landing in parallel with this tab, so every parser accepts
 * camelCase views, snake_case core structs and thin wrappers such as
 * `{ decision, explain }`. Safety-relevant defaults are fail-closed:
 * an unknown status becomes `unknown`, approval results without an explicit
 * success marker do not become `approved`.
 */

export type RuntimeStatus = 'idle' | 'working' | 'blocked' | 'unknown'
export type RuntimeStateSource = 'hook' | 'osc' | 'screen' | 'process'
export type RuntimeStream = 'stdout' | 'stderr' | 'system'
export type RuntimeSendOutcome = 'approved' | 'rejected' | 'error' | 'pending'

export const RUNTIME_STATUSES: readonly RuntimeStatus[] = [
  'idle',
  'working',
  'blocked',
  'unknown',
]

export const RUNTIME_STATUS_LABELS: Record<RuntimeStatus, string> = {
  idle: '空闲',
  working: '工作中',
  blocked: '阻塞',
  unknown: '未知',
}

export const RUNTIME_SOURCE_LABELS: Record<RuntimeStateSource, string> = {
  hook: 'Hook',
  osc: 'OSC',
  screen: 'screen',
  process: 'process',
}

export const RUNTIME_SEND_LABELS: Record<RuntimeSendOutcome, string> = {
  approved: '审批通过，已发送',
  rejected: '审批拒绝，未发送',
  error: '发送失败',
  pending: '等待审批',
}

export interface RuntimeCapabilitiesView {
  canPrompt: boolean
  canApprove: boolean
  canResume: boolean
  canStreamTranscript: boolean
}

/** One descriptor plus the detect result for this machine. */
export interface RuntimeDescriptorEntry {
  id: string
  displayName: string
  tags: string[]
  processNames: string[]
  envHint: string | null
  detected: boolean
  detectReason: string | null
  stateSources: RuntimeStateSource[]
  capabilities: RuntimeCapabilitiesView
  hasResume: boolean
  hasTranscript: boolean
}

export interface RuntimeStateView {
  status: RuntimeStatus
  source: RuntimeStateSource | null
  ruleId: string | null
  evidence: string | null
  fallback: boolean
  explain: string
  /** Host facts surfaced by `runtime_state`; null when not reported. */
  running: boolean | null
  exited: boolean | null
  pinned: boolean | null
  resumeUnavailable: boolean | null
}

export interface RuntimeTranscriptLine {
  seq: number
  text: string
  stream: RuntimeStream
  at: string | null
}

export interface RuntimeOutputPage {
  lines: RuntimeTranscriptLine[]
  /** Cursor to pass as `sinceSeq` on the next pull. */
  nextSeq: number
  /** True when `sinceSeq` fell out of the host ring. */
  truncated?: boolean
}

export interface RuntimeLaunchResult {
  runtimeId: string
  paneId: string
  pid: number | null
}

export interface RuntimeResumeResult {
  runtimeId: string
  paneId: string
  status: 'resumed' | 'unavailable'
  reason: string | null
  pid: number | null
}

/** One pane restored from `runtimes/sessions.json` or a live launch. */
export interface RuntimeSessionView {
  runtimeId: string | null
  paneId: string
  descriptorId: string | null
  displayName: string | null
  status: RuntimeStatus
  source: RuntimeStateSource | null
  ruleId: string | null
  evidence: string | null
  fallback: boolean
  explain: string
  pinned: boolean
  running: boolean
  resumeAvailable: boolean
  resumeUnavailable: boolean
  resumeReason: string | null
  cwd: string | null
  startedAt: string | null
  pid: number | null
}

export interface RuntimeSendResult {
  outcome: RuntimeSendOutcome
  reason: string | null
}

// ---------------------------------------------------------------------------
// Unknown-value helpers
// ---------------------------------------------------------------------------

export function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    return null
  }
  return value as Record<string, unknown>
}

function pick(source: Record<string, unknown>, ...keys: string[]): unknown {
  for (const key of keys) {
    if (Object.prototype.hasOwnProperty.call(source, key)) {
      return source[key]
    }
  }
  return undefined
}

function has(source: Record<string, unknown>, ...keys: string[]): boolean {
  return keys.some((key) => Object.prototype.hasOwnProperty.call(source, key))
}

function optionalText(value: unknown): string | null {
  if (typeof value === 'string') {
    const trimmed = value.trim()
    return trimmed.length > 0 ? trimmed : null
  }
  if (typeof value === 'number' && Number.isFinite(value)) return String(value)
  return null
}

function text(value: unknown, fallback = ''): string {
  return optionalText(value) ?? fallback
}

function bool(value: unknown, fallback: boolean): boolean {
  if (typeof value === 'boolean') return value
  if (typeof value === 'number') return value !== 0
  if (typeof value === 'string') {
    const normalized = value.trim().toLowerCase()
    if (normalized === 'true' || normalized === '1' || normalized === 'yes') {
      return true
    }
    if (
      normalized === 'false' ||
      normalized === '0' ||
      normalized === 'no' ||
      normalized === ''
    ) {
      return false
    }
  }
  return fallback
}

function intOf(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return Math.max(0, Math.trunc(value))
  }
  if (typeof value === 'string' && value.trim().length > 0) {
    const parsed = Number(value)
    if (Number.isFinite(parsed)) return Math.max(0, Math.trunc(parsed))
  }
  return null
}

function rawLineText(value: unknown): string | null {
  if (typeof value === 'string') return value
  if (typeof value === 'number' && Number.isFinite(value)) return String(value)
  return null
}

/** Accepts `string[]`, `[{ name }]` and trims/deduplicates entries. */
export function normalizeTextList(value: unknown): string[] {
  if (!Array.isArray(value)) return []
  const result: string[] = []
  for (const item of value) {
    const record = asRecord(item)
    const candidate =
      typeof item === 'string'
        ? item
        : record === null
          ? ''
          : text(pick(record, 'name', 'id', 'label'))
    const trimmed = candidate.trim()
    if (trimmed.length > 0 && !result.includes(trimmed)) result.push(trimmed)
  }
  return result
}

function listSource(value: unknown, keys: string[]): unknown[] {
  if (Array.isArray(value)) return value
  const record = asRecord(value)
  if (record === null) return []
  for (const key of keys) {
    const candidate = record[key]
    if (Array.isArray(candidate)) return candidate
  }
  return []
}

// ---------------------------------------------------------------------------
// Status arbitration
// ---------------------------------------------------------------------------

export function normalizeRuntimeStatus(value: unknown): RuntimeStatus {
  const normalized =
    typeof value === 'string'
      ? value.trim().toLowerCase().replace(/[\s-]+/g, '_')
      : ''
  if (normalized === 'idle' || normalized === 'ready' || normalized === 'prompt_ready') {
    return 'idle'
  }
  if (
    normalized === 'working' ||
    normalized === 'busy' ||
    normalized === 'running' ||
    normalized === 'thinking'
  ) {
    return 'working'
  }
  if (
    normalized === 'blocked' ||
    normalized === 'waiting' ||
    normalized === 'waiting_approval' ||
    normalized === 'needs_approval'
  ) {
    return 'blocked'
  }
  if (normalized.includes('approval') || normalized.includes('block')) {
    return 'blocked'
  }
  if (normalized.includes('work') || normalized.includes('busy')) {
    return 'working'
  }
  if (normalized.includes('idle')) return 'idle'
  return 'unknown'
}

export function normalizeStateSource(value: unknown): RuntimeStateSource | null {
  if (typeof value !== 'string') return null
  const normalized = value.trim().toLowerCase()
  if (normalized === 'hook' || normalized.startsWith('hook_')) return 'hook'
  if (normalized === 'osc' || normalized.startsWith('osc_')) return 'osc'
  if (normalized === 'screen' || normalized.startsWith('screen_')) return 'screen'
  if (normalized === 'process' || normalized.startsWith('process_')) {
    return 'process'
  }
  return null
}

function composeExplain(
  status: RuntimeStatus,
  source: RuntimeStateSource | null,
  ruleId: string | null,
  evidence: string | null,
  fallback: boolean,
): string {
  if (source === null) {
    return fallback
      ? `无状态信号；已知 agent 回退为 ${status}（fallback=true）。`
      : `无状态信号；按 ${status} 处理。`
  }
  const parts = [`source=${source}`]
  if (ruleId !== null) parts.push(`rule=${ruleId}`)
  if (evidence !== null) parts.push(`evidence=${evidence}`)
  parts.push(fallback ? 'fallback=true' : 'fallback=false')
  return `仲裁结果：${parts.join(' · ')}。`
}

export function normalizeRuntimeState(value: unknown): RuntimeStateView {
  if (typeof value === 'string') {
    const status = normalizeRuntimeStatus(value)
    return {
      status,
      source: null,
      ruleId: null,
      evidence: null,
      fallback: false,
      explain: `宿主返回状态字符串：${value.trim() || 'unknown'}。`,
      running: null,
      exited: null,
      pinned: null,
      resumeUnavailable: null,
    }
  }
  const outer = asRecord(value)
  if (outer === null) {
    return {
      status: 'unknown',
      source: null,
      ruleId: null,
      evidence: null,
      fallback: false,
      explain: '宿主未返回状态。',
      running: null,
      exited: null,
      pinned: null,
      resumeUnavailable: null,
    }
  }
  const decision = asRecord(pick(outer, 'decision', 'state'))
  const base = decision ?? outer
  const status = normalizeRuntimeStatus(
    pick(base, 'status', 'runtime_status', 'runtimeStatus'),
  )
  const source = normalizeStateSource(
    pick(base, 'source', 'state_source', 'stateSource'),
  )
  const ruleId = optionalText(pick(base, 'rule_id', 'ruleId', 'rule'))
  const evidence = optionalText(pick(base, 'evidence', 'detail', 'reason'))
  const fallback = bool(
    pick(base, 'fallback', 'is_fallback', 'isFallback'),
    false,
  )
  const explain =
    optionalText(pick(outer, 'explain', 'explanation', 'explain_text', 'explainText')) ??
    optionalText(pick(base, 'explain', 'explanation')) ??
    composeExplain(status, source, ruleId, evidence, fallback)
  const runningRaw = pick(outer, 'running', 'is_running', 'isRunning')
  const exitedRaw = pick(outer, 'exited', 'is_exited', 'isExited')
  const pinnedRaw = pick(outer, 'pinned', 'pin')
  const resumeRaw = pick(
    outer,
    'resume_unavailable',
    'resumeUnavailable',
  )
  return {
    status,
    source,
    ruleId,
    evidence,
    fallback,
    explain,
    running:
      runningRaw === undefined ? null : bool(runningRaw, false),
    exited: exitedRaw === undefined ? null : bool(exitedRaw, false),
    pinned: pinnedRaw === undefined ? null : bool(pinnedRaw, false),
    resumeUnavailable:
      resumeRaw === undefined ? null : bool(resumeRaw, false),
  }
}

// ---------------------------------------------------------------------------
// Descriptors
// ---------------------------------------------------------------------------

function normalizeCapabilities(
  value: unknown,
  flat: Record<string, unknown> | null = null,
): RuntimeCapabilitiesView {
  const record = asRecord(value)
  if (record === null && flat === null) {
    return {
      canPrompt: false,
      canApprove: false,
      canResume: false,
      canStreamTranscript: false,
    }
  }
  return {
    canPrompt: bool(
      pick(record ?? flat ?? {}, 'can_prompt', 'canPrompt'),
      false,
    ),
    canApprove: bool(
      pick(record ?? flat ?? {}, 'can_approve', 'canApprove'),
      false,
    ),
    canResume: bool(
      pick(record ?? flat ?? {}, 'can_resume', 'canResume'),
      false,
    ),
    canStreamTranscript: bool(
      pick(
        record ?? flat ?? {},
        'can_stream_transcript',
        'canStreamTranscript',
      ),
      false,
    ),
  }
}

function normalizeStateSources(value: unknown): RuntimeStateSource[] {
  if (!Array.isArray(value)) return []
  const result: RuntimeStateSource[] = []
  for (const item of value) {
    const source = normalizeStateSource(item)
    if (source !== null && !result.includes(source)) result.push(source)
  }
  return result
}

export function normalizeDescriptorEntry(
  value: unknown,
): RuntimeDescriptorEntry | null {
  const outer = asRecord(value)
  if (outer === null) return null
  const inner =
    asRecord(pick(outer, 'descriptor', 'runtime')) ?? outer
  const id = optionalText(
    pick(inner, 'id', 'runtime_id', 'runtimeId', 'descriptor_id', 'descriptorId'),
  )
  if (id === null) return null

  const detect = asRecord(pick(inner, 'detect', 'detection'))
  const rawDetected = pick(
    outer,
    'detected',
    'is_detected',
    'isDetected',
    'available',
    'found',
  )
  const detectInfo = asRecord(rawDetected)
  const detected = detectInfo !== null
    ? bool(pick(detectInfo, 'detected', 'matched', 'found'), false)
    : bool(rawDetected, false)
  const detectReason =
    optionalText(
      pick(
        outer,
        'detect_reason',
        'detectReason',
        'detection_reason',
        'detectionReason',
        'reason',
      ),
    ) ??
    (detectInfo === null
      ? null
      : optionalText(pick(detectInfo, 'reason', 'detail', 'message'))) ??
    optionalText(pick(outer, 'detect_source', 'detectSource'))

  const capabilities = normalizeCapabilities(
    pick(inner, 'capabilities'),
    inner,
  )
  const resumeSpec = pick(inner, 'resume')
  const resumeTemplate = pick(
    inner,
    'resume_template',
    'resumeTemplate',
    'resume_argv',
    'resumeArgv',
  )
  const hasResume =
    (resumeSpec !== null && resumeSpec !== undefined && resumeSpec !== false) ||
    (Array.isArray(resumeTemplate) && resumeTemplate.length > 0) ||
    optionalText(pick(inner, 'resume_kind', 'resumeKind')) !== null
  const hasTranscript =
    (pick(inner, 'transcript') !== null &&
      pick(inner, 'transcript') !== undefined &&
      pick(inner, 'transcript') !== false) ||
    bool(
      pick(inner, 'can_stream_transcript', 'canStreamTranscript'),
      false,
    )

  return {
    id,
    displayName: text(
      pick(inner, 'display_name', 'displayName', 'name'),
      id,
    ),
    tags: normalizeTextList(pick(inner, 'tags')),
    processNames: normalizeTextList(
      pick(
        detect ?? inner,
        'process_names',
        'processNames',
        'detect_process_names',
        'detectProcessNames',
        'processes',
      ),
    ),
    envHint: optionalText(
      pick(detect ?? inner, 'env_hint', 'envHint', 'env'),
    ),
    detected,
    detectReason,
    stateSources: normalizeStateSources(
      pick(inner, 'state_sources', 'stateSources', 'sources'),
    ),
    capabilities,
    hasResume:
      bool(pick(inner, 'has_resume', 'hasResume'), hasResume) ||
      capabilities.canResume,
    hasTranscript:
      bool(pick(inner, 'has_transcript', 'hasTranscript'), hasTranscript) ||
      capabilities.canStreamTranscript,
  }
}

export function normalizeDescriptorEntries(
  value: unknown,
): RuntimeDescriptorEntry[] {
  const list = listSource(value, ['descriptors', 'items', 'runtimes', 'list'])
  const result: RuntimeDescriptorEntry[] = []
  for (const item of list) {
    const entry = normalizeDescriptorEntry(item)
    if (entry !== null && !result.some((existing) => existing.id === entry.id)) {
      result.push(entry)
    }
  }
  return result
}

// ---------------------------------------------------------------------------
// Transcript output
// ---------------------------------------------------------------------------

function outputListSource(value: unknown): unknown[] {
  if (Array.isArray(value)) return value
  const record = asRecord(value)
  if (record === null) return []
  for (const key of ['lines', 'items', 'chunks', 'entries', 'output']) {
    const candidate = record[key]
    if (Array.isArray(candidate)) return candidate
  }
  return []
}

function normalizeStream(value: unknown): RuntimeStream {
  if (typeof value === 'string') {
    const normalized = value.trim().toLowerCase()
    if (normalized === 'stderr' || normalized === 'err') return 'stderr'
    if (normalized === 'system' || normalized === 'meta') return 'system'
  }
  return 'stdout'
}

/**
 * Normalizes `runtime_output(since_seq)` pagination.
 *
 * The Tauri host returns newline-joined `text` plus `nextSeq`/`firstSeq`/
 * `truncated`; other adapters may return per-line records with explicit seqs.
 * Sequence numbers are reconstructed for text payloads so the panel can
 * deduplicate increments exactly once.
 */
export function normalizeRuntimeOutput(
  value: unknown,
  sinceSeq = 0,
): RuntimeOutputPage {
  const record = asRecord(value)
  let rawLines = outputListSource(value)
  if (rawLines.length === 0 && record !== null) {
    const single = pick(record, 'text', 'output', 'line', 'content')
    if (typeof single === 'string') {
      rawLines = splitOutputText(single)
    } else if (Array.isArray(single)) {
      rawLines = single
    }
  }
  if (rawLines.length === 0 && typeof value === 'string') {
    rawLines = splitOutputText(value)
  }

  const firstSeq =
    record === null
      ? null
      : intOf(pick(record, 'first_seq', 'firstSeq'))
  const truncated =
    record !== null && bool(pick(record, 'truncated'), false)
  let nextFallbackSeq =
    truncated && firstSeq !== null ? firstSeq : sinceSeq

  const lines: RuntimeTranscriptLine[] = []
  for (const item of rawLines) {
    if (typeof item === 'string' || typeof item === 'number') {
      const lineText = rawLineText(item)
      if (lineText === null) continue
      lines.push({
        seq: nextFallbackSeq,
        text: lineText,
        stream: 'stdout',
        at: null,
      })
      nextFallbackSeq += 1
      continue
    }
    const lineRecord = asRecord(item)
    if (lineRecord === null) continue
    const lineText =
      rawLineText(pick(lineRecord, 'text', 'line', 'content', 'message')) ?? ''
    if (lineText.length === 0) continue
    const explicitSeq = intOf(pick(lineRecord, 'seq', 'sequence', 'index'))
    const seq = explicitSeq ?? nextFallbackSeq
    lines.push({
      seq,
      text: lineText,
      stream: normalizeStream(
        pick(lineRecord, 'stream', 'kind', 'channel', 'source'),
      ),
      at: optionalText(
        pick(lineRecord, 'at', 'observed_at', 'observedAt', 'timestamp'),
      ),
    })
    nextFallbackSeq = Math.max(nextFallbackSeq, seq + 1)
  }

  const explicitNext =
    record === null
      ? null
      : intOf(
          pick(
            record,
            'next_seq',
            'nextSeq',
            'cursor',
            'next_cursor',
            'nextCursor',
            'total',
          ),
        )
  const lastSeq = lines.reduce(
    (highest, line) => (line.seq > highest ? line.seq : highest),
    -1,
  )
  const derivedNext = lastSeq >= 0 ? lastSeq + 1 : sinceSeq
  return {
    lines,
    nextSeq:
      explicitNext !== null
        ? Math.max(explicitNext, derivedNext)
        : derivedNext,
    truncated,
  }
}

/** Splits host `text` into lines; a trailing newline is not a line. */
function splitOutputText(value: string): string[] {
  if (value.length === 0) return []
  const lines = value.split(/\r?\n/)
  if (lines.length > 0 && lines[lines.length - 1] === '') lines.pop()
  return lines
}

export function mergeTranscriptLines(
  current: readonly RuntimeTranscriptLine[],
  incoming: readonly RuntimeTranscriptLine[],
): RuntimeTranscriptLine[] {
  const seen = new Set(current.map((line) => line.seq))
  const merged = [...current]
  for (const line of incoming) {
    if (seen.has(line.seq)) continue
    seen.add(line.seq)
    merged.push(line)
  }
  merged.sort((left, right) => left.seq - right.seq)
  return merged
}

// ---------------------------------------------------------------------------
// Launch / sessions / send results
// ---------------------------------------------------------------------------

export function normalizeLaunchResult(
  value: unknown,
): RuntimeLaunchResult | null {
  if (typeof value === 'string') {
    const runtimeId = value.trim()
    return runtimeId.length === 0
      ? null
      : { runtimeId, paneId: runtimeId, pid: null }
  }
  const outer = asRecord(value)
  if (outer === null) return null
  const runtime = asRecord(pick(outer, 'runtime', 'session', 'meta')) ?? outer
  const runtimeId = optionalText(
    pick(runtime, 'runtime_id', 'runtimeId', 'id') ??
      pick(outer, 'runtime_id', 'runtimeId'),
  )
  const paneId =
    optionalText(
      pick(runtime, 'pane_id', 'paneId') ?? pick(outer, 'pane_id', 'paneId'),
    ) ?? runtimeId
  if (runtimeId === null && paneId === null) return null
  const resolvedRuntimeId = runtimeId ?? paneId
  const resolvedPaneId = paneId ?? resolvedRuntimeId
  if (resolvedRuntimeId === null || resolvedPaneId === null) return null
  return {
    runtimeId: resolvedRuntimeId,
    paneId: resolvedPaneId,
    pid: intOf(pick(outer, 'pid', 'process_id', 'processId')),
  }
}

export function normalizeResumeResult(
  value: unknown,
): RuntimeResumeResult | null {
  const outer = asRecord(value)
  if (outer === null) return null
  const runtimeId = optionalText(pick(outer, 'runtime_id', 'runtimeId', 'id'))
  const paneId =
    optionalText(pick(outer, 'pane_id', 'paneId')) ?? runtimeId
  if (runtimeId === null || paneId === null) return null
  const rawStatus = text(pick(outer, 'status', 'outcome', 'result')).toLowerCase()
  const unavailable =
    rawStatus.includes('unavailable') ||
    rawStatus.includes('fail') ||
    bool(pick(outer, 'resume_unavailable', 'resumeUnavailable'), false)
  return {
    runtimeId,
    paneId,
    status: unavailable ? 'unavailable' : 'resumed',
    reason: optionalText(
      pick(outer, 'reason', 'message', 'detail', 'error'),
    ),
    pid: intOf(pick(outer, 'pid', 'process_id', 'processId')),
  }
}

function normalizeResume(value: unknown): {
  available: boolean | null
  availableReason: string | null
  unavailable: boolean | null
} {
  if (value === null || value === undefined) {
    return { available: null, availableReason: null, unavailable: null }
  }
  if (typeof value === 'boolean') {
    return { available: value, availableReason: null, unavailable: !value }
  }
  const record = asRecord(value)
  if (record === null) {
    return { available: null, availableReason: null, unavailable: null }
  }
  const availableRaw = pick(record, 'available', 'can_resume', 'canResume')
  const unavailableRaw = pick(record, 'unavailable', 'resume_unavailable')
  return {
    available: availableRaw === undefined ? null : bool(availableRaw, false),
    availableReason: optionalText(
      pick(record, 'reason', 'error', 'detail', 'message'),
    ),
    unavailable:
      unavailableRaw === undefined ? null : bool(unavailableRaw, false),
  }
}

export function normalizeRuntimeSession(
  value: unknown,
): RuntimeSessionView | null {
  const outer = asRecord(value)
  if (outer === null) return null
  const meta = asRecord(pick(outer, 'meta', 'session', 'runtime')) ?? outer
  const runtimeId = optionalText(
    pick(meta, 'runtime_id', 'runtimeId', 'id') ??
      pick(outer, 'runtime_id', 'runtimeId'),
  )
  const paneId =
    optionalText(pick(meta, 'pane_id', 'paneId')) ??
    optionalText(pick(outer, 'pane_id', 'paneId')) ??
    runtimeId
  if (paneId === null) return null

  const stateView = normalizeRuntimeState(outer)
  const statusRaw = pick(
    outer,
    'status',
    'runtime_status',
    'runtimeStatus',
    'state',
  )
  const status =
    typeof statusRaw === 'string' ? normalizeRuntimeStatus(statusRaw) : stateView.status

  const runningRaw = pick(outer, 'running', 'active', 'is_running', 'isRunning')
  const running =
    runningRaw === undefined ? runtimeId !== null : bool(runningRaw, runtimeId !== null)

  const resumeInfo = normalizeResume(pick(outer, 'resume'))
  const resumeAvailableRaw = pick(
    outer,
    'resume_available',
    'resumeAvailable',
    'can_resume',
    'canResume',
  )
  const resumeUnavailableRaw = pick(
    outer,
    'resume_unavailable',
    'resumeUnavailable',
  )
  const resumeReason =
    optionalText(
      pick(
        outer,
        'resume_reason',
        'resumeReason',
        'unavailable_reason',
        'unavailableReason',
      ),
    ) ?? resumeInfo.availableReason
  const resumeAvailable =
    resumeAvailableRaw !== undefined
      ? bool(resumeAvailableRaw, false)
      : resumeInfo.available !== null
        ? resumeInfo.available
        : !running && resumeReason === null
  const resumeUnavailable =
    resumeUnavailableRaw !== undefined
      ? bool(resumeUnavailableRaw, false)
      : resumeInfo.unavailable !== null
        ? resumeInfo.unavailable
        : (resumeReason !== null && !resumeAvailable)

  const descriptorId = optionalText(
    pick(meta, 'descriptor_id', 'descriptorId', 'runtime_id', 'runtimeId'),
  )
  const displayName = optionalText(
    pick(meta, 'display_name', 'displayName', 'name'),
  )
  const pinnedRaw =
    pick(outer, 'pinned', 'pin') ?? pick(meta, 'pinned', 'pin')

  return {
    runtimeId,
    paneId,
    descriptorId,
    displayName,
    status,
    source: stateView.source,
    ruleId: stateView.ruleId,
    evidence: stateView.evidence,
    fallback: stateView.fallback,
    explain: stateView.explain,
    pinned: bool(pinnedRaw, false),
    running,
    resumeAvailable,
    resumeUnavailable,
    resumeReason,
    cwd: optionalText(pick(meta, 'cwd', 'workspace', 'workspace_key', 'workspaceKey')),
    startedAt: optionalText(
      pick(meta, 'started_at', 'startedAt', 'created_at', 'createdAt'),
    ),
    pid: intOf(pick(outer, 'pid', 'process_id', 'processId')),
  }
}

export function normalizeRuntimeSessions(
  value: unknown,
): RuntimeSessionView[] {
  const list = listSource(value, ['sessions', 'panes', 'items', 'list'])
  const result: RuntimeSessionView[] = []
  for (const item of list) {
    const session = normalizeRuntimeSession(item)
    if (
      session !== null &&
      !result.some((existing) => existing.paneId === session.paneId)
    ) {
      result.push(session)
    }
  }
  return result
}

function outcomeFromText(value: string): RuntimeSendOutcome | null {
  const normalized = value.trim().toLowerCase()
  if (
    normalized === 'approved' ||
    normalized === 'approve' ||
    normalized === 'allow' ||
    normalized === 'allowed' ||
    normalized === 'sent' ||
    normalized === 'ok' ||
    normalized === 'success'
  ) {
    return 'approved'
  }
  if (
    normalized === 'rejected' ||
    normalized === 'reject' ||
    normalized === 'denied' ||
    normalized === 'deny' ||
    normalized === 'blocked' ||
    normalized === 'cancelled' ||
    normalized === 'canceled' ||
    normalized === 'cancel'
  ) {
    return 'rejected'
  }
  if (normalized === 'pending' || normalized === 'asked' || normalized === 'waiting') {
    return 'pending'
  }
  if (
    normalized === 'error' ||
    normalized === 'failed' ||
    normalized === 'failure' ||
    normalized === 'unavailable'
  ) {
    return 'error'
  }
  if (normalized.includes('approv') || normalized.includes('sent')) {
    return 'approved'
  }
  if (
    normalized.includes('reject') ||
    normalized.includes('deni') ||
    normalized.includes('cancel')
  ) {
    return 'rejected'
  }
  if (normalized.includes('pend') || normalized.includes('wait')) {
    return 'pending'
  }
  if (
    normalized.includes('error') ||
    normalized.includes('fail') ||
    normalized.includes('unavailable')
  ) {
    return 'error'
  }
  return null
}

function defaultSendReason(
  outcome: RuntimeSendOutcome,
  raw: string | null,
): string | null {
  const normalized = raw?.trim().toLowerCase() ?? ''
  if (normalized === 'cancelled' || normalized === 'canceled') {
    return '审批已取消，未发送。'
  }
  if (normalized === 'unavailable') {
    return '审批不可用，未发送。'
  }
  return outcome === 'rejected' ? '未通过审批，未发送。' : null
}

/**
 * Sends are only reported as approved on an explicit success marker. A null
 * reply or an unrecognised value stays an error so the UI never claims a write
 * that the host did not confirm.
 */
export function normalizeRuntimeSendResult(
  value: unknown,
): RuntimeSendResult {
  if (typeof value === 'boolean') {
    return value
      ? { outcome: 'approved', reason: null }
      : { outcome: 'rejected', reason: null }
  }
  if (typeof value === 'string') {
    const outcome = outcomeFromText(value) ?? 'error'
    return {
      outcome,
      reason: defaultSendReason(outcome, value),
    }
  }
  const record = asRecord(value)
  if (record === null) {
    return {
      outcome: 'error',
      reason: '宿主未返回审批结果，按未发送处理。',
    }
  }
  const reason = optionalText(
    pick(record, 'reason', 'message', 'detail', 'error', 'explain'),
  )
  if (has(record, 'approved')) {
    return bool(pick(record, 'approved'), false)
      ? { outcome: 'approved', reason }
      : { outcome: 'rejected', reason }
  }
  if (has(record, 'rejected')) {
    return bool(pick(record, 'rejected'), false)
      ? { outcome: 'rejected', reason }
      : { outcome: 'approved', reason }
  }
  if (has(record, 'sent')) {
    return bool(pick(record, 'sent'), false)
      ? { outcome: 'approved', reason }
      : { outcome: 'rejected', reason }
  }
  if (has(record, 'error') && reason !== null) {
    return { outcome: 'error', reason }
  }
  const rawOutcome = pick(
    record,
    'outcome',
    'decision',
    'status',
    'result',
    'verdict',
  )
  if (typeof rawOutcome === 'boolean') {
    return rawOutcome
      ? { outcome: 'approved', reason }
      : { outcome: 'rejected', reason }
  }
  if (typeof rawOutcome === 'string') {
    const outcome = outcomeFromText(rawOutcome)
    if (outcome !== null) {
      return {
        outcome,
        reason: reason ?? defaultSendReason(outcome, rawOutcome),
      }
    }
  }
  const nested = asRecord(pick(record, 'approval', 'approval_result'))
  if (nested !== null) {
    const nestedOutcome = outcomeFromText(
      text(pick(nested, 'decision', 'status', 'outcome', 'result')),
    )
    if (nestedOutcome !== null) {
      return {
        outcome: nestedOutcome,
        reason:
          reason ??
          optionalText(pick(nested, 'reason', 'message', 'detail')),
      }
    }
  }
  return { outcome: 'error', reason: reason ?? '宿主未返回明确的审批结果。' }
}

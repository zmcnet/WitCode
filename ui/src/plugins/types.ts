/**
 * Plugin ecosystem views (decision 0017 §1–§4).
 *
 * Host commands may return camelCase views or snake_case core structs while
 * P15 is landing; every parser accepts both spellings. Unknown fields are
 * ignored, but safety-relevant defaults are fail-closed: an absent trust field
 * means `pending`, an absent enabled field means `false`.
 */

export type PluginTrustState = 'pending' | 'trusted'

/**
 * Index-provided signature label (P18). Display-only: it never relaxes the
 * local HMAC/integrity check, and an absent label is not "trusted".
 */
export type PluginSignatureLabel = 'official' | 'verified' | 'community'

export const SIGNATURE_LABEL_TEXTS: Record<PluginSignatureLabel, string> = {
  official: '官方',
  verified: '已验证',
  community: '社区',
}

/** Human-readable label; unknown strings pass through instead of hiding. */
export function signatureLabelText(label: string | null): string {
  if (label === null || label.trim().length === 0) return '无签名标签'
  const normalized = label.trim().toLowerCase()
  return (
    SIGNATURE_LABEL_TEXTS[normalized as PluginSignatureLabel] ?? label.trim()
  )
}

/** Decision 0019 §4: declarative plugins stay in-process, executables are sandboxed. */
export type PluginIsolationTier =
  | 'DeclarativeInProcess'
  | 'ExecutableSandboxed'
  | 'Unavailable'

/** Decision 0019 §3 host states surfaced by `plugin_host_status`. */
export type PluginHostState =
  | 'stopped'
  | 'starting'
  | 'ready'
  | 'crashed'
  | 'unavailable'

export interface PluginHostStatus {
  pluginId: string
  trustTier: PluginIsolationTier
  executable: boolean
  state: PluginHostState
  /** Human-readable isolation description from the host (or a local fallback). */
  isolation: string
  /** Last crash timestamp (RFC3339), independent of the current state. */
  lastCrashAt: string | null
  lastExitCode: number | null
  /** Capabilities advertised during `initialize`; empty when unknown. */
  capabilities: string[]
  sandbox: string | null
}

/** Normalized `plugin_host_call` envelope (JSON-RPC result). */
export interface PluginHostCallResult {
  requestId: string | null
  ok: boolean
  payload: unknown
  error: string | null
}

export const PLUGIN_HOST_STATE_LABELS: Record<PluginHostState, string> = {
  stopped: '已停止',
  starting: '启动中',
  ready: '运行中',
  crashed: '已崩溃',
  unavailable: '不可用',
}

/** Explains what a tier means, used when the host omits its own description. */
export function isolationDescription(tier: PluginIsolationTier): string {
  switch (tier) {
    case 'DeclarativeInProcess':
      return '声明式插件：在宿主进程内受信加载（P15），能力调用经宿主网关审计；无独立进程。'
    case 'ExecutableSandboxed':
      return '可执行插件：独立子进程 + JSON-RPC 能力桥；必须经沙箱启动，崩溃不影响会话。'
    case 'Unavailable':
      return '沙箱不可用，未启动：宿主不会直接 spawn 插件进程（fail-closed）。'
  }
}

export interface PluginSourceRef {
  kind: string
  path: string | null
  commit: string | null
  package: string | null
}

/** One installable entry from a local index (`plugin_index_list`). */
export interface PluginIndexEntry {
  id: string
  name: string
  version: string
  description: string
  author: string
  license: string
  tags: string[]
  enginesWitcode: string
  source: PluginSourceRef
  integrity: string | null
  consentRevision: number
}

/** Consent grants declared by a plugin (decision 0017 §2). */
export interface PluginGrants {
  sessionsRead: boolean
  sessionsWrite: boolean
  sessionsFullAccess: boolean
  notifications: boolean
  uiSlots: boolean
  mcp: boolean
}

/**
 * One installed plugin record plus the view-only metadata the panel needs.
 * `consentRevision` is the manifest's current revision and
 * `consentedRevision` the last revision the user approved.
 */
export interface InstalledPlugin {
  id: string
  name: string
  version: string
  digest: string
  path: string
  enabled: boolean
  /** True when the manifest declares `extension.main` (decision 0019 §1). */
  executable: boolean
  trust: PluginTrustState
  consentedRevision: number
  consentRevision: number
  consentRequired: boolean
  installedAt: string
  description: string
  grants: PluginGrants
  /** Local HMAC signature metadata (P18); absent fields fail closed. */
  signature: string | null
  signatureAlgorithm: string | null
  signatureLabel: string | null
  integrityOk: boolean
}

/** One trusted+enabled plugin slot (`slot_list`). */
export interface SlotView {
  id: string
  pluginId: string
  slot: string
  cardinality: string
  scope: string
  title: string
}

/** Rendered slot content (`slot_render`); markdown only, never HTML. */
export interface SlotContent {
  title: string
  markdown: string
  pluginId: string
}

export type GrantKey =
  | 'sessionsRead'
  | 'sessionsWrite'
  | 'sessionsFullAccess'
  | 'notifications'
  | 'uiSlots'
  | 'mcp'

export const GRANT_OPTIONS: ReadonlyArray<{
  key: GrantKey
  label: string
  hint: string
}> = [
  { key: 'sessionsRead', label: '读取会话', hint: 'sessions.read · 读取会话列表与消息' },
  { key: 'sessionsWrite', label: '写入会话', hint: 'sessions.write · 包含读取权限' },
  {
    key: 'sessionsFullAccess',
    label: '完全会话访问',
    hint: 'sessions.fullAccess · 包含读取与写入',
  },
  { key: 'notifications', label: '通知', hint: 'notifications · 读取宿主通知' },
  { key: 'uiSlots', label: 'UI 卡片', hint: 'ui_slots · 在右面板渲染 slot' },
  { key: 'mcp', label: 'MCP', hint: 'mcp · 访问已确认的 MCP server' },
]

export const EMPTY_GRANTS: PluginGrants = {
  sessionsRead: false,
  sessionsWrite: false,
  sessionsFullAccess: false,
  notifications: false,
  uiSlots: false,
  mcp: false,
}

/** Applies the `read ⊂ write ⊂ fullAccess` chain to a grant set. */
export function normalizeGrantHierarchy(grants: PluginGrants): PluginGrants {
  const fullAccess = grants.sessionsFullAccess
  const write = grants.sessionsWrite || fullAccess
  const read = grants.sessionsRead || write
  return {
    sessionsRead: read,
    sessionsWrite: write,
    sessionsFullAccess: fullAccess,
    notifications: grants.notifications,
    uiSlots: grants.uiSlots,
    mcp: grants.mcp,
  }
}

/** True when the manifest's consent revision is newer than the approval. */
export function needsConsent(plugin: InstalledPlugin): boolean {
  return plugin.consentRequired || plugin.consentRevision > plugin.consentedRevision
}

/** Short digest for list rows: `sha256:abcd…` -> `abcd…` (12 chars). */
export function shortDigest(digest: string): string {
  const hex = digest.startsWith('sha256:') ? digest.slice(7) : digest
  if (hex.length === 0) return '—'
  if (hex.length <= 12) return hex
  return `${hex.slice(0, 12)}…`
}

/** Human-readable source summary for an index entry. */
export function sourceLabel(source: PluginSourceRef): string {
  switch (source.kind) {
    case 'local':
      return source.path ?? '本地目录'
    case 'git':
      return source.commit !== null
        ? `${source.path ?? 'git'} @ ${source.commit.slice(0, 8)}`
        : (source.path ?? 'git')
    case 'npm':
      return source.package ?? 'npm'
    default:
      return source.kind
  }
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    return null
  }
  return value as Record<string, unknown>
}

function pick(record: Record<string, unknown>, ...keys: string[]): unknown {
  for (const key of keys) {
    if (Object.prototype.hasOwnProperty.call(record, key)) return record[key]
  }
  return undefined
}

function text(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback
}

function optionalText(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value : null
}

function bool(value: unknown, fallback: boolean): boolean {
  return typeof value === 'boolean' ? value : fallback
}

function integer(value: unknown, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return Math.trunc(value)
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

function optionalInteger(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) return Math.trunc(value)
  if (typeof value === 'string' && value.trim().length > 0) {
    const parsed = Number.parseInt(value, 10)
    return Number.isNaN(parsed) ? null : parsed
  }
  return null
}

function keyOf(value: string): string {
  return value.toLowerCase().replace(/[^a-z]/g, '')
}

function parseIsolationTier(value: unknown): PluginIsolationTier | null {
  if (typeof value !== 'string') return null
  switch (keyOf(value)) {
    case 'declarativeinprocess':
    case 'declarative':
    case 'inprocess':
    case 'declarativeplugin':
      return 'DeclarativeInProcess'
    case 'executablesandboxed':
    case 'executable':
    case 'sandboxed':
    case 'executableplugin':
      return 'ExecutableSandboxed'
    case 'unavailable':
    case 'none':
      return 'Unavailable'
    default:
      return null
  }
}

function parseHostState(value: unknown): PluginHostState | null {
  if (typeof value !== 'string') return null
  switch (keyOf(value)) {
    case 'stopped':
    case 'idle':
    case 'inactive':
      return 'stopped'
    case 'starting':
    case 'launching':
    case 'initializing':
    case 'booting':
      return 'starting'
    case 'ready':
    case 'running':
      return 'ready'
    case 'crashed':
    case 'crash':
    case 'failed':
    case 'exited':
      return 'crashed'
    case 'unavailable':
    case 'notavailable':
      return 'unavailable'
    default:
      return null
  }
}

/** Accepts `["a","b"]`, `[{name:"a"}]` or `{ "a": {...} }` capability maps. */
function parseCapabilities(value: unknown): string[] {
  if (Array.isArray(value)) {
    const result: string[] = []
    for (const item of value) {
      const name =
        typeof item === 'string'
          ? item
          : (() => {
              const record = asRecord(item)
              return record === null
                ? null
                : optionalText(pick(record, 'name', 'id', 'capability'))
            })()
      if (name !== null) {
        const trimmed = name.trim()
        if (trimmed.length > 0 && !result.includes(trimmed)) result.push(trimmed)
      }
    }
    return result
  }
  const record = asRecord(value)
  if (record === null) return []
  return Object.keys(record).filter((key) => key.trim().length > 0)
}

function protocolErrorText(value: unknown): string {
  if (typeof value === 'string') return value
  const record = asRecord(value)
  if (record !== null) {
    const message = optionalText(pick(record, 'message', 'msg', 'detail'))
    const code = optionalText(pick(record, 'code', 'kind', 'type'))
    if (message !== null && code !== null) return `${code}: ${message}`
    if (message !== null) return message
    if (code !== null) return code
  }
  try {
    const serialized = JSON.stringify(value)
    return serialized ?? String(value)
  } catch {
    return String(value)
  }
}

function parseTrust(value: unknown): PluginTrustState {
  if (typeof value === 'string') {
    return value.toLowerCase() === 'trusted' ? 'trusted' : 'pending'
  }
  if (typeof value === 'boolean') return value ? 'trusted' : 'pending'
  const record = asRecord(value)
  if (record !== null) {
    const state = pick(record, 'state', 'status', 'value')
    if (typeof state === 'string' && state.toLowerCase() === 'trusted') {
      return 'trusted'
    }
  }
  return 'pending'
}

export function normalizeGrants(value: unknown): PluginGrants {
  const record = asRecord(value)
  if (record === null) return { ...EMPTY_GRANTS }
  const sessions = asRecord(pick(record, 'sessions'))
  const sessionsRecord = sessions ?? record
  return normalizeGrantHierarchy({
    sessionsRead: bool(
      pick(sessionsRecord, 'read', 'sessions_read', 'sessionsRead'),
      false,
    ),
    sessionsWrite: bool(
      pick(sessionsRecord, 'write', 'sessions_write', 'sessionsWrite'),
      false,
    ),
    sessionsFullAccess: bool(
      pick(
        sessionsRecord,
        'full_access',
        'fullAccess',
        'sessions_full_access',
        'sessionsFullAccess',
      ),
      false,
    ),
    notifications: bool(pick(record, 'notifications'), false),
    uiSlots: bool(pick(record, 'ui_slots', 'uiSlots'), false),
    mcp: bool(pick(record, 'mcp'), false),
  })
}

/** Grants payload with both spellings so camel/snake host structs both bind. */
export function grantPayload(grants: PluginGrants): Record<string, boolean> {
  const normalized = normalizeGrantHierarchy(grants)
  return {
    sessions_read: normalized.sessionsRead,
    sessionsRead: normalized.sessionsRead,
    sessions_write: normalized.sessionsWrite,
    sessionsWrite: normalized.sessionsWrite,
    sessions_full_access: normalized.sessionsFullAccess,
    sessionsFullAccess: normalized.sessionsFullAccess,
    notifications: normalized.notifications,
    ui_slots: normalized.uiSlots,
    uiSlots: normalized.uiSlots,
    mcp: normalized.mcp,
  }
}

export function normalizeIndexEntry(value: unknown): PluginIndexEntry | null {
  const record = asRecord(value)
  if (record === null) return null
  const id = text(pick(record, 'id', 'plugin_id', 'pluginId', 'name')).trim()
  if (id.length === 0) return null
  const name = text(pick(record, 'name', 'display_name', 'displayName'), id)
  const sourceRecord =
    asRecord(pick(record, 'source')) ??
    (() => {
      const sourcePath = optionalText(pick(record, 'source'))
      return sourcePath === null ? null : { kind: 'local', path: sourcePath }
    })()
  const engines = asRecord(pick(record, 'engines'))
  return {
    id,
    name,
    version: text(pick(record, 'version')),
    description: text(pick(record, 'description')),
    author: text(pick(record, 'author')),
    license: text(pick(record, 'license')),
    tags: textList(pick(record, 'tags')),
    enginesWitcode: text(
      engines === null
        ? pick(record, 'engines_witcode', 'enginesWitcode')
        : pick(engines, 'witcode'),
    ),
    source: {
      kind: text(
        sourceRecord === null ? undefined : pick(sourceRecord, 'kind'),
        'local',
      ),
      path:
        sourceRecord === null
          ? null
          : optionalText(pick(sourceRecord, 'path')),
      commit:
        sourceRecord === null
          ? null
          : optionalText(pick(sourceRecord, 'commit')),
      package:
        sourceRecord === null
          ? null
          : optionalText(pick(sourceRecord, 'package')),
    },
    integrity: optionalText(pick(record, 'integrity')),
    consentRevision: Math.max(
      1,
      integer(pick(record, 'consent_revision', 'consentRevision'), 1),
    ),
  }
}

/** Accepts either a bare array or an index document `{ plugins: [...] }`. */
export function normalizeIndexEntries(value: unknown): PluginIndexEntry[] {
  const document = asRecord(value)
  const list = document === null ? value : pick(document, 'plugins')
  if (!Array.isArray(list)) return []
  const entries: PluginIndexEntry[] = []
  for (const item of list) {
    const parsed = normalizeIndexEntry(item)
    if (parsed !== null) entries.push(parsed)
  }
  return entries
}

export function normalizeInstalledPlugin(
  value: unknown,
): InstalledPlugin | null {
  const record = asRecord(value)
  if (record === null) return null
  const id = text(
    pick(record, 'id', 'plugin_id', 'pluginId', 'name'),
  ).trim()
  if (id.length === 0) return null
  const consentedRevision = Math.max(
    0,
    integer(pick(record, 'consented_revision', 'consentedRevision'), 0),
  )
  const consentRevision = Math.max(
    consentedRevision,
    integer(
      pick(
        record,
        'consent_revision',
        'consentRevision',
        'manifest_consent_revision',
        'manifestConsentRevision',
      ),
      consentedRevision,
    ),
  )
  const extension = asRecord(pick(record, 'extension'))
  const mainPath =
    optionalText(pick(record, 'main', 'extension_main', 'extensionMain')) ??
    (extension === null ? null : optionalText(pick(extension, 'main')))
  const signatureLabel = optionalText(
    pick(record, 'signature_label', 'signatureLabel'),
  )
  return {
    id,
    name: text(pick(record, 'name', 'display_name', 'displayName'), id),
    version: text(pick(record, 'version')),
    digest: text(
      pick(record, 'digest', 'declaration_digest', 'declarationDigest'),
    ),
    path: text(pick(record, 'path', 'install_path', 'installPath')),
    enabled: bool(pick(record, 'enabled'), false),
    executable: bool(
      pick(record, 'executable', 'has_main', 'hasMain'),
      mainPath !== null,
    ),
    trust: parseTrust(pick(record, 'trust', 'workspace_trust', 'workspaceTrust')),
    consentedRevision,
    consentRevision,
    consentRequired: bool(
      pick(record, 'consent_required', 'consentRequired'),
      consentRevision > consentedRevision,
    ),
    installedAt: text(pick(record, 'installed_at', 'installedAt')),
    description: text(pick(record, 'description')),
    grants: normalizeGrants(pick(record, 'grants')),
    signature: optionalText(pick(record, 'signature')),
    signatureAlgorithm: optionalText(
      pick(record, 'signature_algorithm', 'signatureAlgorithm'),
    ),
    signatureLabel:
      signatureLabel === null ? null : signatureLabel.trim().toLowerCase(),
    // Fail closed: an old/undeclared record is not treated as verified.
    integrityOk: bool(pick(record, 'integrity_ok', 'integrityOk'), false),
  }
}

export function normalizeInstalledPlugins(value: unknown): InstalledPlugin[] {
  if (!Array.isArray(value)) return []
  const plugins: InstalledPlugin[] = []
  for (const item of value) {
    const parsed = normalizeInstalledPlugin(item)
    if (parsed !== null) plugins.push(parsed)
  }
  return plugins
}

/**
 * Normalizes `plugin_host_status` from camelCase views or snake_case core
 * structs. Unknown/missing tiers and states fall back to `Unavailable` so an
 * executable plugin can never be rendered as in-process trusted by accident.
 */
export function normalizePluginHostStatus(
  value: unknown,
): PluginHostStatus | null {
  const record = asRecord(value)
  if (record === null) return null
  const host = asRecord(pick(record, 'host', 'host_status', 'hostStatus'))
  const statusRecord = asRecord(
    pick(record, 'status', 'host_state', 'hostState'),
  )
  const source = statusRecord ?? host ?? record
  const tier =
    parseIsolationTier(
      pick(record, 'trust_tier', 'trustTier', 'tier'),
    ) ??
    parseIsolationTier(
      pick(source, 'trust_tier', 'trustTier', 'tier'),
    ) ??
    parseIsolationTier(pick(record, 'trust')) ??
    'Unavailable'
  const executable = bool(
    pick(record, 'executable', 'has_main', 'hasMain'),
    bool(
      pick(source, 'executable', 'has_main', 'hasMain'),
      tier === 'ExecutableSandboxed',
    ),
  )
  const state =
    parseHostState(
      pick(source, 'state', 'host_state', 'hostState', 'status'),
    ) ??
    parseHostState(
      pick(record, 'state', 'host_state', 'hostState', 'status'),
    ) ??
    (tier === 'DeclarativeInProcess' ? 'stopped' : 'unavailable')
  const lastCrash =
    asRecord(pick(source, 'last_crash', 'lastCrash')) ??
    asRecord(pick(record, 'last_crash', 'lastCrash'))
  const lastCrashAt =
    optionalText(
      pick(
        source,
        'last_crash_at',
        'lastCrashAt',
        'last_crash',
        'lastCrash',
        'crashed_at',
        'crashedAt',
      ),
    ) ??
    optionalText(
      pick(
        record,
        'last_crash_at',
        'lastCrashAt',
        'last_crash',
        'lastCrash',
        'crashed_at',
        'crashedAt',
      ),
    ) ??
    (lastCrash === null
      ? null
      : optionalText(
          pick(lastCrash, 'at', 'time', 'timestamp', 'crashed_at', 'crashedAt'),
        ))
  const lastExitCode =
    optionalInteger(
      pick(source, 'last_exit_code', 'lastExitCode', 'exit_code', 'exitCode'),
    ) ??
    optionalInteger(
      pick(record, 'last_exit_code', 'lastExitCode', 'exit_code', 'exitCode'),
    ) ??
    (lastCrash === null
      ? null
      : optionalInteger(pick(lastCrash, 'exit_code', 'exitCode', 'code')))
  const description =
    optionalText(
      pick(source, 'isolation', 'isolation_description', 'isolationDescription'),
    ) ??
    optionalText(
      pick(record, 'isolation', 'isolation_description', 'isolationDescription'),
    )
  const sandbox =
    optionalText(
      pick(source, 'sandbox', 'sandbox_backend', 'sandboxBackend', 'provider'),
    ) ??
    optionalText(
      pick(record, 'sandbox', 'sandbox_backend', 'sandboxBackend', 'provider'),
    )
  const capabilities = parseCapabilities(
    pick(source, 'capabilities', 'capability_names', 'capabilityNames') ??
      pick(record, 'capabilities', 'capability_names', 'capabilityNames'),
  )
  return {
    pluginId: text(
      pick(record, 'plugin_id', 'pluginId', 'id'),
      text(pick(source, 'plugin_id', 'pluginId', 'id')),
    ),
    trustTier: tier,
    executable,
    state,
    isolation: description ?? isolationDescription(tier),
    lastCrashAt,
    lastExitCode,
    capabilities,
    sandbox,
  }
}

/**
 * Normalizes a `plugin_host_call` result. Tauri command failures reject, so a
 * resolved bare value is treated as a successful payload by the transport.
 */
export function normalizePluginHostCallResult(
  value: unknown,
): PluginHostCallResult | null {
  const record = asRecord(value)
  if (record === null) return null
  const errorValue = pick(record, 'error', 'failure', 'err')
  const error =
    errorValue === undefined || errorValue === null
      ? null
      : protocolErrorText(errorValue)
  const okValue = pick(record, 'ok', 'success')
  const ok = typeof okValue === 'boolean' ? okValue : error === null
  return {
    requestId: optionalText(pick(record, 'request_id', 'requestId')),
    ok: ok && error === null,
    payload: pick(record, 'payload', 'result', 'value') ?? null,
    error,
  }
}

export function normalizeSlotView(value: unknown): SlotView | null {
  const record = asRecord(value)
  if (record === null) return null
  const id = text(pick(record, 'id', 'slot_id', 'slotId')).trim()
  if (id.length === 0) return null
  return {
    id,
    pluginId: text(pick(record, 'plugin_id', 'pluginId')),
    slot: text(pick(record, 'slot')),
    cardinality: text(pick(record, 'cardinality'), 'one'),
    scope: text(pick(record, 'scope'), 'session'),
    title: text(pick(record, 'title'), id),
  }
}

export function normalizeSlotViews(value: unknown): SlotView[] {
  if (!Array.isArray(value)) return []
  const slots: SlotView[] = []
  for (const item of value) {
    const parsed = normalizeSlotView(item)
    if (parsed !== null) slots.push(parsed)
  }
  return slots
}

export function normalizeSlotContent(value: unknown): SlotContent | null {
  const record = asRecord(value)
  if (record === null) return null
  const markdown = text(
    pick(record, 'markdown', 'text', 'content'),
  )
  return {
    title: text(pick(record, 'title'), '插件卡片'),
    markdown,
    pluginId: text(pick(record, 'plugin_id', 'pluginId')),
  }
}

/**
 * H1 settings data shape (decision 0014 §2/§6).
 *
 * The Rust core owns validation and persistence. This module only mirrors the
 * serialized shape and normalizes values returned by the host so a hand-edited
 * settings.json or an older core cannot crash the panel.
 */
import {
  defaultMemoryPolicy,
  normalizeMemoryPolicy,
  type MemoryPolicy,
} from '../memory/types'

export type ProviderProtocol = 'openai_compatible' | 'anthropic'

/** Per-million-token pricing used by the Rust budget guard. */
export interface PricingConfig {
  input_per_mtok: number
  cached_input_per_mtok: number
  cache_write_per_mtok: number
  output_per_mtok: number
  currency: string
  version: string
}

export interface ProviderConfig {
  id: string
  display_name: string
  protocol: ProviderProtocol
  base_url: string
  model: string
  /** Optional embedding model (P18); null keeps the hashed local fallback. */
  embedding_model: string | null
  context_window: number
  max_input_tokens: number
  max_output_tokens: number
  cost_class: string
  request_timeout_secs: number
  stream_idle_timeout_secs: number
  pricing: PricingConfig
}

export interface Settings {
  version: number
  active_provider: string | null
  providers: ProviderConfig[]
  workspace_root: string | null
  session_budget_usd: number | null
  max_steps_per_turn: number
  /**
   * P20 streaming output. The Rust core owns the persisted default (on); the
   * panel treats a missing/non-boolean value as on so older cores still stream.
   */
  streaming_enabled: boolean
  system_prompt: string
  /**
   * P14 memory policy (SPEC §10.7). C must add the same field to the Rust
   * `Settings` struct; `settings_save` rejects unknown fields until then.
   */
  memory_policy: MemoryPolicy
}

export interface SecretsStatus {
  initialized: boolean
  unlocked: boolean
}

export interface SettingsView {
  settings: Settings
  secrets: SecretsStatus
  configuredProviders: string[]
}

export interface ProviderTestResult {
  ok: boolean
  latencyMs: number
  model: string
  error: string | null
}

export const DEFAULT_CONTEXT_WINDOW = 128_000
export const DEFAULT_MAX_OUTPUT_TOKENS = 8_192
export const DEFAULT_REQUEST_TIMEOUT_SECS = 120
export const DEFAULT_STREAM_IDLE_TIMEOUT_SECS = 60
export const DEFAULT_MAX_STEPS = 16
export const DEFAULT_PRICING_CURRENCY = 'USD'
export const DEFAULT_PRICING_VERSION = 'user-v1'

/** MCP server id (matches the Rust projection-name segment validation). */
export const MCP_SERVER_ID_PATTERN = '^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$'

/** MCP env key: names only, never `KEY=value`. */
export const MCP_ENV_KEY_PATTERN = '^[A-Za-z_][A-Za-z0-9_]*$'

export const PROTOCOL_LABELS: Record<ProviderProtocol, string> = {
  openai_compatible: 'OpenAI 兼容',
  anthropic: 'Anthropic',
}

export const COST_CLASS_OPTIONS: readonly string[] = [
  'frontier',
  'standard',
  'economy',
]

const PROTOCOL_ALIASES: Record<string, ProviderProtocol> = {
  openai_compatible: 'openai_compatible',
  open_ai_compatible: 'openai_compatible',
  'openai-compatible': 'openai_compatible',
  openaicompatible: 'openai_compatible',
  anthropic: 'anthropic',
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function asString(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback
}

function asOptionalString(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  return trimmed.length > 0 ? trimmed : null
}

function asPositiveInteger(value: unknown, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  const rounded = Math.trunc(value)
  return rounded > 0 ? rounded : fallback
}

function asNonNegativeInteger(value: unknown, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  const rounded = Math.trunc(value)
  return rounded >= 0 ? rounded : fallback
}

function asNonNegativeNumber(value: unknown, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return value >= 0 ? value : fallback
}

/** Default zero pricing: USD budgets stay inert until the user fills it in. */
export function defaultPricing(): PricingConfig {
  return {
    input_per_mtok: 0,
    cached_input_per_mtok: 0,
    cache_write_per_mtok: 0,
    output_per_mtok: 0,
    currency: DEFAULT_PRICING_CURRENCY,
    version: DEFAULT_PRICING_VERSION,
  }
}

export function normalizePricing(value: unknown): PricingConfig {
  if (!isRecord(value)) return defaultPricing()
  const rawCurrency = asString(
    value.currency,
    DEFAULT_PRICING_CURRENCY,
  )
    .trim()
    .toUpperCase()
  const rawVersion = asString(value.version, DEFAULT_PRICING_VERSION).trim()
  return {
    input_per_mtok: asNonNegativeNumber(value.input_per_mtok, 0),
    cached_input_per_mtok: asNonNegativeNumber(
      value.cached_input_per_mtok,
      0,
    ),
    cache_write_per_mtok: asNonNegativeNumber(value.cache_write_per_mtok, 0),
    output_per_mtok: asNonNegativeNumber(value.output_per_mtok, 0),
    currency: /^[A-Z]{3}$/.test(rawCurrency)
      ? rawCurrency
      : DEFAULT_PRICING_CURRENCY,
    version: rawVersion.length > 0 ? rawVersion : DEFAULT_PRICING_VERSION,
  }
}

/** True when at least one per-million price is non-zero. */
export function isPricingConfigured(pricing: PricingConfig): boolean {
  return (
    pricing.input_per_mtok > 0 ||
    pricing.cached_input_per_mtok > 0 ||
    pricing.cache_write_per_mtok > 0 ||
    pricing.output_per_mtok > 0
  )
}

/** Accepts every protocol spelling the core may serialize. */
export function normalizeProtocol(value: unknown): ProviderProtocol | null {
  if (typeof value !== 'string') return null
  return PROTOCOL_ALIASES[value.trim().toLowerCase()] ?? null
}

export function normalizeProvider(
  value: unknown,
  index: number,
): ProviderConfig | null {
  if (!isRecord(value)) return null
  const id = asString(value.id).trim()
  if (id.length === 0) return null

  return {
    id,
    display_name: asString(value.display_name, id || `provider-${index + 1}`),
    protocol: normalizeProtocol(value.protocol) ?? 'openai_compatible',
    base_url: asString(value.base_url),
    model: asString(value.model),
    embedding_model: asOptionalString(
      value.embedding_model ?? value.embeddingModel,
    ),
    context_window: asPositiveInteger(
      value.context_window,
      DEFAULT_CONTEXT_WINDOW,
    ),
    max_input_tokens: asPositiveInteger(
      value.max_input_tokens,
      asPositiveInteger(value.context_window, DEFAULT_CONTEXT_WINDOW),
    ),
    max_output_tokens: asPositiveInteger(
      value.max_output_tokens,
      DEFAULT_MAX_OUTPUT_TOKENS,
    ),
    cost_class: asString(value.cost_class, 'standard'),
    request_timeout_secs: asPositiveInteger(
      value.request_timeout_secs,
      DEFAULT_REQUEST_TIMEOUT_SECS,
    ),
    stream_idle_timeout_secs: asPositiveInteger(
      value.stream_idle_timeout_secs,
      DEFAULT_STREAM_IDLE_TIMEOUT_SECS,
    ),
    pricing: normalizePricing(value.pricing),
  }
}

/** Empty provider template used by the "新增" button. */
export function createProvider(index: number): ProviderConfig {
  const id = `provider-${index + 1}`
  return {
    id,
    display_name: `Provider ${index + 1}`,
    protocol: 'openai_compatible',
    base_url: 'https://api.openai.com',
    model: '',
    embedding_model: null,
    context_window: DEFAULT_CONTEXT_WINDOW,
    max_input_tokens: DEFAULT_CONTEXT_WINDOW,
    max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
    cost_class: 'standard',
    request_timeout_secs: DEFAULT_REQUEST_TIMEOUT_SECS,
    stream_idle_timeout_secs: DEFAULT_STREAM_IDLE_TIMEOUT_SECS,
    pricing: defaultPricing(),
  }
}

export function defaultSettings(): Settings {
  return {
    version: 1,
    active_provider: null,
    providers: [],
    workspace_root: null,
    session_budget_usd: null,
    max_steps_per_turn: DEFAULT_MAX_STEPS,
    streaming_enabled: true,
    system_prompt: '',
    memory_policy: defaultMemoryPolicy(),
  }
}

/**
 * Normalizes a settings payload. Unknown fields are ignored; invalid providers
 * are dropped instead of rendering a half-edited row.
 */
export function normalizeSettings(value: unknown): Settings {
  if (!isRecord(value)) return defaultSettings()

  const providers: ProviderConfig[] = []
  const seen = new Set<string>()
  if (Array.isArray(value.providers)) {
    value.providers.forEach((item, index) => {
      const provider = normalizeProvider(item, index)
      if (!provider || seen.has(provider.id)) return
      seen.add(provider.id)
      providers.push(provider)
    })
  }

  const active =
    typeof value.active_provider === 'string' &&
    seen.has(value.active_provider)
      ? value.active_provider
      : null

  const budget =
    typeof value.session_budget_usd === 'number' &&
    Number.isFinite(value.session_budget_usd) &&
    value.session_budget_usd > 0
      ? value.session_budget_usd
      : null

  return {
    version: asPositiveInteger(value.version, 1),
    active_provider: active,
    providers,
    workspace_root:
      typeof value.workspace_root === 'string' &&
      value.workspace_root.trim().length > 0
        ? value.workspace_root
        : null,
    session_budget_usd: budget,
    max_steps_per_turn: Math.min(
      64,
      asPositiveInteger(value.max_steps_per_turn, DEFAULT_MAX_STEPS),
    ),
    streaming_enabled:
      typeof value.streaming_enabled === 'boolean'
        ? value.streaming_enabled
        : true,
    system_prompt: asString(value.system_prompt),
    memory_policy: normalizeMemoryPolicy(
      value.memory_policy ?? value.memoryPolicy,
    ),
  }
}

export function normalizeSecretsStatus(value: unknown): SecretsStatus {
  if (!isRecord(value)) return { initialized: false, unlocked: false }
  return {
    initialized: value.initialized === true,
    unlocked: value.unlocked === true,
  }
}

export function normalizeConfiguredProviders(value: unknown): string[] {
  if (!Array.isArray(value)) return []
  const result: string[] = []
  for (const item of value) {
    if (typeof item === 'string' && item.length > 0 && !result.includes(item)) {
      result.push(item)
    }
  }
  return result
}

/** Parses `settings_get` output; missing sections fall back to safe defaults. */
export function normalizeSettingsView(value: unknown): SettingsView {
  if (!isRecord(value)) {
    return {
      settings: defaultSettings(),
      secrets: { initialized: false, unlocked: false },
      configuredProviders: [],
    }
  }
  // The host flattens `Settings` into the view root; older/ad-hoc payloads may
  // nest it under `settings`, so accept both.
  const settingsSource = isRecord(value.settings) ? value.settings : value
  return {
    settings: normalizeSettings(settingsSource),
    secrets: normalizeSecretsStatus(value.secrets),
    configuredProviders: normalizeConfiguredProviders(
      value.configured_providers ?? value.configuredProviders,
    ),
  }
}

export function normalizeProviderTestResult(
  value: unknown,
): ProviderTestResult {
  if (!isRecord(value)) {
    return { ok: false, latencyMs: 0, model: '', error: '无效的测试结果' }
  }
  return {
    ok: value.ok === true,
    latencyMs: asNonNegativeInteger(value.latency_ms, 0),
    model: asString(value.model),
    error: typeof value.error === 'string' ? value.error : null,
  }
}

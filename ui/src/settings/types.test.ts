// @vitest-environment jsdom
import { describe, expect, it } from 'vitest'
import {
  createProvider,
  isPricingConfigured,
  normalizePricing,
  normalizeProviderTestResult,
  normalizeSettings,
  normalizeSettingsView,
} from './types'

describe('settings normalization', () => {
  it('accepts every protocol spelling the core may serialize', () => {
    for (const protocol of [
      'openai_compatible',
      'open_ai_compatible',
      'openai-compatible',
      'OpenAiCompatible',
    ]) {
      const settings = normalizeSettings({
        providers: [{ id: 'p1', protocol }],
      })
      expect(settings.providers[0]?.protocol).toBe('openai_compatible')
    }
    expect(
      normalizeSettings({
        providers: [{ id: 'p2', protocol: 'anthropic' }],
      }).providers[0]?.protocol,
    ).toBe('anthropic')
  })

  it('drops invalid providers and dangling active ids', () => {
    const settings = normalizeSettings({
      version: 1,
      active_provider: 'missing',
      providers: [
        { id: 'ok', model: 'm', protocol: 'anthropic' },
        { id: '', model: 'bad' },
        { id: 'ok', model: 'duplicate' },
      ],
      workspace_root: '  ',
      session_budget_usd: -1,
      max_steps_per_turn: 999,
    })

    expect(settings.providers.map((provider) => provider.id)).toEqual(['ok'])
    expect(settings.active_provider).toBeNull()
    expect(settings.workspace_root).toBeNull()
    expect(settings.session_budget_usd).toBeNull()
    expect(settings.max_steps_per_turn).toBe(64)
  })

  it('parses settings_get views without trusting missing sections', () => {
    const view = normalizeSettingsView({
      settings: { providers: [] },
      secrets: { initialized: true, unlocked: false },
      configured_providers: ['p1', 'p1', 42],
    })
    expect(view.secrets).toEqual({ initialized: true, unlocked: false })
    expect(view.configuredProviders).toEqual(['p1'])

    const empty = normalizeSettingsView(null)
    expect(empty.settings.providers).toEqual([])
    expect(empty.secrets.unlocked).toBe(false)

    // The Rust `SettingsView` flattens Settings into the root.
    const flat = normalizeSettingsView({
      version: 1,
      providers: [{ id: 'flat', protocol: 'anthropic', model: 'm' }],
      active_provider: 'flat',
      secrets: { initialized: false, unlocked: false },
      configured_providers: [],
    })
    expect(flat.settings.providers[0]?.id).toBe('flat')
    expect(flat.settings.active_provider).toBe('flat')
  })

  it('defaults streaming_enabled to true and reads booleans', () => {
    expect(normalizeSettings({}).streaming_enabled).toBe(true)
    expect(normalizeSettings({ streaming_enabled: false }).streaming_enabled).toBe(
      false,
    )
    expect(normalizeSettings({ streaming_enabled: true }).streaming_enabled).toBe(
      true,
    )
    // Non-booleans fall back to the safe default (streaming stays on).
    expect(
      normalizeSettings({ streaming_enabled: 'no' }).streaming_enabled,
    ).toBe(true)
  })

  it('normalizes the optional embedding model from snake/camel case', () => {
    const snake = normalizeSettings({
      providers: [{ id: 'p1', embedding_model: ' text-embedding-3-small ' }],
    })
    expect(snake.providers[0]?.embedding_model).toBe('text-embedding-3-small')

    const camel = normalizeSettings({
      providers: [{ id: 'p2', embeddingModel: 'text-embedding-3-large' }],
    })
    expect(camel.providers[0]?.embedding_model).toBe('text-embedding-3-large')

    const empty = normalizeSettings({
      providers: [{ id: 'p3', embedding_model: '   ' }],
    })
    expect(empty.providers[0]?.embedding_model).toBeNull()
    expect(createProvider(0).embedding_model).toBeNull()
  })

  it('normalizes pricing and treats all-zero prices as unconfigured', () => {
    expect(normalizePricing(undefined)).toEqual({
      input_per_mtok: 0,
      cached_input_per_mtok: 0,
      cache_write_per_mtok: 0,
      output_per_mtok: 0,
      currency: 'USD',
      version: 'user-v1',
    })

    const normalized = normalizePricing({
      input_per_mtok: 3,
      cached_input_per_mtok: -1,
      output_per_mtok: 15,
      currency: 'usd',
      version: '  ',
    })
    expect(normalized.cached_input_per_mtok).toBe(0)
    expect(normalized.currency).toBe('USD')
    expect(normalized.version).toBe('user-v1')
    expect(isPricingConfigured(normalized)).toBe(true)
    expect(isPricingConfigured(normalizePricing({}))).toBe(false)

    const created = createProvider(0)
    expect(created.pricing.version).toBe('user-v1')
    expect(isPricingConfigured(created.pricing)).toBe(false)
  })

  it('normalizes provider test results', () => {
    expect(
      normalizeProviderTestResult({
        ok: true,
        latency_ms: 120,
        model: 'gpt-test',
      }),
    ).toEqual({ ok: true, latencyMs: 120, model: 'gpt-test', error: null })
    expect(normalizeProviderTestResult('nope')).toEqual({
      ok: false,
      latencyMs: 0,
      model: '',
      error: '无效的测试结果',
    })
  })
})

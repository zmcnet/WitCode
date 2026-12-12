/**
 * Small draft/validation helpers shared by the settings pages.
 *
 * The Rust core remains the authority for validation; these functions only keep
 * the editable draft coherent (numbers, ids, provider lookup) before a save.
 */
import { defaultMemoryPolicy } from '../memory/types'
import { createProvider, type ProviderConfig, type Settings } from './types'

export function cloneSettings(settings: Settings): Settings {
  const policy = settings.memory_policy ?? defaultMemoryPolicy()
  return {
    ...settings,
    providers: settings.providers.map((provider) => ({ ...provider })),
    memory_policy: {
      ...policy,
      scopes_enabled: [...policy.scopes_enabled],
    },
  }
}

export function numberValue(value: string, fallback: number): number {
  const parsed = Number(value)
  return Number.isFinite(parsed) ? Math.trunc(parsed) : fallback
}

/** Clamped integer for form inputs (top-k etc.). */
export function clampInteger(
  value: string,
  fallback: number,
  min: number,
  max: number,
): number {
  if (value.trim().length === 0) return fallback
  const parsed = Number(value)
  if (!Number.isFinite(parsed)) return fallback
  return Math.min(max, Math.max(min, Math.trunc(parsed)))
}

/** Clamped 0–1 score for form inputs. */
export function clampScore(value: string, fallback: number): number {
  if (value.trim().length === 0) return fallback
  const parsed = Number(value)
  if (!Number.isFinite(parsed)) return fallback
  return Math.min(1, Math.max(0, parsed))
}

export function budgetValue(value: string): number | null {
  if (value.trim().length === 0) return null
  const parsed = Number(value)
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null
}

/** Empty price means zero; negative/non-finite values are clamped by fallback. */
export function priceValue(value: string, fallback: number): number {
  if (value.trim().length === 0) return 0
  const parsed = Number(value)
  if (!Number.isFinite(parsed) || parsed < 0) return fallback
  return parsed
}

export function findProvider(
  settings: Settings | null,
  id: string | null,
): ProviderConfig | null {
  if (!settings || !id) return null
  return settings.providers.find((provider) => provider.id === id) ?? null
}

/** Next template provider whose generated id is not already taken. */
export function nextProvider(providers: ProviderConfig[]): ProviderConfig {
  const ids = new Set(providers.map((provider) => provider.id))
  let index = providers.length
  while (ids.has(`provider-${index + 1}`)) index += 1
  return createProvider(index)
}

/**
 * Settings/secrets transport for the H1 desktop shell.
 *
 * In a Tauri window every call goes through a registered command. In plain
 * `vite dev` the panel keeps an in-memory copy so the UI stays testable without
 * the Rust host; the header already labels that mode as Mock.
 */
import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'
import {
  defaultSettings,
  normalizeProviderTestResult,
  normalizeSettingsView,
  type ProviderTestResult,
  type Settings,
  type SettingsView,
} from './types'

export interface SettingsApi {
  readonly mode: 'tauri' | 'mock'
  get: () => Promise<SettingsView>
  save: (settings: Settings) => Promise<void>
  initialize: (password: string) => Promise<void>
  unlock: (password: string) => Promise<void>
  lock: () => Promise<void>
  setApiKey: (providerId: string, apiKey: string) => Promise<void>
  clearApiKey: (providerId: string) => Promise<void>
  testProvider: (providerId: string) => Promise<ProviderTestResult>
}

function createTauriSettingsApi(): SettingsApi {
  return {
    mode: 'tauri',

    get: async () =>
      normalizeSettingsView(await invoke<unknown>('settings_get')),

    save: async (settings) => {
      // The host tolerates protocol spelling aliases; canonical snake_case is
      // the shape the UI writes.
      await invoke<void>('settings_save', { settings })
    },

    initialize: async (password) => {
      await invoke<void>('secrets_initialize', { password })
    },

    unlock: async (password) => {
      await invoke<void>('secrets_unlock', { password })
    },

    lock: async () => {
      await invoke<void>('secrets_lock')
    },

    setApiKey: async (providerId, apiKey) => {
      await invoke<void>('secrets_set_api_key', { providerId, apiKey })
    },

    clearApiKey: async (providerId) => {
      await invoke<void>('secrets_clear_api_key', { providerId })
    },

    testProvider: async (providerId) =>
      normalizeProviderTestResult(
        await invoke<unknown>('provider_test', { providerId }),
      ),
  }
}

// In-memory fallback shared by every panel mount in mock mode.
let memorySettings: Settings = defaultSettings()
const memoryKeys = new Set<string>()

function createMockSettingsApi(): SettingsApi {
  return {
    mode: 'mock',

    get: async () => ({
      settings: {
        ...memorySettings,
        providers: memorySettings.providers.map((provider) => ({
          ...provider,
        })),
      },
      secrets: { initialized: true, unlocked: true },
      configuredProviders: [...memoryKeys],
    }),

    save: async (settings) => {
      memorySettings = {
        ...settings,
        providers: settings.providers.map((provider) => ({ ...provider })),
      }
    },

    initialize: async () => {
      // Mock mode starts unlocked; nothing to persist.
    },

    unlock: async () => {},

    lock: async () => {},

    setApiKey: async (providerId, apiKey) => {
      if (apiKey.trim().length === 0) {
        throw new Error('API key 不能为空')
      }
      memoryKeys.add(providerId)
    },

    clearApiKey: async (providerId) => {
      memoryKeys.delete(providerId)
    },

    testProvider: async (providerId) => {
      if (!memoryKeys.has(providerId)) {
        return {
          ok: false,
          latencyMs: 0,
          model: '',
          error: 'Mock 模式：请先写入 API key',
        }
      }
      return { ok: true, latencyMs: 12, model: 'mock-model', error: null }
    },
  }
}

export function createSettingsApi(): SettingsApi {
  return hasTauriRuntime()
    ? createTauriSettingsApi()
    : createMockSettingsApi()
}

/** Normalizes command failures for display in the panel. */
export function settingsErrorMessage(error: unknown): string {
  return formatError(error)
}

/** Test-only reset for the in-memory fallback. */
export function resetMockSettingsForTests(): void {
  memorySettings = defaultSettings()
  memoryKeys.clear()
}

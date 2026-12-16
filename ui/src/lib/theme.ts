/**
 * Theme preference for the H2 shell (decision 0015 §2).
 *
 * `system` resolves through `prefers-color-scheme`; the resolved value is
 * written to `<html data-theme="dark|light">` so CSS tokens switch. The choice
 * lives in `localStorage['witcode.theme']`. Settings owns a mirror with the
 * same key; `refresh()` re-reads it when the settings overlay closes.
 */
import { useCallback, useEffect, useState } from 'react'

export type ThemeChoice = 'system' | 'dark' | 'light'
export type ResolvedTheme = 'dark' | 'light'

export const THEME_STORAGE_KEY = 'witcode.theme'

/** Event fired in the same document after the shell changes the choice. */
export const THEME_CHANGED_EVENT = 'witcode:theme-changed'

export const THEME_LABELS: Record<ThemeChoice, string> = {
  system: '跟随系统',
  dark: '深色',
  light: '浅色',
}

/** Human readable label for the sidebar cycle button. */
export function themeLabel(choice: ThemeChoice): string {
  return THEME_LABELS[choice]
}

export function normalizeThemeChoice(value: unknown): ThemeChoice {
  return value === 'dark' || value === 'light' || value === 'system'
    ? value
    : 'system'
}

function browserStorage(): Storage | null {
  if (typeof window === 'undefined') return null
  try {
    return window.localStorage
  } catch {
    return null
  }
}

export function readThemeChoice(storage: Storage | null = browserStorage()): ThemeChoice {
  if (!storage) return 'system'
  try {
    return normalizeThemeChoice(storage.getItem(THEME_STORAGE_KEY))
  } catch {
    return 'system'
  }
}

function prefersLight(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false
  }
  try {
    return window.matchMedia('(prefers-color-scheme: light)').matches
  } catch {
    return false
  }
}

export function resolveTheme(choice: ThemeChoice): ResolvedTheme {
  if (choice !== 'system') return choice
  return prefersLight() ? 'light' : 'dark'
}

/** ZCode 主题类名：浅色 Zai Light，深色 Zai Dark（与 .dark 一起驱动 Tailwind dark: 变体）。 */
export const ZCODE_LIGHT_THEME_CLASS = 'theme-zai-light'
export const ZCODE_DARK_THEME_CLASS = 'theme-zai-dark'
export const ZCODE_DARK_CLASS = 'dark'

/**
 * Applies the resolved theme to `<html>`; returns what was applied.
 *
 * Keeps the legacy `data-theme` / `color-scheme` attributes (old stylesheets
 * depend on them) and mirrors the resolved value into ZCode theme classes so
 * Tailwind `dark:` variants and ZCode `--color-*` tokens switch together.
 */
export function applyTheme(choice: ThemeChoice): ResolvedTheme {
  const resolved = resolveTheme(choice)
  if (typeof document !== 'undefined') {
    const root = document.documentElement
    root.dataset.theme = resolved
    root.style.colorScheme = resolved
    const isDark = resolved === 'dark'
    root.classList.toggle(ZCODE_DARK_CLASS, isDark)
    root.classList.toggle(ZCODE_DARK_THEME_CLASS, isDark)
    root.classList.toggle(ZCODE_LIGHT_THEME_CLASS, !isDark)
  }
  return resolved
}

export function storeTheme(choice: ThemeChoice, storage: Storage | null = browserStorage()): void {
  if (!storage) return
  try {
    storage.setItem(THEME_STORAGE_KEY, choice)
  } catch {
    // Quota/private mode: the in-memory choice still applies this session.
  }
}

/** Cycles system → dark → light → system (decision 0015 §5.10). */
export function cycleTheme(choice: ThemeChoice): ThemeChoice {
  if (choice === 'system') return 'dark'
  if (choice === 'dark') return 'light'
  return 'system'
}

export interface UseThemeResult {
  theme: ThemeChoice
  resolved: ResolvedTheme
  setTheme: (choice: ThemeChoice) => void
  cycle: () => void
  /** Re-reads localStorage; call after the settings overlay closes. */
  refresh: () => void
}

/** Shell theme state shared by the sidebar button and the settings overlay. */
export function useTheme(): UseThemeResult {
  const [theme, setThemeState] = useState<ThemeChoice>(() => readThemeChoice())
  const [resolved, setResolved] = useState<ResolvedTheme>(() => applyTheme(readThemeChoice()))

  const commit = useCallback((next: ThemeChoice) => {
    setThemeState(next)
    setResolved(applyTheme(next))
    storeTheme(next)
    if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
      window.dispatchEvent(new Event(THEME_CHANGED_EVENT))
    }
  }, [])

  const refresh = useCallback(() => {
    const stored = readThemeChoice()
    setThemeState(stored)
    setResolved(applyTheme(stored))
  }, [])

  const cycle = useCallback(() => {
    commit(cycleTheme(theme))
  }, [commit, theme])

  useEffect(() => {
    applyTheme(theme)
  }, [theme])

  // Follow the OS while the preference is `system`.
  useEffect(() => {
    if (theme !== 'system') return
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return
    let query: MediaQueryList
    try {
      query = window.matchMedia('(prefers-color-scheme: light)')
    } catch {
      return
    }
    const onChange = (): void => {
      setResolved(applyTheme('system'))
    }
    if (typeof query.addEventListener === 'function') {
      query.addEventListener('change', onChange)
      return () => query.removeEventListener('change', onChange)
    }
    // Older WebViews only expose the deprecated API.
    query.addListener(onChange)
    return () => query.removeListener(onChange)
  }, [theme])

  // Another tab (or the settings overlay) changed the shared preference.
  useEffect(() => {
    if (typeof window === 'undefined') return
    const onStorage = (event: StorageEvent): void => {
      if (event.key !== THEME_STORAGE_KEY) return
      refresh()
    }
    const onThemeEvent = (): void => refresh()
    window.addEventListener('storage', onStorage)
    window.addEventListener(THEME_CHANGED_EVENT, onThemeEvent)
    return () => {
      window.removeEventListener('storage', onStorage)
      window.removeEventListener(THEME_CHANGED_EVENT, onThemeEvent)
    }
  }, [refresh])

  return { theme, resolved, setTheme: commit, cycle, refresh }
}

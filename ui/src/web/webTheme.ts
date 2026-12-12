/**
 * Local presentation theme for the share page.
 *
 * The choice is browser-local and never sent to the Host. `?theme=dark|light|
 * system` wins on first load so a shared link can pin a palette; afterwards the
 * sidebar/header button cycles the choice. The resolved palette is applied to
 * `<html data-theme>` through the existing shell theme helper.
 */
import { applyTheme, normalizeThemeChoice, resolveTheme, type ThemeChoice } from '../lib/theme'

export type { ThemeChoice }

export const WEB_THEME_STORAGE_KEY = 'witcode.web.theme'
export const WEB_THEME_PARAM = 'theme'

export function safeStorage(): Storage | null {
  if (typeof window === 'undefined') return null
  try {
    return window.localStorage
  } catch {
    return null
  }
}

export function initialTheme(search: string, storage: Storage | null): ThemeChoice {
  const param = new URLSearchParams(search).get(WEB_THEME_PARAM)
  if (param === 'dark' || param === 'light' || param === 'system') {
    try {
      storage?.setItem(WEB_THEME_STORAGE_KEY, param)
    } catch {
      // Storage is optional; the URL parameter still applies for this load.
    }
    return param
  }
  try {
    return normalizeThemeChoice(storage?.getItem(WEB_THEME_STORAGE_KEY))
  } catch {
    return 'system'
  }
}

export function persistTheme(choice: ThemeChoice, storage: Storage | null): void {
  try {
    storage?.setItem(WEB_THEME_STORAGE_KEY, choice)
  } catch {
    // A blocked storage area must not break the read-only page.
  }
}

export function applyWebTheme(choice: ThemeChoice): void {
  applyTheme(choice)
}

export function cycleTheme(choice: ThemeChoice): ThemeChoice {
  if (choice === 'system') return 'dark'
  if (choice === 'dark') return 'light'
  return 'system'
}

export function themeLabel(choice: ThemeChoice): string {
  if (choice === 'dark') return '深色'
  if (choice === 'light') return '浅色'
  return '跟随系统'
}

export function isLightTheme(choice: ThemeChoice): boolean {
  return resolveTheme(choice) === 'light'
}

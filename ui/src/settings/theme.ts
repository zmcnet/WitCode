/**
 * Settings-page theme adapter.
 *
 * The shell owns `ui/src/lib/theme.ts`; the settings overlay imports it rather
 * than duplicating storage/application rules. `THEME_OPTIONS` only adds the
 * labels/hints shown on the "通用" page.
 */
import {
  THEME_CHANGED_EVENT,
  THEME_LABELS,
  THEME_STORAGE_KEY,
  applyTheme,
  readThemeChoice,
  resolveTheme,
  storeTheme,
  type ThemeChoice,
} from '../lib/theme'

export { THEME_CHANGED_EVENT, THEME_STORAGE_KEY, applyTheme, resolveTheme, storeTheme }
export type { ThemeChoice }

export const THEME_OPTIONS: readonly {
  value: ThemeChoice
  label: string
  hint: string
}[] = [
  { value: 'system', label: THEME_LABELS.system, hint: '使用操作系统的深/浅色设置' },
  { value: 'dark', label: THEME_LABELS.dark, hint: '深色工作台（默认）' },
  { value: 'light', label: THEME_LABELS.light, hint: '浅色工作台' },
]

export function readStoredTheme(): ThemeChoice {
  return readThemeChoice()
}

/** Persist and apply a new choice, notifying the shell to re-read it. */
export function commitTheme(choice: ThemeChoice): void {
  storeTheme(choice)
  applyTheme(choice)
  if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
    window.dispatchEvent(new Event(THEME_CHANGED_EVENT))
  }
}

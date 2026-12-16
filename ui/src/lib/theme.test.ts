// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import {
  ZCODE_DARK_CLASS,
  ZCODE_DARK_THEME_CLASS,
  ZCODE_LIGHT_THEME_CLASS,
  applyTheme,
  resolveTheme,
} from './theme'

function resetRoot(): void {
  const root = document.documentElement
  delete root.dataset.theme
  root.style.colorScheme = ''
  root.classList.remove(ZCODE_DARK_CLASS, ZCODE_DARK_THEME_CLASS, ZCODE_LIGHT_THEME_CLASS)
}

beforeEach(() => {
  resetRoot()
  delete (window as { matchMedia?: unknown }).matchMedia
})

afterEach(() => {
  resetRoot()
})

describe('applyTheme ZCode classes', () => {
  it('dark: adds dark + theme-zai-dark and removes theme-zai-light', () => {
    document.documentElement.classList.add(ZCODE_LIGHT_THEME_CLASS)
    expect(applyTheme('dark')).toBe('dark')
    const root = document.documentElement
    expect(root.dataset.theme).toBe('dark')
    expect(root.style.colorScheme).toBe('dark')
    expect(root.classList.contains(ZCODE_DARK_CLASS)).toBe(true)
    expect(root.classList.contains(ZCODE_DARK_THEME_CLASS)).toBe(true)
    expect(root.classList.contains(ZCODE_LIGHT_THEME_CLASS)).toBe(false)
  })

  it('light: adds theme-zai-light and removes dark + theme-zai-dark', () => {
    document.documentElement.classList.add(ZCODE_DARK_CLASS, ZCODE_DARK_THEME_CLASS)
    expect(applyTheme('light')).toBe('light')
    const root = document.documentElement
    expect(root.dataset.theme).toBe('light')
    expect(root.style.colorScheme).toBe('light')
    expect(root.classList.contains(ZCODE_LIGHT_THEME_CLASS)).toBe(true)
    expect(root.classList.contains(ZCODE_DARK_CLASS)).toBe(false)
    expect(root.classList.contains(ZCODE_DARK_THEME_CLASS)).toBe(false)
  })

  it('system resolves to light/dark and switches classes accordingly', () => {
    window.matchMedia = ((query: string) =>
      ({
        matches: query.includes('light'),
        media: query,
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false,
      }) as unknown as MediaQueryList) as typeof window.matchMedia
    expect(resolveTheme('system')).toBe('light')
    expect(applyTheme('system')).toBe('light')
    expect(document.documentElement.classList.contains(ZCODE_LIGHT_THEME_CLASS)).toBe(true)
    expect(document.documentElement.classList.contains(ZCODE_DARK_CLASS)).toBe(false)
  })
})

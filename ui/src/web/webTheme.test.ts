// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from 'vitest'

import {
  WEB_THEME_STORAGE_KEY,
  cycleTheme,
  initialTheme,
  persistTheme,
  themeLabel,
} from './webTheme'

beforeEach(() => {
  window.localStorage.clear()
})

describe('share theme', () => {
  it('lets a URL parameter pin the palette and persists it locally', () => {
    expect(initialTheme('?theme=light', window.localStorage)).toBe('light')
    expect(window.localStorage.getItem(WEB_THEME_STORAGE_KEY)).toBe('light')
  })

  it('ignores unknown URL values and falls back to storage', () => {
    persistTheme('dark', window.localStorage)
    expect(initialTheme('?theme=purple', window.localStorage)).toBe('dark')
    expect(initialTheme('', window.localStorage)).toBe('dark')
  })

  it('cycles system -> dark -> light -> system', () => {
    expect(cycleTheme('system')).toBe('dark')
    expect(cycleTheme('dark')).toBe('light')
    expect(cycleTheme('light')).toBe('system')
    expect(themeLabel('light')).toBe('浅色')
  })
})

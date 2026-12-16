// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import {
  THEME_STORAGE_KEY,
  cycleTheme,
  normalizeThemeChoice,
  readThemeChoice,
  useTheme,
} from '../lib/theme'

function Harness() {
  const { theme, cycle } = useTheme()
  return (
    <button type="button" onClick={cycle}>
      {theme}
    </button>
  )
}

beforeEach(() => {
  window.localStorage.clear()
  delete document.documentElement.dataset.theme
  document.documentElement.classList.remove('dark', 'theme-zai-light', 'theme-zai-dark')
})

afterEach(() => {
  cleanup()
})

describe('theme', () => {
  it('cycles system → dark → light → system', () => {
    expect(cycleTheme('system')).toBe('dark')
    expect(cycleTheme('dark')).toBe('light')
    expect(cycleTheme('light')).toBe('system')
  })

  it('normalizes unknown values to system', () => {
    expect(normalizeThemeChoice('sepia')).toBe('system')
    expect(normalizeThemeChoice(null)).toBe('system')
    expect(normalizeThemeChoice('light')).toBe('light')
  })

  it('applies the stored preference on mount and persists cycles', () => {
    window.localStorage.setItem(THEME_STORAGE_KEY, 'dark')
    render(<Harness />)

    expect(screen.getByRole('button').textContent).toBe('dark')
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(document.documentElement.classList.contains('dark')).toBe(true)
    expect(document.documentElement.classList.contains('theme-zai-dark')).toBe(true)
    expect(document.documentElement.classList.contains('theme-zai-light')).toBe(false)
    expect(readThemeChoice()).toBe('dark')

    fireEvent.click(screen.getByRole('button'))

    expect(screen.getByRole('button').textContent).toBe('light')
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(document.documentElement.classList.contains('theme-zai-light')).toBe(true)
    expect(document.documentElement.classList.contains('dark')).toBe(false)
    expect(document.documentElement.classList.contains('theme-zai-dark')).toBe(false)
    expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe('light')
  })
})

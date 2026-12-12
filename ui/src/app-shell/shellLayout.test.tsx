// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import {
  NARROW_SIDEBAR_MAX_WIDTH,
  PANEL_STORAGE_KEY,
  SIDEBAR_STORAGE_KEY,
  defaultPanelOpen,
  defaultSidebarCollapsed,
  isNarrowViewport,
  useShellLayout,
} from './shellLayout'

function setViewportWidth(width: number): void {
  Object.defineProperty(window, 'innerWidth', {
    configurable: true,
    writable: true,
    value: width,
  })
}

function Harness({ escapeEnabled }: { escapeEnabled?: boolean } = {}) {
  const layout = useShellLayout(
    escapeEnabled === undefined ? {} : { escapeEnabled },
  )
  return (
    <div>
      <span data-testid="sidebar">
        {layout.sidebarCollapsed ? 'collapsed' : 'expanded'}
      </span>
      <span data-testid="panel">{layout.panelOpen ? 'open' : 'closed'}</span>
      <button type="button" onClick={layout.toggleSidebar}>
        toggle-sidebar
      </button>
      <button type="button" onClick={layout.togglePanel}>
        toggle-panel
      </button>
    </div>
  )
}

beforeEach(() => {
  window.localStorage.clear()
})

afterEach(() => {
  cleanup()
})

describe('useShellLayout', () => {
  it('persists the sidebar collapse across mounts', () => {
    const first = render(<Harness />)
    expect(screen.getByTestId('sidebar').textContent).toBe('expanded')

    fireEvent.click(screen.getByText('toggle-sidebar'))
    expect(screen.getByTestId('sidebar').textContent).toBe('collapsed')
    expect(window.localStorage.getItem(SIDEBAR_STORAGE_KEY)).toBe('1')

    first.unmount()
    render(<Harness />)
    expect(screen.getByTestId('sidebar').textContent).toBe('collapsed')
  })

  it('persists the right panel toggle', () => {
    render(<Harness />)
    const before = screen.getByTestId('panel').textContent
    fireEvent.click(screen.getByText('toggle-panel'))
    const after = screen.getByTestId('panel').textContent
    expect(after).not.toBe(before)
    expect(window.localStorage.getItem(PANEL_STORAGE_KEY)).toBe(
      after === 'open' ? '1' : '0',
    )
  })

  it('restores an explicit panel choice instead of the width default', () => {
    window.localStorage.setItem(PANEL_STORAGE_KEY, '1')
    render(<Harness />)
    expect(screen.getByTestId('panel').textContent).toBe('open')
  })

  it('toggles the sidebar with Ctrl/Cmd+B and the panel with Shift', () => {
    render(<Harness />)
    fireEvent.keyDown(window, { key: 'b', ctrlKey: true })
    expect(screen.getByTestId('sidebar').textContent).toBe('collapsed')

    fireEvent.keyDown(window, { key: 'B', metaKey: true, shiftKey: true })
    const panel = screen.getByTestId('panel').textContent
    expect(window.localStorage.getItem(PANEL_STORAGE_KEY)).toBe(
      panel === 'open' ? '1' : '0',
    )
  })

  it('closes narrow overlays with Escape, panel first', () => {
    setViewportWidth(700)
    render(<Harness />)

    // Narrow windows start collapsed; opening the rail makes it an overlay.
    expect(screen.getByTestId('sidebar').textContent).toBe('collapsed')
    fireEvent.click(screen.getByText('toggle-sidebar'))
    expect(screen.getByTestId('sidebar').textContent).toBe('expanded')

    fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.getByTestId('sidebar').textContent).toBe('collapsed')

    // Both are open: Escape dismisses the panel and leaves the rail alone.
    fireEvent.click(screen.getByText('toggle-sidebar'))
    fireEvent.click(screen.getByText('toggle-panel'))
    expect(screen.getByTestId('panel').textContent).toBe('open')
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.getByTestId('panel').textContent).toBe('closed')
    expect(screen.getByTestId('sidebar').textContent).toBe('expanded')

    setViewportWidth(1024)
  })

  it('leaves overlays alone on wide windows and while a modal owns Escape', () => {
    setViewportWidth(1200)
    const wide = render(<Harness />)
    fireEvent.click(screen.getByText('toggle-sidebar'))
    const expanded = screen.getByTestId('sidebar').textContent
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.getByTestId('sidebar').textContent).toBe(expanded)
    wide.unmount()

    setViewportWidth(700)
    render(<Harness escapeEnabled={false} />)
    fireEvent.click(screen.getByText('toggle-sidebar'))
    expect(screen.getByTestId('sidebar').textContent).toBe('expanded')
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.getByTestId('sidebar').textContent).toBe('expanded')

    setViewportWidth(1024)
  })

  it('derives width defaults from the breakpoints', () => {
    expect(defaultPanelOpen(1440)).toBe(true)
    expect(defaultPanelOpen(1099)).toBe(false)
    expect(defaultSidebarCollapsed(NARROW_SIDEBAR_MAX_WIDTH - 1)).toBe(true)
    expect(defaultSidebarCollapsed(NARROW_SIDEBAR_MAX_WIDTH)).toBe(false)
    expect(isNarrowViewport(819)).toBe(true)
    expect(isNarrowViewport(820)).toBe(false)
  })
})

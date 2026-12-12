// @vitest-environment jsdom
/**
 * Frame-level contract for the animated three-pane shell. The full App
 * integration lives in appShell.test.tsx; this file only pins the grid state,
 * panel slot and narrow-overlay scrim dispatch.
 */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { AppShell, type AppShellProps } from './AppShell'

function props(overrides: Partial<AppShellProps> = {}): AppShellProps {
  return {
    topBar: <div data-testid="topbar" />,
    sidebar: <div data-testid="rail" />,
    statusBar: <div data-testid="status" />,
    panel: <div data-testid="panel" />,
    children: <div data-testid="content" />,
    sidebarCollapsed: false,
    panelOpen: false,
    onDismissSidebar: vi.fn(),
    onDismissPanel: vi.fn(),
    ...overrides,
  }
}

afterEach(cleanup)

describe('AppShell frame', () => {
  it('exposes the animated columns and keeps the panel slot mounted', () => {
    const { container } = render(<AppShell {...props()} />)
    const body = container.querySelector('.app-shell-body')

    expect(body?.getAttribute('data-sidebar')).toBe('expanded')
    expect(body?.getAttribute('data-panel')).toBe('closed')
    expect(body?.getAttribute('data-scrim')).toBe('visible')
    expect(container.querySelector('.app-shell-content')).toBeTruthy()
    expect(container.querySelector('.app-shell-panel-slot')).toBeTruthy()
  })

  it('routes the scrim to the sidebar while only the rail is open', () => {
    const onDismissSidebar = vi.fn()
    const onDismissPanel = vi.fn()
    render(
      <AppShell
        {...props({
          onDismissSidebar,
          onDismissPanel,
        })}
      />,
    )

    fireEvent.click(screen.getByLabelText('关闭浮层'))
    expect(onDismissSidebar).toHaveBeenCalledTimes(1)
    expect(onDismissPanel).not.toHaveBeenCalled()
  })

  it('dismisses the topmost panel first when both overlays are open', () => {
    const onDismissSidebar = vi.fn()
    const onDismissPanel = vi.fn()
    render(
      <AppShell
        {...props({
          panelOpen: true,
          onDismissSidebar,
          onDismissPanel,
        })}
      />,
    )

    fireEvent.click(screen.getByLabelText('关闭浮层'))
    expect(onDismissPanel).toHaveBeenCalledTimes(1)
    expect(onDismissSidebar).not.toHaveBeenCalled()
  })

  it('routes the scrim to the panel once the rail is collapsed', () => {
    const onDismissSidebar = vi.fn()
    const onDismissPanel = vi.fn()
    const { container } = render(
      <AppShell
        {...props({
          sidebarCollapsed: true,
          panelOpen: true,
          onDismissSidebar,
          onDismissPanel,
        })}
      />,
    )

    expect(
      container.querySelector('.app-shell-body')?.getAttribute('data-scrim'),
    ).toBe('visible')
    fireEvent.click(screen.getByLabelText('关闭浮层'))
    expect(onDismissPanel).toHaveBeenCalledTimes(1)
    expect(onDismissSidebar).not.toHaveBeenCalled()
  })

  it('hides the scrim when both panes are closed', () => {
    const { container } = render(
      <AppShell {...props({ sidebarCollapsed: true, panelOpen: false })} />,
    )
    const scrim = screen.getByLabelText('关闭浮层')

    expect(
      container.querySelector('.app-shell-body')?.getAttribute('data-scrim'),
    ).toBe('hidden')
    expect(scrim.getAttribute('aria-hidden')).toBe('true')
  })
})

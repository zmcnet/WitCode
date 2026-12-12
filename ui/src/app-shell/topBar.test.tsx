// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { TopBar } from './TopBar'
import type { TopBarProps } from './types'

function props(overrides: Partial<TopBarProps> = {}): TopBarProps {
  return {
    title: '修复失败的测试',
    status: 'running',
    rev: 7,
    gen: 2,
    running: true,
    panelOpen: false,
    onTogglePanel: vi.fn(),
    onOpenSettings: vi.fn(),
    onToggleSidebar: vi.fn(),
    ...overrides,
  }
}

afterEach(cleanup)

describe('TopBar', () => {
  it('is the single workbench header with title, status and drag region', () => {
    const { container } = render(<TopBar {...props()} />)
    const header = container.querySelector('.topbar')

    expect(header).toBeTruthy()
    expect(header?.hasAttribute('data-tauri-drag-region')).toBe(true)
    expect(screen.getByText('修复失败的测试')).toBeTruthy()
    expect(screen.getAllByText('运行中').length).toBeGreaterThanOrEqual(1)
    expect(container.querySelector('.status-dot-running')).toBeTruthy()
    // Projection counters live in the status bar, not the compact header.
    expect(screen.queryByText('rev 7')).toBeNull()
    expect(screen.queryByText('gen 2')).toBeNull()

    // Buttons are not drag regions.
    expect(
      screen.getByLabelText('切换侧栏').hasAttribute('data-tauri-drag-region'),
    ).toBe(false)
    expect(
      screen.getByLabelText('设置').hasAttribute('data-tauri-drag-region'),
    ).toBe(false)
  })

  it('renders disabled back/forward buttons when there is no history', () => {
    render(<TopBar {...props()} />)
    expect((screen.getByLabelText('返回') as HTMLButtonElement).disabled).toBe(true)
    expect((screen.getByLabelText('前进') as HTMLButtonElement).disabled).toBe(true)
    expect(screen.getByLabelText('返回').getAttribute('title')).toBe('暂无历史')
  })

  it('forwards history navigation once it is available', () => {
    const onBack = vi.fn()
    const onForward = vi.fn()
    render(
      <TopBar
        {...props({ canGoBack: true, canGoForward: true, onBack, onForward })}
      />,
    )

    fireEvent.click(screen.getByLabelText('返回'))
    fireEvent.click(screen.getByLabelText('前进'))
    expect(onBack).toHaveBeenCalledTimes(1)
    expect(onForward).toHaveBeenCalledTimes(1)
  })

  it('renders idle/closed states', () => {
    const { rerender } = render(
      <TopBar {...props({ status: 'idle', rev: null, gen: null, running: false })} />,
    )
    expect(screen.getByText('空闲')).toBeTruthy()

    rerender(
      <TopBar {...props({ status: 'closed', rev: 3, gen: 1, running: false })} />,
    )
    expect(screen.getByText('已关闭')).toBeTruthy()
  })

  it('hides window buttons outside a Tauri webview', () => {
    render(<TopBar {...props()} />)

    expect(screen.queryByLabelText('最小化')).toBeNull()
    expect(screen.queryByLabelText('最大化')).toBeNull()
    expect(screen.queryByLabelText('关闭')).toBeNull()

    // Double-clicking the drag region is inert without window controls.
    expect(() => fireEvent.doubleClick(screen.getByText('修复失败的测试'))).not.toThrow()
  })

  it('shows window buttons when forced and forwards minimize/maximize/close', () => {
    const onWindowAction = vi.fn()
    render(
      <TopBar
        {...props({ showWindowControls: true, onWindowAction })}
      />,
    )

    expect(screen.getByRole('group', { name: '窗口控制' })).toBeTruthy()

    fireEvent.click(screen.getByLabelText('最小化'))
    fireEvent.click(screen.getByLabelText('最大化'))
    fireEvent.click(screen.getByLabelText('关闭'))

    expect(onWindowAction.mock.calls).toEqual([
      ['minimize'],
      ['toggle-maximize'],
      ['close'],
    ])
  })

  it('toggles maximize on a drag-region double click but not on buttons', () => {
    const onWindowAction = vi.fn()
    render(
      <TopBar
        {...props({ showWindowControls: true, onWindowAction })}
      />,
    )

    fireEvent.doubleClick(screen.getByText('修复失败的测试'))
    expect(onWindowAction).toHaveBeenCalledWith('toggle-maximize')

    onWindowAction.mockClear()
    fireEvent.doubleClick(screen.getByLabelText('设置'))
    expect(onWindowAction).not.toHaveBeenCalled()
  })

  it('forwards the sidebar, panel and settings actions', () => {
    const onToggleSidebar = vi.fn()
    const onTogglePanel = vi.fn()
    const onOpenSettings = vi.fn()
    render(
      <TopBar
        {...props({ onToggleSidebar, onTogglePanel, onOpenSettings })}
      />,
    )

    fireEvent.click(screen.getByLabelText('切换侧栏'))
    fireEvent.click(screen.getByLabelText('展开右侧面板'))
    fireEvent.click(screen.getByLabelText('设置'))

    expect(onToggleSidebar).toHaveBeenCalledTimes(1)
    expect(onTogglePanel).toHaveBeenCalledTimes(1)
    expect(onOpenSettings).toHaveBeenCalledTimes(1)
  })

  it('reflects an open panel with aria-pressed', () => {
    render(<TopBar {...props({ panelOpen: true })} />)
    const toggle = screen.getByLabelText('收起右侧面板')
    expect(toggle.getAttribute('aria-pressed')).toBe('true')
  })

  it('reflects the sidebar state with aria-pressed', () => {
    const { rerender } = render(
      <TopBar {...props({ sidebarCollapsed: false })} />,
    )
    expect(screen.getByLabelText('切换侧栏').getAttribute('aria-pressed')).toBe(
      'true',
    )

    rerender(<TopBar {...props({ sidebarCollapsed: true })} />)
    expect(screen.getByLabelText('切换侧栏').getAttribute('aria-pressed')).toBe(
      'false',
    )
  })
})

// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { Sidebar } from './Sidebar'
import {
  formatRelativeTime,
  groupSessions,
  workspaceLabel,
} from './sessionList'
import type { SessionSummary, SidebarProps } from './types'

const NOW = Date.parse('2026-12-07T12:00:00.000Z')
/** Relative times rendered by the component use the real clock. */
const RENDER_NOW = Date.now()

function session(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id: 'session-a',
    title: '修复失败的测试',
    workspace: 'C:\\work\\proj-alpha',
    createdAt: new Date(RENDER_NOW - 3_600_000).toISOString(),
    updatedAt: new Date(RENDER_NOW - 30_000).toISOString(),
    status: 'active',
    lastSeq: 12,
    running: false,
    ...overrides,
  }
}

function props(overrides: Partial<SidebarProps> = {}): SidebarProps {
  return {
    sessions: [
      session({ running: true }),
      session({
        id: 'session-b',
        title: '为模块补 README',
        updatedAt: new Date(RENDER_NOW - 5 * 60_000).toISOString(),
      }),
      session({
        id: 'session-c',
        title: '解释仓库结构',
        workspace: 'C:\\work\\proj-beta',
        updatedAt: new Date(RENDER_NOW - 2 * 3_600_000).toISOString(),
      }),
    ],
    activeId: 'session-a',
    loading: false,
    onSelect: vi.fn(),
    onCreate: vi.fn(),
    onOpenSettings: vi.fn(),
    inboxCount: 0,
    collapsed: false,
    theme: 'dark',
    onCycleTheme: vi.fn(),
    providerLabel: 'DeepSeek',
    modelLabel: 'deepseek-v4',
    ...overrides,
  }
}

afterEach(cleanup)

describe('Sidebar', () => {
  it('groups sessions by workspace and marks the active row', () => {
    const { container } = render(<Sidebar {...props()} />)

    expect(screen.getByText('proj-alpha')).toBeTruthy()
    expect(screen.getByText('proj-beta')).toBeTruthy()
    expect(screen.getAllByText('修复失败的测试')).toHaveLength(1)

    const active = container.querySelector('[data-session-id="session-a"]')
    expect(active?.getAttribute('aria-current')).toBe('true')
    expect(active?.className).toContain('is-active')
  })

  it('shows the running dot and relative timestamps', () => {
    render(<Sidebar {...props()} />)

    expect(screen.getByLabelText('运行中')).toBeTruthy()
    expect(screen.getByText('5 分钟前')).toBeTruthy()
    expect(screen.getByText('2 小时前')).toBeTruthy()
  })

  it('forwards select/create/theme/settings actions', () => {
    const onSelect = vi.fn()
    const onCreate = vi.fn()
    const onCycleTheme = vi.fn()
    const onOpenSettings = vi.fn()

    render(
      <Sidebar
        {...props({ onSelect, onCreate, onCycleTheme, onOpenSettings })}
      />,
    )

    fireEvent.click(screen.getByText('为模块补 README'))
    expect(onSelect).toHaveBeenCalledWith('session-b')

    fireEvent.click(screen.getByText('新建会话'))
    expect(onCreate).toHaveBeenCalledTimes(1)

    fireEvent.click(screen.getByLabelText('切换主题，当前深色'))
    expect(onCycleTheme).toHaveBeenCalledTimes(1)

    fireEvent.click(screen.getByLabelText('设置'))
    expect(onOpenSettings).toHaveBeenCalledTimes(1)
  })

  it('shows the pending approval count on the settings button', () => {
    render(<Sidebar {...props({ inboxCount: 3 })} />)
    expect(screen.getByLabelText('设置，3 条待审批')).toBeTruthy()
  })

  it('renders settings as an icon + label footer row', () => {
    const { container } = render(<Sidebar {...props()} />)
    const settings = screen.getByLabelText('设置')

    expect(settings.className).toContain('sidebar-foot-item')
    expect(settings.querySelector('svg')).toBeTruthy()
    expect(
      container.querySelector('.sidebar-settings-label')?.textContent,
    ).toBe('设置')
    expect(
      container.querySelector('.sidebar-theme')?.className,
    ).toContain('sidebar-foot-item')
  })

  it('keeps the rail mounted but inert and faded while collapsed', () => {
    const { container } = render(<Sidebar {...props({ collapsed: true })} />)
    const aside = container.querySelector('.sidebar')

    expect(aside).toBeTruthy()
    expect(aside?.classList.contains('is-collapsed')).toBe(true)
    expect(aside?.getAttribute('data-collapsed')).toBe('true')
    expect(aside?.getAttribute('aria-hidden')).toBe('true')
    expect(aside?.hasAttribute('inert')).toBe(true)
    expect(container.querySelector('.sidebar-inner')).toBeTruthy()
  })

  it('exposes the expanded animation contract', () => {
    const { container } = render(<Sidebar {...props()} />)
    const aside = container.querySelector('.sidebar')

    expect(aside?.classList.contains('is-collapsed')).toBe(false)
    expect(aside?.getAttribute('data-collapsed')).toBe('false')
    expect(aside?.getAttribute('aria-hidden')).toBeNull()
    expect(aside?.hasAttribute('inert')).toBe(false)
    expect(container.querySelector('.session-row')?.className).not.toContain(
      'is-collapsed',
    )
  })

  it('shows loading and empty states', () => {
    const { rerender } = render(
      <Sidebar {...props({ sessions: [], loading: true })} />,
    )
    expect(screen.getByText('加载会话…')).toBeTruthy()

    rerender(<Sidebar {...props({ sessions: [], loading: false })} />)
    expect(screen.getByText('暂无会话')).toBeTruthy()
  })
})

describe('sidebar helpers', () => {
  it('formats relative time buckets', () => {
    const at = (deltaMs: number): string =>
      new Date(NOW - deltaMs).toISOString()

    expect(formatRelativeTime(at(10_000), NOW)).toBe('刚刚')
    expect(formatRelativeTime(at(5 * 60_000), NOW)).toBe('5 分钟前')
    expect(formatRelativeTime(at(3 * 3_600_000), NOW)).toBe('3 小时前')
    expect(formatRelativeTime(at(25 * 3_600_000), NOW)).toBe('昨天')
    expect(formatRelativeTime(at(2 * 86_400_000), NOW)).toBe('2 天前')
    expect(formatRelativeTime('', NOW)).toBe('')
    expect(formatRelativeTime('not-a-date', NOW)).toBe('')
  })

  it('derives the workspace leaf for both separators', () => {
    expect(workspaceLabel('C:\\work\\proj-alpha')).toBe('proj-alpha')
    expect(workspaceLabel('/home/me/proj-beta')).toBe('proj-beta')
    expect(workspaceLabel('')).toBe('未指定工作区')
  })

  it('keeps host order inside groups', () => {
    const groups = groupSessions([
      session({ id: '1', workspace: 'a' }),
      session({ id: '2', workspace: 'b' }),
      session({ id: '3', workspace: 'a' }),
    ])
    expect(groups.map((group) => group.workspace)).toEqual(['a', 'b'])
    expect(groups[0]?.sessions.map((item) => item.id)).toEqual(['1', '3'])
  })
})

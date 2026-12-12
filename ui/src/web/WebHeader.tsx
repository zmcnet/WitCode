/** Header row for the read-only share: navigation, title, status, utilities. */
import { IconLock, IconPanelLeft, IconPanelRight, ThemeIcon } from './Icons'
import { statusLabel, statusTone } from './types'
import { themeLabel, type ThemeChoice } from './webTheme'

export interface WebHeaderProps {
  title: string
  status: string
  executionLocation: string
  sidebarCollapsed: boolean
  drawerMode: boolean
  drawerOpen: boolean
  detailsOpen: boolean
  theme: ThemeChoice
  onToggleSidebar: () => void
  onToggleDetails: () => void
  onCycleTheme: () => void
}

export function WebHeader({
  title,
  status,
  executionLocation,
  sidebarCollapsed,
  drawerMode,
  drawerOpen,
  detailsOpen,
  theme,
  onToggleSidebar,
  onToggleDetails,
  onCycleTheme,
}: WebHeaderProps) {
  const sidebarLabel = drawerMode
    ? drawerOpen
      ? '关闭导航'
      : '打开导航'
    : sidebarCollapsed
      ? '展开侧栏'
      : '收起侧栏'
  const displayTitle = title.trim() === '' ? '未命名会话' : title.trim()
  return (
    <header className="web-header">
      <div className="web-header-leading">
        <button
          type="button"
          className="web-icon-button"
          aria-label={sidebarLabel}
          aria-expanded={drawerMode ? drawerOpen : !sidebarCollapsed}
          onClick={onToggleSidebar}
        >
          <IconPanelLeft />
        </button>
        <nav className="web-breadcrumb" aria-label="位置">
          <span className="web-breadcrumb-root">只读分享</span>
          <span className="web-breadcrumb-sep" aria-hidden="true">
            /
          </span>
          <strong className="web-breadcrumb-current" title={displayTitle}>
            {displayTitle}
          </strong>
        </nav>
      </div>
      <div className="web-header-actions">
        <span className="web-status-pill" data-tone={statusTone(status)}>
          <span className="web-status-dot" aria-hidden="true" />
          {statusLabel(status)}
        </span>
        <span className="web-readonly-pill" title={executionLocation || '本机 · 只读'}>
          <IconLock size={12} />
          只读
        </span>
        <button
          type="button"
          className="web-icon-button web-header-utility"
          aria-label={detailsOpen ? '关闭详情面板' : '打开详情面板'}
          aria-pressed={detailsOpen}
          onClick={onToggleDetails}
        >
          <IconPanelRight />
        </button>
        <button
          type="button"
          className="web-icon-button web-header-utility"
          aria-label={`切换主题（当前：${themeLabel(theme)}）`}
          title={`主题：${themeLabel(theme)}`}
          onClick={onCycleTheme}
        >
          <ThemeIcon choice={theme} />
        </button>
      </div>
    </header>
  )
}

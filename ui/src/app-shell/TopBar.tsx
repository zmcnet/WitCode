/**
 * Single-row workbench header (48px).
 *
 * Left: sidebar toggle, disabled history arrows, session title + run status.
 * Right: live run indicator, panel toggle, settings and window buttons.
 *
 * It also owns the frameless-window affordances that used to live in the
 * separate WindowChrome row: the bar is a Tauri drag region, double-clicking a
 * non-button area toggles maximize, and the window buttons render on the right
 * only inside a Tauri webview.
 */
import {
  useCallback,
  useEffect,
  useState,
  type MouseEvent as ReactMouseEvent,
} from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { hasTauriRuntime } from '../lib/tauri'
import type { TopBarProps, WindowAction } from './types'

const STATUS_LABELS: Record<TopBarProps['status'], string> = {
  idle: '空闲',
  running: '运行中',
  closed: '已关闭',
}

async function performWindowAction(action: WindowAction): Promise<void> {
  if (!hasTauriRuntime()) return
  try {
    const appWindow = getCurrentWindow()
    if (action === 'minimize') await appWindow.minimize()
    else if (action === 'toggle-maximize') await appWindow.toggleMaximize()
    else await appWindow.close()
  } catch {
    // Missing capability/permission or a closing window: never throw into React.
  }
}

function SidebarIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <rect x="1.5" y="2" width="11" height="10" rx="1.5" fill="none" stroke="currentColor" />
      <path d="M5 2v10" stroke="currentColor" />
    </svg>
  )
}

function ArrowIcon({ direction }: { direction: 'back' | 'forward' }) {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <path
        d={direction === 'back' ? 'M8.5 3 4.5 7l4 4' : 'M5.5 3l4 4-4 4'}
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

function PanelIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <rect x="1.5" y="2" width="11" height="10" rx="1.5" fill="none" stroke="currentColor" />
      <path d="M9 2v10" stroke="currentColor" />
    </svg>
  )
}

function SettingsIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <circle cx="7" cy="7" r="2.2" fill="none" stroke="currentColor" strokeWidth="1.2" />
      <path
        d="M7 1.5v1.4M7 11.1v1.4M1.5 7h1.4M11.1 7h1.4M3.1 3.1l1 1M9.9 9.9l1 1M10.9 3.1l-1 1M4.1 9.9l-1 1"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinecap="round"
      />
    </svg>
  )
}

function MinimizeIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
      <path d="M1 5h8" stroke="currentColor" strokeWidth="1" />
    </svg>
  )
}

function MaximizeIcon({ restored }: { restored: boolean }) {
  if (restored) {
    return (
      <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
        <rect x="1" y="3" width="6" height="6" fill="none" stroke="currentColor" />
        <path d="M3 3V1h6v6H7" fill="none" stroke="currentColor" />
      </svg>
    )
  }
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
      <rect x="1.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" />
    </svg>
  )
}

function CloseIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
      <path d="M1.5 1.5l7 7M8.5 1.5l-7 7" stroke="currentColor" strokeWidth="1.1" />
    </svg>
  )
}

export function TopBar({
  title,
  status,
  running,
  panelOpen,
  onTogglePanel,
  onOpenSettings,
  onToggleSidebar,
  sidebarCollapsed,
  canGoBack = false,
  canGoForward = false,
  onBack,
  onForward,
  showWindowControls,
  onWindowAction,
}: TopBarProps) {
  const windowControlsVisible = showWindowControls ?? hasTauriRuntime()
  const [maximized, setMaximized] = useState(false)

  useEffect(() => {
    if (!windowControlsVisible || !hasTauriRuntime()) return
    let disposed = false
    let receivedEvent = false
    const appWindow = getCurrentWindow()

    void appWindow
      .isMaximized()
      .then((value) => {
        if (!disposed && !receivedEvent) setMaximized(value)
      })
      .catch(() => {})

    let unlisten: (() => void) | null = null
    void appWindow
      .onResized(() => {
        void appWindow
          .isMaximized()
          .then((value) => {
            receivedEvent = true
            if (!disposed) setMaximized(value)
          })
          .catch(() => {})
      })
      .then((fn) => {
        if (disposed) fn()
        else unlisten = fn
      })
      .catch(() => {})

    return () => {
      disposed = true
      unlisten?.()
    }
  }, [windowControlsVisible])

  const runWindowAction = useCallback(
    (action: WindowAction) => {
      if (onWindowAction) {
        onWindowAction(action)
        return
      }
      void performWindowAction(action).then(() => {
        if (action !== 'toggle-maximize' || !hasTauriRuntime()) return
        void getCurrentWindow()
          .isMaximized()
          .then(setMaximized)
          .catch(() => {})
      })
    },
    [onWindowAction],
  )

  const handleDoubleClick = useCallback(
    (event: ReactMouseEvent<HTMLElement>) => {
      if (!windowControlsVisible) return
      const target = event.target as HTMLElement | null
      // Buttons inside the header must keep their own double-click semantics.
      if (target !== null && typeof target.closest === 'function' && target.closest('button')) {
        return
      }
      runWindowAction('toggle-maximize')
    },
    [runWindowAction, windowControlsVisible],
  )

  return (
    <header
      className="topbar"
      data-status={status}
      data-running={running ? 'true' : 'false'}
      data-tauri-drag-region
      onDoubleClick={handleDoubleClick}
    >
      <div className="topbar-left">
        <button
          type="button"
          className="icon-button"
          aria-label="切换侧栏"
          aria-pressed={sidebarCollapsed === undefined ? undefined : !sidebarCollapsed}
          title="切换侧栏（Ctrl/Cmd+B）"
          onClick={onToggleSidebar}
        >
          <SidebarIcon />
        </button>

        <div className="topbar-nav" role="group" aria-label="导航历史">
          <button
            type="button"
            className="icon-button topbar-nav-button"
            aria-label="返回"
            title={canGoBack ? '返回' : '暂无历史'}
            disabled={!canGoBack}
            onClick={onBack}
          >
            <ArrowIcon direction="back" />
          </button>
          <button
            type="button"
            className="icon-button topbar-nav-button"
            aria-label="前进"
            title={canGoForward ? '前进' : '暂无历史'}
            disabled={!canGoForward}
            onClick={onForward}
          >
            <ArrowIcon direction="forward" />
          </button>
        </div>

        <div className="topbar-heading" data-tauri-drag-region>
          <h1 className="topbar-title" title={title} data-tauri-drag-region>
            {title}
          </h1>
          <span
            className={`topbar-status topbar-status-${status}`}
            data-tauri-drag-region
          >
            <span className={`status-dot status-dot-${status}`} aria-hidden="true" />
            {STATUS_LABELS[status]}
          </span>
        </div>
      </div>

      <div className="topbar-actions">
        {running && (
          <span className="topbar-running" role="status">
            <span className="topbar-running-spinner" aria-hidden="true" />
            运行中
          </span>
        )}
        <button
          type="button"
          className="icon-button"
          aria-label={panelOpen ? '收起右侧面板' : '展开右侧面板'}
          aria-pressed={panelOpen}
          title="切换右侧面板（Ctrl/Cmd+Shift+B）"
          onClick={onTogglePanel}
        >
          <PanelIcon />
        </button>
        <button
          type="button"
          className="icon-button"
          aria-label="设置"
          title="设置"
          onClick={onOpenSettings}
        >
          <SettingsIcon />
        </button>

        {windowControlsVisible && (
          <div className="topbar-window-controls" role="group" aria-label="窗口控制">
            <button
              type="button"
              className="topbar-window-button"
              aria-label="最小化"
              title="最小化"
              onClick={() => runWindowAction('minimize')}
            >
              <MinimizeIcon />
            </button>
            <button
              type="button"
              className="topbar-window-button"
              aria-label={maximized ? '还原' : '最大化'}
              title={maximized ? '还原' : '最大化'}
              onClick={() => runWindowAction('toggle-maximize')}
            >
              <MaximizeIcon restored={maximized} />
            </button>
            <button
              type="button"
              className="topbar-window-button topbar-window-button-close"
              aria-label="关闭"
              title="关闭"
              onClick={() => runWindowAction('close')}
            >
              <CloseIcon />
            </button>
          </div>
        )}
      </div>
    </header>
  )
}

/**
 * ZCode-style Workspace Header (48px) for the main column.
 *
 * Left: sidebar toggle, disabled history arrows, workspace breadcrumb + session
 * title and the run-status pill. Right: live run indicator, panel toggle,
 * settings and the custom frameless-window buttons (Tauri only).
 *
 * The header is the Tauri drag region: double-clicking a non-button area
 * toggles maximize; buttons keep their own double-click semantics. Legacy
 * `.topbar*` classes remain as behavior/P19 test hooks; visuals use Tailwind
 * utilities over ZCode semantic tokens.
 */
import {
  useCallback,
  useEffect,
  useState,
  type MouseEvent as ReactMouseEvent,
} from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import {
  ArrowLeft,
  ArrowRight,
  ChevronRight,
  Copy,
  Folder,
  Minus,
  PanelLeft,
  PanelLeftClose,
  PanelLeftOpen,
  PanelRight,
  Settings,
  Square,
  X,
} from 'lucide-react'
import { Button } from '../components/ui/button'
import { cn } from '../components/lib/utils'
import { hasTauriRuntime } from '../lib/tauri'
import { workspaceLabel } from './sessionList'
import type { TopBarProps, WindowAction } from './types'

const STATUS_LABELS: Record<TopBarProps['status'], string> = {
  idle: '空闲',
  running: '运行中',
  closed: '已关闭',
}

const STATUS_PILL_CLASSES: Record<TopBarProps['status'], string> = {
  idle: 'bg-surface text-foreground-subtle',
  running: 'bg-success-surface text-success-surface-foreground',
  closed: 'bg-destructive-surface text-destructive-surface-foreground',
}

const STATUS_DOT_CLASSES: Record<TopBarProps['status'], string> = {
  idle: 'bg-foreground-subtlest',
  running: 'bg-success animate-pulse motion-reduce:animate-none',
  closed: 'bg-destructive',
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

export function TopBar({
  title,
  status,
  running,
  panelOpen,
  onTogglePanel,
  onOpenSettings,
  onToggleSidebar,
  sidebarCollapsed,
  workspace,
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
      if (
        target !== null &&
        typeof target.closest === 'function' &&
        target.closest('button')
      ) {
        return
      }
      runWindowAction('toggle-maximize')
    },
    [runWindowAction, windowControlsVisible],
  )

  const SidebarGlyph =
    sidebarCollapsed === undefined
      ? PanelLeft
      : sidebarCollapsed
        ? PanelLeftOpen
        : PanelLeftClose
  const trimmedWorkspace = workspace?.trim() ?? ''
  const hasWorkspace = trimmedWorkspace.length > 0

  return (
    <header
      className="topbar flex h-12 w-full shrink-0 select-none items-center gap-1 border-b border-border/50 bg-background px-2 text-foreground"
      data-status={status}
      data-running={running ? 'true' : 'false'}
      data-tauri-drag-region
      onDoubleClick={handleDoubleClick}
    >
      <div className="topbar-left flex min-w-0 flex-1 items-center gap-1">
        <Button
          type="button"
          variant="ghost"
          size="icon-md"
          className="icon-button size-8 shrink-0 rounded-lg text-foreground-subtle hover:bg-hover hover:text-foreground"
          aria-label="切换侧栏"
          aria-pressed={
            sidebarCollapsed === undefined ? undefined : !sidebarCollapsed
          }
          title="切换侧栏（Ctrl/Cmd+B）"
          onClick={onToggleSidebar}
        >
          <SidebarGlyph className="size-4" aria-hidden="true" />
        </Button>

        <div
          className="topbar-nav flex shrink-0 items-center gap-0.5"
          role="group"
          aria-label="导航历史"
        >
          <Button
            type="button"
            variant="ghost"
            size="icon-md"
            className="icon-button topbar-nav-button size-7 rounded-lg text-foreground-subtle hover:bg-hover hover:text-foreground"
            aria-label="返回"
            title={canGoBack ? '返回' : '暂无历史'}
            disabled={!canGoBack}
            onClick={onBack}
          >
            <ArrowLeft className="size-4" aria-hidden="true" />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-md"
            className="icon-button topbar-nav-button size-7 rounded-lg text-foreground-subtle hover:bg-hover hover:text-foreground"
            aria-label="前进"
            title={canGoForward ? '前进' : '暂无历史'}
            disabled={!canGoForward}
            onClick={onForward}
          >
            <ArrowRight className="size-4" aria-hidden="true" />
          </Button>
        </div>

        <div
          className="topbar-heading flex min-w-0 flex-1 items-center gap-1.5 px-1"
          data-tauri-drag-region
        >
          {hasWorkspace && (
            <>
              <span
                className="hidden min-w-0 items-center gap-1.5 text-ui-sm text-foreground-subtle sm:flex sm:max-w-[38%]"
                title={trimmedWorkspace}
                data-tauri-drag-region
              >
                <Folder
                  className="size-3.5 shrink-0 text-foreground-subtlest"
                  aria-hidden="true"
                />
                <span className="truncate">{workspaceLabel(trimmedWorkspace)}</span>
              </span>
              <ChevronRight
                className="hidden size-3.5 shrink-0 text-foreground-subtlest sm:block"
                aria-hidden="true"
              />
            </>
          )}
          <h1
            className="topbar-title min-w-0 truncate text-ui-base font-medium text-foreground"
            title={title}
            data-tauri-drag-region
          >
            {title}
          </h1>
          <span
            className={cn(
              'topbar-status inline-flex h-5 shrink-0 items-center gap-1.5 rounded-full px-2 text-ui-xs font-medium whitespace-nowrap',
              `topbar-status-${status}`,
              STATUS_PILL_CLASSES[status],
            )}
            data-tauri-drag-region
          >
            <span
              className={cn(
                'status-dot size-1.5 shrink-0 rounded-full',
                `status-dot-${status}`,
                STATUS_DOT_CLASSES[status],
              )}
              aria-hidden="true"
            />
            {STATUS_LABELS[status]}
          </span>
        </div>
      </div>

      <div className="topbar-actions flex shrink-0 items-center gap-0.5">
        {running && (
          <span
            className="topbar-running mr-1 inline-flex h-5 shrink-0 items-center gap-1.5 rounded-full bg-success-surface px-2 text-ui-xs font-medium whitespace-nowrap text-success-surface-foreground"
            role="status"
          >
            <span
              className="topbar-running-spinner size-3 shrink-0 animate-spin rounded-full border-2 border-current border-t-transparent motion-reduce:animate-none"
              aria-hidden="true"
            />
            运行中
          </span>
        )}
        <Button
          type="button"
          variant="ghost"
          size="icon-md"
          className="icon-button size-8 shrink-0 rounded-lg text-foreground-subtle hover:bg-hover hover:text-foreground"
          aria-label={panelOpen ? '收起右侧面板' : '展开右侧面板'}
          aria-pressed={panelOpen}
          title="切换右侧面板（Ctrl/Cmd+Shift+B）"
          onClick={onTogglePanel}
        >
          <PanelRight className="size-4" aria-hidden="true" />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon-md"
          className="icon-button size-8 shrink-0 rounded-lg text-foreground-subtle hover:bg-hover hover:text-foreground"
          aria-label="设置"
          title="设置"
          onClick={onOpenSettings}
        >
          <Settings className="size-4" aria-hidden="true" />
        </Button>

        {windowControlsVisible && (
          <div
            className="topbar-window-controls ml-1.5 flex shrink-0 items-center gap-0.5 border-l border-border/50 pl-1.5"
            role="group"
            aria-label="窗口控制"
          >
            <Button
              type="button"
              variant="ghost"
              size="icon-md"
              className="topbar-window-button size-7 rounded-lg text-foreground-subtle hover:bg-hover hover:text-foreground"
              aria-label="最小化"
              title="最小化"
              onClick={() => runWindowAction('minimize')}
            >
              <Minus className="size-3.5" aria-hidden="true" />
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon-md"
              className="topbar-window-button size-7 rounded-lg text-foreground-subtle hover:bg-hover hover:text-foreground"
              aria-label={maximized ? '还原' : '最大化'}
              title={maximized ? '还原' : '最大化'}
              onClick={() => runWindowAction('toggle-maximize')}
            >
              {maximized ? (
                <Copy className="size-3.5 rotate-180" aria-hidden="true" />
              ) : (
                <Square className="size-3.5" aria-hidden="true" />
              )}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon-md"
              className="topbar-window-button topbar-window-button-close size-7 rounded-lg text-foreground-subtle hover:bg-destructive hover:text-destructive-foreground"
              aria-label="关闭"
              title="关闭"
              onClick={() => runWindowAction('close')}
            >
              <X className="size-3.5" aria-hidden="true" />
            </Button>
          </div>
        )}
      </div>
    </header>
  )
}

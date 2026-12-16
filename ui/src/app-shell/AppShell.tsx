/**
 * ZCode-style three-pane desktop frame.
 *
 * Root surface follows ZCode `DesktopWindowFrame` (opaque `bg-background-win-alt`
 * on Windows/Linux/Web). The body is a grid: full-height sidebar rail, the main
 * column (Workspace Header + conversation surface + status bar) and the right
 * side-panel slot. App.tsx owns all state; the shell only decides which columns
 * are visible, animates the column widths and exposes the narrow-window scrim.
 *
 * The sidebar stays mounted while collapsed so its fade animation can run; the
 * panel slot fades with the column. `.app-shell-*` classes are kept as behavior
 * and test hooks (P19 contract); the grid / overlay rules live in
 * `ui/src/styles.css` inside `@layer components` so Tailwind utilities win.
 */
import type { ReactNode } from 'react'
import '../styles.css'

export interface AppShellProps {
  topBar: ReactNode
  sidebar: ReactNode
  statusBar: ReactNode
  panel: ReactNode
  children: ReactNode
  sidebarCollapsed: boolean
  panelOpen: boolean
  /** Called when the narrow-window scrim is clicked while the sidebar is open. */
  onDismissSidebar: () => void
  /** Called when the scrim is clicked while only the panel is open. */
  onDismissPanel?: () => void
}

export function AppShell({
  topBar,
  sidebar,
  statusBar,
  panel,
  children,
  sidebarCollapsed,
  panelOpen,
  onDismissSidebar,
  onDismissPanel,
}: AppShellProps) {
  const overlayOpen = !sidebarCollapsed || panelOpen

  return (
    <div
      className="app-shell flex h-dvh flex-col overflow-hidden bg-background-win-alt text-foreground"
      data-desktop-window-frame="true"
    >
      <div
        className="app-shell-body group relative grid min-h-0 flex-1 overflow-hidden"
        data-sidebar={sidebarCollapsed ? 'collapsed' : 'expanded'}
        data-panel={panelOpen ? 'open' : 'closed'}
        data-scrim={overlayOpen ? 'visible' : 'hidden'}
      >
        {sidebar}
        <button
          type="button"
          className="app-shell-scrim"
          tabIndex={-1}
          aria-label="关闭浮层"
          aria-hidden={overlayOpen ? undefined : 'true'}
          onClick={
            panelOpen && onDismissPanel ? onDismissPanel : onDismissSidebar
          }
        />
        <main className="app-shell-main flex min-h-0 min-w-0 flex-col bg-background">
          {topBar}
          <div className="app-shell-content flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
            {children}
          </div>
          {statusBar}
        </main>
        <div
          className="app-shell-panel-slot"
          data-open={panelOpen ? 'true' : 'false'}
          aria-hidden={panelOpen ? undefined : 'true'}
        >
          {panel}
        </div>
      </div>
    </div>
  )
}

/**
 * Presentational three-pane frame with one full-width TopBar row.
 *
 * App.tsx owns all state and passes the assembled pieces; the shell only
 * decides which grid columns are visible, animates the column widths, and
 * exposes the narrow-window scrim. The sidebar stays mounted while collapsed
 * so its width/label animation can run; the panel slot fades with the column.
 */
import type { ReactNode } from 'react'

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
    <div className="app-shell">
      {topBar}
      <div
        className="app-shell-body"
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
        <main className="app-shell-main">
          <div className="app-shell-content">{children}</div>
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

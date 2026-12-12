/**
 * Layout toggles for the three-pane shell (decision 0015 §1).
 *
 * Sidebar and right-panel visibility persist in localStorage. The right panel
 * defaults to collapsed below 1100px; below 820px the sidebar overlays the
 * content (pure CSS).
 */
import { useCallback, useEffect, useState } from 'react'

export const SIDEBAR_STORAGE_KEY = 'witcode.sidebar'
export const PANEL_STORAGE_KEY = 'witcode.panel'

/** Below this width the right panel starts collapsed. */
export const PANEL_COLLAPSE_MAX_WIDTH = 1100

/** Below this width the sidebar overlays the content instead of taking a column. */
export const NARROW_SIDEBAR_MAX_WIDTH = 820

export function readStoredFlag(key: string): boolean | null {
  if (typeof window === 'undefined') return null
  try {
    const value = window.localStorage.getItem(key)
    if (value === '1') return true
    if (value === '0') return false
    return null
  } catch {
    return null
  }
}

export function writeStoredFlag(key: string, value: boolean): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(key, value ? '1' : '0')
  } catch {
    // Private mode/quota: the toggle still works for this page lifetime.
  }
}

export function defaultPanelOpen(width?: number): boolean {
  const resolved =
    width ?? (typeof window !== 'undefined' ? window.innerWidth : 1440)
  return resolved >= PANEL_COLLAPSE_MAX_WIDTH
}

/** Narrow windows start with the overlay sidebar hidden. */
export function defaultSidebarCollapsed(width?: number): boolean {
  const resolved =
    width ?? (typeof window !== 'undefined' ? window.innerWidth : 1440)
  return resolved < NARROW_SIDEBAR_MAX_WIDTH
}

/** True while the sidebar/panel render as fixed overlays. */
export function isNarrowViewport(width?: number): boolean {
  const resolved =
    width ?? (typeof window !== 'undefined' ? window.innerWidth : 1440)
  return resolved < NARROW_SIDEBAR_MAX_WIDTH
}

export interface ShellLayoutOptions {
  /**
   * Escape closes the narrow overlay sidebar/panel. Disable while a modal
   * (the settings dialog) owns Escape so closing it does not also mutate the
   * shell layout.
   */
  escapeEnabled?: boolean
}

export interface ShellLayoutState {
  sidebarCollapsed: boolean
  panelOpen: boolean
  toggleSidebar: () => void
  togglePanel: () => void
  setSidebarCollapsed: (collapsed: boolean) => void
  setPanelOpen: (open: boolean) => void
}

export function useShellLayout(
  options: ShellLayoutOptions = {},
): ShellLayoutState {
  const { escapeEnabled = true } = options
  const [sidebarCollapsed, setSidebarCollapsed] = useState(
    () => readStoredFlag(SIDEBAR_STORAGE_KEY) ?? defaultSidebarCollapsed(),
  )
  const [panelOpen, setPanelOpen] = useState(
    () => readStoredFlag(PANEL_STORAGE_KEY) ?? defaultPanelOpen(),
  )

  useEffect(() => {
    writeStoredFlag(SIDEBAR_STORAGE_KEY, sidebarCollapsed)
  }, [sidebarCollapsed])

  useEffect(() => {
    writeStoredFlag(PANEL_STORAGE_KEY, panelOpen)
  }, [panelOpen])

  const toggleSidebar = useCallback(() => {
    setSidebarCollapsed((current) => !current)
  }, [])

  const togglePanel = useCallback(() => {
    setPanelOpen((current) => !current)
  }, [])

  // Ctrl/Cmd+B toggles the sidebar; add Shift for the right panel.
  useEffect(() => {
    if (typeof window === 'undefined') return
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.altKey) return
      if (!event.metaKey && !event.ctrlKey) return
      if (event.key.toLowerCase() !== 'b') return
      event.preventDefault()
      if (event.shiftKey) setPanelOpen((current) => !current)
      else setSidebarCollapsed((current) => !current)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  // Escape dismisses the topmost narrow-window overlay: the side panel first,
  // then the sidebar. Wide windows keep both inline panes untouched.
  useEffect(() => {
    if (!escapeEnabled || typeof window === 'undefined') return
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      if (!isNarrowViewport()) return
      if (panelOpen) {
        event.preventDefault()
        setPanelOpen(false)
        return
      }
      if (!sidebarCollapsed) {
        event.preventDefault()
        setSidebarCollapsed(true)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [escapeEnabled, panelOpen, sidebarCollapsed])

  // Crossing below 1100px collapses the right panel once; widening does not
  // reopen it (the user's explicit choice wins).
  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return
    }
    let query: MediaQueryList
    try {
      query = window.matchMedia(`(max-width: ${PANEL_COLLAPSE_MAX_WIDTH - 1}px)`)
    } catch {
      return
    }
    const onChange = (event: MediaQueryListEvent): void => {
      if (event.matches) setPanelOpen(false)
    }
    if (typeof query.addEventListener === 'function') {
      query.addEventListener('change', onChange)
      return () => query.removeEventListener('change', onChange)
    }
    query.addListener(onChange)
    return () => query.removeListener(onChange)
  }, [])

  return {
    sidebarCollapsed,
    panelOpen,
    toggleSidebar,
    togglePanel,
    setSidebarCollapsed,
    setPanelOpen,
  }
}

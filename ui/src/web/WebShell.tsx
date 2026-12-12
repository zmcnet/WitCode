/**
 * Read-only Web shell: dsh-inspired three-column frame composed for WitCode.
 *
 * Column geometry follows the reference shell (280px sidebar, 748px transcript
 * column, right detail panel) but every label, mark and behaviour is our own.
 * The page has no composer and no mutation path: the only controls change
 * local presentation or scroll position.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { parseSharePath } from './api'
import { IconLock } from './Icons'
import type { SharePayload } from './types'
import { countRoles, groupTurns, summarize, type RoleCounts } from './types'
import type { ThemeChoice } from './webTheme'
import { WebDetails } from './WebDetails'
import { WebHeader } from './WebHeader'
import { WebSidebar, type OutlineEntry } from './WebSidebar'
import { WebTimeline } from './WebTimeline'

export interface WebShellProps {
  payload: SharePayload
  theme: ThemeChoice
  onCycleTheme: () => void
  /** Optional token for the details overview; defaults to the current URL. */
  shareToken?: string
  initialViewportWidth?: number
  initialDetailsOpen?: boolean
}

function currentWidth(initial: number | undefined): number {
  if (initial !== undefined) return initial
  if (typeof window === 'undefined') return 1280
  return window.innerWidth
}

function prefersReducedMotion(): boolean {
  return (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(prefers-reduced-motion: reduce)').matches
  )
}

const SIDEBAR_AUTO_COLLAPSE = 1024
const SIDEBAR_DRAWER_BREAKPOINT = 768
const DETAILS_DEFAULT_OPEN = 1440

export function WebShell({
  payload,
  theme,
  onCycleTheme,
  shareToken,
  initialViewportWidth,
  initialDetailsOpen,
}: WebShellProps) {
  const width = currentWidth(initialViewportWidth)
  const drawerMode = width < SIDEBAR_DRAWER_BREAKPOINT
  const [sidebarCollapsed, setSidebarCollapsed] = useState(width < SIDEBAR_AUTO_COLLAPSE)
  const [drawerOpen, setDrawerOpen] = useState(false)
  const [detailsOpen, setDetailsOpen] = useState(
    initialDetailsOpen ?? width >= DETAILS_DEFAULT_OPEN,
  )
  const [selectedIndex, setSelectedIndex] = useState<number | null>(null)
  const [expandedTools, setExpandedTools] = useState<ReadonlySet<number>>(() => new Set())
  const [atBottom, setAtBottom] = useState(true)
  const scrollRef = useRef<HTMLDivElement | null>(null)

  const counts = useMemo<RoleCounts>(() => countRoles(payload.messages), [payload.messages])
  const turns = useMemo(() => groupTurns(payload.messages), [payload.messages])
  const outline = useMemo<OutlineEntry[]>(
    () =>
      turns.map(turn => {
        const first = turn.messages[0]
        const user = turn.messages.find(item => item.message.role === 'user')
        const source = user?.message.content ?? first?.message.content ?? ''
        return {
          turnIndex: turn.index,
          messageIndex: first?.index ?? 0,
          label: summarize(source, 48),
        }
      }),
    [turns],
  )
  const activeTurn = useMemo(() => {
    if (selectedIndex === null) return null
    const turn = turns.find(item =>
      item.messages.some(message => message.index === selectedIndex),
    )
    return turn?.index ?? null
  }, [selectedIndex, turns])
  const selectedMessage =
    selectedIndex === null ? undefined : payload.messages[selectedIndex]
  const token = useMemo(() => {
    if (shareToken !== undefined) return shareToken
    if (typeof window === 'undefined') return ''
    return parseSharePath(window.location.pathname)?.token ?? ''
  }, [shareToken])

  // dsh behaviour: entering a narrow frame collapses the sidebar; widening
  // does not force it back open, so the user keeps their choice.
  useEffect(() => {
    const onResize = () => {
      const next = window.innerWidth
      if (next < SIDEBAR_AUTO_COLLAPSE) setSidebarCollapsed(true)
      if (next >= SIDEBAR_DRAWER_BREAKPOINT) setDrawerOpen(false)
    }
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])

  // Open at the tail, like a live conversation; the floating button returns
  // after the reader scrolls up.
  useEffect(() => {
    const element = scrollRef.current
    if (element !== null) element.scrollTop = element.scrollHeight
  }, [payload.sessionId])

  const handleScroll = useCallback(() => {
    const element = scrollRef.current
    if (element === null) return
    const distance = element.scrollHeight - element.scrollTop - element.clientHeight
    setAtBottom(distance < 64)
  }, [])

  const scrollToMessage = useCallback((index: number) => {
    const element = scrollRef.current?.querySelector<HTMLElement>(
      `[data-message-index="${index}"]`,
    )
    element?.scrollIntoView?.({
      block: 'center',
      behavior: prefersReducedMotion() ? 'auto' : 'smooth',
    })
  }, [])

  const handleOutlineSelect = useCallback(
    (index: number) => {
      scrollToMessage(index)
      setSelectedIndex(index)
      setDrawerOpen(false)
    },
    [scrollToMessage],
  )

  const handleMessageSelect = useCallback(
    (index: number) => {
      scrollToMessage(index)
      setSelectedIndex(index)
      setDetailsOpen(true)
      setDrawerOpen(false)
    },
    [scrollToMessage],
  )

  const handleScrollToBottom = useCallback(() => {
    const element = scrollRef.current
    if (element === null) return
    element.scrollTo({
      top: element.scrollHeight,
      behavior: prefersReducedMotion() ? 'auto' : 'smooth',
    })
    setAtBottom(true)
  }, [])

  const toggleTool = useCallback((index: number) => {
    setExpandedTools(previous => {
      const next = new Set(previous)
      if (next.has(index)) next.delete(index)
      else next.add(index)
      return next
    })
  }, [])

  const toggleSidebar = useCallback(() => {
    if (drawerMode) setDrawerOpen(open => !open)
    else setSidebarCollapsed(collapsed => !collapsed)
  }, [drawerMode])

  const closeDetails = useCallback(() => setDetailsOpen(false), [])
  const toggleDetails = useCallback(() => setDetailsOpen(open => !open), [])

  const sidebarState = drawerMode ? 'drawer' : sidebarCollapsed ? 'collapsed' : 'expanded'

  return (
    <div
      className="web-app"
      data-sidebar={sidebarState}
      data-drawer-open={drawerMode && drawerOpen ? 'true' : 'false'}
      data-details={detailsOpen ? 'open' : 'closed'}
    >
      <a className="web-skip" href="#web-main">
        跳到会话内容
      </a>

      <div className="web-frame">
        <WebSidebar
          payload={payload}
          collapsed={!drawerMode && sidebarCollapsed}
          drawer={drawerMode}
          inert={drawerMode && !drawerOpen}
          detailsOpen={detailsOpen}
          theme={theme}
          activeTurn={activeTurn}
          outline={outline}
          onToggleSidebar={toggleSidebar}
          onToggleDetails={toggleDetails}
          onCycleTheme={onCycleTheme}
          onSelectMessage={handleOutlineSelect}
        />

        {drawerMode && drawerOpen && (
          <button
            type="button"
            className="web-scrim web-sidebar-scrim"
            aria-label="关闭导航"
            onClick={() => setDrawerOpen(false)}
          />
        )}

        <main className="web-main" id="web-main" tabIndex={-1}>
          <WebHeader
            title={payload.title}
            status={payload.status}
            executionLocation={payload.executionLocation}
            sidebarCollapsed={sidebarCollapsed}
            drawerMode={drawerMode}
            drawerOpen={drawerOpen}
            detailsOpen={detailsOpen}
            theme={theme}
            onToggleSidebar={toggleSidebar}
            onToggleDetails={toggleDetails}
            onCycleTheme={onCycleTheme}
          />
          <WebTimeline
            payload={payload}
            turns={turns}
            selectedIndex={selectedIndex}
            expandedTools={expandedTools}
            atBottom={atBottom}
            scrollRef={scrollRef}
            onScroll={handleScroll}
            onSelectMessage={handleMessageSelect}
            onToggleTool={toggleTool}
            onScrollToBottom={handleScrollToBottom}
          />
          <footer className="web-dock">
            <div className="web-dock-card">
              <span className="web-dock-lock">
                <IconLock size={15} />
              </span>
              <div className="web-dock-copy">
                <strong>只读分享</strong>
                <span>不接受输入，也不执行任何操作</span>
              </div>
              <div className="web-dock-meta">
                <span>{payload.executionLocation || '本机 · 只读'}</span>
                <span>最后序号 {payload.lastSeq}</span>
              </div>
            </div>
          </footer>
        </main>

        {detailsOpen && (
          <>
            <button
              type="button"
              className="web-scrim web-details-scrim"
              aria-label="关闭详情面板"
              onClick={closeDetails}
            />
            <WebDetails
              payload={payload}
              counts={counts}
              selectedIndex={selectedIndex}
              selectedMessage={selectedMessage}
              token={token}
              onSelect={setSelectedIndex}
              onClose={closeDetails}
            />
          </>
        )}
      </div>
    </div>
  )
}

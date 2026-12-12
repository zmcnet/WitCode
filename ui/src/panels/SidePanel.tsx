import { useEffect, useId, useState, type KeyboardEvent, type ReactNode } from 'react'
import type { SidePanelProps as ContractSidePanelProps } from '../app-shell/types'
import { ApprovalsPanel } from './ApprovalsPanel'
import { ActivityPanel } from './ActivityPanel'
import { SessionPanel } from './SessionPanel'
import { PartnerPanel } from '../partner/PartnerPanel'
import { createPartnerApi, type PartnerApi } from '../partner/api'
import { MemoryPanel } from '../memory/MemoryPanel'
import { createMemoryApi, type MemoryApi } from '../memory/api'
import { PluginPanel } from '../plugins/PluginPanel'
import { createPluginApi, type PluginApi } from '../plugins/api'
import { RuntimePanel } from '../runtime/RuntimePanel'
import { createRuntimeApi, type RuntimeApi } from '../runtime/api'
import './panels.css'

export interface SidePanelProps extends ContractSidePanelProps {
  /**
   * Additive optional field: the frozen contract omits last_seq, but the shell
   * has it in the projection state and can pass it without changing C's API.
   */
  lastSeq?: number | undefined
  /**
   * P14 tabs only need the existing sessionId; these injections let tests and
   * the shell swap the host adapter without touching the frozen props.
   */
  partnerApi?: PartnerApi
  memoryApi?: MemoryApi
  pluginApi?: PluginApi
  runtimeApi?: RuntimeApi
}

type PanelTab =
  | 'approvals'
  | 'activity'
  | 'partner'
  | 'memory'
  | 'session'
  | 'plugins'
  | 'runtime'

/* Inline 16px glyphs keep the tab strip dependency-free (no icon package). */
function Icon({ children }: { children: ReactNode }) {
  return (
    <svg
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {children}
    </svg>
  )
}

const TAB_ICONS: Record<PanelTab, ReactNode> = {
  approvals: (
    <Icon>
      <path d="M12 3l7 3v5c0 4.4-3 8.3-7 10-4-1.7-7-5.6-7-10V6l7-3z" />
      <path d="M9 12l2 2 4-4" />
    </Icon>
  ),
  activity: (
    <Icon>
      <path d="M3 12h4l2.5-6 4 12 2.5-6H21" />
    </Icon>
  ),
  partner: (
    <Icon>
      <circle cx="9" cy="8" r="3" />
      <path d="M3.5 19c.7-3 2.9-4.5 5.5-4.5S13.8 16 14.5 19" />
      <circle cx="17.5" cy="9.5" r="2.5" />
      <path d="M15.8 14.6c2.5-.3 4.3 1.2 4.7 3.4" />
    </Icon>
  ),
  memory: (
    <Icon>
      <path d="M9 4.5a3 3 0 00-3 3v.4A3 3 0 004.5 11a3 3 0 001 2.2A3 3 0 006 18a3 3 0 003 2 3 3 0 003-3V6a2.5 2.5 0 00-3-1.5z" />
      <path d="M15 4.5a3 3 0 013 3v.4A3 3 0 0119.5 11a3 3 0 01-1 2.2A3 3 0 0118 18a3 3 0 01-3 2" />
    </Icon>
  ),
  session: (
    <Icon>
      <rect x="3.5" y="5" width="17" height="14" rx="3" />
      <path d="M7.5 9.5h9M7.5 13h5.5" />
    </Icon>
  ),
  plugins: (
    <Icon>
      <path d="M10 4.5a2 2 0 013.9-.6c.2.6.3 1.3.3 2.1H18a1.5 1.5 0 011.5 1.5v3.8c.8 0 1.5.1 2.1.3a2 2 0 01-.6 3.9c-.5.1-1 .1-1.5.1V18a1.5 1.5 0 01-1.5 1.5h-3.8c0 .8-.1 1.5-.3 2.1a2 2 0 01-3.9-.6c-.1-.5-.1-1-.1-1.5H6A1.5 1.5 0 014.5 18v-3.8c-.8 0-1.5-.1-2.1-.3a2 2 0 01.6-3.9c.5-.1 1-.1 1.5-.1V6A1.5 1.5 0 016 4.5h4z" />
    </Icon>
  ),
  runtime: (
    <Icon>
      <rect x="3.5" y="4.5" width="17" height="15" rx="2.5" />
      <path d="M7 9l3 3-3 3M12.5 15H17" />
    </Icon>
  ),
}

const TABS: ReadonlyArray<{ id: PanelTab; label: string }> = [
  { id: 'approvals', label: '审批' },
  { id: 'activity', label: '活动' },
  { id: 'partner', label: '伙伴' },
  { id: 'memory', label: '记忆' },
  { id: 'session', label: '会话' },
  { id: 'plugins', label: '插件' },
  { id: 'runtime', label: '运行时' },
]

const EXIT_DURATION_MS = 160

/**
 * Right-hand details panel with seven tabs (approvals/activity/partner/memory/
 * session/plugins/runtime). The component keeps its own tab selection while mounted;
 * when `open` is false the surface plays a short slide-out and then unmounts so
 * the shell can reflow the chat without a hidden 360px column.
 */
export function SidePanel({
  open,
  sessionId,
  workspace,
  status,
  rev,
  gen,
  createdAt,
  lastSeq,
  usage,
  messages,
  approvals,
  recovery,
  onApproval,
  onResync,
  partnerApi,
  memoryApi,
  pluginApi,
  runtimeApi,
}: SidePanelProps) {
  const baseId = useId()
  const [tab, setTab] = useState<PanelTab>('approvals')
  const [present, setPresent] = useState(open)
  const closing = !open && present
  const [defaultPartnerApi] = useState(createPartnerApi)
  const [defaultMemoryApi] = useState(createMemoryApi)
  const [defaultPluginApi] = useState(createPluginApi)
  const [defaultRuntimeApi] = useState(createRuntimeApi)
  const partner = partnerApi ?? defaultPartnerApi
  const memory = memoryApi ?? defaultMemoryApi
  const plugins = pluginApi ?? defaultPluginApi
  const runtime = runtimeApi ?? defaultRuntimeApi

  useEffect(() => {
    if (open) {
      // Latch the surface as "has been open" outside the effect body so the
      // next close can animate before unmounting.
      if (present) return
      const timer = window.setTimeout(() => setPresent(true), 0)
      return () => window.clearTimeout(timer)
    }
    if (!present) return
    const timer = window.setTimeout(() => setPresent(false), EXIT_DURATION_MS)
    return () => window.clearTimeout(timer)
  }, [open, present])

  if (!open && !present) return null

  const focusTab = (next: PanelTab) => {
    setTab(next)
    document.getElementById(`${baseId}-tab-${next}`)?.focus()
  }

  const handleTabKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => {
    let nextIndex: number | null = null
    if (event.key === 'ArrowRight') nextIndex = (index + 1) % TABS.length
    else if (event.key === 'ArrowLeft') nextIndex = (index - 1 + TABS.length) % TABS.length
    else if (event.key === 'Home') nextIndex = 0
    else if (event.key === 'End') nextIndex = TABS.length - 1
    if (nextIndex === null) return
    event.preventDefault()
    const next = TABS[nextIndex]
    if (next) focusTab(next.id)
  }

  const pending = approvals.length

  return (
    <aside
      className={`side-panel ${closing ? 'side-panel-closing' : ''}`}
      aria-label="详情面板"
      aria-hidden={!open || undefined}
      data-state={open ? 'open' : 'closed'}
      inert={!open || undefined}
    >
      <div className="panel-tabs" role="tablist" aria-label="详情">
        {TABS.map((item, index) => {
          const selected = tab === item.id
          return (
            <button
              key={item.id}
              id={`${baseId}-tab-${item.id}`}
              type="button"
              role="tab"
              className={`panel-tab ${selected ? 'panel-tab-active' : ''}`}
              aria-selected={selected}
              aria-controls={`${baseId}-panel-${item.id}`}
              tabIndex={selected ? 0 : -1}
              data-tab={item.id}
              title={item.label}
              onClick={() => setTab(item.id)}
              onKeyDown={(event) => handleTabKeyDown(event, index)}
            >
              <span className="panel-tab-icon" aria-hidden="true">
                {TAB_ICONS[item.id]}
              </span>
              <span className="panel-tab-label">{item.label}</span>
              {item.id === 'approvals' && pending > 0 && (
                <span className="panel-tab-badge" aria-label={`${pending} 条待审批`}>
                  {pending}
                </span>
              )}
            </button>
          )
        })}
      </div>

      <div
        id={`${baseId}-panel-${tab}`}
        className="panel-body"
        role="tabpanel"
        aria-labelledby={`${baseId}-tab-${tab}`}
        tabIndex={0}
      >
        <div key={tab} className="panel-view" data-panel-view={tab}>
          {tab === 'approvals' && (
            <ApprovalsPanel approvals={approvals} onApproval={onApproval} />
          )}
          {tab === 'activity' && (
            <ActivityPanel messages={messages} running={status === 'running'} />
          )}
          {tab === 'partner' && (
            <PartnerPanel
              key={sessionId ?? 'no-session'}
              sessionId={sessionId}
              api={partner}
            />
          )}
          {tab === 'memory' && (
            <MemoryPanel
              key={sessionId ?? 'no-session'}
              sessionId={sessionId}
              api={memory}
            />
          )}
          {tab === 'session' && (
            <SessionPanel
              sessionId={sessionId}
              workspace={workspace}
              status={status}
              rev={rev}
              gen={gen}
              createdAt={createdAt}
              lastSeq={lastSeq}
              usage={usage}
              recovery={recovery}
              onResync={onResync}
            />
          )}
          {tab === 'plugins' && <PluginPanel api={plugins} />}
          {tab === 'runtime' && (
            <RuntimePanel workspace={workspace} api={runtime} />
          )}
        </div>
      </div>
    </aside>
  )
}

import { useEffect, useId, useState, type KeyboardEvent } from 'react'
import {
  Activity,
  Brain,
  Info,
  Puzzle,
  ShieldCheck,
  Terminal,
  Users,
  type LucideIcon,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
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

const TABS: ReadonlyArray<{
  id: PanelTab
  label: string
  icon: LucideIcon
}> = [
  { id: 'approvals', label: '审批', icon: ShieldCheck },
  { id: 'activity', label: '活动', icon: Activity },
  { id: 'partner', label: '伙伴', icon: Users },
  { id: 'memory', label: '记忆', icon: Brain },
  { id: 'session', label: '会话', icon: Info },
  { id: 'plugins', label: '插件', icon: Puzzle },
  { id: 'runtime', label: '运行时', icon: Terminal },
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
      className={cn(
        'side-panel relative flex h-full min-h-0 w-full flex-none flex-col overflow-hidden border-l border-border/50 bg-background text-foreground',
        closing && 'side-panel-closing',
      )}
      aria-label="详情面板"
      aria-hidden={!open || undefined}
      data-state={open ? 'open' : 'closed'}
      inert={!open || undefined}
    >
      <div
        className="panel-tabs scrollbar-hide flex h-[54px] flex-none items-stretch gap-0.5 overflow-x-auto overflow-y-hidden border-b border-border/50 bg-transparent px-1.5 py-1"
        role="tablist"
        aria-label="详情"
      >
        {TABS.map((item, index) => {
          const selected = tab === item.id
          const Icon = item.icon
          return (
            <button
              key={item.id}
              id={`${baseId}-tab-${item.id}`}
              type="button"
              role="tab"
              className={cn(
                'panel-tab group relative flex h-full min-w-0 flex-1 flex-col items-center justify-center gap-0.5 rounded-lg border border-transparent px-0.5 py-0 text-ui-xs leading-none font-medium whitespace-nowrap text-foreground-subtle transition-colors outline-none select-none hover:bg-hover hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50',
                selected &&
                  'panel-tab-active bg-selected text-foreground shadow-[0_1px_2px_-1px_color-mix(in_oklab,var(--color-foreground)_10%,transparent)]',
              )}
              aria-selected={selected}
              aria-controls={`${baseId}-panel-${item.id}`}
              tabIndex={selected ? 0 : -1}
              data-tab={item.id}
              data-state={selected ? 'active' : 'inactive'}
              data-active={selected ? '' : undefined}
              title={item.label}
              onClick={() => setTab(item.id)}
              onKeyDown={(event) => handleTabKeyDown(event, index)}
            >
              <span
                className="panel-tab-icon flex flex-none items-center justify-center"
                aria-hidden="true"
              >
                <Icon className="size-3.5" />
              </span>
              <span className="panel-tab-label leading-none whitespace-nowrap">{item.label}</span>
              {item.id === 'approvals' && pending > 0 && (
                <span
                  className="panel-tab-badge absolute -top-0.5 -right-0.5 inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-warning px-1 text-ui-2xs leading-none font-semibold text-warning-foreground"
                  aria-label={`${pending} 条待审批`}
                >
                  {pending}
                </span>
              )}
            </button>
          )
        })}
      </div>

      <div
        id={`${baseId}-panel-${tab}`}
        className="panel-body min-h-0 flex-1 overflow-y-auto overscroll-contain p-3 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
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

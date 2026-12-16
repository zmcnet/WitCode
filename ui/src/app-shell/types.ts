/**
 * Frozen H2 shell contract (decision 0015 §4).
 *
 * C imports these types read-only. Field names, optionality and value domains
 * are part of the UI contract: change them only after updating the decision
 * record and telling the other agents.
 */
import type { ApprovalRequestItem } from '../approval/request'
import type { ApprovalDecisionIntent } from '../lib/approvalIntent'
import type {
  ProjectedMessage,
  RecoveryNotice,
  SessionStatus,
} from '../lib/projection'
import type { StreamingTail } from '../lib/stream'

/** One row in the session sidebar; mirrors the host `session_list` payload. */
export interface SessionSummary {
  id: string
  title: string
  workspace: string
  createdAt: string
  updatedAt: string
  status: 'active' | 'closed' | string
  lastSeq: number
  running: boolean
}

/** Aggregate token/cost counters for one session. */
export interface SessionUsage {
  inputTokens: number
  cachedInputTokens: number
  cacheWriteInputTokens: number
  outputTokens: number
  costUsd: number
  currency: string
  turns: number
  steps: number
}

export type ThemeChoice = 'system' | 'dark' | 'light'

/** Transport health shown in the status bar. */
export type SyncState = 'connecting' | 'connected' | 'resyncing' | 'error'

/** Frameless-window actions exposed by the single-row TopBar. */
export type WindowAction = 'minimize' | 'toggle-maximize' | 'close'

export interface SidebarProps {
  sessions: SessionSummary[]
  activeId: string | null
  loading: boolean
  onSelect: (id: string) => void
  onCreate: () => void
  onOpenSettings: () => void
  inboxCount: number
  collapsed: boolean
  theme: ThemeChoice
  onCycleTheme: () => void
  providerLabel: string
  modelLabel: string
}

/**
 * Single-row workbench header. It replaces the old WindowChrome row: the bar
 * is the frameless-window drag region, double-clicking it toggles maximize,
 * and the window buttons render on the right only in a Tauri webview.
 */
export interface TopBarProps {
  title: string
  status: 'idle' | 'running' | 'closed'
  rev: number | null
  gen: number | null
  running: boolean
  panelOpen: boolean
  onTogglePanel: () => void
  onOpenSettings: () => void
  onToggleSidebar: () => void
  /** Optional so tests/embedders can omit the rail state; drives aria-pressed. */
  sidebarCollapsed?: boolean
  /** Active session workspace shown as a breadcrumb before the title. */
  workspace?: string | null
  /** History navigation is disabled until the shell owns a conversation stack. */
  canGoBack?: boolean
  canGoForward?: boolean
  onBack?: () => void
  onForward?: () => void
  /** Renders the min/max/close buttons; defaults to `hasTauriRuntime()`. */
  showWindowControls?: boolean
  /** Injected window action handler (tests); default calls the Tauri API. */
  onWindowAction?: (action: WindowAction) => void
}

export interface StatusBarProps {
  status: 'idle' | 'running' | 'closed'
  rev: number | null
  gen: number | null
  sessionId: string | null
  providerLabel: string
  modelLabel: string
  usage: SessionUsage | null
  lastSeq: number | null
  /** Extension over the minimal contract so the bar can show sync health. */
  connection?: SyncState
  mode?: 'tauri' | 'mock'
}

/** Props C's `ChatView` must accept (decision 0015 §4). */
export interface ChatViewProps {
  sessionId: string
  messages: ProjectedMessage[]
  status: 'idle' | 'running' | 'closed'
  running: boolean
  approvals: ApprovalRequestItem[]
  composerMeta: {
    providerLabel: string
    modelLabel: string
    approvalLabel: string
  }
  canSend: boolean
  onSend: (text: string) => void
  onCancel: () => void
  onApproval: (intent: ApprovalDecisionIntent) => void
  /** Display-only stream tail (decision 0022); null when nothing streams. */
  streaming: StreamingTail | null
}

/** Props C's `SidePanel` must accept (decision 0015 §4). */
export interface SidePanelProps {
  open: boolean
  sessionId: string | null
  workspace: string | null
  status: SessionStatus
  rev: number | null
  gen: number | null
  createdAt: string | null
  usage: SessionUsage | null
  messages: ProjectedMessage[]
  approvals: ApprovalRequestItem[]
  recovery: RecoveryNotice | null
  onApproval: (intent: ApprovalDecisionIntent) => void
  onResync: () => void
}

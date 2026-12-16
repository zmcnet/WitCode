import { useCallback, useEffect, useRef, useState } from 'react'
import { RotateCcw, TriangleAlert } from 'lucide-react'
import { AppShell } from './app-shell/AppShell'
import { Button } from './components/ui/button'
import { cn } from './components/lib/utils'
import { Sidebar } from './app-shell/Sidebar'
import { StatusBar } from './app-shell/StatusBar'
import { TopBar } from './app-shell/TopBar'
import { useShellLayout } from './app-shell/shellLayout'
import { ChatView } from './chat/ChatView'
import { SidePanel } from './panels/SidePanel'
import { SettingsPanel } from './settings/SettingsPanel'
import { createSettingsApi } from './settings/api'
import type { SettingsView } from './settings/types'
import { answerApproval, listenApprovalRequests } from './lib/hostCommands'
import { useSessionManager } from './lib/sessionManager'
import { useTheme } from './lib/theme'
import { formatError } from './lib/transport'
import type { ApprovalDecisionIntent } from './lib/approvalIntent'
import {
  normalizeApprovalRequest,
  type ApprovalRequestItem,
} from './approval'

const RESYNC_REASON_LABELS: Record<string, string> = {
  gen_mismatch: '投影世代不匹配',
  rev_gap: 'delta 缺口（可能丢失消息）',
  patch_invalid: '增量 patch 无法应用',
  decode_error: '收到无法解析的投影消息',
  delta_without_snapshot: '缺少基线快照',
  server_request: '服务端要求重新同步',
  mock_resync: 'Mock 手动重同步',
}

const APPROVAL_LABEL = '写入/命令需审批'

function reasonLabel(reason: string | null): string {
  if (!reason) return '未知原因'
  return RESYNC_REASON_LABELS[reason] ?? reason
}

/**
 * H2 desktop workbench: window chrome + session sidebar + chat + details.
 *
 * Session state, transport and usage counters live in `useSessionManager`;
 * this component only wires UI state (theme, layout, approvals, settings) and
 * forwards intents. It never mutates projected session data.
 */
export default function App() {
  const manager = useSessionManager()
  const {
    activeId,
    sessions,
    sessionsLoading,
    sessionsError,
    view,
    connection,
    error,
    usage,
    switching,
    canSend,
    streaming,
    mode,
    selectSession,
    createSession,
    refreshSessions,
    refreshUsage,
    sendMessage,
    cancelRun,
    resync,
    start,
    clearError,
  } = manager

  const {
    theme,
    cycle: cycleTheme,
    refresh: refreshTheme,
  } = useTheme()
  const [settingsOpen, setSettingsOpen] = useState(false)
  const {
    sidebarCollapsed,
    panelOpen,
    toggleSidebar,
    togglePanel,
    setSidebarCollapsed,
    setPanelOpen,
  } = useShellLayout({ escapeEnabled: !settingsOpen })

  const [providerLabel, setProviderLabel] = useState('未配置 Provider')
  const [modelLabel, setModelLabel] = useState('—')
  const [approvals, setApprovals] = useState<ApprovalRequestItem[]>([])
  const [approvalError, setApprovalError] = useState<string | null>(null)

  const [settingsApi] = useState(() => createSettingsApi())
  const activeIdRef = useRef<string | null>(activeId)

  useEffect(() => {
    activeIdRef.current = activeId
  }, [activeId])

  const applyProviderView = useCallback((current: SettingsView) => {
    const activeProviderId = current.settings.active_provider
    const provider =
      activeProviderId === null
        ? null
        : current.settings.providers.find(
            (candidate) => candidate.id === activeProviderId,
          ) ?? null
    if (provider === null) {
      setProviderLabel('未配置 Provider')
      setModelLabel('—')
      return
    }
    setProviderLabel(provider.display_name.trim() || provider.id)
    setModelLabel(provider.model.trim() || '未指定模型')
  }, [])

  const refreshProviderLabels = useCallback(async () => {
    try {
      applyProviderView(await settingsApi.get())
    } catch {
      setProviderLabel('设置不可用')
      setModelLabel('—')
    }
  }, [applyProviderView, settingsApi])

  // Initial labels; the settings overlay refreshes them after a save/close.
  useEffect(() => {
    let cancelled = false
    void settingsApi
      .get()
      .then((current) => {
        if (!cancelled) applyProviderView(current)
      })
      .catch(() => {
        if (cancelled) return
        setProviderLabel('设置不可用')
        setModelLabel('—')
      })
    return () => {
      cancelled = true
    }
  }, [applyProviderView, settingsApi])

  // H1 approvals arrive on their own event channel. Keep only the active
  // session's requests; a malformed payload is surfaced and dropped (fail
  // closed: no card, no answer path).
  useEffect(() => {
    if (mode !== 'tauri') return
    let disposed = false
    let detach: (() => void) | null = null

    void listenApprovalRequests((payload) => {
      const item = normalizeApprovalRequest(payload)
      if (item === null) {
        setApprovalError('收到无法解析的审批请求，已忽略（fail-closed）。')
        return
      }
      const current = activeIdRef.current
      if (item.sessionId !== null && current !== null && item.sessionId !== current) {
        return
      }
      setApprovalError(null)
      setApprovals((list) =>
        list.some(
          (existing) =>
            existing.model.correlationId === item.model.correlationId,
        )
          ? list
          : [...list, item],
      )
    })
      .then((unlisten) => {
        if (disposed) unlisten()
        else detach = unlisten
      })
      .catch((err: unknown) => {
        if (!disposed) {
          setApprovalError(`审批事件订阅失败：${formatError(err)}`)
        }
      })

    return () => {
      disposed = true
      detach?.()
    }
  }, [mode])

  const handleApprovalIntent = useCallback(
    (intent: ApprovalDecisionIntent) => {
      void (async () => {
        try {
          await answerApproval(intent)
          setApprovals((list) =>
            list.filter(
              (item) => item.model.correlationId !== intent.correlationId,
            ),
          )
          void refreshUsage()
        } catch (err) {
          setApprovalError(`审批提交失败：${formatError(err)}`)
        }
      })()
    },
    [refreshUsage],
  )

  const handleSend = useCallback(
    (text: string) => {
      void sendMessage(text).catch(() => {
        // The manager already put the failure in the shell error banner.
      })
    },
    [sendMessage],
  )

  const handleCancel = useCallback(() => {
    // The host cancels pending approval waits with the turn.
    setApprovals([])
    void cancelRun()
  }, [cancelRun])

  const handleCreate = useCallback(() => {
    // Approval cards are scoped to one session; drop them on a session change.
    setApprovals([])
    void createSession()
  }, [createSession])

  const handleSelect = useCallback(
    (id: string) => {
      setApprovals([])
      void selectSession(id)
    },
    [selectSession],
  )

  const handleRetry = useCallback(() => {
    void start()
  }, [start])

  const handleCloseSettings = useCallback(() => {
    setSettingsOpen(false)
    void refreshProviderLabels()
    refreshTheme()
  }, [refreshProviderLabels, refreshTheme])

  const handleSettingsSaved = useCallback(() => {
    void refreshProviderLabels()
  }, [refreshProviderLabels])

  const activeSession =
    activeId === null
      ? null
      : sessions.find((session) => session.id === activeId) ?? null
  const activeTitle = activeSession?.title ?? '新会话'
  const sessionStatus = view.state?.status ?? 'idle'
  const lastSeq = view.state?.last_seq
  const resyncing = view.status === 'resync_required'

  const placeholderTitle = switching
    ? '正在打开会话…'
    : connection === 'error'
      ? '无法打开会话'
      : sessionsLoading
        ? '正在加载会话…'
        : '准备会话…'
  const placeholderDetail = switching
    ? '正在向宿主请求快照并订阅投影。'
    : connection === 'error'
      ? (error ?? sessionsError ?? '宿主未返回有效投影。')
      : '会话状态完全来自宿主投影。'

  return (
    <>
      <AppShell
        sidebar={
          <Sidebar
            sessions={sessions}
            activeId={activeId}
            loading={sessionsLoading}
            onSelect={handleSelect}
            onCreate={handleCreate}
            onOpenSettings={() => setSettingsOpen(true)}
            inboxCount={approvals.length}
            collapsed={sidebarCollapsed}
            theme={theme}
            onCycleTheme={cycleTheme}
            providerLabel={providerLabel}
            modelLabel={modelLabel}
          />
        }
        topBar={
          <TopBar
            title={activeTitle}
            status={sessionStatus}
            rev={view.rev}
            gen={view.gen}
            running={sessionStatus === 'running'}
            panelOpen={panelOpen}
            onTogglePanel={togglePanel}
            onOpenSettings={() => setSettingsOpen(true)}
            onToggleSidebar={toggleSidebar}
            sidebarCollapsed={sidebarCollapsed}
            workspace={activeSession?.workspace ?? null}
          />
        }
        statusBar={
          <StatusBar
            status={sessionStatus}
            rev={view.rev}
            gen={view.gen}
            sessionId={activeId}
            providerLabel={providerLabel}
            modelLabel={modelLabel}
            usage={usage}
            lastSeq={lastSeq ?? null}
            connection={connection}
            mode={mode}
          />
        }
        panel={
          <SidePanel
            open={panelOpen}
            sessionId={activeId}
            workspace={activeSession?.workspace ?? null}
            status={sessionStatus}
            rev={view.rev}
            gen={view.gen}
            createdAt={activeSession?.createdAt ?? null}
            usage={usage}
            messages={view.state?.messages ?? []}
            approvals={approvals}
            recovery={view.state?.recovery ?? null}
            onApproval={handleApprovalIntent}
            onResync={() => void resync()}
            {...(lastSeq !== undefined ? { lastSeq } : {})}
          />
        }
        sidebarCollapsed={sidebarCollapsed}
        panelOpen={panelOpen}
        onDismissSidebar={() => setSidebarCollapsed(true)}
        onDismissPanel={() => setPanelOpen(false)}
      >
        <div className="chat-column flex min-h-0 flex-1 flex-col">
          {sessionsError !== null && (
            <div
              className="shell-banner shell-banner-error mx-3 mt-2 flex shrink-0 items-center gap-2 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-1.5 text-ui-sm text-destructive"
              role="alert"
            >
              <TriangleAlert className="size-3.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 flex-1 break-words">{sessionsError}</span>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="shrink-0 text-destructive hover:bg-destructive/10 hover:text-destructive"
                onClick={() => void refreshSessions()}
              >
                重试
              </Button>
            </div>
          )}

          {error !== null && (
            <div
              className="shell-banner shell-banner-error mx-3 mt-2 flex shrink-0 items-center gap-2 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-1.5 text-ui-sm text-destructive"
              role="alert"
            >
              <TriangleAlert className="size-3.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 flex-1 break-words">{error}</span>
              {connection === 'error' ? (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="shrink-0 text-destructive hover:bg-destructive/10 hover:text-destructive"
                  onClick={handleRetry}
                >
                  重试
                </Button>
              ) : (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="shrink-0 text-destructive hover:bg-destructive/10 hover:text-destructive"
                  onClick={clearError}
                >
                  关闭
                </Button>
              )}
            </div>
          )}

          {approvalError !== null && (
            <div
              className="shell-banner shell-banner-error mx-3 mt-2 flex shrink-0 items-center gap-2 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-1.5 text-ui-sm text-destructive"
              role="alert"
            >
              <TriangleAlert className="size-3.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 flex-1 break-words">{approvalError}</span>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="shrink-0 text-destructive hover:bg-destructive/10 hover:text-destructive"
                onClick={() => setApprovalError(null)}
              >
                关闭
              </Button>
            </div>
          )}

          {resyncing && (
            <div
              className="shell-banner shell-banner-warn mx-3 mt-2 flex shrink-0 items-center gap-2 rounded-lg border border-warning/30 bg-warning/10 px-3 py-1.5 text-ui-sm text-warning"
              role="alert"
            >
              <TriangleAlert className="size-3.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 flex-1 break-words">
                投影已中断：{reasonLabel(view.resyncReason)}。本地缓存已清空，未做事件重放。
              </span>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="shrink-0 text-warning hover:bg-warning/10 hover:text-warning"
                onClick={() => void resync()}
                disabled={connection === 'resyncing'}
              >
                重新同步
              </Button>
            </div>
          )}

          {activeId !== null && view.state !== null ? (
            <ChatView
              sessionId={activeId}
              messages={view.state.messages}
              status={sessionStatus}
              running={sessionStatus === 'running'}
              approvals={approvals}
              composerMeta={{
                providerLabel,
                modelLabel,
                approvalLabel: APPROVAL_LABEL,
              }}
              canSend={canSend}
              onSend={handleSend}
              onCancel={handleCancel}
              onApproval={handleApprovalIntent}
              streaming={streaming}
            />
          ) : (
            <div
              className="session-placeholder flex min-h-0 flex-1 flex-col items-center justify-center gap-2 px-6 py-10 text-center text-ui-sm text-foreground-subtle"
              role="status"
            >
              <span
                className="session-placeholder-mark mb-2 flex size-12 shrink-0 items-center justify-center rounded-2xl bg-foreground text-background shadow-md"
                aria-hidden="true"
              >
                <span className="text-ui-xl font-bold leading-none">W</span>
              </span>
              <strong
                className={cn(
                  'max-w-md text-ui-lg font-semibold',
                  connection === 'error'
                    ? 'session-placeholder-error text-destructive'
                    : 'text-foreground',
                )}
              >
                {placeholderTitle}
              </strong>
              <span className="max-w-md break-words text-ui-sm text-foreground-subtle">
                {placeholderDetail}
              </span>
              {(connection === 'error' || (sessionsError !== null && sessions.length === 0)) && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="mt-2 gap-1.5"
                  onClick={handleRetry}
                >
                  <RotateCcw className="size-3.5" aria-hidden="true" />
                  重试
                </Button>
              )}
            </div>
          )}
        </div>
      </AppShell>

      <SettingsPanel
        open={settingsOpen}
        onClose={handleCloseSettings}
        onSaved={handleSettingsSaved}
      />
    </>
  )
}

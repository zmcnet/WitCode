import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type FormEvent,
} from 'react'
import {
  Cpu,
  LockKeyhole,
  Pin,
  PinOff,
  Play,
  RefreshCw,
  RotateCcw,
  Square,
  Terminal,
  X,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import { Input } from '../components/ui/input'
import {
  chipBaseClass,
  errorAlertClass,
  fieldLabelClass,
  ghostActionClass,
  hintClass,
  infoChipClass,
  neutralChipClass,
  noticeAlertClass,
  successChipClass,
  warningChipClass,
} from '../panels/fieldStyles'
import {
  RUNTIME_SEND_LABELS,
  RUNTIME_SOURCE_LABELS,
  RUNTIME_STATUS_LABELS,
  mergeTranscriptLines,
  type RuntimeDescriptorEntry,
  type RuntimeLaunchResult,
  type RuntimeSendResult,
  type RuntimeSessionView,
  type RuntimeStateSource,
  type RuntimeStateView,
  type RuntimeStatus,
  type RuntimeTranscriptLine,
} from './types'
import {
  runtimeErrorMessage,
  type RuntimeApi,
} from './api'
import './runtime.css'

export interface RuntimePanelProps {
  /** Launch cwd source; null still launches and lets the host resolve cwd. */
  workspace: string | null
  api: RuntimeApi
  /** Auto pull interval for output/state; 0 disables polling (tests). */
  pollIntervalMs?: number
}

type PaneAction = 'pin' | 'resume' | 'close' | null

interface RuntimePane {
  paneId: string
  runtimeId: string | null
  descriptorId: string | null
  displayName: string
  status: RuntimeStatus
  source: RuntimeStateSource | null
  ruleId: string | null
  fallback: boolean
  explain: string
  pinned: boolean
  running: boolean
  resumeAvailable: boolean
  resumeUnavailable: boolean
  resumeReason: string | null
  transcript: RuntimeTranscriptLine[]
  sinceSeq: number
  outputTruncated: boolean
  outputLoading: boolean
  outputError: string | null
  stateError: string | null
  actionError: string | null
  actionBusy: PaneAction
  sendText: string
  sending: boolean
  sendResult: RuntimeSendResult | null
}

const STATUS_TONE: Record<RuntimeStatus, string> = {
  idle: successChipClass,
  working: infoChipClass,
  blocked: warningChipClass,
  unknown: neutralChipClass,
}

const SOURCE_TONE: Record<RuntimeStateSource | 'none', string> = {
  hook: successChipClass,
  osc: infoChipClass,
  screen: neutralChipClass,
  process: neutralChipClass,
  none: neutralChipClass,
}

const SEND_TONE: Record<RuntimeSendResult['outcome'], string> = {
  approved: 'border-success/30 bg-success-surface text-success-surface-foreground',
  rejected: 'border-warning/40 bg-warning-surface text-warning-surface-foreground',
  error:
    'border-destructive/40 bg-destructive-surface text-destructive-surface-foreground',
  pending: 'border-border bg-surface text-foreground-subtle',
}

function emptyPane(
  paneId: string,
  runtimeId: string | null,
  descriptorId: string | null,
  displayName: string,
): RuntimePane {
  return {
    paneId,
    runtimeId,
    descriptorId,
    displayName,
    status: 'unknown',
    source: null,
    ruleId: null,
    fallback: false,
    explain: '尚未读取状态。',
    pinned: false,
    running: runtimeId !== null,
    resumeAvailable: false,
    resumeUnavailable: false,
    resumeReason: null,
    transcript: [],
    sinceSeq: 0,
    outputTruncated: false,
    outputLoading: false,
    outputError: null,
    stateError: null,
    actionError: null,
    actionBusy: null,
    sendText: '',
    sending: false,
    sendResult: null,
  }
}

function paneFromSession(session: RuntimeSessionView): RuntimePane {
  return {
    ...emptyPane(
      session.paneId,
      session.runtimeId,
      session.descriptorId,
      session.displayName ?? session.descriptorId ?? session.paneId,
    ),
    status: session.status,
    source: session.source,
    ruleId: session.ruleId,
    fallback: session.fallback,
    explain: session.explain,
    pinned: session.pinned,
    running: session.running,
    resumeAvailable: session.resumeAvailable,
    resumeUnavailable: session.resumeUnavailable,
    resumeReason: session.resumeReason,
  }
}

function paneFromLaunch(
  result: RuntimeLaunchResult,
  descriptor: RuntimeDescriptorEntry,
): RuntimePane {
  return {
    ...emptyPane(
      result.paneId,
      result.runtimeId,
      descriptor.id,
      descriptor.displayName,
    ),
    running: true,
    explain: '已启动，正在读取状态…',
  }
}

function lastTranscriptSeq(
  lines: readonly RuntimeTranscriptLine[],
  fallback: number,
): number {
  return lines.reduce(
    (highest, line) => (line.seq > highest ? line.seq : highest),
    fallback,
  )
}

function applyRuntimeState(
  pane: RuntimePane,
  state: RuntimeStateView,
): RuntimePane {
  const next: RuntimePane = {
    ...pane,
    status: state.status,
    source: state.source,
    ruleId: state.ruleId,
    fallback: state.fallback,
    explain: state.explain,
    stateError: null,
  }
  if (state.running !== null) next.running = state.running
  if (state.exited === true) next.running = false
  if (state.pinned !== null) next.pinned = state.pinned
  if (state.resumeUnavailable !== null) {
    next.resumeUnavailable = state.resumeUnavailable
    if (state.resumeUnavailable) {
      next.running = false
      next.resumeAvailable = false
      next.resumeReason =
        next.resumeReason ??
        '宿主报告会话引用不可用（resume_unavailable）。'
    }
  }
  return next
}

/**
 * Runtime tab: descriptor detection, launch, read-only transcript, state
 * badge with explain, approval-gated send, pin/resume/close.
 *
 * External agents do not need a chat session or a model provider. The panel
 * never writes text on its own: every send is a user action and the host must
 * approve it before stdin is touched.
 */
export function RuntimePanel({
  workspace,
  api,
  pollIntervalMs = 3000,
}: RuntimePanelProps) {
  const baseId = useId()
  const panePrefix = baseId.replace(/[^a-zA-Z0-9_-]/g, '')
  const paneCounter = useRef(0)
  const transcriptRefs = useRef(new Map<string, HTMLDivElement>())
  const panesRef = useRef<RuntimePane[]>([])

  const [descriptors, setDescriptors] = useState<RuntimeDescriptorEntry[]>([])
  const [descriptorsLoading, setDescriptorsLoading] = useState(true)
  const [descriptorsError, setDescriptorsError] = useState<string | null>(null)
  const [descriptorsReload, setDescriptorsReload] = useState(0)

  const [panes, setPanes] = useState<RuntimePane[]>([])
  const [sessionsLoading, setSessionsLoading] = useState(true)
  const [sessionsError, setSessionsError] = useState<string | null>(null)
  const [sessionsReload, setSessionsReload] = useState(0)

  const [launchingId, setLaunchingId] = useState<string | null>(null)
  const [launchError, setLaunchError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [autoScroll, setAutoScroll] = useState(true)

  useEffect(() => {
    panesRef.current = panes
  }, [panes])

  const patchPane = useCallback((paneId: string, patch: Partial<RuntimePane>) => {
    setPanes((current) =>
      current.map((pane) =>
        pane.paneId === paneId ? { ...pane, ...patch } : pane,
      ),
    )
  }, [])

  const hydratePane = useCallback(
    async (paneId: string, runtimeId: string, sinceSeq = 0) => {
      patchPane(paneId, { outputLoading: true })
      const [stateResult, outputResult] = await Promise.allSettled([
        api.state(runtimeId),
        api.output(runtimeId, sinceSeq),
      ])
      setPanes((current) =>
        current.map((pane) => {
          if (pane.paneId !== paneId) return pane
          let next = pane
          if (stateResult.status === 'fulfilled') {
            next = applyRuntimeState(next, stateResult.value)
          } else {
            next = {
              ...next,
              stateError: runtimeErrorMessage(stateResult.reason),
            }
          }
          if (outputResult.status === 'fulfilled') {
            const page = outputResult.value
            const transcript = mergeTranscriptLines(next.transcript, page.lines)
            next = {
              ...next,
              transcript,
              sinceSeq: Math.max(
                next.sinceSeq,
                page.nextSeq,
                lastTranscriptSeq(transcript, next.sinceSeq),
              ),
              outputTruncated: page.truncated === true,
              outputLoading: false,
              outputError: null,
            }
          } else {
            next = {
              ...next,
              outputLoading: false,
              outputError: runtimeErrorMessage(outputResult.reason),
            }
          }
          return next
        }),
      )
    },
    [api, patchPane],
  )

  useEffect(() => {
    let cancelled = false
    void api
      .descriptors()
      .then((entries) => {
        if (!cancelled) setDescriptors(entries)
      })
      .catch((error: unknown) => {
        if (!cancelled) setDescriptorsError(runtimeErrorMessage(error))
      })
      .finally(() => {
        if (!cancelled) setDescriptorsLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [api, descriptorsReload])

  useEffect(() => {
    let cancelled = false
    void api
      .sessions()
      .then((sessions) => {
        if (cancelled) return
        const known = new Set(panesRef.current.map((pane) => pane.paneId))
        const additions = sessions.filter((session) => !known.has(session.paneId))
        if (additions.length === 0) return
        const restored = additions.map(paneFromSession)
        setPanes((current) => {
          const existing = new Set(current.map((pane) => pane.paneId))
          return [
            ...current,
            ...restored.filter((pane) => !existing.has(pane.paneId)),
          ]
        })
        for (const session of additions) {
          if (session.runtimeId !== null && session.running) {
            void hydratePane(session.paneId, session.runtimeId, 0)
          }
        }
      })
      .catch((error: unknown) => {
        if (!cancelled) setSessionsError(runtimeErrorMessage(error))
      })
      .finally(() => {
        if (!cancelled) setSessionsLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [api, sessionsReload, hydratePane])

  const refreshOutput = async (pane: RuntimePane) => {
    const runtimeId = pane.runtimeId
    if (runtimeId === null) return
    patchPane(pane.paneId, { outputLoading: true, outputError: null })
    try {
      const page = await api.output(runtimeId, pane.sinceSeq)
      setPanes((current) =>
        current.map((item) => {
          if (item.paneId !== pane.paneId) return item
          const transcript = mergeTranscriptLines(item.transcript, page.lines)
          return {
            ...item,
            transcript,
            sinceSeq: Math.max(
              item.sinceSeq,
              page.nextSeq,
              lastTranscriptSeq(transcript, item.sinceSeq),
            ),
            outputTruncated: page.truncated === true,
            outputLoading: false,
            outputError: null,
          }
        }),
      )
    } catch (error: unknown) {
      patchPane(pane.paneId, {
        outputLoading: false,
        outputError: runtimeErrorMessage(error),
      })
    }
  }

  const refreshState = async (pane: RuntimePane) => {
    const runtimeId = pane.runtimeId
    if (runtimeId === null) return
    try {
      const state = await api.state(runtimeId)
      setPanes((current) =>
        current.map((item) =>
          item.paneId === pane.paneId
            ? applyRuntimeState(item, state)
            : item,
        ),
      )
    } catch (error: unknown) {
      patchPane(pane.paneId, { stateError: runtimeErrorMessage(error) })
    }
  }

  const hasRunningPanes = panes.some(
    (pane) => pane.running && pane.runtimeId !== null,
  )

  useEffect(() => {
    if (pollIntervalMs <= 0 || !hasRunningPanes) return
    let cancelled = false
    const timer = window.setInterval(() => {
      for (const pane of panesRef.current) {
        if (!pane.running || pane.runtimeId === null) continue
        const runtimeId = pane.runtimeId
        void api
          .output(runtimeId, pane.sinceSeq)
          .then((page) => {
            if (cancelled) return
            setPanes((current) =>
              current.map((item) => {
                if (item.paneId !== pane.paneId) return item
                const transcript = mergeTranscriptLines(item.transcript, page.lines)
                return {
                  ...item,
                  transcript,
                  sinceSeq: Math.max(
                    item.sinceSeq,
                    page.nextSeq,
                    lastTranscriptSeq(transcript, item.sinceSeq),
                  ),
                  outputTruncated: page.truncated === true,
                  outputError: null,
                }
              }),
            )
          })
          .catch(() => {
            // Silent polling: the manual refresh button surfaces the error.
          })
        void api
          .state(runtimeId)
          .then((state) => {
            if (cancelled) return
            setPanes((current) =>
              current.map((item) =>
                item.paneId === pane.paneId
                  ? applyRuntimeState(item, state)
                  : item,
              ),
            )
          })
          .catch(() => {
            // Keep the last known badge; manual refresh reports the failure.
          })
      }
    }, pollIntervalMs)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [api, hasRunningPanes, pollIntervalMs])

  useEffect(() => {
    if (!autoScroll) return
    for (const pane of panes) {
      const node = transcriptRefs.current.get(pane.paneId)
      if (node !== undefined) node.scrollTop = node.scrollHeight
    }
  }, [panes, autoScroll])

  const launch = async (descriptor: RuntimeDescriptorEntry) => {
    if (launchingId !== null) return
    setLaunchingId(descriptor.id)
    setLaunchError(null)
    setNotice(null)
    paneCounter.current += 1
    const paneId = `runtime-pane-${descriptor.id}-${panePrefix}-${paneCounter.current}`
    try {
      const result = await api.launch({
        descriptorId: descriptor.id,
        workspace,
        paneId,
      })
      const pane = paneFromLaunch(result, descriptor)
      setPanes((current) =>
        current.some((item) => item.paneId === pane.paneId)
          ? current
          : [...current, pane],
      )
      setNotice(`已启动 ${descriptor.displayName}（pane ${result.paneId}）。`)
      void hydratePane(pane.paneId, result.runtimeId, 0)
    } catch (error: unknown) {
      setLaunchError(`启动失败：${runtimeErrorMessage(error)}`)
    } finally {
      setLaunchingId(null)
    }
  }

  const sendText = async (pane: RuntimePane) => {
    const runtimeId = pane.runtimeId
    const text = pane.sendText
    if (runtimeId === null || text.trim().length === 0 || pane.sending) return
    patchPane(pane.paneId, {
      sending: true,
      sendResult: null,
      actionError: null,
    })
    try {
      const result = await api.sendText(runtimeId, text)
      setPanes((current) =>
        current.map((item) =>
          item.paneId === pane.paneId
            ? {
                ...item,
                sending: false,
                sendResult: result,
                sendText:
                  result.outcome === 'approved' ? '' : item.sendText,
              }
            : item,
        ),
      )
      if (result.outcome === 'approved') {
        void refreshOutput(pane)
        void refreshState(pane)
      }
    } catch (error: unknown) {
      patchPane(pane.paneId, {
        sending: false,
        sendResult: {
          outcome: 'error',
          reason: runtimeErrorMessage(error),
        },
      })
    }
  }

  const togglePin = async (pane: RuntimePane) => {
    const runtimeId = pane.runtimeId
    if (runtimeId === null || pane.actionBusy !== null) return
    const pinned = !pane.pinned
    patchPane(pane.paneId, { actionBusy: 'pin', actionError: null })
    try {
      await api.setPinned(runtimeId, pinned)
      patchPane(pane.paneId, { pinned, actionBusy: null })
    } catch (error: unknown) {
      patchPane(pane.paneId, {
        actionBusy: null,
        actionError: `固定失败：${runtimeErrorMessage(error)}`,
      })
    }
  }

  const resumePane = async (pane: RuntimePane) => {
    const runtimeId = pane.runtimeId
    const canResume =
      !pane.resumeUnavailable &&
      (pane.resumeAvailable || (!pane.running && runtimeId !== null))
    if (runtimeId === null || pane.actionBusy !== null || !canResume) {
      return
    }
    patchPane(pane.paneId, { actionBusy: 'resume', actionError: null })
    try {
      const result = await api.resume(runtimeId)
      if (result.status === 'unavailable') {
        patchPane(pane.paneId, {
          actionBusy: null,
          running: false,
          resumeAvailable: false,
          resumeUnavailable: true,
          resumeReason:
            result.reason ?? '宿主报告会话引用不可用（resume_unavailable）。',
        })
        return
      }
      patchPane(pane.paneId, {
        runtimeId: result.runtimeId,
        running: true,
        status: 'unknown',
        source: null,
        ruleId: null,
        fallback: false,
        explain: '已恢复，正在读取状态…',
        resumeAvailable: false,
        resumeUnavailable: false,
        resumeReason: null,
        transcript: [],
        sinceSeq: 0,
        outputTruncated: false,
        outputError: null,
        stateError: null,
        actionBusy: null,
      })
      setNotice(`已恢复 ${pane.displayName}（pane ${pane.paneId}）。`)
      void hydratePane(pane.paneId, result.runtimeId, 0)
    } catch (error: unknown) {
      patchPane(pane.paneId, {
        actionBusy: null,
        actionError: `恢复失败：${runtimeErrorMessage(error)}`,
      })
    }
  }

  const closePane = async (pane: RuntimePane) => {
    const runtimeId = pane.runtimeId
    if (runtimeId === null || pane.actionBusy !== null) return
    patchPane(pane.paneId, { actionBusy: 'close', actionError: null })
    try {
      // The UI close button forgets the persisted pane so a later
      // `runtime_sessions` does not resurrect the card.
      await api.close(runtimeId, true)
      setPanes((current) => current.filter((item) => item.paneId !== pane.paneId))
      setNotice(`已关闭 ${pane.displayName}。`)
    } catch (error: unknown) {
      patchPane(pane.paneId, {
        actionBusy: null,
        actionError: `关闭失败：${runtimeErrorMessage(error)}`,
      })
    }
  }

  const handleSend = (event: FormEvent<HTMLFormElement>, pane: RuntimePane) => {
    event.preventDefault()
    void sendText(pane)
  }

  const retryDescriptors = () => {
    setDescriptorsLoading(true)
    setDescriptorsError(null)
    setDescriptorsReload((value) => value + 1)
  }
  const retrySessions = () => {
    setSessionsLoading(true)
    setSessionsError(null)
    setSessionsReload((value) => value + 1)
  }
  const refreshAll = () => {
    retryDescriptors()
    retrySessions()
  }

  /** Session rows only carry descriptor ids; resolve a friendly name. */
  const displayNameFor = (pane: RuntimePane): string => {
    if (pane.descriptorId !== null) {
      const descriptor = descriptors.find(
        (entry) => entry.id === pane.descriptorId,
      )
      if (
        descriptor !== undefined &&
        (pane.displayName === pane.descriptorId ||
          pane.displayName === pane.paneId)
      ) {
        return descriptor.displayName
      }
    }
    return pane.displayName
  }

  const renderPane = (pane: RuntimePane, index: number) => {
    const paneName = displayNameFor(pane)
    const sendId = `${baseId}-send-${index}`
    const statusLabel = RUNTIME_STATUS_LABELS[pane.status]
    const sourceLabel =
      pane.source === null ? '无信号' : RUNTIME_SOURCE_LABELS[pane.source]
    const sourceTone = SOURCE_TONE[pane.source ?? 'none']
    const canSend =
      pane.running &&
      pane.runtimeId !== null &&
      !pane.sending &&
      pane.sendText.trim().length > 0
    const canResume =
      !pane.resumeUnavailable &&
      (pane.resumeAvailable || (!pane.running && pane.runtimeId !== null))
    const busy = pane.actionBusy !== null
    return (
      <article
        key={pane.paneId}
        className="runtime-pane flex min-w-0 flex-col gap-2 rounded-lg border border-border bg-surface p-2.5"
        aria-label={`外部运行时 ${paneName}`}
      >
        <header className="runtime-pane-head flex min-w-0 flex-col gap-1.5">
          <div className="runtime-pane-title flex min-w-0 flex-wrap items-baseline gap-1.5">
            <span className="runtime-pane-name text-ui-sm font-medium text-foreground">
              {paneName}
            </span>
            <span
              className="runtime-pane-id min-w-0 truncate font-mono text-ui-2xs text-foreground-subtlest"
              title={pane.paneId}
            >
              {pane.paneId}
            </span>
          </div>
          <div className="runtime-pane-badges flex min-w-0 flex-wrap items-center gap-1.5">
            <span
              className={cn(
                'runtime-status inline-flex h-5 items-center gap-1 rounded-full border border-transparent px-2 text-ui-2xs font-medium whitespace-nowrap',
                `runtime-status-${pane.status}`,
                STATUS_TONE[pane.status],
              )}
              title={pane.explain}
              aria-label={`状态：${statusLabel}${pane.source === null ? '' : `，来源 ${sourceLabel}`}${pane.ruleId === null ? '' : `，规则 ${pane.ruleId}`}`}
            >
              <span
                className="runtime-status-dot size-1.5 rounded-full bg-current"
                aria-hidden="true"
              />
              {statusLabel}
            </span>
            <span
              className={cn(
                'runtime-status-meta inline-flex h-5 items-center rounded-full border px-1.5 font-mono text-ui-2xs leading-none whitespace-nowrap',
                `runtime-status-source-${pane.source ?? 'none'}`,
                sourceTone,
              )}
              title={pane.explain}
            >
              {sourceLabel}
              {pane.ruleId === null ? '' : ` · ${pane.ruleId}`}
              {pane.fallback ? ' · fallback' : ''}
            </span>
            {pane.pinned && (
              <span
                className={cn(
                  'runtime-pin-badge font-mono',
                  chipBaseClass,
                  'border-border bg-accent text-foreground',
                )}
                title="pinned：不会被自动替换"
              >
                pinned
              </span>
            )}
          </div>
        </header>

        {pane.stateError !== null && (
          <div
            className={cn('runtime-inline-error', errorAlertClass)}
            role="alert"
          >
            <span>状态读取失败：{pane.stateError}</span>
            <Button
              type="button"
              variant="ghost"
              size="xs"
              className="runtime-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={() => void refreshState(pane)}
            >
              重试状态
            </Button>
          </div>
        )}

        {pane.resumeUnavailable && (
          <div
            className={cn(
              'runtime-resume-note flex items-center justify-between gap-2 rounded-lg border border-warning/40 bg-warning-surface p-2 text-ui-xs leading-5 text-warning-surface-foreground',
            )}
            role="status"
          >
            <div className="runtime-resume-text flex min-w-0 flex-col gap-0.5">
              <strong className="text-ui-xs font-semibold">
                无法恢复会话
              </strong>
              <span className="break-words">
                {pane.resumeReason ?? '缺少可用的会话引用（resume_unavailable）。'}
              </span>
              <span className="runtime-resume-hint text-ui-2xs opacity-80">
                pane 会保留；可关闭后重新启动，或修正会话引用后重试。
              </span>
            </div>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="runtime-secondary h-6 shrink-0 px-2.5 text-ui-xs"
              disabled
              title={pane.resumeReason ?? 'resume_unavailable'}
            >
              恢复会话
            </Button>
          </div>
        )}

        {!pane.resumeUnavailable && canResume && (
          <div className="runtime-resume-available flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-surface p-2 text-ui-xs leading-5 text-foreground-subtle">
            <span>该 pane 的运行时已退出，可按 native session 引用恢复。</span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="runtime-secondary h-6 shrink-0 gap-1 px-2.5 text-ui-xs"
              disabled={busy || pane.runtimeId === null}
              onClick={() => void resumePane(pane)}
            >
              <RotateCcw className="size-3" aria-hidden="true" />
              {pane.actionBusy === 'resume' ? '恢复中…' : '恢复会话'}
            </Button>
          </div>
        )}

        <div className="runtime-transcript-toolbar flex min-w-0 flex-wrap items-center gap-1.5">
          <span
            className={cn(
              'runtime-readonly',
              chipBaseClass,
              neutralChipClass,
            )}
            title="输出只读，不注入 stdin"
          >
            只读
          </span>
          <span className="runtime-seq font-mono text-ui-2xs text-foreground-subtlest">
            seq {pane.sinceSeq}
          </span>
          {pane.outputTruncated && (
            <span
              className={cn(
                'runtime-truncated',
                chipBaseClass,
                warningChipClass,
              )}
              title="since_seq 已落在环形缓冲之外，旧输出已被截断"
            >
              已截断
            </span>
          )}
          <div className="runtime-toolbar-actions ml-auto flex items-center gap-1">
            <Button
              type="button"
              variant="ghost"
              size="xs"
              className="runtime-toggle h-6 px-1.5 text-ui-2xs text-foreground-subtle hover:bg-hover hover:text-foreground aria-pressed:bg-selected aria-pressed:text-foreground"
              aria-label="自动滚动"
              aria-pressed={autoScroll}
              onClick={() => setAutoScroll((value) => !value)}
            >
              自动滚动：{autoScroll ? '开' : '关'}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="xs"
              className="runtime-link-button h-6 gap-1 px-1.5 text-ui-2xs text-foreground-subtle hover:bg-hover hover:text-foreground"
              aria-label={`刷新 ${paneName} 输出`}
              disabled={pane.outputLoading || pane.runtimeId === null}
              onClick={() => {
                void refreshOutput(pane)
                void refreshState(pane)
              }}
            >
              <RefreshCw className="size-2.5" aria-hidden="true" />
              {pane.outputLoading ? '刷新中…' : '刷新输出'}
            </Button>
          </div>
        </div>

        <div
          className="runtime-transcript min-h-24 max-h-60 overflow-auto rounded-lg border border-border bg-terminal-bg p-2 font-mono text-ui-2xs leading-5 text-terminal-fg"
          role="log"
          aria-label={`${paneName} 输出`}
          ref={(node) => {
            if (node === null) transcriptRefs.current.delete(pane.paneId)
            else transcriptRefs.current.set(pane.paneId, node)
          }}
        >
          {pane.transcript.length === 0 ? (
            <p className="runtime-transcript-empty m-0 text-terminal-fg/60">
              {pane.outputLoading ? '正在读取输出…' : '尚无输出。'}
            </p>
          ) : (
            pane.transcript.map((line) => (
              <div
                key={`${line.seq}-${line.text.slice(0, 12)}`}
                className={cn(
                  'runtime-line flex min-w-0 gap-2',
                  `runtime-line-${line.stream}`,
                )}
              >
                <span
                  className="runtime-line-seq min-w-5 flex-none text-right text-foreground-subtlest select-none"
                  aria-hidden="true"
                >
                  {line.seq}
                </span>
                <span
                  className={cn(
                    'runtime-line-text min-w-0 break-words whitespace-pre-wrap',
                    line.stream === 'stderr'
                      ? 'text-destructive'
                      : line.stream === 'system'
                        ? 'text-terminal-fg/70 italic'
                        : 'text-terminal-fg',
                  )}
                >
                  {line.text}
                </span>
              </div>
            ))
          )}
        </div>

        {pane.outputError !== null && (
          <div
            className={cn('runtime-inline-error', errorAlertClass)}
            role="alert"
          >
            <span>读取输出失败：{pane.outputError}</span>
            <Button
              type="button"
              variant="ghost"
              size="xs"
              className="runtime-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={() => void refreshOutput(pane)}
            >
              重试输出
            </Button>
          </div>
        )}

        {pane.actionError !== null && (
          <div
            className={cn('runtime-inline-error', errorAlertClass)}
            role="alert"
          >
            <span>{pane.actionError}</span>
          </div>
        )}

        <form
          className="runtime-send flex min-w-0 flex-col gap-1.5 rounded-lg border border-border bg-card p-2.5"
          onSubmit={(event) => handleSend(event, pane)}
        >
          <div className="runtime-send-head flex items-center gap-1.5">
            <label
              className={cn('runtime-label', fieldLabelClass)}
              htmlFor={sendId}
            >
              发送文本
            </label>
            <span
              className={cn(
                'runtime-approval-chip',
                chipBaseClass,
                warningChipClass,
              )}
              title="任何发送都必须经宿主审批"
            >
              <LockKeyhole className="size-2.5" aria-hidden="true" />
              需审批
            </span>
          </div>
          <Input
            id={sendId}
            type="text"
            size="sm"
            className="runtime-input text-ui-sm"
            maxLength={8192}
            value={pane.sendText}
            placeholder="输入一行要发送到外部运行时的文本…"
            disabled={!pane.running || pane.runtimeId === null || pane.sending}
            onChange={(event) =>
              patchPane(pane.paneId, { sendText: event.target.value })
            }
          />
          <div className="runtime-send-actions flex flex-wrap items-center justify-between gap-1.5">
            <span className="runtime-send-hint text-ui-2xs leading-4 text-foreground-subtle">
              {pane.running
                ? '单行；不会自动发送，批准后写入 stdin 并追加换行。'
                : '运行时未运行，恢复会话后才能发送。'}
            </span>
            <Button
              type="submit"
              size="sm"
              className="runtime-primary h-6 px-2.5 text-ui-xs"
              aria-label={`发送文本到 ${paneName}`}
              disabled={!canSend}
            >
              {pane.sending ? '等待审批…' : '发送（需审批）'}
            </Button>
          </div>
          {pane.sendResult !== null && (
            <div
              className={cn(
                'runtime-send-result flex flex-col gap-0.5 rounded-lg border px-2.5 py-1.5 text-ui-xs leading-5 break-words',
                `runtime-send-${pane.sendResult.outcome}`,
                SEND_TONE[pane.sendResult.outcome],
              )}
              role={pane.sendResult.outcome === 'error' ? 'alert' : 'status'}
            >
              <strong className="text-ui-xs font-medium">
                {RUNTIME_SEND_LABELS[pane.sendResult.outcome]}
              </strong>
              {pane.sendResult.reason !== null && (
                <span>{pane.sendResult.reason}</span>
              )}
            </div>
          )}
        </form>

        <footer className="runtime-pane-actions flex justify-end gap-1.5">
          <Button
            type="button"
            variant="outline"
            size="xs"
            className={cn(
              'runtime-icon-button h-6 gap-1 px-2 text-ui-2xs',
              pane.pinned &&
                'runtime-icon-button-active border-border-hover bg-selected text-foreground',
            )}
            aria-label={`固定 ${paneName}`}
            aria-pressed={pane.pinned}
            disabled={pane.runtimeId === null || busy}
            onClick={() => void togglePin(pane)}
          >
            {pane.pinned ? (
              <PinOff className="size-3" aria-hidden="true" />
            ) : (
              <Pin className="size-3" aria-hidden="true" />
            )}
            {pane.actionBusy === 'pin'
              ? '处理中…'
              : pane.pinned
                ? '取消固定'
                : '固定'}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="runtime-icon-button runtime-danger h-6 gap-1 px-2 text-ui-2xs text-foreground-subtle hover:bg-destructive-surface hover:text-destructive"
            aria-label={`关闭 ${paneName}`}
            disabled={pane.runtimeId === null || busy}
            onClick={() => void closePane(pane)}
          >
            <X className="size-3" aria-hidden="true" />
            {pane.actionBusy === 'close' ? '关闭中…' : '关闭'}
          </Button>
        </footer>
      </article>
    )
  }

  return (
    <div className="runtime-panel flex min-w-0 flex-col gap-2.5">
      <header className="runtime-head flex min-w-0 items-start justify-between gap-2 rounded-xl border border-border bg-card p-3">
        <div className="runtime-head-text flex min-w-0 flex-col gap-1">
          <span
            className={cn(
              'runtime-scope self-start',
              chipBaseClass,
              infoChipClass,
            )}
          >
            <Terminal className="size-3" aria-hidden="true" />
            外部运行时 · 只读聊天
          </span>
          <span className="runtime-workspace font-mono text-ui-2xs leading-4 break-all text-foreground-subtle">
            工作区：{workspace ?? '未选择（仍可启动，由宿主决定 cwd）'}
          </span>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className={cn('runtime-link-button', ghostActionClass)}
          onClick={refreshAll}
        >
          <RefreshCw className="size-3" aria-hidden="true" />
          刷新
        </Button>
      </header>

      {launchError !== null && (
        <div className={cn('runtime-error', errorAlertClass)} role="alert">
          <span>{launchError}</span>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="runtime-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            onClick={() => setLaunchError(null)}
          >
            关闭
          </Button>
        </div>
      )}
      {notice !== null && (
        <div className={cn('runtime-notice', noticeAlertClass)} role="status">
          <span>{notice}</span>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="runtime-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            onClick={() => setNotice(null)}
          >
            关闭
          </Button>
        </div>
      )}

      <section
        className="runtime-section flex min-w-0 flex-col gap-2.5 rounded-xl border border-border bg-card p-3"
        aria-label="可用运行时"
      >
        <div className="runtime-section-head flex min-w-0 items-center justify-between gap-2">
          <h3 className="runtime-section-title flex items-center gap-1.5 text-ui-base font-medium text-foreground">
            <Cpu
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            可用运行时 · {descriptors.length}
          </h3>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className={cn('runtime-link-button', ghostActionClass)}
            disabled={descriptorsLoading}
            onClick={retryDescriptors}
          >
            <RefreshCw className="size-3" aria-hidden="true" />
            {descriptorsLoading ? '刷新中…' : '刷新列表'}
          </Button>
        </div>

        {descriptorsError !== null && (
          <div className={cn('runtime-error', errorAlertClass)} role="alert">
            <span>读取描述符失败：{descriptorsError}</span>
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="runtime-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={retryDescriptors}
            >
              重试列表
            </Button>
          </div>
        )}

        {descriptorsLoading && descriptors.length === 0 && (
          <p className={cn('runtime-loading', hintClass)}>
            正在检测外部运行时…
          </p>
        )}

        {!descriptorsLoading &&
          descriptorsError === null &&
          descriptors.length === 0 && (
            <div
              className="runtime-empty flex flex-col items-center gap-1.5 rounded-xl border border-dashed border-border px-4 py-6 text-center"
              role="status"
            >
              <p className="runtime-empty-title m-0 text-ui-sm font-medium text-foreground">
                未找到外部运行时描述符。
              </p>
              <p className="runtime-empty-hint m-0 max-w-64 text-ui-xs leading-5 text-foreground-subtle">
                描述符由宿主或插件提供；启动外部 agent 不需要模型 provider，
                也不需要先创建对话。
              </p>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="runtime-secondary mt-1 h-6 gap-1 px-2.5 text-ui-xs"
                onClick={retryDescriptors}
              >
                <RefreshCw className="size-3" aria-hidden="true" />
                重新检测
              </Button>
            </div>
          )}

        {descriptors.length > 0 && (
          <ul className="runtime-descriptor-list flex min-w-0 flex-col gap-1.5">
            {descriptors.map((descriptor) => (
              <li
                key={descriptor.id}
                className="runtime-descriptor flex min-w-0 flex-col gap-1.5 rounded-lg border border-border bg-surface p-2.5 transition-colors hover:border-border-hover"
              >
                <div className="runtime-descriptor-head flex min-w-0 flex-wrap items-center justify-between gap-1.5">
                  <span className="runtime-descriptor-name text-ui-sm font-medium break-words text-foreground">
                    {descriptor.displayName}
                  </span>
                  <span
                    className={cn(
                      'runtime-detect',
                      descriptor.detected
                        ? 'runtime-detect-on'
                        : 'runtime-detect-off',
                      chipBaseClass,
                      descriptor.detected
                        ? successChipClass
                        : neutralChipClass,
                    )}
                    title={
                      descriptor.detectReason ??
                      (descriptor.detected ? '检测到本机进程或环境' : '未检测到本机进程')
                    }
                  >
                    {descriptor.detected ? '已检测' : '未检测'}
                  </span>
                </div>
                {descriptor.tags.length > 0 && (
                  <div className="runtime-tags flex flex-wrap gap-1">
                    {descriptor.tags.map((tag) => (
                      <span
                        key={tag}
                        className={cn(
                          'runtime-tag',
                          chipBaseClass,
                          neutralChipClass,
                          'font-mono',
                        )}
                      >
                        {tag}
                      </span>
                    ))}
                  </div>
                )}
                <div className="runtime-descriptor-meta flex flex-wrap gap-x-2.5 gap-y-0.5 font-mono text-ui-2xs leading-4 break-words text-foreground-subtle">
                  <span>
                    信号：
                    {descriptor.stateSources.length === 0
                      ? '未声明'
                      : descriptor.stateSources.join(' > ')}
                  </span>
                  {descriptor.processNames.length > 0 && (
                    <span>进程：{descriptor.processNames.join(', ')}</span>
                  )}
                  {descriptor.envHint !== null && (
                    <span>env: {descriptor.envHint}</span>
                  )}
                </div>
                <div className="runtime-descriptor-actions flex flex-wrap items-center justify-between gap-1.5">
                  <span className="runtime-caps text-ui-2xs text-foreground-subtle">
                    只读聊天
                    {descriptor.hasResume ? ' · 可恢复' : ''}
                    {descriptor.hasTranscript ? ' · transcript' : ''}
                  </span>
                  <Button
                    type="button"
                    size="sm"
                    className="runtime-primary h-6 gap-1 px-2.5 text-ui-xs"
                    aria-label={`启动 ${descriptor.displayName}`}
                    disabled={launchingId !== null}
                    onClick={() => void launch(descriptor)}
                  >
                    <Play className="size-3" aria-hidden="true" />
                    {launchingId === descriptor.id ? '启动中…' : '启动'}
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section
        className="runtime-section flex min-w-0 flex-col gap-2.5 rounded-xl border border-border bg-card p-3"
        aria-label="运行中的外部运行时"
      >
        <div className="runtime-section-head flex min-w-0 items-center justify-between gap-2">
          <h3 className="runtime-section-title flex items-center gap-1.5 text-ui-base font-medium text-foreground">
            <Square
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            运行中的会话 · {panes.length}
          </h3>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className={cn('runtime-link-button', ghostActionClass)}
            disabled={sessionsLoading}
            onClick={retrySessions}
          >
            <RefreshCw className="size-3" aria-hidden="true" />
            {sessionsLoading ? '刷新中…' : '刷新会话'}
          </Button>
        </div>

        {sessionsError !== null && (
          <div className={cn('runtime-error', errorAlertClass)} role="alert">
            <span>读取运行时会话失败：{sessionsError}</span>
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="runtime-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={retrySessions}
            >
              重试会话
            </Button>
          </div>
        )}

        {panes.length === 0 ? (
          <p className={cn('runtime-loading', hintClass)}>
            {sessionsLoading ? '正在读取运行时会话…' : '尚未启动外部运行时。'}
          </p>
        ) : (
          <div className="runtime-pane-list flex min-w-0 flex-col gap-2.5">
            {panes.map(renderPane)}
          </div>
        )}
      </section>
    </div>
  )
}

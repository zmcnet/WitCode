import { useId, useState } from 'react'
import { Play, RefreshCw, RotateCcw, Square, Terminal } from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import { Textarea } from '../components/ui/textarea'
import { formatTimestamp } from '../panels/panelUtils'
import {
  chipBaseClass,
  codeClass,
  dangerChipClass,
  errorAlertClass,
  fieldLabelClass,
  hintClass,
  nativeSelectClass,
  neutralChipClass,
  successChipClass,
  warningChipClass,
} from '../panels/fieldStyles'
import { pluginErrorMessage, type PluginHostApi } from './api'
import {
  PLUGIN_HOST_STATE_LABELS,
  isolationDescription,
  type InstalledPlugin,
  type PluginHostCallResult,
  type PluginHostState,
  type PluginHostStatus,
  type PluginIsolationTier,
} from './types'

export type HostStatusEntry =
  | { status: 'loading' }
  | { status: 'ok'; data: PluginHostStatus }
  | { status: 'error'; message: string }

export interface IsolationPanelProps {
  plugin: InstalledPlugin
  entry: HostStatusEntry
  /** Null when the injected P15 API predates the P17 host namespace. */
  host: PluginHostApi | null
  onRetryStatus: () => void
  onStatusChanged: (status: PluginHostStatus) => void
  onAfterCall: () => void
  onNotice: (message: string) => void
}

type LifecycleAction = 'start' | 'stop' | 'restart'

const ACTION_LABELS: Record<LifecycleAction, string> = {
  start: '启动',
  stop: '停止',
  restart: '重启',
}

const TIER_BADGE_CLASS: Record<PluginIsolationTier, string> = {
  DeclarativeInProcess: 'plugin-badge-muted',
  ExecutableSandboxed: 'plugin-badge-ok',
  Unavailable: 'plugin-badge-danger',
}

const TIER_TONE: Record<PluginIsolationTier, string> = {
  DeclarativeInProcess: neutralChipClass,
  ExecutableSandboxed: successChipClass,
  Unavailable: dangerChipClass,
}

interface EffectiveIsolation {
  tier: PluginIsolationTier
  executable: boolean
  unavailable: boolean
  conflict: boolean
}

/**
 * Fails closed when the host contradicts the installed declaration (an
 * executable plugin must never be rendered as in-process trusted, §4).
 */
function effectiveIsolation(
  plugin: InstalledPlugin,
  status: PluginHostStatus,
): EffectiveIsolation {
  const executable =
    plugin.executable ||
    status.executable ||
    status.trustTier === 'ExecutableSandboxed'
  const conflict = executable && status.trustTier === 'DeclarativeInProcess'
  const tier: PluginIsolationTier = conflict
    ? 'Unavailable'
    : status.trustTier
  const unavailable =
    conflict ||
    tier === 'Unavailable' ||
    (executable && status.state === 'unavailable')
  return {
    tier: unavailable ? 'Unavailable' : tier,
    executable,
    unavailable,
    conflict,
  }
}

function formatJsonValue(value: unknown): string {
  if (typeof value === 'string') return JSON.stringify(value)
  try {
    return JSON.stringify(value, null, 2) ?? String(value)
  } catch {
    return String(value)
  }
}

/** HostState chip shown for executable plugins. */
function hostStateLabel(state: PluginHostState): string {
  return PLUGIN_HOST_STATE_LABELS[state]
}

function hostStateTone(state: PluginHostState): string {
  switch (state) {
    case 'ready':
      return successChipClass
    case 'stopped':
    case 'starting':
      return neutralChipClass
    case 'crashed':
      return dangerChipClass
    case 'unavailable':
      return warningChipClass
  }
}

/**
 * P17 isolation block for one plugin card: trust tier, HostState, last crash,
 * sandbox note, launch/stop/restart and a capability call tester.
 */
export function IsolationPanel({
  plugin,
  entry,
  host,
  onRetryStatus,
  onStatusChanged,
  onAfterCall,
  onNotice,
}: IsolationPanelProps) {
  const baseId = useId()
  const [busy, setBusy] = useState<LifecycleAction | null>(null)
  const [lastAction, setLastAction] = useState<LifecycleAction | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [capability, setCapability] = useState('')
  const [payloadText, setPayloadText] = useState('{}')
  const [callBusy, setCallBusy] = useState(false)
  const [callResult, setCallResult] = useState<PluginHostCallResult | null>(
    null,
  )
  const [callError, setCallError] = useState<string | null>(null)

  const status = entry.status === 'ok' ? entry.data : null
  const isolation =
    status === null ? null : effectiveIsolation(plugin, status)
  const capabilities = status?.capabilities ?? []
  const selectedCapability =
    capability !== '' && capabilities.includes(capability)
      ? capability
      : (capabilities[0] ?? '')
  const state = status?.state ?? 'unavailable'
  const statusError =
    entry.status === 'error'
      ? host === null
        ? '宿主未提供 plugin_host_* 命令（隔离后端未就绪）。'
        : entry.message
      : null

  const runLifecycle = async (action: LifecycleAction) => {
    if (host === null || busy !== null) return
    setBusy(action)
    setLastAction(action)
    setActionError(null)
    try {
      const next =
        action === 'start'
          ? await host.start(plugin.id)
          : action === 'stop'
            ? await host.stop(plugin.id)
            : await host.restart(plugin.id)
      if (next !== null) onStatusChanged(next)
      else onRetryStatus()
      onNotice(
        action === 'start'
          ? `已启动 ${plugin.id}。`
          : action === 'stop'
            ? `已停止 ${plugin.id}。`
            : `已重启 ${plugin.id}；请重新确认授权仍有效。`,
      )
    } catch (error: unknown) {
      setActionError(
        `${ACTION_LABELS[action]}失败：${pluginErrorMessage(error)}`,
      )
    } finally {
      setBusy(null)
    }
  }

  const submitCall = async () => {
    if (host === null || callBusy) return
    if (selectedCapability === '') {
      setCallResult(null)
      setCallError('宿主未提供 capability schema，调用测试不可用。')
      return
    }
    let payload: unknown
    const trimmed = payloadText.trim()
    try {
      payload = trimmed.length === 0 ? {} : JSON.parse(trimmed)
    } catch {
      setCallResult(null)
      setCallError('payload 必须是合法 JSON。')
      return
    }
    setCallBusy(true)
    setCallError(null)
    setCallResult(null)
    try {
      const result = await host.call(plugin.id, selectedCapability, payload)
      setCallResult(result)
      if (!result.ok) {
        setCallError(
          result.error ?? '宿主返回调用失败，但没有提供错误详情。',
        )
      }
    } catch (error: unknown) {
      setCallError(`调用失败：${pluginErrorMessage(error)}`)
    } finally {
      setCallBusy(false)
      onAfterCall()
    }
  }

  const badgeTier: PluginIsolationTier | null =
    entry.status === 'ok' && isolation !== null
      ? isolation.tier
      : entry.status === 'error'
        ? 'Unavailable'
        : null
  const canOperate =
    host !== null &&
    isolation !== null &&
    isolation.executable &&
    !isolation.unavailable
  const canCall = canOperate && state === 'ready'

  return (
    <section
      className="plugin-isolation flex min-w-0 flex-col gap-2 rounded-lg border border-border bg-surface p-2.5"
      aria-label={`插件隔离 ${plugin.id}`}
      data-plugin-isolation={plugin.id}
    >
      <div className="plugin-isolation-head flex min-w-0 items-center gap-1.5">
        <span className="plugin-section-title flex items-center gap-1 text-ui-xs font-semibold tracking-wide text-foreground-subtle">
          <Terminal
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          隔离
        </span>
        {badgeTier === null ? (
          <span
            className={cn(
              'plugin-badge plugin-badge-muted',
              chipBaseClass,
              neutralChipClass,
            )}
          >
            读取中…
          </span>
        ) : (
          <span
            className={cn(
              'plugin-badge plugin-isolation-badge',
              `plugin-badge-${badgeTier === 'Unavailable' ? 'danger' : badgeTier === 'ExecutableSandboxed' ? 'ok' : 'muted'}`,
              TIER_BADGE_CLASS[badgeTier],
              chipBaseClass,
              TIER_TONE[badgeTier],
              'font-mono',
            )}
          >
            {badgeTier}
          </span>
        )}
        <Button
          type="button"
          variant="ghost"
          size="xs"
          className="plugin-link-button ml-auto h-5 shrink-0 gap-1 px-1.5 text-ui-2xs text-foreground-subtle hover:bg-hover hover:text-foreground"
          aria-label={`刷新隔离状态 ${plugin.id}`}
          disabled={entry.status === 'loading'}
          onClick={onRetryStatus}
        >
          <RefreshCw className="size-2.5" aria-hidden="true" />
          {entry.status === 'loading' ? '刷新中…' : '刷新状态'}
        </Button>
      </div>

      {entry.status === 'loading' && (
        <p className={cn('plugin-hint', hintClass)}>
          正在读取插件隔离状态…
        </p>
      )}

      {entry.status === 'error' && (
        <div className={cn('plugin-error', errorAlertClass)} role="alert">
          <span>隔离状态不可用：{statusError}</span>
          <Button
            type="button"
            variant="outline"
            size="xs"
            className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            aria-label={`重试刷新隔离状态 ${plugin.id}`}
            onClick={onRetryStatus}
          >
            重试
          </Button>
        </div>
      )}

      {status !== null && isolation !== null && (
        <>
          <p className="plugin-isolation-desc m-0 text-ui-xs leading-5 text-foreground-subtle">
            {isolation.conflict
              ? `宿主把可执行插件报告为 DeclarativeInProcess；UI 按 fail-closed 显示 Unavailable。${status.isolation}`
              : (status.isolation || isolationDescription(isolation.tier))}
          </p>

          <dl className="plugin-meta plugin-isolation-meta grid grid-cols-[58px_minmax(0,1fr)] gap-x-2 gap-y-1 text-ui-xs">
            <dt className="text-foreground-subtle">HostState</dt>
            <dd className="min-w-0 text-foreground-subtle">
              {isolation.executable ? (
                <span
                  className={cn(
                    'plugin-chip',
                    chipBaseClass,
                    hostStateTone(state),
                  )}
                >
                  {hostStateLabel(state)}（{state}）
                </span>
              ) : (
                '不适用（进程内）'
              )}
            </dd>
            {isolation.executable && (
              <>
                <dt className="text-foreground-subtle">最近崩溃</dt>
                <dd className="min-w-0 text-foreground-subtle">
                  {status.lastCrashAt === null
                    ? '无'
                    : formatTimestamp(status.lastCrashAt)}
                </dd>
                <dt className="text-foreground-subtle">退出码</dt>
                <dd className="min-w-0 text-foreground-subtle">
                  {status.lastExitCode === null
                    ? '—'
                    : String(status.lastExitCode)}
                </dd>
                <dt className="text-foreground-subtle">沙箱</dt>
                <dd className="min-w-0 text-foreground-subtle">
                  <code className={cn('plugin-code', codeClass)}>
                    {status.sandbox ?? '未报告'}
                  </code>
                </dd>
              </>
            )}
          </dl>

          {isolation.unavailable && (
            <div
              className={cn(
                'plugin-error plugin-isolation-unavailable',
                errorAlertClass,
              )}
              role="alert"
            >
              <span>
                {isolation.conflict
                  ? '隔离档位冲突：可执行插件必须走沙箱，已按失败关闭处理。'
                  : '沙箱不可用，未启动。宿主不会直接 spawn 插件进程；请检查沙箱后端后刷新状态。'}
              </span>
            </div>
          )}

          {isolation.executable && state === 'crashed' && (
            <div
              className={cn(
                'plugin-error plugin-isolation-crash',
                errorAlertClass,
              )}
              role="alert"
            >
              <span>
                插件进程已崩溃
                {status.lastExitCode === null
                  ? ''
                  : `（退出码 ${status.lastExitCode}）`}
                ；重启需重新授权。
              </span>
            </div>
          )}

          {actionError !== null && (
            <div className={cn('plugin-error', errorAlertClass)} role="alert">
              <span>{actionError}</span>
              <span className="plugin-isolation-alert-actions flex shrink-0 flex-wrap gap-1">
                {lastAction !== null && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    className="plugin-link-button h-5 px-1.5 text-ui-2xs"
                    aria-label={`重试${ACTION_LABELS[lastAction]}插件 ${plugin.id}`}
                    disabled={busy !== null}
                    onClick={() => void runLifecycle(lastAction)}
                  >
                    重试
                  </Button>
                )}
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  className="plugin-link-button h-5 px-1.5 text-ui-2xs"
                  aria-label={`关闭隔离错误 ${plugin.id}`}
                  onClick={() => setActionError(null)}
                >
                  关闭
                </Button>
              </span>
            </div>
          )}

          {isolation.executable && host === null && (
            <p className={cn('plugin-hint', hintClass)}>
              宿主未提供 plugin_host_* 命令，无法控制隔离进程或执行调用测试。
            </p>
          )}

          {canOperate && (
            <div className="plugin-actions flex flex-wrap items-center gap-1.5">
              {state === 'stopped' && (
                <Button
                  type="button"
                  size="sm"
                  className="plugin-primary h-6 gap-1 px-2.5 text-ui-xs"
                  aria-label={`启动插件 ${plugin.id}`}
                  disabled={busy !== null}
                  onClick={() => void runLifecycle('start')}
                >
                  <Play className="size-3" aria-hidden="true" />
                  {busy === 'start' ? '启动中…' : '启动'}
                </Button>
              )}
              {state === 'starting' && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="plugin-secondary h-6 gap-1 px-2.5 text-ui-xs"
                  aria-label={`停止插件 ${plugin.id}`}
                  disabled={busy !== null}
                  onClick={() => void runLifecycle('stop')}
                >
                  <Square className="size-3" aria-hidden="true" />
                  {busy === 'stop' ? '停止中…' : '停止'}
                </Button>
              )}
              {state === 'ready' && (
                <>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="plugin-secondary h-6 gap-1 px-2.5 text-ui-xs"
                    aria-label={`停止插件 ${plugin.id}`}
                    disabled={busy !== null}
                    onClick={() => void runLifecycle('stop')}
                  >
                    <Square className="size-3" aria-hidden="true" />
                    {busy === 'stop' ? '停止中…' : '停止'}
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="plugin-secondary h-6 gap-1 px-2.5 text-ui-xs"
                    aria-label={`重启插件 ${plugin.id}`}
                    disabled={busy !== null}
                    onClick={() => void runLifecycle('restart')}
                  >
                    <RotateCcw className="size-3" aria-hidden="true" />
                    {busy === 'restart' ? '重启中…' : '重启'}
                  </Button>
                </>
              )}
              {state === 'crashed' && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="plugin-secondary h-6 gap-1 px-2.5 text-ui-xs"
                  aria-label={`重启插件 ${plugin.id}`}
                  disabled={busy !== null}
                  onClick={() => void runLifecycle('restart')}
                >
                  <RotateCcw className="size-3" aria-hidden="true" />
                  {busy === 'restart' ? '重启中…' : '重启'}
                </Button>
              )}
            </div>
          )}

          {isolation.executable &&
            !isolation.unavailable &&
            host !== null && (
              <div className="plugin-isolation-call flex flex-col gap-2 border-t border-dashed border-border pt-2.5">
                <h4 className="plugin-isolation-subtitle m-0 text-ui-xs font-semibold tracking-wide text-foreground-subtle">
                  调用测试
                </h4>
                <div className="plugin-field flex min-w-0 flex-col gap-1">
                  <label
                    className={cn('plugin-label', fieldLabelClass)}
                    htmlFor={`${baseId}-capability`}
                  >
                    capability
                  </label>
                  <select
                    id={`${baseId}-capability`}
                    className={cn('plugin-select', nativeSelectClass)}
                    aria-label={`调用 capability ${plugin.id}`}
                    value={selectedCapability}
                    disabled={capabilities.length === 0 || busy !== null}
                    onChange={(event) => setCapability(event.target.value)}
                  >
                    {capabilities.length === 0 && (
                      <option value="">（无 capability schema）</option>
                    )}
                    {capabilities.map((item) => (
                      <option key={item} value={item}>
                        {item}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="plugin-field flex min-w-0 flex-col gap-1">
                  <label
                    className={cn('plugin-label', fieldLabelClass)}
                    htmlFor={`${baseId}-payload`}
                  >
                    调用 payload（JSON）
                  </label>
                  <Textarea
                    id={`${baseId}-payload`}
                    className="plugin-input plugin-textarea min-h-16 resize-y font-mono text-ui-2xs"
                    aria-label={`调用 payload ${plugin.id}`}
                    placeholder='{"key":"value"}'
                    rows={3}
                    value={payloadText}
                    onChange={(event) => setPayloadText(event.target.value)}
                  />
                </div>
                <div className="plugin-actions flex flex-wrap items-center gap-1.5">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="plugin-secondary h-6 px-2.5 text-ui-xs"
                    aria-label={`调用插件 ${plugin.id}`}
                    disabled={
                      !canCall ||
                      selectedCapability === '' ||
                      callBusy ||
                      busy !== null
                    }
                    onClick={() => void submitCall()}
                  >
                    {callBusy ? '调用中…' : '调用'}
                  </Button>
                  {state !== 'ready' && (
                    <span className={cn('plugin-hint', hintClass)}>
                      插件未就绪（{hostStateLabel(state)}），启动后可调用。
                    </span>
                  )}
                  {capabilities.length === 0 && (
                    <span className={cn('plugin-hint', hintClass)}>
                      无 capability schema：宿主未提供可选能力，暂不可调用。
                    </span>
                  )}
                </div>

                {callError !== null && (
                  <div className={cn('plugin-error', errorAlertClass)} role="alert">
                    <span>{callError}</span>
                    <span className="plugin-isolation-alert-actions flex shrink-0 flex-wrap gap-1">
                      <Button
                        type="button"
                        variant="ghost"
                        size="xs"
                        className="plugin-link-button h-5 px-1.5 text-ui-2xs"
                        aria-label={`重试调用插件 ${plugin.id}`}
                        disabled={callBusy}
                        onClick={() => void submitCall()}
                      >
                        重试调用
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="xs"
                        className="plugin-link-button h-5 px-1.5 text-ui-2xs"
                        aria-label={`关闭调用错误 ${plugin.id}`}
                        onClick={() => setCallError(null)}
                      >
                        关闭
                      </Button>
                    </span>
                  </div>
                )}

                {callResult !== null && (
                  <div
                    className="plugin-isolation-result flex flex-col gap-1 rounded-lg border border-border bg-card p-2"
                    role="status"
                    aria-label={`调用结果 ${plugin.id}`}
                  >
                    <div className="plugin-isolation-result-head flex flex-wrap items-center gap-1.5 text-ui-xs text-foreground">
                      <span>
                        {callResult.ok ? '调用成功' : '调用失败'}
                      </span>
                      {callResult.requestId !== null && (
                        <code className={cn('plugin-code', codeClass)}>
                          requestId: {callResult.requestId}
                        </code>
                      )}
                    </div>
                    <pre className="plugin-json m-0 max-h-44 overflow-auto font-mono text-ui-2xs leading-5 break-words whitespace-pre-wrap text-foreground-subtle">
                      {formatJsonValue(callResult.payload)}
                    </pre>
                  </div>
                )}
              </div>
            )}
        </>
      )}
    </section>
  )
}

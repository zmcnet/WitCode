import { useId, useState } from 'react'
import { formatTimestamp } from '../panels/panelUtils'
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
      className="plugin-isolation"
      aria-label={`插件隔离 ${plugin.id}`}
      data-plugin-isolation={plugin.id}
    >
      <div className="plugin-isolation-head">
        <span className="plugin-section-title">隔离</span>
        {badgeTier === null ? (
          <span className="plugin-badge plugin-badge-muted">读取中…</span>
        ) : (
          <span
            className={`plugin-badge plugin-isolation-badge ${TIER_BADGE_CLASS[badgeTier]}`}
          >
            {badgeTier}
          </span>
        )}
        <button
          type="button"
          className="plugin-link-button"
          aria-label={`刷新隔离状态 ${plugin.id}`}
          disabled={entry.status === 'loading'}
          onClick={onRetryStatus}
        >
          {entry.status === 'loading' ? '刷新中…' : '刷新状态'}
        </button>
      </div>

      {entry.status === 'loading' && (
        <p className="plugin-hint">正在读取插件隔离状态…</p>
      )}

      {entry.status === 'error' && (
        <div className="plugin-error" role="alert">
          <span>隔离状态不可用：{statusError}</span>
          <button
            type="button"
            className="plugin-link-button"
            aria-label={`重试刷新隔离状态 ${plugin.id}`}
            onClick={onRetryStatus}
          >
            重试
          </button>
        </div>
      )}

      {status !== null && isolation !== null && (
        <>
          <p className="plugin-isolation-desc">
            {isolation.conflict
              ? `宿主把可执行插件报告为 DeclarativeInProcess；UI 按 fail-closed 显示 Unavailable。${status.isolation}`
              : (status.isolation || isolationDescription(isolation.tier))}
          </p>

          <dl className="plugin-meta plugin-isolation-meta">
            <dt>HostState</dt>
            <dd>
              {isolation.executable ? (
                <span className="plugin-chip">
                  {hostStateLabel(state)}（{state}）
                </span>
              ) : (
                '不适用（进程内）'
              )}
            </dd>
            {isolation.executable && (
              <>
                <dt>最近崩溃</dt>
                <dd>
                  {status.lastCrashAt === null
                    ? '无'
                    : formatTimestamp(status.lastCrashAt)}
                </dd>
                <dt>退出码</dt>
                <dd>
                  {status.lastExitCode === null
                    ? '—'
                    : String(status.lastExitCode)}
                </dd>
                <dt>沙箱</dt>
                <dd>
                  <code className="plugin-code">
                    {status.sandbox ?? '未报告'}
                  </code>
                </dd>
              </>
            )}
          </dl>

          {isolation.unavailable && (
            <div className="plugin-error plugin-isolation-unavailable" role="alert">
              <span>
                {isolation.conflict
                  ? '隔离档位冲突：可执行插件必须走沙箱，已按失败关闭处理。'
                  : '沙箱不可用，未启动。宿主不会直接 spawn 插件进程；请检查沙箱后端后刷新状态。'}
              </span>
            </div>
          )}

          {isolation.executable && state === 'crashed' && (
            <div className="plugin-error plugin-isolation-crash" role="alert">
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
            <div className="plugin-error" role="alert">
              <span>{actionError}</span>
              <span className="plugin-isolation-alert-actions">
                {lastAction !== null && (
                  <button
                    type="button"
                    className="plugin-link-button"
                    aria-label={`重试${ACTION_LABELS[lastAction]}插件 ${plugin.id}`}
                    disabled={busy !== null}
                    onClick={() => void runLifecycle(lastAction)}
                  >
                    重试
                  </button>
                )}
                <button
                  type="button"
                  className="plugin-link-button"
                  aria-label={`关闭隔离错误 ${plugin.id}`}
                  onClick={() => setActionError(null)}
                >
                  关闭
                </button>
              </span>
            </div>
          )}

          {isolation.executable && host === null && (
            <p className="plugin-hint">
              宿主未提供 plugin_host_* 命令，无法控制隔离进程或执行调用测试。
            </p>
          )}

          {canOperate && (
            <div className="plugin-actions">
              {state === 'stopped' && (
                <button
                  type="button"
                  className="plugin-primary"
                  aria-label={`启动插件 ${plugin.id}`}
                  disabled={busy !== null}
                  onClick={() => void runLifecycle('start')}
                >
                  {busy === 'start' ? '启动中…' : '启动'}
                </button>
              )}
              {state === 'starting' && (
                <button
                  type="button"
                  className="plugin-secondary"
                  aria-label={`停止插件 ${plugin.id}`}
                  disabled={busy !== null}
                  onClick={() => void runLifecycle('stop')}
                >
                  {busy === 'stop' ? '停止中…' : '停止'}
                </button>
              )}
              {state === 'ready' && (
                <>
                  <button
                    type="button"
                    className="plugin-secondary"
                    aria-label={`停止插件 ${plugin.id}`}
                    disabled={busy !== null}
                    onClick={() => void runLifecycle('stop')}
                  >
                    {busy === 'stop' ? '停止中…' : '停止'}
                  </button>
                  <button
                    type="button"
                    className="plugin-secondary"
                    aria-label={`重启插件 ${plugin.id}`}
                    disabled={busy !== null}
                    onClick={() => void runLifecycle('restart')}
                  >
                    {busy === 'restart' ? '重启中…' : '重启'}
                  </button>
                </>
              )}
              {state === 'crashed' && (
                <button
                  type="button"
                  className="plugin-secondary"
                  aria-label={`重启插件 ${plugin.id}`}
                  disabled={busy !== null}
                  onClick={() => void runLifecycle('restart')}
                >
                  {busy === 'restart' ? '重启中…' : '重启'}
                </button>
              )}
            </div>
          )}

          {isolation.executable &&
            !isolation.unavailable &&
            host !== null && (
              <div className="plugin-isolation-call">
                <h4 className="plugin-isolation-subtitle">调用测试</h4>
                <div className="plugin-field">
                  <label className="plugin-label" htmlFor={`${baseId}-capability`}>
                    capability
                  </label>
                  <select
                    id={`${baseId}-capability`}
                    className="plugin-select"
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
                <div className="plugin-field">
                  <label className="plugin-label" htmlFor={`${baseId}-payload`}>
                    调用 payload（JSON）
                  </label>
                  <textarea
                    id={`${baseId}-payload`}
                    className="plugin-input plugin-textarea"
                    aria-label={`调用 payload ${plugin.id}`}
                    placeholder='{"key":"value"}'
                    rows={3}
                    value={payloadText}
                    onChange={(event) => setPayloadText(event.target.value)}
                  />
                </div>
                <div className="plugin-actions">
                  <button
                    type="button"
                    className="plugin-secondary"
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
                  </button>
                  {state !== 'ready' && (
                    <span className="plugin-hint">
                      插件未就绪（{hostStateLabel(state)}），启动后可调用。
                    </span>
                  )}
                  {capabilities.length === 0 && (
                    <span className="plugin-hint">
                      无 capability schema：宿主未提供可选能力，暂不可调用。
                    </span>
                  )}
                </div>

                {callError !== null && (
                  <div className="plugin-error" role="alert">
                    <span>{callError}</span>
                    <span className="plugin-isolation-alert-actions">
                      <button
                        type="button"
                        className="plugin-link-button"
                        aria-label={`重试调用插件 ${plugin.id}`}
                        disabled={callBusy}
                        onClick={() => void submitCall()}
                      >
                        重试调用
                      </button>
                      <button
                        type="button"
                        className="plugin-link-button"
                        aria-label={`关闭调用错误 ${plugin.id}`}
                        onClick={() => setCallError(null)}
                      >
                        关闭
                      </button>
                    </span>
                  </div>
                )}

                {callResult !== null && (
                  <div
                    className="plugin-isolation-result"
                    role="status"
                    aria-label={`调用结果 ${plugin.id}`}
                  >
                    <div className="plugin-isolation-result-head">
                      <span>{callResult.ok ? '调用成功' : '调用失败'}</span>
                      {callResult.requestId !== null && (
                        <code className="plugin-code">
                          requestId: {callResult.requestId}
                        </code>
                      )}
                    </div>
                    <pre className="plugin-json">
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

import { useEffect, useState } from 'react'
import { BarChart3, RefreshCw } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Button } from '@/components/ui/button'
import type { SessionUsage } from '../app-shell/types'
import { formatCost, formatTokenCount } from '../panels/panelUtils'
import { readActiveSessionId } from './share'
import type { SettingsSessionDataApi } from './sessionDataApi'
import {
  SettingsBanner,
  SettingsCard,
  SettingsCode,
  SettingsGroupHeading,
  SettingsHint,
  SettingsPage,
} from './SettingsUi'

interface UsageSectionProps {
  api: SettingsSessionDataApi
  /** Override for tests; defaults to the persisted active session id. */
  sessionId?: string | null
}

interface UsageState {
  sessionId: string | null
  status: 'loading' | 'ready' | 'error'
  usage: SessionUsage | null
  error: string | null
}

export function UsageSection({ api, sessionId }: UsageSectionProps) {
  const activeSessionId =
    sessionId !== undefined ? sessionId : readActiveSessionId()
  const [state, setState] = useState<UsageState>({
    sessionId: null,
    status: 'loading',
    usage: null,
    error: null,
  })
  const [reload, setReload] = useState(0)

  useEffect(() => {
    if (activeSessionId === null) return
    let cancelled = false
    void api
      .fetchUsage(activeSessionId)
      .then((next) => {
        if (!cancelled) {
          setState({
            sessionId: activeSessionId,
            status: 'ready',
            usage: next,
            error: null,
          })
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setState({
            sessionId: activeSessionId,
            status: 'error',
            usage: null,
            error: reason instanceof Error ? reason.message : String(reason),
          })
        }
      })
    return () => {
      cancelled = true
    }
  }, [api, activeSessionId, reload])

  if (activeSessionId === null) {
    return (
      <SettingsPage label="使用统计">
        <div
          className="settings-placeholder flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-border bg-card px-4 py-14 text-center"
          role="status"
        >
          <span className="settings-placeholder-mark flex size-10 items-center justify-center rounded-lg bg-surface text-foreground-subtle">
            <BarChart3 className="size-5" aria-hidden="true" />
          </span>
          <h2 className="settings-placeholder-title text-ui-base font-medium text-foreground">
            暂无活跃会话
          </h2>
          <p className="settings-placeholder-hint max-w-md text-ui-sm leading-5 text-foreground-subtle">
            打开一个会话后，这里会显示该会话的 token、成本与轮次统计。
          </p>
        </div>
      </SettingsPage>
    )
  }

  const current =
    state.sessionId === activeSessionId
      ? state
      : {
          sessionId: activeSessionId,
          status: 'loading' as const,
          usage: null,
          error: null,
        }
  const loading = current.status === 'loading'
  const usage = current.usage
  const error = current.error

  const reloadUsage = () => {
    setState((previous) => ({ ...previous, status: 'loading', error: null }))
    setReload((value) => value + 1)
  }

  return (
    <SettingsPage label="使用统计">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading
          title="当前会话用量"
          action={
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={reloadUsage}
              disabled={loading}
            >
              <RefreshCw
                className={cn('size-3.5', loading && 'animate-spin')}
                aria-hidden="true"
              />
              {loading ? '读取中…' : '刷新'}
            </Button>
          }
        />
        <SettingsCard className="gap-4">
          <div className="flex flex-wrap items-center gap-2 text-ui-sm text-foreground-subtle">
            <span>会话：</span>
            <SettingsCode>{activeSessionId}</SettingsCode>
          </div>

          {error !== null && (
            <SettingsBanner
              tone="destructive"
              role="alert"
              className="settings-banner-error"
            >
              <span className="min-w-0 flex-1">
                读取会话用量失败：{error}
              </span>
              <Button
                type="button"
                variant="ghost"
                size="xs"
                onClick={reloadUsage}
              >
                重试
              </Button>
            </SettingsBanner>
          )}

          {usage === null && loading && (
            <SettingsHint>正在读取会话用量…</SettingsHint>
          )}

          {usage !== null && (
            <>
              <div className="settings-usage-grid grid grid-cols-2 gap-3 sm:grid-cols-3">
                {(
                  [
                    ['输入 tokens', formatTokenCount(usage.inputTokens)],
                    ['输出 tokens', formatTokenCount(usage.outputTokens)],
                    ['缓存读取', formatTokenCount(usage.cachedInputTokens)],
                    ['缓存写入', formatTokenCount(usage.cacheWriteInputTokens)],
                    ['成本', formatCost(usage)],
                    ['轮次 / 步数', `${usage.turns} / ${usage.steps}`],
                  ] as const
                ).map(([label, value]) => (
                  <div
                    key={label}
                    className="settings-usage-item flex min-w-0 flex-col gap-1 rounded-lg border border-border/60 bg-surface px-3 py-2.5"
                  >
                    <span className="settings-usage-label text-ui-sm text-foreground-subtle">
                      {label}
                    </span>
                    <span className="settings-usage-value text-ui-lg font-semibold tabular-nums text-foreground">
                      {value}
                    </span>
                  </div>
                ))}
              </div>
              <SettingsHint>统计来自宿主会话投影，设置页只读。</SettingsHint>
            </>
          )}
        </SettingsCard>
      </div>
    </SettingsPage>
  )
}

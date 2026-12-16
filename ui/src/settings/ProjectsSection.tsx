import { useEffect, useState } from 'react'
import { RefreshCw } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Button } from '@/components/ui/button'
import type { SessionSummary } from '../app-shell/types'
import { formatTimestamp } from '../panels/panelUtils'
import { readActiveSessionId } from './share'
import type { SettingsSessionDataApi } from './sessionDataApi'
import {
  SettingsBanner,
  SettingsCard,
  SettingsCode,
  SettingsGroupCard,
  SettingsGroupHeading,
  SettingsHint,
  SettingsInfoRow,
  SettingsPage,
  SettingsTag,
} from './SettingsUi'

interface ProjectsSectionProps {
  api: SettingsSessionDataApi
  workspaceRoot: string | null
  /** Override for tests; defaults to the persisted active session id. */
  activeSessionId?: string | null
}

export function ProjectsSection({
  api,
  workspaceRoot,
  activeSessionId,
}: ProjectsSectionProps) {
  const activeId =
    activeSessionId !== undefined ? activeSessionId : readActiveSessionId()
  const [sessions, setSessions] = useState<SessionSummary[]>([])
  const [loaded, setLoaded] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [reload, setReload] = useState(0)

  useEffect(() => {
    let cancelled = false
    void api
      .listSessions()
      .then((list) => {
        if (!cancelled) {
          setSessions(list)
          setLoaded(true)
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setError(reason instanceof Error ? reason.message : String(reason))
          setLoaded(true)
        }
      })
    return () => {
      cancelled = true
    }
  }, [api, reload])

  const current = sessions.find((session) => session.id === activeId) ?? null
  const loading = !loaded

  const reloadSessions = () => {
    setLoaded(false)
    setError(null)
    setReload((value) => value + 1)
  }

  return (
    <SettingsPage label="项目管理">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading
          title="项目"
          action={
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={reloadSessions}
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
        <SettingsGroupCard>
          <SettingsInfoRow
            label="工作区根目录"
            value={
              workspaceRoot !== null && workspaceRoot.trim().length > 0 ? (
                <SettingsCode>{workspaceRoot}</SettingsCode>
              ) : (
                '未设置（使用会话工作目录）'
              )
            }
          />
          <SettingsInfoRow label="会话数量" value={sessions.length} />
          <SettingsInfoRow
            label="当前会话"
            value={
              activeId === null
                ? '无活跃会话'
                : current !== null
                  ? `${current.title || '未命名会话'} · ${current.id}`
                  : activeId
            }
          />
        </SettingsGroupCard>
      </div>

      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading title="会话" />
        <SettingsCard className="gap-3">
          {error !== null && (
            <SettingsBanner
              tone="destructive"
              role="alert"
              className="settings-banner-error"
            >
              <span className="min-w-0 flex-1">
                读取会话列表失败：{error}
              </span>
              <Button
                type="button"
                variant="ghost"
                size="xs"
                onClick={reloadSessions}
              >
                重试
              </Button>
            </SettingsBanner>
          )}
          {loading && sessions.length === 0 && (
            <SettingsHint>正在读取会话列表…</SettingsHint>
          )}
          {!loading && error === null && sessions.length === 0 && (
            <SettingsHint>暂无会话。</SettingsHint>
          )}
          {sessions.length > 0 && (
            <ul className="settings-session-list flex flex-col gap-2">
              {sessions.map((session) => {
                const active = session.id === activeId
                return (
                  <li
                    key={session.id}
                    className={cn(
                      'settings-session-row flex items-center justify-between gap-3 rounded-lg border px-3 py-2.5',
                      active
                        ? 'is-active border-input-border-focused/50 bg-selected'
                        : 'border-border bg-surface',
                    )}
                  >
                    <span className="settings-session-main flex min-w-0 flex-col gap-0.5">
                      <span className="settings-session-title truncate text-ui-base font-medium text-foreground">
                        {session.title || '未命名会话'}
                      </span>
                      <span className="settings-session-meta truncate text-ui-sm text-foreground-subtle">
                        {session.workspace || '—'} · {session.status} ·{' '}
                        {formatTimestamp(session.updatedAt)}
                      </span>
                    </span>
                    {active && (
                      <SettingsTag
                        tone="info"
                        className="settings-session-current shrink-0"
                      >
                        当前
                      </SettingsTag>
                    )}
                  </li>
                )
              })}
            </ul>
          )}
        </SettingsCard>
      </div>
    </SettingsPage>
  )
}

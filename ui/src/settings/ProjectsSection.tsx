import { useEffect, useState } from 'react'
import type { SessionSummary } from '../app-shell/types'
import { formatTimestamp } from '../panels/panelUtils'
import { readActiveSessionId } from './share'
import type { SettingsSessionDataApi } from './sessionDataApi'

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
    <section className="settings-page" aria-label="项目管理">
      <div className="settings-card">
        <div className="settings-card-head">
          <h2 className="settings-card-title">项目</h2>
          <button
            type="button"
            className="settings-inline-link"
            onClick={reloadSessions}
            disabled={loading}
          >
            {loading ? '读取中…' : '刷新'}
          </button>
        </div>
        <div className="settings-readonly-row">
          <span className="settings-readonly-label">工作区根目录</span>
          <span className="settings-readonly-value">
            {workspaceRoot !== null && workspaceRoot.trim().length > 0 ? (
              <code className="settings-code">{workspaceRoot}</code>
            ) : (
              '未设置（使用会话工作目录）'
            )}
          </span>
        </div>
        <div className="settings-readonly-row">
          <span className="settings-readonly-label">会话数量</span>
          <span className="settings-readonly-value">{sessions.length}</span>
        </div>
        <div className="settings-readonly-row">
          <span className="settings-readonly-label">当前会话</span>
          <span className="settings-readonly-value">
            {activeId === null
              ? '无活跃会话'
              : current !== null
                ? `${current.title || '未命名会话'} · ${current.id}`
                : activeId}
          </span>
        </div>
      </div>

      <div className="settings-card">
        <h2 className="settings-card-title">会话</h2>
        {error !== null && (
          <div className="settings-banner settings-banner-error" role="alert">
            <span>读取会话列表失败：{error}</span>
            <button
              type="button"
              className="settings-inline-link"
              onClick={reloadSessions}
            >
              重试
            </button>
          </div>
        )}
        {loading && sessions.length === 0 && (
          <p className="settings-hint">正在读取会话列表…</p>
        )}
        {!loading && error === null && sessions.length === 0 && (
          <p className="settings-hint">暂无会话。</p>
        )}
        {sessions.length > 0 && (
          <ul className="settings-session-list">
            {sessions.map((session) => (
              <li
                key={session.id}
                className={`settings-session-row ${
                  session.id === activeId ? 'is-active' : ''
                }`}
              >
                <span className="settings-session-main">
                  <span className="settings-session-title">
                    {session.title || '未命名会话'}
                  </span>
                  <span className="settings-session-meta">
                    {session.workspace || '—'} · {session.status} ·{' '}
                    {formatTimestamp(session.updatedAt)}
                  </span>
                </span>
                {session.id === activeId && (
                  <span className="settings-session-current">当前</span>
                )}
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  )
}

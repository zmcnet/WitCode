/**
 * Session rail (264px, ZCode shell proportions) — brand, new-session action,
 * sessions grouped by workspace, and the model/theme/settings footer
 * (decision 0015 §4).
 *
 * The rail stays mounted while collapsed: the shell animates the grid column
 * from 264px to 0 while this component fades its labels and disables pointer
 * events. Narrow windows promote it to a fixed overlay with a scrim.
 */
import { themeLabel } from '../lib/theme'
import {
  formatRelativeTime,
  groupSessions,
} from './sessionList'
import type { SidebarProps } from './types'

const TITLE_MAX_CHARS = 80

function truncateTitle(title: string): string {
  const compact = title.trim().replace(/\s+/g, ' ')
  if (compact.length <= TITLE_MAX_CHARS) return compact
  return `${compact.slice(0, TITLE_MAX_CHARS)}…`
}

function PlusIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <path d="M7 2.5v9M2.5 7h9" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
    </svg>
  )
}

function SettingsIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <circle cx="7" cy="7" r="2.2" fill="none" stroke="currentColor" strokeWidth="1.2" />
      <path
        d="M7 1.5v1.4M7 11.1v1.4M1.5 7h1.4M11.1 7h1.4M3.1 3.1l1 1M9.9 9.9l1 1M10.9 3.1l-1 1M4.1 9.9l-1 1"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinecap="round"
      />
    </svg>
  )
}

function ThemeIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <circle cx="7" cy="7" r="4.5" fill="none" stroke="currentColor" strokeWidth="1.2" />
      <path d="M7 2.5a4.5 4.5 0 0 1 0 9z" fill="currentColor" />
    </svg>
  )
}

export function Sidebar({
  sessions,
  activeId,
  loading,
  onSelect,
  onCreate,
  onOpenSettings,
  inboxCount,
  collapsed,
  theme,
  onCycleTheme,
  providerLabel,
  modelLabel,
}: SidebarProps) {
  const groups = groupSessions(sessions)

  return (
    <aside
      className={`sidebar${collapsed ? ' is-collapsed' : ''}`}
      aria-label="会话侧栏"
      aria-hidden={collapsed || undefined}
      data-collapsed={collapsed ? 'true' : 'false'}
      inert={collapsed || undefined}
    >
      <div className="sidebar-inner">
        <div className="sidebar-head">
          <div className="sidebar-brand">
            <span className="sidebar-mark" aria-hidden="true">
              W
            </span>
            <span className="sidebar-brand-text">
              <strong>WitCode</strong>
              <span>本地会话工作台</span>
            </span>
          </div>
          <button
            type="button"
            className="icon-button"
            aria-label="新建会话"
            title="新建会话"
            onClick={onCreate}
          >
            <PlusIcon />
          </button>
        </div>

        <button type="button" className="sidebar-create" onClick={onCreate}>
          <PlusIcon />
          <span>新建会话</span>
        </button>

        <div className="sidebar-scroll">
          {loading && sessions.length === 0 && (
            <p className="sidebar-hint" role="status">
              加载会话…
            </p>
          )}

          {!loading && sessions.length === 0 && (
            <div className="sidebar-empty">
              <p>暂无会话</p>
              <span>新建一个会话开始工作。</span>
            </div>
          )}

          {groups.map((group) => (
            <section
              className="sidebar-group"
              key={group.workspace.length > 0 ? group.workspace : '__ungrouped'}
              aria-label={group.label}
            >
              <h2
                className="sidebar-group-title"
                title={group.workspace.length > 0 ? group.workspace : undefined}
              >
                <span className="sidebar-group-name">{group.label}</span>
                <span className="sidebar-group-count">{group.sessions.length}</span>
              </h2>
              <ul className="sidebar-list">
                {group.sessions.map((session) => {
                  const isActive = session.id === activeId
                  return (
                    <li key={session.id}>
                      <button
                        type="button"
                        className={`session-row${isActive ? ' is-active' : ''}`}
                        aria-current={isActive ? 'true' : 'false'}
                        title={session.title}
                        data-session-id={session.id}
                        data-running={session.running ? 'true' : 'false'}
                        onClick={() => onSelect(session.id)}
                      >
                        <span className="session-row-main">
                          <span className="session-row-title">
                            {truncateTitle(session.title)}
                          </span>
                          <span className="session-row-meta">
                            {session.running && (
                              <span
                                className="session-running-dot"
                                role="img"
                                aria-label="运行中"
                                title="运行中"
                              />
                            )}
                            <span className="session-row-time">
                              {formatRelativeTime(session.updatedAt)}
                            </span>
                          </span>
                        </span>
                      </button>
                    </li>
                  )
                })}
              </ul>
            </section>
          ))}
        </div>

        <div className="sidebar-foot">
          <div
            className="sidebar-context"
            title={`${providerLabel} / ${modelLabel}`}
          >
            <span className="sidebar-context-label">模型</span>
            <span className="sidebar-provider">{providerLabel}</span>
            <span className="sidebar-model">{modelLabel}</span>
          </div>
          <div className="sidebar-foot-actions">
            <button
              type="button"
              className="sidebar-theme sidebar-foot-item"
              onClick={onCycleTheme}
              title={`主题：${themeLabel(theme)}（点击切换）`}
              aria-label={`切换主题，当前${themeLabel(theme)}`}
            >
              <ThemeIcon />
              <span>{themeLabel(theme)}</span>
            </button>
            <button
              type="button"
              className="sidebar-foot-item sidebar-settings"
              onClick={onOpenSettings}
              aria-label={
                inboxCount > 0 ? `设置，${inboxCount} 条待审批` : '设置'
              }
              title="设置"
            >
              <SettingsIcon />
              <span className="sidebar-settings-label">设置</span>
              {inboxCount > 0 && (
                <span className="sidebar-badge">
                  {inboxCount > 99 ? '99+' : inboxCount}
                </span>
              )}
            </button>
          </div>
        </div>
      </div>
    </aside>
  )
}

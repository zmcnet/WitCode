/**
 * ZCode-style session rail (264px, `--sidebar-w`): brand drag strip, new-task
 * action, sessions grouped by workspace, and the model / theme / settings
 * footer (decision 0015 §4, 0023).
 *
 * The rail stays mounted while collapsed: the shell animates the grid column
 * from 264px to 0 while this component fades its inner content and disables
 * pointer events. Narrow windows promote it to a fixed overlay with a scrim.
 * Legacy `.sidebar*` / `.session-row` classes are retained as behavior/test
 * hooks; visuals are Tailwind utilities over ZCode semantic tokens.
 */
import {
  Folder,
  LoaderCircle,
  MessageCirclePlus,
  Monitor,
  Moon,
  Settings,
  Sparkles,
  Sun,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
import { themeLabel, type ThemeChoice } from '../lib/theme'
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

function ThemeGlyph({ theme }: { theme: ThemeChoice }) {
  const Icon = theme === 'dark' ? Moon : theme === 'light' ? Sun : Monitor
  return <Icon className="size-4 shrink-0" aria-hidden="true" />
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
      className={cn(
        'sidebar flex h-full min-h-0 min-w-0 select-none flex-col overflow-hidden bg-sidebar text-foreground',
        collapsed
          ? 'is-collapsed pointer-events-none'
          : 'border-r border-border/50',
      )}
      aria-label="会话侧栏"
      aria-hidden={collapsed || undefined}
      data-collapsed={collapsed ? 'true' : 'false'}
      inert={collapsed || undefined}
    >
      <div
        className={cn(
          'sidebar-inner flex h-full min-h-0 w-[var(--sidebar-w)] shrink-0 flex-col transition-opacity duration-200 ease-out motion-reduce:transition-none',
          collapsed && 'opacity-0',
        )}
      >
        {/* 48px drag strip: aligns with the Workspace Header row. */}
        <div
          className="sidebar-head flex h-12 shrink-0 items-center gap-2 px-3"
          data-tauri-drag-region
        >
          <div
            className="sidebar-brand flex min-w-0 items-center gap-2"
            data-tauri-drag-region
          >
            <span
              className="sidebar-mark flex size-6 shrink-0 items-center justify-center rounded-md bg-foreground text-background"
              aria-hidden="true"
            >
              <span className="text-ui-xs font-bold leading-none">W</span>
            </span>
            <span className="sidebar-brand-text flex min-w-0 flex-col leading-tight">
              <strong className="truncate text-ui-base font-semibold text-foreground">
                WitCode
              </strong>
              <span className="truncate text-ui-sm text-foreground-subtle">
                本地会话工作台
              </span>
            </span>
          </div>
        </div>

        {/* Primary navigation: full-width ghost action, ZCode NewTaskButtonGroup. */}
        <div className="flex shrink-0 flex-col gap-1 px-2 pb-2 pt-3">
          <button
            type="button"
            className="sidebar-create inline-flex h-8 w-full shrink-0 cursor-pointer items-center gap-2 overflow-hidden rounded-lg px-2.5 text-left text-ui-base text-foreground transition-colors hover:bg-hover active:translate-y-0 motion-reduce:transition-none"
            onClick={onCreate}
          >
            <MessageCirclePlus className="size-4 shrink-0" aria-hidden="true" />
            <span className="truncate">新建会话</span>
          </button>
        </div>

        {/* List header, ZCode ProjectSidebarListHeader rhythm. */}
        <div className="flex min-w-0 shrink-0 items-center gap-1 px-4 pb-2">
          <span className="min-w-0 flex-1 truncate text-ui-base font-medium text-foreground-subtle">
            会话
          </span>
          {sessions.length > 0 && (
            <span className="shrink-0 font-mono text-ui-xs tabular-nums text-foreground-subtlest">
              {sessions.length}
            </span>
          )}
        </div>

        <div className="sidebar-scroll flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-2 pb-3">
          {loading && sessions.length === 0 && (
            <p
              className="sidebar-hint px-2.5 py-2 text-ui-sm text-foreground-subtle"
              role="status"
            >
              加载会话…
            </p>
          )}

          {!loading && sessions.length === 0 && (
            <div className="sidebar-empty mx-1 rounded-lg border border-border/60 px-3 py-4 text-ui-sm text-foreground-subtle">
              <p className="mb-0.5 font-medium text-foreground">暂无会话</p>
              <span className="text-ui-xs text-foreground-subtlest">
                新建一个会话开始工作。
              </span>
            </div>
          )}

          {groups.map((group) => (
            <section
              className="sidebar-group flex flex-col gap-0.5"
              key={group.workspace.length > 0 ? group.workspace : '__ungrouped'}
              aria-label={group.label}
            >
              <h2
                className="sidebar-group-title flex h-7 items-center justify-between gap-2 px-2.5 text-ui-sm font-medium text-foreground-subtle"
                title={group.workspace.length > 0 ? group.workspace : undefined}
              >
                <span className="sidebar-group-name flex min-w-0 items-center gap-1.5">
                  <Folder
                    className="size-3.5 shrink-0 text-foreground-subtlest"
                    aria-hidden="true"
                  />
                  <span className="truncate">{group.label}</span>
                </span>
                <span className="sidebar-group-count inline-flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-surface px-1 font-mono text-ui-xs leading-none tabular-nums text-foreground-subtlest">
                  {group.sessions.length}
                </span>
              </h2>
              <ul className="sidebar-list flex flex-col gap-0.5">
                {group.sessions.map((session) => {
                  const isActive = session.id === activeId
                  return (
                    <li key={session.id}>
                      <button
                        type="button"
                        className={cn(
                          'session-row group/session flex min-h-8 w-full cursor-pointer items-center gap-2 rounded-lg py-1 pl-2.5 pr-2 text-left transition-colors motion-reduce:transition-none',
                          isActive
                            ? 'is-active bg-selected text-foreground'
                            : 'text-foreground-subtle hover:bg-hover hover:text-foreground',
                        )}
                        aria-current={isActive ? 'true' : 'false'}
                        title={session.title}
                        data-session-id={session.id}
                        data-running={session.running ? 'true' : 'false'}
                        onClick={() => onSelect(session.id)}
                      >
                        <span className="flex size-4 shrink-0 items-center justify-center">
                          {session.running && (
                            <span
                              className="session-running-indicator inline-flex size-4 items-center justify-center"
                              role="img"
                              aria-label="运行中"
                              title="运行中"
                            >
                              <LoaderCircle
                                className="size-3.5 animate-spin text-foreground-subtle motion-reduce:animate-none"
                                aria-hidden="true"
                              />
                            </span>
                          )}
                        </span>
                        <span className="session-row-title min-w-0 flex-1 truncate text-ui-base">
                          {truncateTitle(session.title)}
                        </span>
                        <span className="session-row-meta flex shrink-0 items-center gap-1 tabular-nums">
                          <span className="session-row-time text-ui-xs text-foreground-subtlest">
                            {formatRelativeTime(session.updatedAt)}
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

        {/* Footer, ZCode WorkspaceSidebarFooter: model context + ghost actions. */}
        <div className="sidebar-foot flex shrink-0 flex-col gap-2 border-t border-border/50 px-2 py-2">
          <div
            className="sidebar-context flex min-w-0 items-center gap-2 px-2 py-1"
            title={`${providerLabel} / ${modelLabel}`}
          >
            <span
              className="sidebar-context-label flex size-6 shrink-0 items-center justify-center rounded-md bg-surface text-foreground-subtle"
              aria-hidden="true"
            >
              <Sparkles className="size-3.5" />
            </span>
            <span className="flex min-w-0 flex-1 flex-col leading-tight">
              <span className="sidebar-provider truncate text-ui-sm font-medium text-foreground">
                {providerLabel}
              </span>
              <span className="sidebar-model truncate font-mono text-ui-xs text-foreground-subtle">
                {modelLabel}
              </span>
            </span>
          </div>
          <div className="sidebar-foot-actions flex items-center gap-1">
            <button
              type="button"
              className="sidebar-theme sidebar-foot-item flex h-8 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-lg px-2.5 text-left text-ui-sm text-foreground-subtle transition-colors hover:bg-hover hover:text-foreground motion-reduce:transition-none"
              onClick={onCycleTheme}
              title={`主题：${themeLabel(theme)}（点击切换）`}
              aria-label={`切换主题，当前${themeLabel(theme)}`}
            >
              <ThemeGlyph theme={theme} />
              <span className="truncate">{themeLabel(theme)}</span>
            </button>
            <button
              type="button"
              className="sidebar-settings sidebar-foot-item flex h-8 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-lg px-2.5 text-left text-ui-sm text-foreground-subtle transition-colors hover:bg-hover hover:text-foreground motion-reduce:transition-none"
              onClick={onOpenSettings}
              aria-label={
                inboxCount > 0 ? `设置，${inboxCount} 条待审批` : '设置'
              }
              title="设置"
            >
              <Settings className="size-4 shrink-0" aria-hidden="true" />
              <span className="sidebar-settings-label truncate">设置</span>
              {inboxCount > 0 && (
                <span className="sidebar-badge ml-auto inline-flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-warning px-1 text-ui-xs font-semibold leading-none text-warning-foreground">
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

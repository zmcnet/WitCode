/** Left navigation column: brand, read-only notice, session facts and turn outline. */
import {
  BrandMark,
  IconClose,
  IconFolder,
  IconLock,
  IconPanelLeft,
  IconPanelRight,
  ThemeIcon,
} from './Icons'
import {
  statusLabel,
  statusTone,
  type SharePayload,
} from './types'
import { themeLabel, type ThemeChoice } from './webTheme'

export interface OutlineEntry {
  turnIndex: number
  messageIndex: number
  label: string
}

export interface WebSidebarProps {
  payload: SharePayload
  collapsed: boolean
  drawer: boolean
  /** Closed drawer content must not receive focus or pointer input. */
  inert: boolean
  detailsOpen: boolean
  theme: ThemeChoice
  activeTurn: number | null
  outline: readonly OutlineEntry[]
  onToggleSidebar: () => void
  onToggleDetails: () => void
  onCycleTheme: () => void
  onSelectMessage: (index: number) => void
}

export function WebSidebar({
  payload,
  collapsed,
  drawer,
  inert,
  detailsOpen,
  theme,
  activeTurn,
  outline,
  onToggleSidebar,
  onToggleDetails,
  onCycleTheme,
  onSelectMessage,
}: WebSidebarProps) {
  const title = payload.title.trim() === '' ? '未命名会话' : payload.title.trim()
  const workspace = payload.workspace.trim()
  const identity = (
    <div className="web-brand-identity">
      <BrandMark size={collapsed ? 24 : 28} />
      {!collapsed && (
        <span className="web-brand-text">
          <strong>WitCode</strong>
          <span>Web 分享</span>
        </span>
      )}
    </div>
  )

  if (collapsed) {
    return (
      <aside className="web-sidebar" aria-label="会话导航" inert={inert ? true : undefined}>
        <div className="web-rail">
          <div className="web-rail-brand" aria-label="WitCode">
            {identity}
          </div>
          <button
            type="button"
            className="web-rail-button"
            aria-label="展开侧栏"
            title="展开侧栏"
            onClick={onToggleSidebar}
          >
            <IconPanelLeft />
          </button>
          <button
            type="button"
            className="web-rail-button"
            aria-label={detailsOpen ? '关闭详情面板' : '打开详情面板'}
            aria-pressed={detailsOpen}
            title="详情面板"
            onClick={onToggleDetails}
          >
            <IconPanelRight />
          </button>
          <button
            type="button"
            className="web-rail-button"
            aria-label={`切换主题（当前：${themeLabel(theme)}）`}
            title={`主题：${themeLabel(theme)}`}
            onClick={onCycleTheme}
          >
            <ThemeIcon choice={theme} />
          </button>
          <div className="web-rail-spacer" />
          <span
            className="web-rail-status"
            data-tone={statusTone(payload.status)}
            title={`${statusLabel(payload.status)} · 本机只读`}
          />
        </div>
      </aside>
    )
  }

  return (
    <aside className="web-sidebar" aria-label="会话导航" inert={inert ? true : undefined}>
      <div className="web-sidebar-top">
        {identity}
        <button
          type="button"
          className="web-icon-button web-sidebar-toggle"
          aria-label={drawer ? '关闭导航' : '收起侧栏'}
          onClick={onToggleSidebar}
        >
          {drawer ? <IconClose /> : <IconPanelLeft />}
        </button>
      </div>

      <div className="web-share-card">
        <div className="web-share-card-heading">
          <IconLock size={14} />
          <strong>只读分享</strong>
        </div>
        <p>本机访问 · 不接受输入，也不执行任何操作</p>
      </div>

      <section className="web-sidebar-section" aria-label="会话信息">
        <div className="web-section-label">会话</div>
        <h2 className="web-session-title" title={title}>
          {title}
        </h2>
        <div className="web-session-fact">
          <IconFolder size={14} />
          <span title={workspace || '未记录工作区'}>{workspace || '未记录工作区'}</span>
        </div>
        <div className="web-session-fact">
          <span className="web-status-dot" data-tone={statusTone(payload.status)} aria-hidden="true" />
          <span>
            {statusLabel(payload.status)} · {payload.messages.length} 条记录
          </span>
        </div>
      </section>

      <nav className="web-outline" aria-label="对话目录">
        <div className="web-section-label">目录</div>
        {outline.length === 0 ? (
          <p className="web-outline-empty">暂无用户消息</p>
        ) : (
          <ol className="web-outline-list">
            {outline.map(entry => {
              const active = activeTurn === entry.turnIndex
              return (
                <li key={`${entry.turnIndex}:${entry.messageIndex}`}>
                  <button
                    type="button"
                    className="web-outline-item"
                    data-active={active ? 'true' : 'false'}
                    aria-label={`第 ${entry.turnIndex} 轮：${entry.label}`}
                    aria-current={active ? 'location' : undefined}
                    onClick={() => onSelectMessage(entry.messageIndex)}
                  >
                    <span className="web-outline-index">
                      {String(entry.turnIndex).padStart(2, '0')}
                    </span>
                    <span className="web-outline-label">{entry.label}</span>
                  </button>
                </li>
              )
            })}
          </ol>
        )}
      </nav>

      <div className="web-sidebar-footer">
        <button type="button" className="web-footer-action" onClick={onCycleTheme}>
          <ThemeIcon choice={theme} />
          <span>{themeLabel(theme)}</span>
        </button>
        <button type="button" className="web-footer-action" onClick={onToggleDetails}>
          <IconPanelRight />
          <span>{detailsOpen ? '关闭详情' : '打开详情'}</span>
        </button>
        <div className="web-footer-note">
          <span className="web-status-dot" data-tone="idle" aria-hidden="true" />
          <span>{payload.executionLocation || '本机 · 只读'}</span>
        </div>
        <div className="web-footer-signature">WitCode Web · 只读投影</div>
      </div>
    </aside>
  )
}

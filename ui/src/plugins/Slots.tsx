import { MarkdownText } from '../chat/markdown'
import type { InstalledPlugin, SlotContent, SlotView } from './types'

export type SlotRenderState =
  | { status: 'loading' }
  | { status: 'ok'; content: SlotContent }
  | { status: 'error'; message: string }

export interface SlotListProps {
  slots: SlotView[]
  installed: InstalledPlugin[]
  pluginsLoading: boolean
  contents: Readonly<Record<string, SlotRenderState>>
  loading: boolean
  error: string | null
  onRetry: () => void
}

/**
 * Trusted+enabled slot cards. The host already filters `slot_list`, but the
 * UI checks trust/enabled again before showing any rendered content: a
 * pending or disabled plugin never leaks its slot body into the panel.
 */
export function SlotList({
  slots,
  installed,
  pluginsLoading,
  contents,
  loading,
  error,
  onRetry,
}: SlotListProps) {
  return (
    <section className="plugin-section" aria-label="插件卡片">
      <div className="plugin-section-head">
        <h3 className="plugin-section-title">插件卡片 · {slots.length}</h3>
        <button
          type="button"
          className="plugin-link-button"
          onClick={onRetry}
          disabled={loading}
        >
          {loading ? '加载中…' : '刷新卡片'}
        </button>
      </div>

      {loading && slots.length === 0 && (
        <p className="plugin-hint">正在加载插件卡片…</p>
      )}

      {error !== null && (
        <div className="plugin-error" role="alert">
          <span>插件卡片加载失败：{error}</span>
          <button type="button" className="plugin-link-button" onClick={onRetry}>
            重试
          </button>
        </div>
      )}

      {!loading && error === null && slots.length === 0 && (
        <p className="plugin-hint">
          没有可渲染的卡片；slot 只来自已信任且已启用的插件。
        </p>
      )}

      {slots.length > 0 && (
        <ul className="plugin-slot-list">
          {slots.map((slot) => {
            const plugin = installed.find((item) => item.id === slot.pluginId)
            const state = contents[slot.id]
            const blockedReason =
              plugin === undefined
                ? pluginsLoading
                  ? '正在确认插件状态…'
                  : '插件未安装或状态未知，不渲染内容。'
                : plugin.trust !== 'trusted'
                  ? '插件待信任，不渲染内容。'
                  : !plugin.enabled
                    ? '插件已禁用，不渲染内容。'
                    : null

            return (
              <li
                key={slot.id}
                className="plugin-slot"
                aria-label={`插件卡片 ${slot.title}`}
                data-slot-id={slot.id}
              >
                <div className="plugin-slot-head">
                  <span className="plugin-slot-title">{slot.title}</span>
                  <span className="plugin-chip plugin-chip-muted">
                    {slot.scope || 'session'}
                  </span>
                  {slot.cardinality !== 'one' && (
                    <span className="plugin-chip plugin-chip-muted">
                      {slot.cardinality}
                    </span>
                  )}
                </div>
                <div className="plugin-slot-origin">
                  插件{' '}
                  <code className="plugin-code" data-plugin-id={slot.pluginId}>
                    {slot.pluginId || '—'}
                  </code>
                  {slot.slot.length > 0 && (
                    <span className="plugin-hint"> · {slot.slot}</span>
                  )}
                </div>

                {blockedReason !== null ? (
                  <p className="plugin-slot-blocked">{blockedReason}</p>
                ) : state === undefined || state.status === 'loading' ? (
                  <p className="plugin-hint">正在渲染卡片…</p>
                ) : state.status === 'error' ? (
                  <div className="plugin-error" role="alert">
                    <span>卡片渲染失败：{state.message}</span>
                    <button
                      type="button"
                      className="plugin-link-button"
                      onClick={onRetry}
                    >
                      重试
                    </button>
                  </div>
                ) : (
                  <div className="plugin-slot-body">
                    {state.content.markdown.trim().length === 0 ? (
                      <p className="plugin-hint">卡片没有内容。</p>
                    ) : (
                      <MarkdownText text={state.content.markdown} />
                    )}
                  </div>
                )}
              </li>
            )
          })}
        </ul>
      )}
    </section>
  )
}

import { RefreshCw, Shapes } from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import { MarkdownText } from '../chat/markdown'
import {
  chipBaseClass,
  codeClass,
  errorAlertClass,
  ghostActionClass,
  hintClass,
  neutralChipClass,
  sectionHeaderClass,
  sectionTitleClass,
} from '../panels/fieldStyles'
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
    <section
      className="plugin-section flex min-w-0 flex-col gap-2"
      aria-label="插件卡片"
    >
      <div className={sectionHeaderClass}>
        <h3 className={cn('plugin-section-title', sectionTitleClass)}>
          <Shapes
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          插件卡片 · {slots.length}
        </h3>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className={cn('plugin-link-button', ghostActionClass)}
          onClick={onRetry}
          disabled={loading}
        >
          <RefreshCw className="size-3" aria-hidden="true" />
          {loading ? '加载中…' : '刷新卡片'}
        </Button>
      </div>

      {loading && slots.length === 0 && (
        <p className={cn('plugin-hint', hintClass)}>正在加载插件卡片…</p>
      )}

      {error !== null && (
        <div className={cn('plugin-error', errorAlertClass)} role="alert">
          <span>插件卡片加载失败：{error}</span>
          <Button
            type="button"
            variant="outline"
            size="xs"
            className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            onClick={onRetry}
          >
            重试
          </Button>
        </div>
      )}

      {!loading && error === null && slots.length === 0 && (
        <p className={cn('plugin-hint', hintClass)}>
          没有可渲染的卡片；slot 只来自已信任且已启用的插件。
        </p>
      )}

      {slots.length > 0 && (
        <ul className="plugin-slot-list flex min-w-0 flex-col gap-2">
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
                className="plugin-slot flex min-w-0 flex-col gap-2 rounded-xl border border-border bg-card p-3"
                aria-label={`插件卡片 ${slot.title}`}
                data-slot-id={slot.id}
              >
                <div className="plugin-slot-head flex min-w-0 flex-wrap items-center gap-1.5">
                  <span className="plugin-slot-title text-ui-sm font-medium text-foreground">
                    {slot.title}
                  </span>
                  <span
                    className={cn(
                      'plugin-chip plugin-chip-muted',
                      chipBaseClass,
                      neutralChipClass,
                    )}
                  >
                    {slot.scope || 'session'}
                  </span>
                  {slot.cardinality !== 'one' && (
                    <span
                      className={cn(
                        'plugin-chip plugin-chip-muted',
                        chipBaseClass,
                        neutralChipClass,
                      )}
                    >
                      {slot.cardinality}
                    </span>
                  )}
                </div>
                <div className="plugin-slot-origin flex min-w-0 flex-wrap items-center gap-1 text-ui-2xs text-foreground-subtle">
                  插件{' '}
                  <code
                    className={cn('plugin-code', codeClass)}
                    data-plugin-id={slot.pluginId}
                  >
                    {slot.pluginId || '—'}
                  </code>
                  {slot.slot.length > 0 && (
                    <span className={cn('plugin-hint', hintClass)}>
                      {' '}
                      · {slot.slot}
                    </span>
                  )}
                </div>

                {blockedReason !== null ? (
                  <p className="plugin-slot-blocked m-0 rounded-md border border-dashed border-border bg-surface px-2.5 py-1.5 text-ui-xs text-foreground-subtle">
                    {blockedReason}
                  </p>
                ) : state === undefined || state.status === 'loading' ? (
                  <p className={cn('plugin-hint', hintClass)}>
                    正在渲染卡片…
                  </p>
                ) : state.status === 'error' ? (
                  <div
                    className={cn('plugin-error', errorAlertClass)}
                    role="alert"
                  >
                    <span>卡片渲染失败：{state.message}</span>
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
                      onClick={onRetry}
                    >
                      重试
                    </Button>
                  </div>
                ) : (
                  <div className="plugin-slot-body min-w-0 border-t border-border/50 pt-2 text-ui-xs leading-5 text-foreground-subtle">
                    {state.content.markdown.trim().length === 0 ? (
                      <p className={cn('plugin-hint', hintClass)}>
                        卡片没有内容。
                      </p>
                    ) : (
                      <MarkdownText text={state.content.markdown} />
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  )
}

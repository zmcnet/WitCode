import { useEffect, useId, useState } from 'react'
import { KeyRound, X } from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import {
  codeClass,
  errorBoxClass,
  fieldLabelClass,
  hintClass,
  nativeCheckboxClass,
  warningAlertClass,
} from '../panels/fieldStyles'
import {
  GRANT_OPTIONS,
  normalizeGrantHierarchy,
  type GrantKey,
  type PluginGrants,
} from './types'

export interface GrantDialogProps {
  pluginId: string
  initial: PluginGrants
  consentedRevision: number
  consentRevision: number
  busy: boolean
  error: string | null
  onSave: (grants: PluginGrants) => void
  onClose: () => void
}

/**
 * Consent editor for one plugin. The tier chain is enforced in the UI:
 * `fullAccess` implies `write` implies `read`; the host re-validates anyway.
 */
export function GrantDialog({
  pluginId,
  initial,
  consentedRevision,
  consentRevision,
  busy,
  error,
  onSave,
  onClose,
}: GrantDialogProps) {
  const baseId = useId()
  const [grants, setGrants] = useState<PluginGrants>(() =>
    normalizeGrantHierarchy(initial),
  )

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || busy) return
      onClose()
    }
    document.addEventListener('keydown', handleKeyDown)
    return () => document.removeEventListener('keydown', handleKeyDown)
  }, [busy, onClose])

  const readChecked =
    grants.sessionsRead || grants.sessionsWrite || grants.sessionsFullAccess
  const writeChecked = grants.sessionsWrite || grants.sessionsFullAccess
  const readDisabled = writeChecked
  const writeDisabled = grants.sessionsFullAccess

  const toggle = (key: GrantKey, checked: boolean) => {
    setGrants((current) => {
      switch (key) {
        case 'sessionsRead':
          return { ...current, sessionsRead: checked }
        case 'sessionsWrite':
          return {
            ...current,
            sessionsWrite: checked,
            sessionsRead: checked ? true : current.sessionsRead,
          }
        case 'sessionsFullAccess':
          return {
            ...current,
            sessionsFullAccess: checked,
            sessionsWrite: checked ? true : current.sessionsWrite,
            sessionsRead: checked ? true : current.sessionsRead,
          }
        default:
          return { ...current, [key]: checked }
      }
    })
  }

  return (
    <div
      className="plugin-dialog-backdrop fixed inset-0 z-80 flex items-center justify-center bg-black/50 p-6 backdrop-blur-xs"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onClose()
      }}
    >
      <div
        className="plugin-dialog flex max-h-[min(80vh,640px)] w-full max-w-md flex-col gap-3 overflow-y-auto rounded-2xl border border-popover-border bg-popover p-4 text-foreground shadow-xl outline-none"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${baseId}-title`}
      >
        <header className="plugin-dialog-head flex items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <h4
              id={`${baseId}-title`}
              className="plugin-dialog-title m-0 flex items-center gap-1.5 text-ui-lg font-medium text-foreground"
            >
              <KeyRound
                className="size-4 text-foreground-subtle"
                aria-hidden="true"
              />
              插件授权
            </h4>
            <code className={cn('plugin-code', codeClass, 'self-start')}>
              {pluginId}
            </code>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            className="plugin-link-button shrink-0"
            aria-label="关闭授权对话框"
            disabled={busy}
            onClick={onClose}
          >
            <X className="size-3.5" aria-hidden="true" />
          </Button>
        </header>

        <p className={cn('plugin-hint', hintClass)}>
          授权只能由你显式开启；权限档位为
          sessions.read ⊂ sessions.write ⊂ sessions.fullAccess。
        </p>
        <p className={cn('plugin-hint', hintClass)}>
          授权会写入本地安装记录，重启后保留；能力范围外的调用仍会被宿主拒绝。
        </p>

        {consentRevision > consentedRevision && (
          <div
            className={cn(
              'plugin-consent-warning',
              warningAlertClass,
              'block',
            )}
            role="status"
          >
            插件声明已更新：consent revision {consentedRevision} →{' '}
            {consentRevision}。保存即确认新修订。
          </div>
        )}

        <fieldset className="plugin-grant-list flex min-w-0 flex-col gap-1 rounded-xl border border-border bg-surface p-2.5">
          <legend className={cn('plugin-label px-1', fieldLabelClass)}>
            可授予能力
          </legend>
          {GRANT_OPTIONS.map((option) => {
            const checked =
              option.key === 'sessionsRead'
                ? readChecked
                : option.key === 'sessionsWrite'
                  ? writeChecked
                  : grants[option.key]
            const disabled =
              option.key === 'sessionsRead'
                ? readDisabled
                : option.key === 'sessionsWrite'
                  ? writeDisabled
                  : false
            return (
              <label
                key={option.key}
                className={cn(
                  'plugin-grant-option flex items-start gap-2.5 rounded-md px-1.5 py-1.5 transition-colors',
                  disabled || busy
                    ? 'cursor-default opacity-70'
                    : 'cursor-pointer hover:bg-hover',
                )}
              >
                <input
                  type="checkbox"
                  className={cn('mt-0.5', nativeCheckboxClass)}
                  checked={checked}
                  disabled={disabled || busy}
                  onChange={(event) => toggle(option.key, event.target.checked)}
                />
                <span className="plugin-grant-text flex min-w-0 flex-col gap-0.5">
                  <span className="plugin-grant-label text-ui-sm font-medium text-foreground">
                    {option.label}
                  </span>
                  <span className="plugin-grant-hint text-ui-2xs leading-4 text-foreground-subtle">
                    {option.hint}
                  </span>
                </span>
              </label>
            )
          })}
        </fieldset>

        {error !== null && (
          <div className={cn('plugin-error', errorBoxClass)} role="alert">
            {error}
          </div>
        )}

        <div className="plugin-dialog-actions flex justify-end gap-1.5">
          <Button
            type="button"
            size="sm"
            className="plugin-primary h-7 px-3 text-ui-sm"
            disabled={busy}
            onClick={() => onSave(normalizeGrantHierarchy(grants))}
          >
            {busy ? '保存中…' : '保存授权'}
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="plugin-secondary h-7 px-3 text-ui-sm"
            disabled={busy}
            onClick={onClose}
          >
            取消
          </Button>
        </div>
      </div>
    </div>
  )
}

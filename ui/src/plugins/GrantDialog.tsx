import { useEffect, useId, useState } from 'react'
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
      className="plugin-dialog-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onClose()
      }}
    >
      <div
        className="plugin-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${baseId}-title`}
      >
        <header className="plugin-dialog-head">
          <div>
            <h4 id={`${baseId}-title`} className="plugin-dialog-title">
              插件授权
            </h4>
            <code className="plugin-code">{pluginId}</code>
          </div>
          <button
            type="button"
            className="plugin-link-button"
            aria-label="关闭授权对话框"
            disabled={busy}
            onClick={onClose}
          >
            关闭
          </button>
        </header>

        <p className="plugin-hint">
          授权只能由你显式开启；权限档位为
          sessions.read ⊂ sessions.write ⊂ sessions.fullAccess。
        </p>
        <p className="plugin-hint">
          授权会写入本地安装记录，重启后保留；能力范围外的调用仍会被宿主拒绝。
        </p>

        {consentRevision > consentedRevision && (
          <div className="plugin-consent-warning" role="status">
            插件声明已更新：consent revision {consentedRevision} →{' '}
            {consentRevision}。保存即确认新修订。
          </div>
        )}

        <fieldset className="plugin-grant-list">
          <legend className="plugin-label">可授予能力</legend>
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
              <label key={option.key} className="plugin-grant-option">
                <input
                  type="checkbox"
                  checked={checked}
                  disabled={disabled || busy}
                  onChange={(event) => toggle(option.key, event.target.checked)}
                />
                <span className="plugin-grant-text">
                  <span className="plugin-grant-label">{option.label}</span>
                  <span className="plugin-grant-hint">{option.hint}</span>
                </span>
              </label>
            )
          })}
        </fieldset>

        {error !== null && (
          <div className="plugin-error" role="alert">
            {error}
          </div>
        )}

        <div className="plugin-dialog-actions">
          <button
            type="button"
            className="plugin-primary"
            disabled={busy}
            onClick={() => onSave(normalizeGrantHierarchy(grants))}
          >
            {busy ? '保存中…' : '保存授权'}
          </button>
          <button
            type="button"
            className="plugin-secondary"
            disabled={busy}
            onClick={onClose}
          >
            取消
          </button>
        </div>
      </div>
    </div>
  )
}

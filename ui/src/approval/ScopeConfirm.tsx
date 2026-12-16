import { useId } from 'react'
import { cn } from '../components/lib/utils'
import { SCOPE_DESCRIPTIONS, SCOPE_LABELS, SCOPE_ORDER } from './labels'
import type { ApprovalScope } from './types'

interface ScopeConfirmProps {
  scope: ApprovalScope
  onScopeChange: (scope: ApprovalScope) => void
  confirmed: boolean
  onConfirmedChange: (confirmed: boolean) => void
  disabled?: boolean
}

/**
 * Scope picker for session grants. Workspace/user scopes persist across
 * sessions, so they stay disabled behind an explicit second confirmation.
 */
export function ScopeConfirm({
  scope,
  onScopeChange,
  confirmed,
  onConfirmedChange,
  disabled = false,
}: ScopeConfirmProps) {
  const groupName = useId()

  return (
    <fieldset
      className="approval-scope m-0 flex min-w-0 flex-col gap-2 border-0 p-0"
      disabled={disabled}
    >
      <legend className="approval-field-label mb-1 p-0 text-ui-xs font-medium text-foreground-subtlest">
        批准作用域
      </legend>
      <div className="approval-scope-options grid grid-cols-1 gap-1.5">
        {SCOPE_ORDER.map((option) => {
          const active = scope === option
          return (
            <label
              key={option}
              className={cn(
                'approval-scope-option flex cursor-pointer items-start gap-2 rounded-lg border px-2.5 py-2 text-ui-sm transition-colors',
                active
                  ? 'approval-scope-option-active border-brand/60 bg-surface'
                  : 'border-border bg-background hover:border-border-hover hover:bg-hover',
                disabled && 'cursor-not-allowed opacity-60',
              )}
            >
              <input
                type="radio"
                className="mt-0.5 size-3.5 shrink-0 accent-brand"
                name={groupName}
                value={option}
                checked={active}
                disabled={disabled}
                onChange={() => onScopeChange(option)}
              />
              <span className="approval-scope-text flex min-w-0 flex-col gap-0.5">
                <span className="approval-scope-name text-ui-sm font-medium text-foreground">
                  {SCOPE_LABELS[option]}
                </span>
                <span className="approval-scope-desc text-ui-xs leading-relaxed text-foreground-subtle">
                  {SCOPE_DESCRIPTIONS[option]}
                </span>
              </span>
            </label>
          )
        })}
      </div>

      {scope !== 'session' && (
        <label className="approval-confirm-check flex cursor-pointer items-start gap-2 rounded-lg border border-warning/30 bg-warning-surface px-2.5 py-2 text-ui-sm leading-relaxed text-warning-surface-foreground">
          <input
            type="checkbox"
            className="mt-0.5 size-3.5 shrink-0 accent-warning"
            checked={confirmed}
            disabled={disabled}
            onChange={(event) => onConfirmedChange(event.target.checked)}
          />
          <span>我了解该授权会跨会话生效，确认记住（二次确认）</span>
        </label>
      )}
    </fieldset>
  )
}

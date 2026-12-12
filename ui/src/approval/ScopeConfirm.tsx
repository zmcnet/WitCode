import { useId } from 'react'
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
    <fieldset className="approval-scope" disabled={disabled}>
      <legend className="approval-field-label">批准作用域</legend>
      <div className="approval-scope-options">
        {SCOPE_ORDER.map((option) => (
          <label
            key={option}
            className={`approval-scope-option ${
              scope === option ? 'approval-scope-option-active' : ''
            }`}
          >
            <input
              type="radio"
              name={groupName}
              value={option}
              checked={scope === option}
              disabled={disabled}
              onChange={() => onScopeChange(option)}
            />
            <span className="approval-scope-text">
              <span className="approval-scope-name">
                {SCOPE_LABELS[option]}
              </span>
              <span className="approval-scope-desc">
                {SCOPE_DESCRIPTIONS[option]}
              </span>
            </span>
          </label>
        ))}
      </div>

      {scope !== 'session' && (
        <label className="approval-confirm-check">
          <input
            type="checkbox"
            checked={confirmed}
            disabled={disabled}
            onChange={(event) => onConfirmedChange(event.target.checked)}
          />
          <span>
            我了解该授权会跨会话生效，确认记住（二次确认）
          </span>
        </label>
      )}
    </fieldset>
  )
}

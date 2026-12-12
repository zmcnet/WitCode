import type { ReactNode } from 'react'

export interface PanelEmptyProps {
  title: string
  hint: string
  /** Optional 16px glyph; defaults to an empty-circle mark. */
  icon?: ReactNode
}

/**
 * Shared empty state for the side-panel tabs. Keeps the icon tile, title and
 * hint on the same rhythm as the panel cards so switching tabs does not make
 * the panel jump between different empty layouts.
 */
export function PanelEmpty({ title, hint, icon }: PanelEmptyProps) {
  return (
    <div className="panel-empty" role="status">
      <span className="panel-empty-mark" aria-hidden="true">
        {icon ?? (
          <svg
            width="18"
            height="18"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            focusable="false"
          >
            <circle cx="12" cy="12" r="8.5" />
            <path d="M8.5 12h7" />
          </svg>
        )}
      </span>
      <p className="panel-empty-title">{title}</p>
      <p className="panel-empty-hint">{hint}</p>
    </div>
  )
}

export interface PlaceholderSectionProps {
  title: string
  hint: string
}

/**
 * Explicit empty capability page. It never renders controls because the
 * ability does not exist yet; the copy says so instead of faking a toggle.
 */
export function PlaceholderSection({ title, hint }: PlaceholderSectionProps) {
  return (
    <section className="settings-page" aria-label={title}>
      <div className="settings-placeholder" role="status">
        <span className="settings-placeholder-mark" aria-hidden="true">
          <svg
            width="20"
            height="20"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            focusable="false"
          >
            <circle cx="12" cy="12" r="8.5" />
            <path d="M12 8v5M12 16h.01" />
          </svg>
        </span>
        <h2 className="settings-placeholder-title">该能力尚未实现</h2>
        <p className="settings-placeholder-hint">{hint}</p>
      </div>
    </section>
  )
}

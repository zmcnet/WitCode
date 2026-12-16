import { CircleAlert } from 'lucide-react'
import { SettingsPage } from './SettingsUi'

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
    <SettingsPage label={title}>
      <div
        className="settings-placeholder flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-border bg-card px-4 py-14 text-center"
        role="status"
      >
        <span
          className="settings-placeholder-mark flex size-10 items-center justify-center rounded-lg bg-surface text-foreground-subtle"
          aria-hidden="true"
        >
          <CircleAlert className="size-5" />
        </span>
        <h2 className="settings-placeholder-title text-ui-base font-medium text-foreground">
          该能力尚未实现
        </h2>
        <p className="settings-placeholder-hint max-w-md text-ui-sm leading-5 text-foreground-subtle">
          {hint}
        </p>
      </div>
    </SettingsPage>
  )
}

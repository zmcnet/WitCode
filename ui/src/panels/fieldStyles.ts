/**
 * Shared ZCode-styled utility recipes for the right-hand panel tabs.
 *
 * Kept as plain strings (not a CSS framework layer) so every tab uses the same
 * card rhythm, semantic feedback surfaces and `text-ui-*` typography while
 * Tailwind still owns the cascade.
 */

export const nativeSelectClass =
  'h-7 w-full min-w-0 rounded-md border border-input-border bg-input px-2 text-ui-sm text-foreground outline-none transition-colors hover:border-input-border-hover focus-visible:border-input-border-focused disabled:pointer-events-none disabled:opacity-50'

export const nativeCheckboxClass =
  'size-3.5 shrink-0 cursor-pointer accent-primary disabled:cursor-not-allowed disabled:opacity-50'

export const fieldLabelClass = 'text-ui-xs font-medium text-foreground-subtle'

export const hintClass = 'm-0 text-ui-xs leading-5 text-foreground-subtle'

export const sectionCardClass =
  'flex min-w-0 flex-col gap-2.5 rounded-xl border border-border bg-card p-3'

export const sectionHeaderClass =
  'flex min-w-0 items-center justify-between gap-2'

export const sectionTitleClass =
  'flex min-w-0 items-center gap-1.5 text-ui-base font-medium text-foreground'

export const ghostActionClass =
  'h-6 gap-1 px-1.5 text-ui-xs text-foreground-subtle hover:bg-hover hover:text-foreground'

export const chipBaseClass =
  'inline-flex h-5 shrink-0 items-center gap-1 rounded-full border px-1.5 text-ui-2xs font-medium whitespace-nowrap'

export const neutralChipClass = 'border-border bg-surface text-foreground-subtle'
export const successChipClass =
  'border-transparent bg-success-surface text-success-surface-foreground'
export const warningChipClass =
  'border-transparent bg-warning-surface text-warning-surface-foreground'
export const dangerChipClass =
  'border-transparent bg-destructive-surface text-destructive-surface-foreground'
export const infoChipClass =
  'border-transparent bg-interaction-ask-surface text-interaction-ask-foreground'

export const codeClass =
  'rounded bg-surface px-1 py-px font-mono text-ui-2xs text-foreground-subtle break-all'

export const alertBaseClass =
  'flex items-start justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-ui-xs leading-5 break-words'
export const errorAlertClass = `${alertBaseClass} border-destructive/40 bg-destructive-surface text-destructive-surface-foreground`
export const noticeAlertClass = `${alertBaseClass} border-success/30 bg-success-surface text-success-surface-foreground`
export const warningAlertClass = `${alertBaseClass} border-warning/40 bg-warning-surface text-warning-surface-foreground`

export const errorBoxClass =
  'flex flex-col gap-1 rounded-lg border border-destructive/40 bg-destructive-surface p-2 text-ui-xs leading-5 text-destructive-surface-foreground'

export const warningBoxClass =
  'flex flex-col gap-1 rounded-lg border border-warning/40 bg-warning-surface p-2 text-ui-xs leading-5 text-warning-surface-foreground'

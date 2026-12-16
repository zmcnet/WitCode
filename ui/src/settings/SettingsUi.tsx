/**
 * Shared building blocks for the ZCode-style settings pages.
 *
 * Mirrors ZCode's SettingsPageParts / SettingsResourceGroup primitives:
 * - group headings (text-ui-lg semibold) above cards;
 * - `rounded-xl border border-border bg-card` group cards with rows;
 * - ZCode form controls (Label + Input/Select/Textarea/Switch/Checkbox);
 * - semantic status banners/tags built on ZCode tokens.
 */
import type { ComponentProps, ReactNode } from 'react'
import { Check, ChevronDown, CircleAlert, Info } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Badge } from '@/components/ui/badge'
import { Card, CardContent } from '@/components/ui/card'
import { Label } from '@/components/ui/label'

export function SettingsPage({
  label,
  className,
  children,
}: {
  label: string
  className?: string
  children: ReactNode
}) {
  return (
    <section
      className={cn('settings-page flex min-w-0 flex-col gap-8', className)}
      aria-label={label}
    >
      {children}
    </section>
  )
}

export function SettingsGroupHeading({
  title,
  description,
  action,
  className,
}: {
  title: ReactNode
  description?: ReactNode
  action?: ReactNode
  className?: string
}) {
  return (
    <div
      className={cn(
        'flex flex-wrap items-start justify-between gap-3',
        className,
      )}
    >
      <div className="flex min-w-0 flex-col gap-1">
        <h2 className="text-ui-lg font-semibold text-foreground">{title}</h2>
        {description ? (
          <p className="text-ui-sm leading-5 text-foreground-subtle">
            {description}
          </p>
        ) : null}
      </div>
      {action ? (
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          {action}
        </div>
      ) : null}
    </div>
  )
}

export function SettingsCard({
  className,
  children,
  ...props
}: ComponentProps<typeof Card>) {
  return (
    <Card
      className={cn(
        'gap-4 rounded-xl border-border bg-card px-4 py-4 shadow-none',
        className,
      )}
      {...props}
    >
      {children}
    </Card>
  )
}

/**
 * Row-based ZCode settings card (like ZCode's SettingsGroupCard): no inner
 * card padding; rows own their `px-4 py-3` and `border-t` separators.
 */
export function SettingsGroupCard({
  className,
  children,
}: {
  className?: string
  children: ReactNode
}) {
  return (
    <Card
      className={cn(
        'gap-0 overflow-hidden rounded-xl border-border bg-card py-0 shadow-none',
        className,
      )}
    >
      <CardContent className="space-y-0 px-0">{children}</CardContent>
    </Card>
  )
}

export function SettingsRow({
  label,
  description,
  control,
  htmlFor,
  layout = 'default',
  className,
}: {
  label: ReactNode
  description?: ReactNode
  control: ReactNode
  htmlFor?: string
  layout?: 'default' | 'wide'
  className?: string
}) {
  return (
    <div
      className={cn(
        'grid items-center gap-4 border-t border-border px-4 py-3 first:border-t-0',
        layout === 'wide'
          ? 'grid-cols-1 sm:grid-cols-[minmax(0,1fr)_280px]'
          : 'grid-cols-[minmax(0,1fr)_192px] max-sm:grid-cols-1',
        className,
      )}
    >
      <div className="flex min-w-0 flex-col gap-1">
        {htmlFor ? (
          <Label
            htmlFor={htmlFor}
            className="block text-ui-base font-medium leading-normal text-foreground"
          >
            {label}
          </Label>
        ) : (
          <div className="text-ui-base font-medium text-foreground">
            {label}
          </div>
        )}
        {description ? (
          <div className="text-ui-sm leading-5 text-foreground-subtle">
            {description}
          </div>
        ) : null}
      </div>
      <div className="flex w-full min-w-0 flex-wrap items-center justify-end gap-2 max-sm:justify-start">
        {control}
      </div>
    </div>
  )
}

export function SettingsField({
  htmlFor,
  label,
  hint,
  children,
  className,
}: {
  htmlFor?: string
  label: ReactNode
  hint?: ReactNode
  children: ReactNode
  className?: string
}) {
  return (
    <div className={cn('flex min-w-0 flex-col gap-1.5', className)}>
      {htmlFor ? (
        <Label
          htmlFor={htmlFor}
          className="text-ui-base font-medium leading-normal text-foreground"
        >
          {label}
        </Label>
      ) : (
        <div className="text-ui-base font-medium text-foreground">{label}</div>
      )}
      {children}
      {hint ? (
        <p className="text-ui-sm leading-5 text-foreground-subtle">{hint}</p>
      ) : null}
    </div>
  )
}

export function SettingsInfoRow({
  label,
  value,
  detail,
}: {
  label: string
  value: ReactNode
  detail?: ReactNode
}) {
  return (
    <div className="settings-readonly-row grid grid-cols-[150px_minmax(0,1fr)] gap-3 border-t border-border px-4 py-3 first:border-t-0 max-sm:grid-cols-1 max-sm:gap-1">
      <span className="settings-readonly-label text-ui-base text-foreground-subtle">
        {label}
      </span>
      <span className="settings-readonly-value flex min-w-0 flex-col gap-0.5 text-ui-base text-foreground">
        <span className="font-medium">{value}</span>
        {detail ? (
          <span className="settings-readonly-detail text-ui-sm leading-5 text-foreground-subtle">
            {detail}
          </span>
        ) : null}
      </span>
    </div>
  )
}

export function SettingsSelect({
  className,
  ...props
}: ComponentProps<'select'>) {
  return (
    <div className="relative w-full min-w-0">
      <select
        className={cn(
          'h-8 w-full min-w-0 appearance-none rounded-lg border border-input-border bg-input pl-3 pr-8 text-ui-base text-foreground outline-none transition-colors hover:border-input-border-hover focus-visible:border-input-border-focused focus-visible:bg-input-focused focus-visible:ring-0 disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-50',
          className,
        )}
        {...props}
      />
      <ChevronDown
        className="pointer-events-none absolute right-2.5 top-1/2 size-3.5 -translate-y-1/2 text-foreground-subtle"
        aria-hidden="true"
      />
    </div>
  )
}

/** Native checkbox styled as ZCode's switch; keeps `.checked`/change semantics. */
export function SettingsSwitch({
  className,
  ...props
}: Omit<ComponentProps<'input'>, 'type'>) {
  return (
    <input
      type="checkbox"
      className={cn('settings-switch', className)}
      {...props}
    />
  )
}

/** Native checkbox styled as ZCode's square checkbox (multi-select lists). */
export function SettingsCheckbox({
  className,
  ...props
}: Omit<ComponentProps<'input'>, 'type'>) {
  return (
    <input
      type="checkbox"
      className={cn('settings-checkbox', className)}
      {...props}
    />
  )
}

const BANNER_TONES = {
  info: 'border-border bg-surface text-foreground',
  warning:
    'border-warning/40 bg-warning-surface text-warning-surface-foreground',
  success:
    'border-success/30 bg-success-surface text-success-surface-foreground',
  destructive:
    'border-destructive/30 bg-destructive-surface text-destructive-surface-foreground',
} as const

const BANNER_ICONS = {
  info: Info,
  warning: Info,
  success: Check,
  destructive: CircleAlert,
} as const

export type SettingsBannerTone = keyof typeof BANNER_TONES

export function SettingsBanner({
  tone = 'info',
  className,
  children,
  ...props
}: ComponentProps<'div'> & { tone?: SettingsBannerTone }) {
  const Icon = BANNER_ICONS[tone]
  return (
    <div
      className={cn(
        'settings-banner flex items-start gap-2 rounded-lg border px-3 py-2 text-ui-sm leading-5',
        BANNER_TONES[tone],
        className,
      )}
      {...props}
    >
      <Icon className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
      {children}
    </div>
  )
}

export function SettingsWarning({
  className,
  children,
  ...props
}: ComponentProps<'div'>) {
  return (
    <div
      role="status"
      className={cn(
        'settings-warning flex items-start gap-2 rounded-lg border border-warning/40 bg-warning-surface px-3 py-2 text-ui-sm leading-5 text-warning-surface-foreground',
        className,
      )}
      {...props}
    >
      <Info className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
      {children}
    </div>
  )
}

export function SettingsError({
  className,
  children,
  ...props
}: ComponentProps<'div'>) {
  return (
    <div
      role="alert"
      className={cn(
        'settings-error flex flex-wrap items-start gap-2 rounded-lg border border-destructive/30 bg-destructive-surface px-3 py-2 text-ui-sm leading-5 text-destructive-surface-foreground',
        className,
      )}
      {...props}
    >
      <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
      {children}
    </div>
  )
}

const TAG_TONES = {
  neutral: 'border-border bg-surface text-foreground-subtle',
  info: 'border-input-border-focused/40 bg-accent text-accent-foreground',
  success:
    'border-success/30 bg-success-surface text-success-surface-foreground',
  warning:
    'border-warning/40 bg-warning-surface text-warning-surface-foreground',
  destructive:
    'border-destructive/30 bg-destructive-surface text-destructive-surface-foreground',
} as const

export type SettingsTagTone = keyof typeof TAG_TONES

export function SettingsTag({
  tone = 'neutral',
  className,
  children,
  ...props
}: ComponentProps<typeof Badge> & { tone?: SettingsTagTone }) {
  return (
    <Badge
      variant="outline"
      className={cn(
        'rounded-md px-1.5 py-0.5 text-ui-xs font-medium',
        TAG_TONES[tone],
        className,
      )}
      {...props}
    >
      {children}
    </Badge>
  )
}

export function SettingsCode({
  className,
  ...props
}: ComponentProps<'code'>) {
  return (
    <code
      className={cn(
        'settings-code break-all rounded-sm border border-border bg-surface px-1 py-0.5 font-mono text-ui-sm text-foreground-subtle',
        className,
      )}
      {...props}
    />
  )
}

export function SettingsHint({
  className,
  ...props
}: ComponentProps<'p'>) {
  return (
    <p
      className={cn(
        'settings-hint text-ui-sm leading-5 text-foreground-subtle',
        className,
      )}
      {...props}
    />
  )
}

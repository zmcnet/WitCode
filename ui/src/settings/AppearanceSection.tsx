import { Check, Laptop, Moon, Sun, type LucideIcon } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { THEME_OPTIONS, type ThemeChoice } from './theme'
import {
  SettingsGroupCard,
  SettingsGroupHeading,
  SettingsPage,
  SettingsTag,
} from './SettingsUi'

interface AppearanceSectionProps {
  theme: ThemeChoice
  onThemeChange: (theme: ThemeChoice) => void
}

const THEME_ICONS: Record<ThemeChoice, LucideIcon> = {
  system: Laptop,
  dark: Moon,
  light: Sun,
}

/** Appearance page: theme is UI-local state, not part of the settings schema. */
export function AppearanceSection({
  theme,
  onThemeChange,
}: AppearanceSectionProps) {
  return (
    <SettingsPage label="外观">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading
          title="主题"
          action={<SettingsTag>仅影响本机界面</SettingsTag>}
        />
        <SettingsGroupCard>
          <div className="p-4">
            <div
              className="settings-theme-options grid grid-cols-1 gap-3 sm:grid-cols-3"
              role="radiogroup"
              aria-label="主题"
            >
              {THEME_OPTIONS.map((option) => {
                const Icon = THEME_ICONS[option.value]
                const selected = theme === option.value
                return (
                  <button
                    key={option.value}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    className={cn(
                      'settings-theme-option group flex min-w-0 flex-col gap-2 rounded-lg border p-3 text-left transition-colors outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused/40',
                      selected
                        ? 'is-selected border-input-border-focused bg-selected text-foreground'
                        : 'border-border bg-card text-foreground-subtle hover:border-border-hover hover:bg-hover',
                    )}
                    onClick={() => onThemeChange(option.value)}
                  >
                    <span
                      className={cn(
                        'flex size-8 items-center justify-center rounded-md border transition-colors',
                        selected
                          ? 'border-border bg-card text-foreground'
                          : 'border-border bg-surface text-foreground-subtle group-hover:text-foreground',
                      )}
                    >
                      <Icon className="size-4" aria-hidden="true" />
                    </span>
                    <span className="flex min-w-0 flex-col gap-0.5">
                      <span className="settings-theme-label flex items-center gap-1.5 text-ui-base font-medium text-foreground">
                        {option.label}
                        {selected ? (
                          <Check
                            className="size-3.5 text-foreground"
                            aria-hidden="true"
                          />
                        ) : null}
                      </span>
                      <span className="settings-theme-hint text-ui-sm leading-5 text-foreground-subtle">
                        {option.hint}
                      </span>
                    </span>
                  </button>
                )
              })}
            </div>
          </div>
        </SettingsGroupCard>
      </div>
    </SettingsPage>
  )
}

import { THEME_OPTIONS, type ThemeChoice } from './theme'

interface AppearanceSectionProps {
  theme: ThemeChoice
  onThemeChange: (theme: ThemeChoice) => void
}

/** Appearance page: theme is UI-local state, not part of the settings schema. */
export function AppearanceSection({
  theme,
  onThemeChange,
}: AppearanceSectionProps) {
  return (
    <section className="settings-page" aria-label="外观">
      <div className="settings-card">
        <div className="settings-card-head">
          <h2 className="settings-card-title">主题</h2>
          <span className="settings-card-note">仅影响本机界面</span>
        </div>
        <div
          className="settings-theme-options"
          role="radiogroup"
          aria-label="主题"
        >
          {THEME_OPTIONS.map((option) => (
            <button
              key={option.value}
              type="button"
              role="radio"
              aria-checked={theme === option.value}
              className={`settings-theme-option ${
                theme === option.value ? 'is-selected' : ''
              }`}
              onClick={() => onThemeChange(option.value)}
            >
              <span className="settings-theme-label">{option.label}</span>
              <span className="settings-theme-hint">{option.hint}</span>
            </button>
          ))}
        </div>
      </div>
    </section>
  )
}

import { Input } from '@/components/ui/input'
import type { Settings } from './types'
import {
  AUTO_EXTRACT_LABELS,
  AUTO_EXTRACT_MODES,
  MEMORY_SCOPES,
  MEMORY_SCOPE_LABELS,
  MEMORY_TOP_K_MAX,
  memoryPolicyError,
  type MemoryPolicy,
  type MemoryScope,
} from '../memory/types'
import { clampInteger, clampScore } from './values'
import {
  SettingsCheckbox,
  SettingsError,
  SettingsGroupCard,
  SettingsGroupHeading,
  SettingsHint,
  SettingsPage,
  SettingsRow,
  SettingsSelect,
  SettingsSwitch,
  SettingsWarning,
} from './SettingsUi'

interface MemorySettingsSectionProps {
  draft: Settings | null
  updateSettings: (patch: Partial<Settings>) => void
}

/** Memory policy page: every P14 policy field, unchanged. */
export function MemorySettingsSection({
  draft,
  updateSettings,
}: MemorySettingsSectionProps) {
  const policy = draft?.memory_policy ?? null
  const policyError = policy === null ? null : memoryPolicyError(policy)

  const updatePolicy = (patch: Partial<MemoryPolicy>) => {
    if (draft === null) return
    updateSettings({
      memory_policy: { ...draft.memory_policy, ...patch },
    })
  }

  const toggleScope = (scope: MemoryScope) => {
    if (policy === null) return
    const enabled = policy.scopes_enabled.includes(scope)
    // Keep the serialized order stable regardless of click order.
    updatePolicy({
      scopes_enabled: MEMORY_SCOPES.filter((candidate) =>
        candidate === scope
          ? !enabled
          : policy.scopes_enabled.includes(candidate),
      ),
    })
  }

  return (
    <SettingsPage label="记忆">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading title="记忆策略" />
        <SettingsGroupCard>
          {draft === null ? (
            <div className="px-4 py-3">
              <SettingsHint>正在加载设置…</SettingsHint>
            </div>
          ) : (
            <>
              <SettingsRow
                htmlFor="settings-memory-extract"
                label="自动抽取"
                description="off 不抽取；ask 只生成待审核候选；auto 直接写入。"
                control={
                  <SettingsSelect
                    id="settings-memory-extract"
                    value={draft.memory_policy.auto_extract}
                    onChange={(event) => {
                      const value = event.target.value
                      if (
                        value === 'off' ||
                        value === 'ask' ||
                        value === 'auto'
                      ) {
                        updatePolicy({ auto_extract: value })
                      }
                    }}
                  >
                    {AUTO_EXTRACT_MODES.map((mode) => (
                      <option key={mode} value={mode}>
                        {AUTO_EXTRACT_LABELS[mode]}
                      </option>
                    ))}
                  </SettingsSelect>
                }
              />

              <SettingsRow
                htmlFor="settings-memory-topk"
                label="注入 top-k"
                control={
                  <Input
                    id="settings-memory-topk"
                    size="lg"
                    type="number"
                    min={1}
                    max={MEMORY_TOP_K_MAX}
                    className="w-full tabular-nums"
                    value={draft.memory_policy.inject_top_k}
                    onChange={(event) =>
                      updatePolicy({
                        inject_top_k: clampInteger(
                          event.target.value,
                          draft.memory_policy.inject_top_k,
                          1,
                          MEMORY_TOP_K_MAX,
                        ),
                      })
                    }
                  />
                }
              />

              <SettingsRow
                htmlFor="settings-memory-score"
                label="最低召回分"
                control={
                  <Input
                    id="settings-memory-score"
                    size="lg"
                    type="number"
                    min={0}
                    max={1}
                    step="0.01"
                    className="w-full tabular-nums"
                    value={draft.memory_policy.min_score}
                    onChange={(event) =>
                      updatePolicy({
                        min_score: clampScore(
                          event.target.value,
                          draft.memory_policy.min_score,
                        ),
                      })
                    }
                  />
                }
              />

              <SettingsRow
                htmlFor="settings-memory-review"
                label="写入前需要人工审核"
                control={
                  <SettingsSwitch
                    id="settings-memory-review"
                    checked={draft.memory_policy.require_review}
                    onChange={(event) =>
                      updatePolicy({ require_review: event.target.checked })
                    }
                  />
                }
              />

              <div className="border-t border-border px-4 py-3">
                <fieldset className="settings-scopes flex min-w-0 flex-col gap-2">
                  <legend className="px-0 text-ui-base font-medium text-foreground">
                    启用的作用域
                  </legend>
                  <div className="settings-scope-options flex flex-wrap items-center gap-x-5 gap-y-2 pt-1">
                    {MEMORY_SCOPES.map((scope) => (
                      <label
                        key={scope}
                        className="settings-check inline-flex cursor-pointer items-center gap-2 text-ui-base text-foreground"
                      >
                        <SettingsCheckbox
                          checked={draft.memory_policy.scopes_enabled.includes(
                            scope,
                          )}
                          onChange={() => toggleScope(scope)}
                        />
                        <span>{MEMORY_SCOPE_LABELS[scope]}</span>
                      </label>
                    ))}
                  </div>
                </fieldset>
              </div>

              <SettingsRow
                htmlFor="settings-memory-incognito"
                label="新会话默认开启 Incognito"
                control={
                  <SettingsSwitch
                    id="settings-memory-incognito"
                    checked={draft.memory_policy.incognito_default}
                    onChange={(event) =>
                      updatePolicy({ incognito_default: event.target.checked })
                    }
                  />
                }
              />

              <div className="flex flex-col gap-2 border-t border-border px-4 py-3">
                {!draft.memory_policy.require_review &&
                  draft.memory_policy.auto_extract === 'auto' && (
                    <SettingsWarning>
                      自动抽取会跳过审核直接写入记忆；建议保持人工审核，或把自动抽取设为
                      ask/off。
                    </SettingsWarning>
                  )}

                {policyError !== null && (
                  <SettingsError>{policyError}</SettingsError>
                )}

                <SettingsHint>
                  项目/工作区记忆按 scope key 隔离；未信任工作区不读不写。
                  遗忘为软删除，审计事件保留。
                </SettingsHint>
              </div>
            </>
          )}
        </SettingsGroupCard>
      </div>
    </SettingsPage>
  )
}

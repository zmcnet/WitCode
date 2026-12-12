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
    <section className="settings-page" aria-label="记忆">
      <div className="settings-card">
        <h2 className="settings-card-title">记忆策略</h2>
        {draft === null ? (
          <p className="settings-hint">正在加载设置…</p>
        ) : (
          <>
            <div className="settings-grid">
              <div className="settings-field">
                <label
                  className="settings-label"
                  htmlFor="settings-memory-extract"
                >
                  自动抽取
                </label>
                <select
                  id="settings-memory-extract"
                  className="settings-input"
                  value={draft.memory_policy.auto_extract}
                  onChange={(event) => {
                    const value = event.target.value
                    if (value === 'off' || value === 'ask' || value === 'auto') {
                      updatePolicy({ auto_extract: value })
                    }
                  }}
                >
                  {AUTO_EXTRACT_MODES.map((mode) => (
                    <option key={mode} value={mode}>
                      {AUTO_EXTRACT_LABELS[mode]}
                    </option>
                  ))}
                </select>
                <span className="settings-hint">
                  off 不抽取；ask 只生成待审核候选；auto 直接写入。
                </span>
              </div>

              <div className="settings-field">
                <label
                  className="settings-label"
                  htmlFor="settings-memory-topk"
                >
                  注入 top-k
                </label>
                <input
                  id="settings-memory-topk"
                  className="settings-input"
                  type="number"
                  min={1}
                  max={MEMORY_TOP_K_MAX}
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
              </div>

              <div className="settings-field">
                <label
                  className="settings-label"
                  htmlFor="settings-memory-score"
                >
                  最低召回分
                </label>
                <input
                  id="settings-memory-score"
                  className="settings-input"
                  type="number"
                  min={0}
                  max={1}
                  step="0.01"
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
              </div>
            </div>

            <label className="settings-check">
              <input
                type="checkbox"
                checked={draft.memory_policy.require_review}
                onChange={(event) =>
                  updatePolicy({ require_review: event.target.checked })
                }
              />
              <span>写入前需要人工审核</span>
            </label>

            <fieldset className="settings-scopes">
              <legend className="settings-label">启用的作用域</legend>
              <div className="settings-scope-options">
                {MEMORY_SCOPES.map((scope) => (
                  <label key={scope} className="settings-check">
                    <input
                      type="checkbox"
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

            <label className="settings-check">
              <input
                type="checkbox"
                checked={draft.memory_policy.incognito_default}
                onChange={(event) =>
                  updatePolicy({ incognito_default: event.target.checked })
                }
              />
              <span>新会话默认开启 Incognito</span>
            </label>

            {!draft.memory_policy.require_review &&
              draft.memory_policy.auto_extract === 'auto' && (
                <p className="settings-warning" role="status">
                  自动抽取会跳过审核直接写入记忆；建议保持人工审核，或把自动抽取设为
                  ask/off。
                </p>
              )}

            {policyError !== null && (
              <p className="settings-error" role="alert">
                {policyError}
              </p>
            )}

            <p className="settings-hint">
              项目/工作区记忆按 scope key 隔离；未信任工作区不读不写。
              遗忘为软删除，审计事件保留。
            </p>
          </>
        )}
      </div>
    </section>
  )
}

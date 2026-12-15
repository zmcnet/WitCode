import type { ProviderConfig, Settings } from './types'
import { budgetValue, numberValue } from './values'

interface RegularSectionProps {
  draft: Settings | null
  budgetNeedsPricing: boolean
  activeProvider: ProviderConfig | null
  updateSettings: (patch: Partial<Settings>) => void
}

/**
 * General page: workspace root, budget, max steps and system prompt.
 * Theme and memory policy live on their own pages.
 */
export function RegularSection({
  draft,
  budgetNeedsPricing,
  activeProvider,
  updateSettings,
}: RegularSectionProps) {
  return (
    <section className="settings-page" aria-label="常规">
      <div className="settings-card">
        <h2 className="settings-card-title">工作区与预算</h2>
        {draft === null ? (
          <p className="settings-hint">正在加载设置…</p>
        ) : (
          <>
            <div className="settings-field">
              <label className="settings-label" htmlFor="settings-workspace">
                工作区根目录
              </label>
              <input
                id="settings-workspace"
                className="settings-input"
                value={draft.workspace_root ?? ''}
                placeholder="留空时使用打开会话时的工作目录"
                onChange={(event) =>
                  updateSettings({
                    workspace_root:
                      event.target.value.trim().length === 0
                        ? null
                        : event.target.value,
                  })
                }
              />
              <span className="settings-hint">
                文件读写与命令执行都限制在该目录内。
              </span>
            </div>

            <div className="settings-grid">
              <div className="settings-field">
                <label className="settings-label" htmlFor="settings-budget">
                  会话预算（USD）
                </label>
                <input
                  id="settings-budget"
                  className="settings-input"
                  type="number"
                  min={0}
                  step="0.01"
                  value={draft.session_budget_usd ?? ''}
                  placeholder="留空表示不限制"
                  onChange={(event) =>
                    updateSettings({
                      session_budget_usd: budgetValue(event.target.value),
                    })
                  }
                />
              </div>

              <div className="settings-field">
                <label className="settings-label" htmlFor="settings-max-steps">
                  每 turn 最大步数
                </label>
                <input
                  id="settings-max-steps"
                  className="settings-input"
                  type="number"
                  min={1}
                  max={64}
                  value={draft.max_steps_per_turn}
                  onChange={(event) =>
                    updateSettings({
                      max_steps_per_turn: Math.min(
                        64,
                        Math.max(1, numberValue(event.target.value, 16)),
                      ),
                    })
                  }
                />
              </div>
            </div>

            <div className="settings-field">
              <label className="settings-check" htmlFor="settings-streaming">
                <input
                  id="settings-streaming"
                  type="checkbox"
                  checked={draft.streaming_enabled}
                  onChange={(event) =>
                    updateSettings({ streaming_enabled: event.target.checked })
                  }
                />
                <span>流式输出</span>
              </label>
              <span className="settings-hint">
                对支持流式的 provider 逐字显示回复；关闭后等待完整回复。
              </span>
            </div>

            {budgetNeedsPricing && activeProvider !== null && (
              <p className="settings-warning" role="status">
                未配置单价，USD 预算不会生效。请在 active provider（
                {activeProvider.display_name || activeProvider.id}
                ）中填写至少一项每百万 token 单价。
              </p>
            )}
          </>
        )}
      </div>

      <div className="settings-card">
        <h2 className="settings-card-title">系统提示词</h2>
        <div className="settings-field">
          <label className="settings-label" htmlFor="settings-system-prompt">
            System prompt
          </label>
          <textarea
            id="settings-system-prompt"
            className="settings-input settings-textarea"
            rows={6}
            value={draft?.system_prompt ?? ''}
            disabled={draft === null}
            placeholder="留空使用内置提示词"
            onChange={(event) =>
              updateSettings({ system_prompt: event.target.value })
            }
          />
          <span className="settings-hint">
            每轮对话都会附带；只影响本机会话，不会上传为共享配置。
          </span>
        </div>
      </div>
    </section>
  )
}

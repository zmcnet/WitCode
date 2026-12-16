import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import type { ProviderConfig, Settings } from './types'
import { budgetValue, numberValue } from './values'
import {
  SettingsCard,
  SettingsField,
  SettingsGroupCard,
  SettingsGroupHeading,
  SettingsHint,
  SettingsPage,
  SettingsRow,
  SettingsSwitch,
  SettingsWarning,
} from './SettingsUi'

interface RegularSectionProps {
  draft: Settings | null
  budgetNeedsPricing: boolean
  activeProvider: ProviderConfig | null
  updateSettings: (patch: Partial<Settings>) => void
}

/**
 * General page: workspace root, budget, max steps, streaming and system prompt.
 * Theme and memory policy live on their own pages.
 */
export function RegularSection({
  draft,
  budgetNeedsPricing,
  activeProvider,
  updateSettings,
}: RegularSectionProps) {
  return (
    <SettingsPage label="常规">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading title="工作区与预算" />
        <SettingsGroupCard>
          {draft === null ? (
            <div className="px-4 py-3">
              <SettingsHint>正在加载设置…</SettingsHint>
            </div>
          ) : (
            <>
              <SettingsRow
                htmlFor="settings-workspace"
                label="工作区根目录"
                description="文件读写与命令执行都限制在该目录内。"
                layout="wide"
                control={
                  <Input
                    id="settings-workspace"
                    size="lg"
                    className="w-full"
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
                }
              />

              <SettingsRow
                htmlFor="settings-budget"
                label="会话预算（USD）"
                control={
                  <Input
                    id="settings-budget"
                    size="lg"
                    type="number"
                    min={0}
                    step="0.01"
                    className="w-full tabular-nums"
                    value={draft.session_budget_usd ?? ''}
                    placeholder="留空表示不限制"
                    onChange={(event) =>
                      updateSettings({
                        session_budget_usd: budgetValue(event.target.value),
                      })
                    }
                  />
                }
              />

              <SettingsRow
                htmlFor="settings-max-steps"
                label="每 turn 最大步数"
                control={
                  <Input
                    id="settings-max-steps"
                    size="lg"
                    type="number"
                    min={1}
                    max={64}
                    className="w-full tabular-nums"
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
                }
              />

              <SettingsRow
                htmlFor="settings-streaming"
                label="流式输出"
                description="对支持流式的 provider 逐字显示回复；关闭后等待完整回复。"
                control={
                  <SettingsSwitch
                    id="settings-streaming"
                    checked={draft.streaming_enabled}
                    onChange={(event) =>
                      updateSettings({
                        streaming_enabled: event.target.checked,
                      })
                    }
                  />
                }
              />

              {budgetNeedsPricing && activeProvider !== null && (
                <div className="border-t border-border px-4 py-3">
                  <SettingsWarning>
                    未配置单价，USD 预算不会生效。请在 active provider（
                    {activeProvider.display_name || activeProvider.id}
                    ）中填写至少一项每百万 token 单价。
                  </SettingsWarning>
                </div>
              )}
            </>
          )}
        </SettingsGroupCard>
      </div>

      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading title="系统提示词" />
        <SettingsCard>
          <SettingsField
            htmlFor="settings-system-prompt"
            label="System prompt"
            hint="每轮对话都会附带；只影响本机会话，不会上传为共享配置。"
          >
            <Textarea
              id="settings-system-prompt"
              rows={6}
              className="settings-textarea min-h-28 resize-y rounded-lg border-input-border bg-input px-2.5 py-2 text-ui-base leading-6 shadow-none hover:border-input-border-hover focus-visible:border-input-border-focused focus-visible:bg-input-focused focus-visible:ring-0"
              value={draft?.system_prompt ?? ''}
              disabled={draft === null}
              placeholder="留空使用内置提示词"
              onChange={(event) =>
                updateSettings({ system_prompt: event.target.value })
              }
            />
          </SettingsField>
        </SettingsCard>
      </div>
    </SettingsPage>
  )
}

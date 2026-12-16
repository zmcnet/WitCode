import { Boxes, PlugZap, Plus, Trash2 } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import {
  COST_CLASS_OPTIONS,
  PROTOCOL_LABELS,
  type PricingConfig,
  type ProviderConfig,
  type ProviderProtocol,
  type ProviderTestResult,
  type Settings,
} from './types'
import { numberValue, priceValue } from './values'
import {
  SettingsBanner,
  SettingsCard,
  SettingsField,
  SettingsGroupCard,
  SettingsGroupHeading,
  SettingsHint,
  SettingsPage,
  SettingsRow,
  SettingsSelect,
  SettingsTag,
} from './SettingsUi'

interface ProvidersSectionProps {
  draft: Settings | null
  selectedId: string | null
  selected: ProviderConfig | null
  configured: Set<string>
  busy: string | null
  testResult: ProviderTestResult | null
  testHint: string | null
  onSelect: (id: string) => void
  onAdd: () => void
  onRemove: (id: string) => void
  onRename: (oldId: string, newId: string) => void
  onUpdate: (id: string, patch: Partial<ProviderConfig>) => void
  onUpdatePricing: (id: string, patch: Partial<PricingConfig>) => void
  onUpdateSettings: (patch: Partial<Settings>) => void
  onTest: () => void
}

/**
 * "Providers" page: card list plus the edit form for the selected provider.
 * Validation errors are owned by the panel and rendered right above this page.
 */
export function ProvidersSection({
  draft,
  selectedId,
  selected,
  configured,
  busy,
  testResult,
  testHint,
  onSelect,
  onAdd,
  onRemove,
  onRename,
  onUpdate,
  onUpdatePricing,
  onUpdateSettings,
  onTest,
}: ProvidersSectionProps) {
  return (
    <SettingsPage label="Providers">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading
          title="Providers"
          description="配置模型服务地址、协议、模型与计价；API key 在「密钥库」中加密保存。"
          action={
            <Button
              type="button"
              variant="outline"
              size="default"
              onClick={onAdd}
              disabled={draft === null}
            >
              <Plus className="size-3.5" aria-hidden="true" />
              新增 Provider
            </Button>
          }
        />

        {draft === null ? (
          <SettingsCard>
            <SettingsHint>正在加载设置…</SettingsHint>
          </SettingsCard>
        ) : draft.providers.length === 0 ? (
          <div className="flex flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-border bg-card px-4 py-10 text-center">
            <span className="flex size-10 items-center justify-center rounded-lg bg-surface text-foreground-subtle">
              <Boxes className="size-5" aria-hidden="true" />
            </span>
            <SettingsHint>
              尚未配置 Provider。新增后填写协议、地址与模型，再写入 API key。
            </SettingsHint>
          </div>
        ) : (
          <div className="settings-provider-list grid grid-cols-1 gap-3 sm:grid-cols-2">
            {draft.providers.map((provider) => {
              const isSelected = provider.id === selectedId
              return (
                <button
                  key={provider.id}
                  type="button"
                  className={cn(
                    'settings-provider-item flex min-w-0 items-start gap-3 rounded-xl border p-3 text-left transition-colors outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused/40',
                    isSelected
                      ? 'is-selected border-input-border-focused bg-selected'
                      : 'border-border bg-card hover:border-border-hover hover:bg-hover',
                  )}
                  aria-pressed={isSelected}
                  onClick={() => onSelect(provider.id)}
                >
                  <span
                    className={cn(
                      'flex size-8 shrink-0 items-center justify-center rounded-lg border',
                      isSelected
                        ? 'border-border bg-card text-foreground'
                        : 'border-border bg-surface text-foreground-subtle',
                    )}
                  >
                    <Boxes className="size-4" aria-hidden="true" />
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col gap-1">
                    <span className="settings-provider-name truncate text-ui-base font-medium text-foreground">
                      {provider.display_name || provider.id}
                    </span>
                    <span className="settings-provider-meta truncate text-ui-sm text-foreground-subtle">
                      {PROTOCOL_LABELS[provider.protocol]} ·{' '}
                      {provider.model || '未填模型'}
                    </span>
                    <span className="settings-provider-tags flex min-h-5 flex-wrap items-center gap-1.5">
                      {draft.active_provider === provider.id && (
                        <SettingsTag
                          tone="info"
                          className="settings-active-badge"
                        >
                          默认
                        </SettingsTag>
                      )}
                      {configured.has(provider.id) && (
                        <SettingsTag
                          tone="success"
                          className="settings-key-badge"
                        >
                          已配置密钥
                        </SettingsTag>
                      )}
                    </span>
                  </span>
                </button>
              )
            })}
          </div>
        )}

        {draft !== null && draft.providers.length > 0 && (
          <SettingsGroupCard>
            <SettingsRow
              htmlFor="settings-active-provider"
              label="active provider"
              description="发送消息前必须选择 active provider，并解锁密钥库。"
              control={
                <SettingsSelect
                  id="settings-active-provider"
                  value={draft.active_provider ?? ''}
                  onChange={(event) =>
                    onUpdateSettings({
                      active_provider:
                        event.target.value.length === 0
                          ? null
                          : event.target.value,
                    })
                  }
                >
                  <option value="">未选择（发送消息会报错）</option>
                  {draft.providers.map((provider) => (
                    <option key={provider.id} value={provider.id}>
                      {provider.display_name || provider.id}
                    </option>
                  ))}
                </SettingsSelect>
              }
            />
          </SettingsGroupCard>
        )}
      </div>

      {selected !== null && draft !== null && (
        <div className="flex min-w-0 flex-col gap-3">
          <SettingsGroupHeading
            title="编辑 Provider"
            action={
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="text-destructive hover:bg-destructive-surface hover:text-destructive-surface-foreground"
                onClick={() => onRemove(selected.id)}
              >
                <Trash2 className="size-3.5" aria-hidden="true" />
                删除
              </Button>
            }
          />

          <SettingsCard className="gap-5">
            <div className="flex flex-wrap items-center gap-3">
              <Button
                type="button"
                variant="outline"
                size="default"
                onClick={onTest}
                disabled={busy !== null}
              >
                <PlugZap className="size-3.5" aria-hidden="true" />
                保存并测试连接
              </Button>
              {testResult && (
                <SettingsBanner
                  tone={testResult.ok ? 'success' : 'destructive'}
                  role="status"
                  className={cn(
                    'settings-test-result min-w-0 flex-1',
                    testResult.ok ? 'is-ok' : 'is-error',
                  )}
                >
                  <span>
                    {testResult.ok
                      ? `连接成功 · ${testResult.model || selected.model} · ${testResult.latencyMs} ms`
                      : `连接失败：${testResult.error ?? '未知错误'}`}
                  </span>
                </SettingsBanner>
              )}
              {testHint && (
                <SettingsBanner
                  tone="destructive"
                  role="status"
                  className="settings-test-result is-error min-w-0 flex-1"
                >
                  <span>{testHint}</span>
                </SettingsBanner>
              )}
            </div>

            <div className="settings-grid grid grid-cols-1 gap-x-4 gap-y-4 md:grid-cols-2">
              <SettingsField
                htmlFor="settings-provider-id"
                label="ID"
                hint="小写字母、数字与连字符，最长 40。"
              >
                <Input
                  id="settings-provider-id"
                  size="lg"
                  value={selected.id}
                  onChange={(event) =>
                    onRename(selected.id, event.target.value)
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-name"
                label="显示名称"
              >
                <Input
                  id="settings-provider-name"
                  size="lg"
                  value={selected.display_name}
                  onChange={(event) =>
                    onUpdate(selected.id, { display_name: event.target.value })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-protocol"
                label="协议"
              >
                <SettingsSelect
                  id="settings-provider-protocol"
                  value={selected.protocol}
                  onChange={(event) =>
                    onUpdate(selected.id, {
                      protocol: event.target.value as ProviderProtocol,
                    })
                  }
                >
                  <option value="openai_compatible">OpenAI 兼容</option>
                  <option value="anthropic">Anthropic</option>
                </SettingsSelect>
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-base-url"
                label="Base URL"
                hint="OpenAI 兼容填根地址（不含 /v1）；Anthropic 填 https://api.anthropic.com。"
              >
                <Input
                  id="settings-provider-base-url"
                  size="lg"
                  value={selected.base_url}
                  onChange={(event) =>
                    onUpdate(selected.id, { base_url: event.target.value })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-model"
                label="模型"
              >
                <Input
                  id="settings-provider-model"
                  size="lg"
                  value={selected.model}
                  onChange={(event) =>
                    onUpdate(selected.id, { model: event.target.value })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-embedding-model"
                label="Embedding 模型（可选）"
                hint="用于记忆语义召回；留空则回退本地哈希向量。仅 OpenAI 兼容 provider 支持 /v1/embeddings。"
              >
                <Input
                  id="settings-provider-embedding-model"
                  size="lg"
                  value={selected.embedding_model ?? ''}
                  placeholder="例如 text-embedding-3-small"
                  onChange={(event) =>
                    onUpdate(selected.id, {
                      embedding_model:
                        event.target.value.length === 0
                          ? null
                          : event.target.value,
                    })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-cost-class"
                label="成本档位"
              >
                <SettingsSelect
                  id="settings-provider-cost-class"
                  value={selected.cost_class}
                  onChange={(event) =>
                    onUpdate(selected.id, { cost_class: event.target.value })
                  }
                >
                  {COST_CLASS_OPTIONS.map((value) => (
                    <option key={value} value={value}>
                      {value}
                    </option>
                  ))}
                </SettingsSelect>
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-context-window"
                label="上下文窗口（token）"
              >
                <Input
                  id="settings-provider-context-window"
                  size="lg"
                  type="number"
                  min={1}
                  className="w-full tabular-nums"
                  value={selected.context_window}
                  onChange={(event) =>
                    onUpdate(selected.id, {
                      context_window: numberValue(
                        event.target.value,
                        selected.context_window,
                      ),
                    })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-max-input"
                label="最大输入 token"
              >
                <Input
                  id="settings-provider-max-input"
                  size="lg"
                  type="number"
                  min={1}
                  className="w-full tabular-nums"
                  value={selected.max_input_tokens}
                  onChange={(event) =>
                    onUpdate(selected.id, {
                      max_input_tokens: numberValue(
                        event.target.value,
                        selected.max_input_tokens,
                      ),
                    })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-max-output"
                label="最大输出 token"
              >
                <Input
                  id="settings-provider-max-output"
                  size="lg"
                  type="number"
                  min={1}
                  className="w-full tabular-nums"
                  value={selected.max_output_tokens}
                  onChange={(event) =>
                    onUpdate(selected.id, {
                      max_output_tokens: numberValue(
                        event.target.value,
                        selected.max_output_tokens,
                      ),
                    })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-request-timeout"
                label="请求超时（秒）"
              >
                <Input
                  id="settings-provider-request-timeout"
                  size="lg"
                  type="number"
                  min={1}
                  className="w-full tabular-nums"
                  value={selected.request_timeout_secs}
                  onChange={(event) =>
                    onUpdate(selected.id, {
                      request_timeout_secs: numberValue(
                        event.target.value,
                        selected.request_timeout_secs,
                      ),
                    })
                  }
                />
              </SettingsField>

              <SettingsField
                htmlFor="settings-provider-stream-timeout"
                label="流空闲超时（秒）"
              >
                <Input
                  id="settings-provider-stream-timeout"
                  size="lg"
                  type="number"
                  min={1}
                  className="w-full tabular-nums"
                  value={selected.stream_idle_timeout_secs}
                  onChange={(event) =>
                    onUpdate(selected.id, {
                      stream_idle_timeout_secs: numberValue(
                        event.target.value,
                        selected.stream_idle_timeout_secs,
                      ),
                    })
                  }
                />
              </SettingsField>
            </div>

            <div className="flex min-w-0 flex-col gap-3 border-t border-border pt-4">
              <h3 className="text-ui-base font-semibold text-foreground">
                计价
              </h3>
              <div className="grid grid-cols-1 gap-x-4 gap-y-4 md:grid-cols-2">
                <SettingsField
                  htmlFor="settings-provider-price-input"
                  label="输入单价（USD / Mtok）"
                >
                  <Input
                    id="settings-provider-price-input"
                    size="lg"
                    type="number"
                    min={0}
                    step="0.01"
                    className="w-full tabular-nums"
                    value={selected.pricing.input_per_mtok}
                    onChange={(event) =>
                      onUpdatePricing(selected.id, {
                        input_per_mtok: priceValue(
                          event.target.value,
                          selected.pricing.input_per_mtok,
                        ),
                      })
                    }
                  />
                </SettingsField>

                <SettingsField
                  htmlFor="settings-provider-price-cached-input"
                  label="缓存命中输入单价（USD / Mtok）"
                >
                  <Input
                    id="settings-provider-price-cached-input"
                    size="lg"
                    type="number"
                    min={0}
                    step="0.01"
                    className="w-full tabular-nums"
                    value={selected.pricing.cached_input_per_mtok}
                    onChange={(event) =>
                      onUpdatePricing(selected.id, {
                        cached_input_per_mtok: priceValue(
                          event.target.value,
                          selected.pricing.cached_input_per_mtok,
                        ),
                      })
                    }
                  />
                </SettingsField>

                <SettingsField
                  htmlFor="settings-provider-price-cache-write"
                  label="缓存写入单价（USD / Mtok）"
                >
                  <Input
                    id="settings-provider-price-cache-write"
                    size="lg"
                    type="number"
                    min={0}
                    step="0.01"
                    className="w-full tabular-nums"
                    value={selected.pricing.cache_write_per_mtok}
                    onChange={(event) =>
                      onUpdatePricing(selected.id, {
                        cache_write_per_mtok: priceValue(
                          event.target.value,
                          selected.pricing.cache_write_per_mtok,
                        ),
                      })
                    }
                  />
                </SettingsField>

                <SettingsField
                  htmlFor="settings-provider-price-output"
                  label="输出单价（USD / Mtok）"
                >
                  <Input
                    id="settings-provider-price-output"
                    size="lg"
                    type="number"
                    min={0}
                    step="0.01"
                    className="w-full tabular-nums"
                    value={selected.pricing.output_per_mtok}
                    onChange={(event) =>
                      onUpdatePricing(selected.id, {
                        output_per_mtok: priceValue(
                          event.target.value,
                          selected.pricing.output_per_mtok,
                        ),
                      })
                    }
                  />
                </SettingsField>

                <SettingsField
                  htmlFor="settings-provider-currency"
                  label="币种"
                  hint="3 个大写字母，例如 USD。"
                >
                  <Input
                    id="settings-provider-currency"
                    size="lg"
                    value={selected.pricing.currency}
                    maxLength={3}
                    onChange={(event) =>
                      onUpdatePricing(selected.id, {
                        currency: event.target.value.toUpperCase(),
                      })
                    }
                  />
                </SettingsField>

                <SettingsField
                  htmlFor="settings-provider-version"
                  label="计价版本"
                  hint="用于标识当前单价表，例如 user-v1。"
                >
                  <Input
                    id="settings-provider-version"
                    size="lg"
                    value={selected.pricing.version}
                    onChange={(event) =>
                      onUpdatePricing(selected.id, {
                        version: event.target.value,
                      })
                    }
                  />
                </SettingsField>
              </div>

              <SettingsHint>
                单价用于计算 USD 预算；四项全为 0 时视为未配置，USD 预算不会生效。
              </SettingsHint>
            </div>
          </SettingsCard>
        </div>
      )}
    </SettingsPage>
  )
}

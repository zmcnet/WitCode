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
    <section className="settings-page" aria-label="Providers">
      <div className="settings-section-toolbar">
        <button
          type="button"
          className="btn btn-small"
          onClick={onAdd}
          disabled={draft === null}
        >
          新增 Provider
        </button>
      </div>

      {draft === null ? (
        <p className="settings-hint">正在加载设置…</p>
      ) : draft.providers.length === 0 ? (
        <div className="settings-card">
          <p className="settings-hint">
            尚未配置 Provider。新增后填写协议、地址与模型，再写入 API key。
          </p>
        </div>
      ) : (
        <div className="settings-provider-list">
          {draft.providers.map((provider) => {
            const isSelected = provider.id === selectedId
            return (
              <button
                key={provider.id}
                type="button"
                className={`settings-provider-item ${
                  isSelected ? 'is-selected' : ''
                }`}
                aria-pressed={isSelected}
                onClick={() => onSelect(provider.id)}
              >
                <span className="settings-provider-name">
                  {provider.display_name || provider.id}
                </span>
                <span className="settings-provider-meta">
                  {PROTOCOL_LABELS[provider.protocol]} ·{' '}
                  {provider.model || '未填模型'}
                </span>
                <span className="settings-provider-tags">
                  {draft.active_provider === provider.id && (
                    <span className="settings-active-badge">默认</span>
                  )}
                  {configured.has(provider.id) && (
                    <span className="settings-key-badge">已配置密钥</span>
                  )}
                </span>
              </button>
            )
          })}
        </div>
      )}

      {draft !== null && draft.providers.length > 0 && (
        <div className="settings-card">
          <div className="settings-field">
            <label className="settings-label" htmlFor="settings-active-provider">
              active provider
            </label>
            <select
              id="settings-active-provider"
              className="settings-input"
              value={draft.active_provider ?? ''}
              onChange={(event) =>
                onUpdateSettings({
                  active_provider:
                    event.target.value.length === 0 ? null : event.target.value,
                })
              }
            >
              <option value="">未选择（发送消息会报错）</option>
              {draft.providers.map((provider) => (
                <option key={provider.id} value={provider.id}>
                  {provider.display_name || provider.id}
                </option>
              ))}
            </select>
            <span className="settings-hint">
              发送消息前必须选择 active provider，并解锁密钥库。
            </span>
          </div>
        </div>
      )}

      {selected !== null && draft !== null && (
        <div className="settings-card">
          <div className="settings-card-head">
            <h2 className="settings-card-title">编辑 Provider</h2>
            <button
              type="button"
              className="btn btn-small btn-ghost"
              onClick={() => onRemove(selected.id)}
            >
              删除
            </button>
          </div>

          <div className="settings-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={onTest}
              disabled={busy !== null}
            >
              保存并测试连接
            </button>
            {testResult && (
              <span
                className={`settings-test-result ${
                  testResult.ok ? 'is-ok' : 'is-error'
                }`}
                role="status"
              >
                {testResult.ok
                  ? `连接成功 · ${testResult.model || selected.model} · ${testResult.latencyMs} ms`
                  : `连接失败：${testResult.error ?? '未知错误'}`}
              </span>
            )}
            {testHint && (
              <span className="settings-test-result is-error" role="status">
                {testHint}
              </span>
            )}
          </div>

          <div className="settings-grid">
            <div className="settings-field">
              <label className="settings-label" htmlFor="settings-provider-id">
                ID
              </label>
              <input
                id="settings-provider-id"
                className="settings-input"
                value={selected.id}
                onChange={(event) => onRename(selected.id, event.target.value)}
              />
              <span className="settings-hint">
                小写字母、数字与连字符，最长 40。
              </span>
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-name"
              >
                显示名称
              </label>
              <input
                id="settings-provider-name"
                className="settings-input"
                value={selected.display_name}
                onChange={(event) =>
                  onUpdate(selected.id, { display_name: event.target.value })
                }
              />
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-protocol"
              >
                协议
              </label>
              <select
                id="settings-provider-protocol"
                className="settings-input"
                value={selected.protocol}
                onChange={(event) =>
                  onUpdate(selected.id, {
                    protocol: event.target.value as ProviderProtocol,
                  })
                }
              >
                <option value="openai_compatible">OpenAI 兼容</option>
                <option value="anthropic">Anthropic</option>
              </select>
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-base-url"
              >
                Base URL
              </label>
              <input
                id="settings-provider-base-url"
                className="settings-input"
                value={selected.base_url}
                onChange={(event) =>
                  onUpdate(selected.id, { base_url: event.target.value })
                }
              />
              <span className="settings-hint">
                OpenAI 兼容填根地址（不含 /v1）；Anthropic 填
                https://api.anthropic.com。
              </span>
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-model"
              >
                模型
              </label>
              <input
                id="settings-provider-model"
                className="settings-input"
                value={selected.model}
                onChange={(event) =>
                  onUpdate(selected.id, { model: event.target.value })
                }
              />
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-embedding-model"
              >
                Embedding 模型（可选）
              </label>
              <input
                id="settings-provider-embedding-model"
                className="settings-input"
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
              <span className="settings-hint">
                用于记忆语义召回；留空则回退本地哈希向量。仅 OpenAI
                兼容 provider 支持 /v1/embeddings。
              </span>
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-cost-class"
              >
                成本档位
              </label>
              <select
                id="settings-provider-cost-class"
                className="settings-input"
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
              </select>
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-context-window"
              >
                上下文窗口（token）
              </label>
              <input
                id="settings-provider-context-window"
                className="settings-input"
                type="number"
                min={1}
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-max-input"
              >
                最大输入 token
              </label>
              <input
                id="settings-provider-max-input"
                className="settings-input"
                type="number"
                min={1}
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-max-output"
              >
                最大输出 token
              </label>
              <input
                id="settings-provider-max-output"
                className="settings-input"
                type="number"
                min={1}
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-request-timeout"
              >
                请求超时（秒）
              </label>
              <input
                id="settings-provider-request-timeout"
                className="settings-input"
                type="number"
                min={1}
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-stream-timeout"
              >
                流空闲超时（秒）
              </label>
              <input
                id="settings-provider-stream-timeout"
                className="settings-input"
                type="number"
                min={1}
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-price-input"
              >
                输入单价（USD / Mtok）
              </label>
              <input
                id="settings-provider-price-input"
                className="settings-input"
                type="number"
                min={0}
                step="0.01"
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-price-cached-input"
              >
                缓存命中输入单价（USD / Mtok）
              </label>
              <input
                id="settings-provider-price-cached-input"
                className="settings-input"
                type="number"
                min={0}
                step="0.01"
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-price-cache-write"
              >
                缓存写入单价（USD / Mtok）
              </label>
              <input
                id="settings-provider-price-cache-write"
                className="settings-input"
                type="number"
                min={0}
                step="0.01"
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-price-output"
              >
                输出单价（USD / Mtok）
              </label>
              <input
                id="settings-provider-price-output"
                className="settings-input"
                type="number"
                min={0}
                step="0.01"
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
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-currency"
              >
                币种
              </label>
              <input
                id="settings-provider-currency"
                className="settings-input"
                value={selected.pricing.currency}
                maxLength={3}
                onChange={(event) =>
                  onUpdatePricing(selected.id, {
                    currency: event.target.value.toUpperCase(),
                  })
                }
              />
              <span className="settings-hint">3 个大写字母，例如 USD。</span>
            </div>

            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-provider-version"
              >
                计价版本
              </label>
              <input
                id="settings-provider-version"
                className="settings-input"
                value={selected.pricing.version}
                onChange={(event) =>
                  onUpdatePricing(selected.id, {
                    version: event.target.value,
                  })
                }
              />
              <span className="settings-hint">
                用于标识当前单价表，例如 user-v1。
              </span>
            </div>
          </div>

          <p className="settings-hint">
            单价用于计算 USD 预算；四项全为 0 时视为未配置，USD 预算不会生效。
          </p>
        </div>
      )}
    </section>
  )
}

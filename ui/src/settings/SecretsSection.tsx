import { useState } from 'react'
import type { ProviderConfig, SecretsStatus } from './types'

interface SecretsSectionProps {
  loading: boolean
  secrets: SecretsStatus
  providers: ProviderConfig[]
  selectedId: string | null
  selected: ProviderConfig | null
  configured: Set<string>
  password: string
  confirmPassword: string
  apiKey: string
  busy: string | null
  onPasswordChange: (value: string) => void
  onConfirmPasswordChange: (value: string) => void
  onApiKeyChange: (value: string) => void
  onSelectProvider: (id: string) => void
  onInitialize: () => void
  onUnlock: () => void
  onLock: () => void
  onStoreKey: () => void
  onClearKey: () => void
}

/**
 * "密钥库" page. Key material is write-only: the panel never receives or
 * echoes an existing API key, only whether one is configured.
 */
export function SecretsSection({
  loading,
  secrets,
  providers,
  selectedId,
  selected,
  configured,
  password,
  confirmPassword,
  apiKey,
  busy,
  onPasswordChange,
  onConfirmPasswordChange,
  onApiKeyChange,
  onSelectProvider,
  onInitialize,
  onUnlock,
  onLock,
  onStoreKey,
  onClearKey,
}: SecretsSectionProps) {
  const [confirmClear, setConfirmClear] = useState(false)
  const statusLabel = !secrets.initialized
    ? '未初始化'
    : secrets.unlocked
      ? '已解锁'
      : '已锁定'

  return (
    <section className="settings-page" aria-label="密钥库">
      <div className="settings-section-toolbar">
        <span
          className={`settings-secret-status ${
            secrets.unlocked ? 'is-unlocked' : 'is-locked'
          }`}
          role="status"
        >
          {statusLabel}
        </span>
      </div>

      <div className="settings-card">
        <h2 className="settings-card-title">加密存储</h2>
        <p className="settings-hint">
          密钥库使用 Argon2id 派生密钥，并以 XChaCha20-Poly1305 加密保存到本地。
          主密码与 API key 不写入日志，也不会上传到 provider 之外的地方。
        </p>

        {loading ? (
          <p className="settings-hint">正在加载密钥库状态…</p>
        ) : (
          <>
        {!secrets.initialized && (
          <>
            <p className="settings-hint">
              首次使用需要设置主密码（至少 8 个字符）。
            </p>
            <div className="settings-grid">
              <div className="settings-field">
                <label className="settings-label" htmlFor="settings-password">
                  主密码
                </label>
                <input
                  id="settings-password"
                  className="settings-input"
                  type="password"
                  autoComplete="new-password"
                  value={password}
                  onChange={(event) => onPasswordChange(event.target.value)}
                />
              </div>
              <div className="settings-field">
                <label
                  className="settings-label"
                  htmlFor="settings-confirm-password"
                >
                  确认主密码
                </label>
                <input
                  id="settings-confirm-password"
                  className="settings-input"
                  type="password"
                  autoComplete="new-password"
                  value={confirmPassword}
                  onChange={(event) =>
                    onConfirmPasswordChange(event.target.value)
                  }
                />
              </div>
            </div>
            <div className="settings-actions">
              <button
                type="button"
                className="btn btn-primary"
                onClick={onInitialize}
                disabled={busy !== null}
              >
                初始化密钥库
              </button>
            </div>
          </>
        )}

        {secrets.initialized && !secrets.unlocked && (
          <>
            <p className="settings-hint">
              密钥库已锁定。解锁后才能发送消息和测试连接；锁定会停止运行中的会话。
            </p>
            <div className="settings-field">
              <label
                className="settings-label"
                htmlFor="settings-unlock-password"
              >
                主密码
              </label>
              <input
                id="settings-unlock-password"
                className="settings-input"
                type="password"
                autoComplete="current-password"
                value={password}
                onChange={(event) => onPasswordChange(event.target.value)}
              />
            </div>
            <div className="settings-actions">
              <button
                type="button"
                className="btn btn-primary"
                onClick={onUnlock}
                disabled={busy !== null}
              >
                解锁
              </button>
            </div>
          </>
        )}

        {secrets.unlocked && (
          <>
            <div className="settings-actions">
              <button
                type="button"
                className="btn btn-small btn-ghost"
                onClick={onLock}
                disabled={busy !== null}
              >
                锁定密钥库
              </button>
            </div>

            <div className="settings-key-box">
              <h5 className="settings-key-title">Provider API key</h5>
              {providers.length === 0 ? (
                <p className="settings-hint">
                  先在 Providers 页添加 Provider，再写入 API key。
                </p>
              ) : (
                <>
                  <div className="settings-field">
                    <label
                      className="settings-label"
                      htmlFor="settings-key-provider"
                    >
                      密钥 Provider
                    </label>
                    <select
                      id="settings-key-provider"
                      className="settings-input"
                      value={selectedId ?? ''}
                      onChange={(event) => {
                        setConfirmClear(false)
                        onSelectProvider(event.target.value)
                      }}
                    >
                      {providers.map((provider) => (
                        <option key={provider.id} value={provider.id}>
                          {provider.display_name || provider.id}
                        </option>
                      ))}
                    </select>
                  </div>

                  {selected !== null && (
                    <p className="settings-hint">
                      {selected.id}：
                      {configured.has(selected.id)
                        ? '已配置 API key（不会回显）'
                        : '未配置 API key'}
                    </p>
                  )}

                  <div className="settings-key-row">
                    <input
                      className="settings-input"
                      type="password"
                      autoComplete="off"
                      placeholder="写入新的 API key"
                      value={apiKey}
                      onChange={(event) => onApiKeyChange(event.target.value)}
                    />
                    <button
                      type="button"
                      className="btn btn-primary"
                      onClick={onStoreKey}
                      disabled={busy !== null || selected === null}
                    >
                      写入
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost"
                      onClick={() => {
                        if (confirmClear) {
                          setConfirmClear(false)
                          onClearKey()
                          return
                        }
                        setConfirmClear(true)
                      }}
                      disabled={
                        busy !== null ||
                        selected === null ||
                        !configured.has(selected.id)
                      }
                    >
                      清除
                    </button>
                  </div>
                  {confirmClear && selected !== null && (
                    <div
                      className="settings-confirm"
                      role="alertdialog"
                      aria-label="确认清除 API key"
                    >
                      <p>
                        确认清除 {selected.id} 的 API key？清除后需要重新写入，
                        正在使用该 Provider 的会话将无法继续调用模型。
                      </p>
                      <div className="settings-actions">
                        <button
                          type="button"
                          className="btn btn-small btn-danger"
                          disabled={busy !== null}
                          onClick={() => {
                            setConfirmClear(false)
                            onClearKey()
                          }}
                        >
                          确认清除
                        </button>
                        <button
                          type="button"
                          className="btn btn-small btn-ghost"
                          disabled={busy !== null}
                          onClick={() => setConfirmClear(false)}
                        >
                          取消
                        </button>
                      </div>
                    </div>
                  )}
                  <span className="settings-hint">
                    API key 输入框仅用于写入，保存后会立即清空且无法再次读取。
                  </span>
                </>
              )}
            </div>
          </>
        )}
          </>
        )}
      </div>
    </section>
  )
}

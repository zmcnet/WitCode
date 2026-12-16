import { useState } from 'react'
import { Lock, LockKeyhole, LockOpen } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import type { ProviderConfig, SecretsStatus } from './types'
import {
  SettingsCard,
  SettingsCode,
  SettingsField,
  SettingsGroupHeading,
  SettingsHint,
  SettingsPage,
  SettingsSelect,
  SettingsTag,
} from './SettingsUi'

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
  const statusTone = !secrets.initialized
    ? 'neutral'
    : secrets.unlocked
      ? 'success'
      : 'warning'

  return (
    <SettingsPage label="密钥库">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading
          title="加密存储"
          description="密钥库使用 Argon2id 派生密钥，并以 XChaCha20-Poly1305 加密保存到本地。主密码与 API key 不写入日志，也不会上传到 provider 之外的地方。"
          action={
            <SettingsTag
              tone={statusTone}
              role="status"
              className={cn(
                'settings-secret-status text-ui-sm',
                secrets.unlocked ? 'is-unlocked' : 'is-locked',
              )}
            >
              {statusLabel}
            </SettingsTag>
          }
        />

        <SettingsCard className="gap-5">
          {loading ? (
            <SettingsHint>正在加载密钥库状态…</SettingsHint>
          ) : (
            <>
              {!secrets.initialized && (
                <>
                  <SettingsHint>
                    首次使用需要设置主密码（至少 8 个字符）。
                  </SettingsHint>
                  <div className="settings-grid grid grid-cols-1 gap-4 md:grid-cols-2">
                    <SettingsField htmlFor="settings-password" label="主密码">
                      <Input
                        id="settings-password"
                        size="lg"
                        type="password"
                        autoComplete="new-password"
                        value={password}
                        onChange={(event) =>
                          onPasswordChange(event.target.value)
                        }
                      />
                    </SettingsField>
                    <SettingsField
                      htmlFor="settings-confirm-password"
                      label="确认主密码"
                    >
                      <Input
                        id="settings-confirm-password"
                        size="lg"
                        type="password"
                        autoComplete="new-password"
                        value={confirmPassword}
                        onChange={(event) =>
                          onConfirmPasswordChange(event.target.value)
                        }
                      />
                    </SettingsField>
                  </div>
                  <div className="settings-actions flex flex-wrap items-center gap-2">
                    <Button
                      type="button"
                      onClick={onInitialize}
                      disabled={busy !== null}
                    >
                      <LockKeyhole className="size-3.5" aria-hidden="true" />
                      初始化密钥库
                    </Button>
                  </div>
                </>
              )}

              {secrets.initialized && !secrets.unlocked && (
                <>
                  <SettingsHint>
                    密钥库已锁定。解锁后才能发送消息和测试连接；锁定会停止运行中的会话。
                  </SettingsHint>
                  <SettingsField
                    htmlFor="settings-unlock-password"
                    label="主密码"
                    className="max-w-md"
                  >
                    <Input
                      id="settings-unlock-password"
                      size="lg"
                      type="password"
                      autoComplete="current-password"
                      value={password}
                      onChange={(event) =>
                        onPasswordChange(event.target.value)
                      }
                    />
                  </SettingsField>
                  <div className="settings-actions flex flex-wrap items-center gap-2">
                    <Button
                      type="button"
                      onClick={onUnlock}
                      disabled={busy !== null}
                    >
                      <LockOpen className="size-3.5" aria-hidden="true" />
                      解锁
                    </Button>
                  </div>
                </>
              )}

              {secrets.unlocked && (
                <div className="settings-key-box flex min-w-0 flex-col gap-4 rounded-lg border border-border bg-surface p-4">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <h3 className="settings-key-title text-ui-base font-medium text-foreground">
                      Provider API key
                    </h3>
                    <Button
                      type="button"
                      variant="outline"
                      size="default"
                      onClick={onLock}
                      disabled={busy !== null}
                    >
                      <Lock className="size-3.5" aria-hidden="true" />
                      锁定密钥库
                    </Button>
                  </div>

                  {providers.length === 0 ? (
                    <SettingsHint>
                      先在 Providers 页添加 Provider，再写入 API key。
                    </SettingsHint>
                  ) : (
                    <>
                      <SettingsField
                        htmlFor="settings-key-provider"
                        label="密钥 Provider"
                        className="max-w-md"
                      >
                        <SettingsSelect
                          id="settings-key-provider"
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
                        </SettingsSelect>
                      </SettingsField>

                      {selected !== null && (
                        <div className="flex flex-wrap items-center gap-2 text-ui-sm text-foreground-subtle">
                          <SettingsCode>{selected.id}</SettingsCode>
                          <SettingsTag
                            tone={
                              configured.has(selected.id)
                                ? 'success'
                                : 'warning'
                            }
                          >
                            {configured.has(selected.id)
                              ? '已配置 API key（不会回显）'
                              : '未配置 API key'}
                          </SettingsTag>
                        </div>
                      )}

                      <div className="settings-key-row flex flex-wrap items-start gap-2">
                        <Input
                          size="lg"
                          type="password"
                          autoComplete="off"
                          className="min-w-48 flex-1"
                          placeholder="写入新的 API key"
                          value={apiKey}
                          onChange={(event) =>
                            onApiKeyChange(event.target.value)
                          }
                        />
                        <Button
                          type="button"
                          onClick={onStoreKey}
                          disabled={busy !== null || selected === null}
                        >
                          写入
                        </Button>
                        <Button
                          type="button"
                          variant="ghost"
                          className="text-destructive hover:bg-destructive-surface hover:text-destructive-surface-foreground"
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
                        </Button>
                      </div>

                      {confirmClear && selected !== null && (
                        <div
                          className="settings-confirm flex flex-col gap-3 rounded-lg border border-destructive/30 bg-destructive-surface p-3"
                          role="alertdialog"
                          aria-label="确认清除 API key"
                        >
                          <p className="text-ui-sm leading-5 text-destructive-surface-foreground">
                            确认清除 {selected.id} 的 API key？清除后需要重新写入，
                            正在使用该 Provider 的会话将无法继续调用模型。
                          </p>
                          <div className="settings-actions flex flex-wrap items-center gap-2">
                            <Button
                              type="button"
                              variant="destructive"
                              size="sm"
                              disabled={busy !== null}
                              onClick={() => {
                                setConfirmClear(false)
                                onClearKey()
                              }}
                            >
                              确认清除
                            </Button>
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              disabled={busy !== null}
                              onClick={() => setConfirmClear(false)}
                            >
                              取消
                            </Button>
                          </div>
                        </div>
                      )}

                      <SettingsHint>
                        API key 输入框仅用于写入，保存后会立即清空且无法再次读取。
                      </SettingsHint>
                    </>
                  )}
                </div>
              )}
            </>
          )}
        </SettingsCard>
      </div>
    </SettingsPage>
  )
}

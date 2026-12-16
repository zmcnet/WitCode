import { useEffect, useState, type FormEvent } from 'react'
import { Cable, RefreshCw, RotateCcw, Trash2 } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import {
  mcpErrorMessage,
  type McpApi,
  type McpServerDecl,
  type McpServerView,
  type McpTransportDecl,
} from './mcpApi'
import {
  SettingsBanner,
  SettingsCard,
  SettingsCode,
  SettingsError,
  SettingsField,
  SettingsGroupHeading,
  SettingsHint,
  SettingsPage,
  SettingsSelect,
  SettingsTag,
} from './SettingsUi'

interface McpServersSectionProps {
  api: McpApi
}

type TransportKind = 'stdio' | 'http'

interface InstallForm {
  id: string
  name: string
  transportKind: TransportKind
  command: string
  args: string
  envKeys: string
  url: string
  allowedTools: string
  declarationDigest: string
}

function emptyForm(): InstallForm {
  return {
    id: '',
    name: '',
    transportKind: 'stdio',
    command: '',
    args: '',
    envKeys: '',
    url: '',
    allowedTools: '',
    declarationDigest: '',
  }
}

function stateLabel(state: string): string {
  if (state === 'confirmed') return '已确认'
  if (state === 'pending') return '待确认'
  return state
}

function transportSummary(server: McpServerView): string {
  const command = server.transport.command
  const url = server.transport.url
  if (typeof command === 'string' && command.length > 0) return command
  if (typeof url === 'string' && url.length > 0) return url
  return server.transportKind
}

function splitLines(value: string): string[] {
  return value
    .split(/[\n,]/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0)
}

function declarationFromForm(form: InstallForm): McpServerDecl {
  const id = form.id.trim()
  const name = form.name.trim()
  if (id.length === 0) throw new Error('请填写 server id')
  if (name.length === 0) throw new Error('请填写展示名称')

  let transport: McpTransportDecl
  if (form.transportKind === 'stdio') {
    const command = form.command.trim()
    if (command.length === 0) throw new Error('请填写 stdio 启动命令')
    transport = {
      type: 'stdio',
      command,
      args: splitLines(form.args),
      env_keys: splitLines(form.envKeys),
    }
  } else {
    transport = { type: 'http', url: form.url.trim() }
  }

  return {
    id,
    name,
    transport,
    allowed_tools: splitLines(form.allowedTools),
    declaration_digest: form.declarationDigest.trim(),
  }
}

export function McpServersSection({ api }: McpServersSectionProps) {
  const [servers, setServers] = useState<McpServerView[]>([])
  const [loaded, setLoaded] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [reload, setReload] = useState(0)
  const [confirmId, setConfirmId] = useState<string | null>(null)
  const [busyId, setBusyId] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [form, setForm] = useState<InstallForm>(emptyForm)
  const [formError, setFormError] = useState<string | null>(null)
  const [installing, setInstalling] = useState(false)

  useEffect(() => {
    let cancelled = false
    void api
      .list()
      .then((next) => {
        if (!cancelled) {
          setServers(next)
          setLoaded(true)
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setError(mcpErrorMessage(reason))
          setLoaded(true)
        }
      })
    return () => {
      cancelled = true
    }
  }, [api, reload])

  const loading = !loaded
  const anyBusy = installing || busyId !== null

  const reloadServers = () => {
    setLoaded(false)
    setError(null)
    setReload((value) => value + 1)
  }

  const updateForm = (patch: Partial<InstallForm>) => {
    setForm((current) => ({ ...current, ...patch }))
  }

  const install = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    if (anyBusy) return
    setFormError(null)
    setNotice(null)
    let decl: McpServerDecl
    try {
      decl = declarationFromForm(form)
    } catch (reason: unknown) {
      setFormError(mcpErrorMessage(reason))
      return
    }
    setInstalling(true)
    try {
      if (!api.install) throw new Error('当前适配器不支持安装 MCP 服务器')
      const view = await api.install(decl)
      setServers((current) => [...current, view])
      setForm(emptyForm())
      setNotice(
        `已添加 MCP 服务器 ${view.id}，当前为待确认；请审阅工具与 env 键名后确认。`,
      )
    } catch (reason: unknown) {
      setFormError(`添加失败：${mcpErrorMessage(reason)}`)
    } finally {
      setInstalling(false)
    }
  }

  const confirm = async (server: McpServerView) => {
    setBusyId(server.id)
    setError(null)
    setNotice(null)
    try {
      if (!api.confirm) throw new Error('当前适配器不支持确认 MCP 服务器')
      const view = await api.confirm(server.id, { mcp: true })
      setServers((current) =>
        current.map((item) => (item.id === view.id ? view : item)),
      )
      setNotice(`已确认 MCP 服务器 ${server.id}。`)
    } catch (reason: unknown) {
      setError(`确认失败：${mcpErrorMessage(reason)}`)
    } finally {
      setBusyId(null)
    }
  }

  const remove = async (server: McpServerView) => {
    setBusyId(server.id)
    setError(null)
    try {
      await api.remove(server.id)
      setServers((current) => current.filter((item) => item.id !== server.id))
      setConfirmId(null)
      setNotice(`已移除 MCP 服务器 ${server.id}。`)
    } catch (reason: unknown) {
      setError(`移除失败：${mcpErrorMessage(reason)}`)
    } finally {
      setBusyId(null)
    }
  }

  return (
    <SettingsPage label="MCP 服务器">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading
          title={`服务器 · ${servers.length}`}
          description={`添加声明后先进入待确认状态；确认仅授予 mcp 能力，不会保存 env 值，也不会在此页启动进程。${
            api.mode === 'mock'
              ? '（Mock 模式：以下添加与确认均为本地演示，不会安装真实服务器。）'
              : ''
          }`}
          action={
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={reloadServers}
              disabled={loading || anyBusy}
            >
              <RefreshCw
                className={cn('size-3.5', loading && 'animate-spin')}
                aria-hidden="true"
              />
              {loading ? '读取中…' : '刷新'}
            </Button>
          }
        />

        {error !== null && (
          <SettingsBanner
            tone="destructive"
            role="alert"
            className="settings-banner-error"
          >
            <span className="min-w-0 flex-1">{error}</span>
            <Button
              type="button"
              variant="ghost"
              size="xs"
              onClick={reloadServers}
              disabled={anyBusy}
            >
              重试
            </Button>
          </SettingsBanner>
        )}
        {notice !== null && (
          <SettingsBanner
            tone="success"
            role="status"
            className="settings-banner-ok"
          >
            <span className="min-w-0 flex-1">{notice}</span>
            <Button
              type="button"
              variant="ghost"
              size="xs"
              onClick={() => setNotice(null)}
            >
              关闭
            </Button>
          </SettingsBanner>
        )}

        {loading && servers.length === 0 && (
          <SettingsHint>正在读取 MCP 服务器…</SettingsHint>
        )}
        {!loading && error === null && servers.length === 0 && (
          <div
            className="settings-placeholder settings-placeholder-inline flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-border bg-card px-4 py-10 text-center"
            role="status"
          >
            <span className="settings-placeholder-mark flex size-10 items-center justify-center rounded-lg bg-surface text-foreground-subtle">
              <Cable className="size-5" aria-hidden="true" />
            </span>
            <h3 className="settings-placeholder-title text-ui-base font-medium text-foreground">
              尚未配置 MCP 服务器
            </h3>
            <p className="settings-placeholder-hint text-ui-sm leading-5 text-foreground-subtle">
              使用下方表单添加声明，确认后即可使用其投影工具。
            </p>
          </div>
        )}

        {servers.length > 0 && (
          <ul className="settings-mcp-list flex flex-col gap-3">
            {servers.map((server) => (
              <li
                key={server.id}
                className="settings-mcp-card flex min-w-0 flex-col gap-3 rounded-xl border border-border bg-card p-4"
              >
                <div className="settings-mcp-head flex flex-wrap items-start justify-between gap-3">
                  <div className="flex min-w-0 items-center gap-3">
                    <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-surface text-foreground-subtle">
                      <Cable className="size-4" aria-hidden="true" />
                    </span>
                    <span className="settings-mcp-title flex min-w-0 flex-wrap items-center gap-2">
                      <span className="truncate text-ui-base font-medium text-foreground">
                        {server.name}
                      </span>
                      <SettingsCode>{server.id}</SettingsCode>
                    </span>
                  </div>
                  <span className="settings-mcp-badges flex flex-wrap items-center gap-1.5">
                    <SettingsTag className="settings-chip">
                      {server.transportKind}
                    </SettingsTag>
                    <SettingsTag
                      tone={
                        server.state === 'confirmed' ? 'success' : 'warning'
                      }
                      className={cn(
                        'settings-chip',
                        server.state === 'confirmed' ? 'is-ok' : 'is-warn',
                      )}
                    >
                      {stateLabel(server.state)}
                    </SettingsTag>
                    <SettingsTag
                      tone={server.connected ? 'success' : 'neutral'}
                      className="settings-chip"
                    >
                      {server.connected ? '已连接' : '未连接'}
                    </SettingsTag>
                    <SettingsTag className="settings-chip">
                      {server.toolCount} 工具
                    </SettingsTag>
                    <SettingsTag
                      tone={server.granted ? 'success' : 'warning'}
                      className="settings-chip"
                    >
                      {server.granted ? '已授权' : '未授权'}
                    </SettingsTag>
                  </span>
                </div>

                <dl className="settings-mcp-meta grid grid-cols-[72px_minmax(0,1fr)] gap-x-3 gap-y-1 text-ui-sm leading-5">
                  <dt className="text-foreground-subtlest">transport</dt>
                  <dd className="min-w-0 text-foreground-subtle">
                    <SettingsCode>{transportSummary(server)}</SettingsCode>
                  </dd>
                  <dt className="text-foreground-subtlest">digest</dt>
                  <dd className="min-w-0 text-foreground-subtle">
                    <SettingsCode>
                      {server.declarationDigest || '—'}
                    </SettingsCode>
                  </dd>
                  <dt className="text-foreground-subtlest">env</dt>
                  <dd className="min-w-0 break-words text-foreground-subtle">
                    {server.envKeys.length > 0
                      ? server.envKeys.join(', ')
                      : '—'}
                  </dd>
                </dl>

                {confirmId === server.id ? (
                  <div
                    className="settings-confirm flex flex-col gap-3 rounded-lg border border-destructive/30 bg-destructive-surface p-3"
                    role="alertdialog"
                    aria-label={`确认移除 MCP 服务器 ${server.id}`}
                  >
                    <p className="text-ui-sm leading-5 text-destructive-surface-foreground">
                      确认移除 MCP 服务器 {server.id}？其投影工具会同时移除。
                    </p>
                    <div className="settings-actions flex flex-wrap items-center gap-2">
                      <Button
                        type="button"
                        variant="destructive"
                        size="sm"
                        disabled={anyBusy}
                        onClick={() => void remove(server)}
                      >
                        确认移除
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={anyBusy}
                        onClick={() => setConfirmId(null)}
                      >
                        取消
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="settings-actions flex flex-wrap items-center gap-2">
                    {server.state === 'pending' && (
                      <Button
                        type="button"
                        size="sm"
                        aria-label={`确认 MCP 服务器 ${server.id}`}
                        disabled={anyBusy}
                        onClick={() => void confirm(server)}
                      >
                        {busyId === server.id ? '确认中…' : '确认'}
                      </Button>
                    )}
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="text-destructive hover:bg-destructive-surface hover:text-destructive-surface-foreground"
                      aria-label={`移除 MCP 服务器 ${server.id}`}
                      disabled={anyBusy}
                      onClick={() => setConfirmId(server.id)}
                    >
                      <Trash2 className="size-3.5" aria-hidden="true" />
                      移除
                    </Button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
      </div>

      <form
        className="flex min-w-0 flex-col gap-3"
        onSubmit={(event) => void install(event)}
      >
        <SettingsGroupHeading
          title="添加 MCP Server"
          description={
            api.mode === 'mock' ? '仅本地演示，不会真实安装' : '写入本机 MCP 声明'
          }
        />
        <SettingsCard className="gap-4">
          <div className="settings-grid grid grid-cols-1 gap-x-4 gap-y-4 md:grid-cols-2">
            <SettingsField htmlFor="mcp-install-id" label="Server ID">
              <Input
                id="mcp-install-id"
                size="lg"
                value={form.id}
                onChange={(event) => updateForm({ id: event.target.value })}
                placeholder="docs-server"
                disabled={anyBusy}
                required
              />
            </SettingsField>
            <SettingsField htmlFor="mcp-install-name" label="显示名称">
              <Input
                id="mcp-install-name"
                size="lg"
                value={form.name}
                onChange={(event) => updateForm({ name: event.target.value })}
                placeholder="Docs Server"
                disabled={anyBusy}
                required
              />
            </SettingsField>
            <SettingsField htmlFor="mcp-install-transport" label="Transport">
              <SettingsSelect
                id="mcp-install-transport"
                value={form.transportKind}
                onChange={(event) =>
                  updateForm({
                    transportKind: event.target.value as TransportKind,
                  })
                }
                disabled={anyBusy}
              >
                <option value="stdio">stdio（本地命令）</option>
                <option value="http">http（远程地址）</option>
              </SettingsSelect>
            </SettingsField>
            {form.transportKind === 'stdio' ? (
              <>
                <SettingsField
                  htmlFor="mcp-install-command"
                  label="启动命令"
                >
                  <Input
                    id="mcp-install-command"
                    size="lg"
                    value={form.command}
                    onChange={(event) =>
                      updateForm({ command: event.target.value })
                    }
                    placeholder="node"
                    disabled={anyBusy}
                    required
                  />
                </SettingsField>
                <SettingsField
                  htmlFor="mcp-install-args"
                  label="参数（每行一项，可选）"
                >
                  <Input
                    id="mcp-install-args"
                    size="lg"
                    value={form.args}
                    onChange={(event) =>
                      updateForm({ args: event.target.value })
                    }
                    placeholder="server.js"
                    disabled={anyBusy}
                  />
                </SettingsField>
                <SettingsField
                  htmlFor="mcp-install-env-keys"
                  label="Env 键名（每行一项，可选）"
                >
                  <Input
                    id="mcp-install-env-keys"
                    size="lg"
                    value={form.envKeys}
                    onChange={(event) =>
                      updateForm({ envKeys: event.target.value })
                    }
                    placeholder="DOCS_TOKEN（只填键名，不填值）"
                    disabled={anyBusy}
                  />
                </SettingsField>
              </>
            ) : (
              <SettingsField htmlFor="mcp-install-url" label="HTTP URL">
                <Input
                  id="mcp-install-url"
                  size="lg"
                  type="url"
                  value={form.url}
                  onChange={(event) => updateForm({ url: event.target.value })}
                  placeholder="https://example.com/mcp"
                  disabled={anyBusy}
                  required
                />
              </SettingsField>
            )}
            <SettingsField
              htmlFor="mcp-install-tools"
              label="允许的工具（每行一项，可选）"
            >
              <Input
                id="mcp-install-tools"
                size="lg"
                value={form.allowedTools}
                onChange={(event) =>
                  updateForm({ allowedTools: event.target.value })
                }
                placeholder="search, read_file"
                disabled={anyBusy}
              />
            </SettingsField>
            <SettingsField
              htmlFor="mcp-install-digest"
              label="声明摘要（必填，sha256:…）"
              hint="需填写声明摘要，系统不会自动生成；建议以 sha256: 为前缀，留空将无法添加。"
            >
              <Input
                id="mcp-install-digest"
                size="lg"
                value={form.declarationDigest}
                onChange={(event) =>
                  updateForm({ declarationDigest: event.target.value })
                }
                placeholder="sha256:…"
                disabled={anyBusy}
                required
              />
            </SettingsField>
          </div>

          {formError !== null && <SettingsError>{formError}</SettingsError>}

          <div className="settings-actions flex flex-wrap items-center justify-end gap-2">
            <Button
              type="button"
              variant="outline"
              size="default"
              aria-label="清空添加 MCP Server 表单"
              disabled={anyBusy}
              onClick={() => {
                setForm(emptyForm())
                setFormError(null)
              }}
            >
              <RotateCcw className="size-3.5" aria-hidden="true" />
              清空
            </Button>
            <Button
              type="submit"
              size="default"
              aria-label="添加 MCP Server"
              disabled={anyBusy}
            >
              {installing ? '添加中…' : '添加 Server'}
            </Button>
          </div>
        </SettingsCard>
      </form>
    </SettingsPage>
  )
}

import { useEffect, useState, type FormEvent } from 'react'
import {
  mcpErrorMessage,
  type McpApi,
  type McpServerDecl,
  type McpServerView,
  type McpTransportDecl,
} from './mcpApi'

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
    <section className="settings-page" aria-label="MCP 服务器">
      <div className="settings-card">
        <div className="settings-card-head">
          <h2 className="settings-card-title">服务器 · {servers.length}</h2>
          <button
            type="button"
            className="settings-inline-link"
            onClick={reloadServers}
            disabled={loading || anyBusy}
          >
            {loading ? '读取中…' : '刷新'}
          </button>
        </div>
        <p className="settings-hint">
          添加声明后先进入待确认状态；确认仅授予 mcp 能力，不会保存 env 值，也不会在此页启动进程。
          {api.mode === 'mock'
            ? '（Mock 模式：以下添加与确认均为本地演示，不会安装真实服务器。）'
            : ''}
        </p>

        {error !== null && (
          <div className="settings-banner settings-banner-error" role="alert">
            <span>{error}</span>
            <button
              type="button"
              className="settings-inline-link"
              onClick={reloadServers}
              disabled={anyBusy}
            >
              重试
            </button>
          </div>
        )}
        {notice !== null && (
          <div className="settings-banner settings-banner-ok" role="status">
            <span>{notice}</span>
            <button
              type="button"
              className="settings-inline-link"
              onClick={() => setNotice(null)}
            >
              关闭
            </button>
          </div>
        )}
      </div>

      <form className="settings-card" onSubmit={(event) => void install(event)}>
        <div className="settings-card-head">
          <h2 className="settings-card-title">添加 MCP Server</h2>
          <span className="settings-hint">
            {api.mode === 'mock' ? '仅本地演示，不会真实安装' : '写入本机 MCP 声明'}
          </span>
        </div>
        <div className="settings-grid">
          <div className="settings-field">
            <label className="settings-label" htmlFor="mcp-install-id">
              Server ID
            </label>
            <input
              id="mcp-install-id"
              className="settings-input"
              value={form.id}
              onChange={(event) => updateForm({ id: event.target.value })}
              placeholder="docs-server"
              disabled={anyBusy}
              required
            />
          </div>
          <div className="settings-field">
            <label className="settings-label" htmlFor="mcp-install-name">
              显示名称
            </label>
            <input
              id="mcp-install-name"
              className="settings-input"
              value={form.name}
              onChange={(event) => updateForm({ name: event.target.value })}
              placeholder="Docs Server"
              disabled={anyBusy}
              required
            />
          </div>
          <div className="settings-field">
            <label className="settings-label" htmlFor="mcp-install-transport">
              Transport
            </label>
            <select
              id="mcp-install-transport"
              className="settings-input"
              value={form.transportKind}
              onChange={(event) =>
                updateForm({ transportKind: event.target.value as TransportKind })
              }
              disabled={anyBusy}
            >
              <option value="stdio">stdio（本地命令）</option>
              <option value="http">http（远程地址）</option>
            </select>
          </div>
          {form.transportKind === 'stdio' ? (
            <>
              <div className="settings-field">
                <label className="settings-label" htmlFor="mcp-install-command">
                  启动命令
                </label>
                <input
                  id="mcp-install-command"
                  className="settings-input"
                  value={form.command}
                  onChange={(event) => updateForm({ command: event.target.value })}
                  placeholder="node"
                  disabled={anyBusy}
                  required
                />
              </div>
              <div className="settings-field">
                <label className="settings-label" htmlFor="mcp-install-args">
                  参数（每行一项，可选）
                </label>
                <input
                  id="mcp-install-args"
                  className="settings-input"
                  value={form.args}
                  onChange={(event) => updateForm({ args: event.target.value })}
                  placeholder="server.js"
                  disabled={anyBusy}
                />
              </div>
              <div className="settings-field">
                <label className="settings-label" htmlFor="mcp-install-env-keys">
                  Env 键名（每行一项，可选）
                </label>
                <input
                  id="mcp-install-env-keys"
                  className="settings-input"
                  value={form.envKeys}
                  onChange={(event) => updateForm({ envKeys: event.target.value })}
                  placeholder="DOCS_TOKEN（只填键名，不填值）"
                  disabled={anyBusy}
                />
              </div>
            </>
          ) : (
            <div className="settings-field">
              <label className="settings-label" htmlFor="mcp-install-url">
                HTTP URL
              </label>
              <input
                id="mcp-install-url"
                className="settings-input"
                type="url"
                value={form.url}
                onChange={(event) => updateForm({ url: event.target.value })}
                placeholder="https://example.com/mcp"
                disabled={anyBusy}
                required
              />
            </div>
          )}
          <div className="settings-field">
            <label className="settings-label" htmlFor="mcp-install-tools">
              允许的工具（每行一项，可选）
            </label>
            <input
              id="mcp-install-tools"
              className="settings-input"
              value={form.allowedTools}
              onChange={(event) =>
                updateForm({ allowedTools: event.target.value })
              }
              placeholder="search, read_file"
              disabled={anyBusy}
            />
          </div>
          <div className="settings-field">
            <label className="settings-label" htmlFor="mcp-install-digest">
              声明摘要（必填，sha256:…）
            </label>
            <input
              id="mcp-install-digest"
              className="settings-input"
              value={form.declarationDigest}
              onChange={(event) =>
                updateForm({ declarationDigest: event.target.value })
              }
              placeholder="sha256:…"
              disabled={anyBusy}
              required
            />
            <p className="settings-hint">
              需填写声明摘要，系统不会自动生成；建议以 sha256: 为前缀，留空将无法添加。
            </p>
          </div>
        </div>
        {formError !== null && (
          <p className="settings-error" role="alert">
            {formError}
          </p>
        )}
        <div className="settings-actions">
          <button
            type="submit"
            className="btn btn-small btn-primary"
            aria-label="添加 MCP Server"
            disabled={anyBusy}
          >
            {installing ? '添加中…' : '添加 Server'}
          </button>
          <button
            type="button"
            className="btn btn-small btn-ghost"
            aria-label="清空添加 MCP Server 表单"
            disabled={anyBusy}
            onClick={() => {
              setForm(emptyForm())
              setFormError(null)
            }}
          >
            清空
          </button>
        </div>
      </form>

      {loading && servers.length === 0 && (
        <p className="settings-hint">正在读取 MCP 服务器…</p>
      )}
      {!loading && error === null && servers.length === 0 && (
        <div className="settings-placeholder settings-placeholder-inline" role="status">
          <h3 className="settings-placeholder-title">尚未配置 MCP 服务器</h3>
          <p className="settings-placeholder-hint">
            使用上方表单添加声明，确认后即可使用其投影工具。
          </p>
        </div>
      )}

      {servers.length > 0 && (
        <ul className="settings-mcp-list">
          {servers.map((server) => (
            <li key={server.id} className="settings-mcp-card">
              <div className="settings-mcp-head">
                <span className="settings-mcp-title">
                  {server.name}
                  <code className="settings-code">{server.id}</code>
                </span>
                <span className="settings-mcp-badges">
                  <span className="settings-chip">{server.transportKind}</span>
                  <span
                    className={`settings-chip ${
                      server.state === 'confirmed'
                        ? 'is-ok'
                        : 'is-warn'
                    }`}
                  >
                    {stateLabel(server.state)}
                  </span>
                  <span
                    className={`settings-chip ${
                      server.connected ? 'is-ok' : 'is-muted'
                    }`}
                  >
                    {server.connected ? '已连接' : '未连接'}
                  </span>
                  <span className="settings-chip">
                    {server.toolCount} 工具
                  </span>
                  <span
                    className={`settings-chip ${
                      server.granted ? 'is-ok' : 'is-warn'
                    }`}
                  >
                    {server.granted ? '已授权' : '未授权'}
                  </span>
                </span>
              </div>
              <dl className="settings-mcp-meta">
                <dt>transport</dt>
                <dd>
                  <code className="settings-code">
                    {transportSummary(server)}
                  </code>
                </dd>
                <dt>digest</dt>
                <dd>
                  <code className="settings-code">
                    {server.declarationDigest || '—'}
                  </code>
                </dd>
                <dt>env</dt>
                <dd>
                  {server.envKeys.length > 0
                    ? server.envKeys.join(', ')
                    : '—'}
                </dd>
              </dl>

              {confirmId === server.id ? (
                <div
                  className="settings-confirm"
                  role="alertdialog"
                  aria-label={`确认移除 MCP 服务器 ${server.id}`}
                >
                  <p>
                    确认移除 MCP 服务器 {server.id}？其投影工具会同时移除。
                  </p>
                  <div className="settings-actions">
                    <button
                      type="button"
                      className="btn btn-small btn-danger"
                      disabled={anyBusy}
                      onClick={() => void remove(server)}
                    >
                      确认移除
                    </button>
                    <button
                      type="button"
                      className="btn btn-small btn-ghost"
                      disabled={anyBusy}
                      onClick={() => setConfirmId(null)}
                    >
                      取消
                    </button>
                  </div>
                </div>
              ) : (
                <div className="settings-actions">
                  {server.state === 'pending' && (
                    <button
                      type="button"
                      className="btn btn-small btn-primary"
                      aria-label={`确认 MCP 服务器 ${server.id}`}
                      disabled={anyBusy}
                      onClick={() => void confirm(server)}
                    >
                      {busyId === server.id ? '确认中…' : '确认'}
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-small btn-ghost settings-danger-text"
                    aria-label={`移除 MCP 服务器 ${server.id}`}
                    disabled={anyBusy}
                    onClick={() => setConfirmId(server.id)}
                  >
                    移除
                  </button>
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}

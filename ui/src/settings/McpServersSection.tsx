import { useEffect, useState } from 'react'
import {
  mcpErrorMessage,
  type McpApi,
  type McpServerView,
} from './mcpApi'

interface McpServersSectionProps {
  api: McpApi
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

export function McpServersSection({ api }: McpServersSectionProps) {
  const [servers, setServers] = useState<McpServerView[]>([])
  const [loaded, setLoaded] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [reload, setReload] = useState(0)
  const [confirmId, setConfirmId] = useState<string | null>(null)
  const [busyId, setBusyId] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)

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

  const reloadServers = () => {
    setLoaded(false)
    setError(null)
    setReload((value) => value + 1)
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
            disabled={loading}
          >
            {loading ? '读取中…' : '刷新'}
          </button>
        </div>
        <p className="settings-hint">
          安装与确认入口在插件页 / 后续版本；本页只读展示并支持移除。
          {api.mode === 'mock' ? '（Mock 模式：以下为演示数据）' : ''}
        </p>

        {error !== null && (
          <div className="settings-banner settings-banner-error" role="alert">
            <span>{error}</span>
            <button
              type="button"
              className="settings-inline-link"
              onClick={reloadServers}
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

        {loading && servers.length === 0 && (
          <p className="settings-hint">正在读取 MCP 服务器…</p>
        )}
        {!loading && error === null && servers.length === 0 && (
          <div className="settings-placeholder settings-placeholder-inline" role="status">
            <h3 className="settings-placeholder-title">尚未配置 MCP 服务器</h3>
            <p className="settings-placeholder-hint">
              安装与确认入口在插件页 / 后续版本提供。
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
                        disabled={busyId !== null}
                        onClick={() => void remove(server)}
                      >
                        {busyId === server.id ? '移除中…' : '确认移除'}
                      </button>
                      <button
                        type="button"
                        className="btn btn-small btn-ghost"
                        disabled={busyId !== null}
                        onClick={() => setConfirmId(null)}
                      >
                        取消
                      </button>
                    </div>
                  </div>
                ) : (
                  <div className="settings-actions">
                    <button
                      type="button"
                      className="btn btn-small btn-ghost settings-danger-text"
                      aria-label={`移除 MCP 服务器 ${server.id}`}
                      disabled={busyId !== null}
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
      </div>
    </section>
  )
}

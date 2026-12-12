import { useId } from 'react'
import {
  shortDigest,
  sourceLabel,
  type PluginIndexEntry,
} from './types'

export interface InstallFormProps {
  indexPath: string
  indexEntries: PluginIndexEntry[] | null
  indexLoading: boolean
  indexError: string | null
  selectedId: string | null
  installing: boolean
  installError: string | null
  installedIds: ReadonlySet<string>
  onIndexPathChange: (value: string) => void
  onLoadIndex: () => void
  onSelect: (pluginId: string) => void
  onInstall: () => void
}

/**
 * Local-index install form. It only ever passes the index path and plugin id
 * to the host; no download or code execution happens in the UI.
 */
export function InstallForm({
  indexPath,
  indexEntries,
  indexLoading,
  indexError,
  selectedId,
  installing,
  installError,
  installedIds,
  onIndexPathChange,
  onLoadIndex,
  onSelect,
  onInstall,
}: InstallFormProps) {
  const baseId = useId()
  const selected =
    indexEntries?.find((entry) => entry.id === selectedId) ?? null

  return (
    <section className="plugin-section" aria-labelledby={`${baseId}-title`}>
      <div className="plugin-section-head">
        <h3 id={`${baseId}-title`} className="plugin-section-title">
          安装插件
        </h3>
        <span className="plugin-chip">本地索引 · 不联网</span>
      </div>

      <div className="plugin-field">
        <label className="plugin-label" htmlFor={`${baseId}-index`}>
          本地索引路径
        </label>
        <div className="plugin-inline-row">
          <input
            id={`${baseId}-index`}
            className="plugin-input"
            value={indexPath}
            placeholder="如 C:/work/plugins/index.json"
            spellCheck={false}
            onChange={(event) => onIndexPathChange(event.target.value)}
          />
          <button
            type="button"
            className="plugin-secondary"
            disabled={indexLoading}
            onClick={onLoadIndex}
          >
            {indexLoading ? '加载中…' : '加载索引'}
          </button>
        </div>
        <span className="plugin-hint">
          只读取本地 JSON 索引；git/npm 源在 P15 不下载、不执行。
        </span>
      </div>

      {indexError !== null && (
        <div className="plugin-error" role="alert">
          <span>索引加载失败：{indexError}</span>
          <button
            type="button"
            className="plugin-link-button"
            onClick={onLoadIndex}
            disabled={indexLoading}
          >
            重试
          </button>
        </div>
      )}

      {indexEntries !== null && (
        <>
          {indexEntries.length === 0 ? (
            <p className="plugin-hint">索引中没有可安装插件。</p>
          ) : (
            <>
              <div className="plugin-field">
                <label className="plugin-label" htmlFor={`${baseId}-plugin`}>
                  插件
                </label>
                <select
                  id={`${baseId}-plugin`}
                  className="plugin-select"
                  value={selectedId ?? ''}
                  onChange={(event) => onSelect(event.target.value)}
                >
                  <option value="" disabled>
                    选择插件…
                  </option>
                  {indexEntries.map((entry) => (
                    <option key={entry.id} value={entry.id}>
                      {entry.name} · v{entry.version}
                      {installedIds.has(entry.id) ? '（已安装）' : ''}
                    </option>
                  ))}
                </select>
              </div>

              {selected !== null && (
                <div className="plugin-index-card">
                  <div className="plugin-index-head">
                    <span className="plugin-index-name">{selected.name}</span>
                    <code className="plugin-code">{selected.id}</code>
                    {installedIds.has(selected.id) && (
                      <span className="plugin-chip plugin-chip-muted">
                        已安装
                      </span>
                    )}
                  </div>
                  {selected.description.length > 0 && (
                    <p className="plugin-index-desc">{selected.description}</p>
                  )}
                  <dl className="plugin-meta">
                    <dt>版本</dt>
                    <dd>v{selected.version || '—'}</dd>
                    <dt>来源</dt>
                    <dd>
                      <code className="plugin-code">
                        {sourceLabel(selected.source)}
                      </code>
                    </dd>
                    <dt>兼容</dt>
                    <dd>{selected.enginesWitcode || '未声明'}</dd>
                    <dt>consent</dt>
                    <dd>revision {selected.consentRevision}</dd>
                    {selected.integrity !== null && (
                      <>
                        <dt>integrity</dt>
                        <dd title={selected.integrity}>
                          <code className="plugin-code">
                            {shortDigest(selected.integrity)}
                          </code>
                        </dd>
                      </>
                    )}
                  </dl>
                  {selected.tags.length > 0 && (
                    <div className="plugin-tags">
                      {selected.tags.map((tag) => (
                        <span key={tag} className="plugin-chip plugin-chip-muted">
                          {tag}
                        </span>
                      ))}
                    </div>
                  )}
                </div>
              )}

              <div className="plugin-actions">
                <button
                  type="button"
                  className="plugin-primary"
                  disabled={installing || selectedId === null}
                  onClick={onInstall}
                >
                  {installing ? '安装中…' : '安装插件'}
                </button>
                {selected !== null && installedIds.has(selected.id) && (
                  <span className="plugin-hint">
                    已安装插件不会被覆盖；请用列表中的“更新”。
                  </span>
                )}
              </div>

              {installError !== null && (
                <div className="plugin-error" role="alert">
                  <span>安装失败：{installError}</span>
                  <button
                    type="button"
                    className="plugin-link-button"
                    onClick={onInstall}
                    disabled={installing}
                  >
                    重试
                  </button>
                </div>
              )}
            </>
          )}
        </>
      )}
    </section>
  )
}

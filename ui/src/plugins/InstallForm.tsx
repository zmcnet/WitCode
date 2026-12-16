import { useId } from 'react'
import { FolderOpen, PackagePlus, RefreshCw } from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import { Input } from '../components/ui/input'
import {
  chipBaseClass,
  codeClass,
  errorAlertClass,
  fieldLabelClass,
  hintClass,
  nativeSelectClass,
  neutralChipClass,
  sectionCardClass,
  sectionHeaderClass,
  sectionTitleClass,
} from '../panels/fieldStyles'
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
    <section
      className={cn('plugin-section', sectionCardClass)}
      aria-labelledby={`${baseId}-title`}
    >
      <div className={sectionHeaderClass}>
        <h3
          id={`${baseId}-title`}
          className={cn('plugin-section-title', sectionTitleClass)}
        >
          <PackagePlus
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          安装插件
        </h3>
        <span
          className={cn('plugin-chip', chipBaseClass, neutralChipClass)}
        >
          本地索引 · 不联网
        </span>
      </div>

      <div className="plugin-field flex min-w-0 flex-col gap-1">
        <label
          className={cn('plugin-label', fieldLabelClass)}
          htmlFor={`${baseId}-index`}
        >
          本地索引路径
        </label>
        <div className="plugin-inline-row flex min-w-0 items-stretch gap-1.5">
          <Input
            id={`${baseId}-index`}
            size="sm"
            className="plugin-input flex-1 text-ui-sm"
            value={indexPath}
            placeholder="如 C:/work/plugins/index.json"
            spellCheck={false}
            onChange={(event) => onIndexPathChange(event.target.value)}
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="plugin-secondary h-6 gap-1 px-2 text-ui-xs"
            disabled={indexLoading}
            onClick={onLoadIndex}
          >
            <FolderOpen className="size-3" aria-hidden="true" />
            {indexLoading ? '加载中…' : '加载索引'}
          </Button>
        </div>
        <span className={cn('plugin-hint', hintClass)}>
          只读取本地 JSON 索引；git/npm 源在 P15 不下载、不执行。
        </span>
      </div>

      {indexError !== null && (
        <div className={cn('plugin-error', errorAlertClass)} role="alert">
          <span>索引加载失败：{indexError}</span>
          <Button
            type="button"
            variant="outline"
            size="xs"
            className="plugin-link-button h-5 shrink-0 gap-1 px-1.5 text-ui-2xs"
            onClick={onLoadIndex}
            disabled={indexLoading}
          >
            <RefreshCw className="size-2.5" aria-hidden="true" />
            重试
          </Button>
        </div>
      )}

      {indexEntries !== null && (
        <>
          {indexEntries.length === 0 ? (
            <p className={cn('plugin-hint', hintClass)}>
              索引中没有可安装插件。
            </p>
          ) : (
            <>
              <div className="plugin-field flex min-w-0 flex-col gap-1">
                <label
                  className={cn('plugin-label', fieldLabelClass)}
                  htmlFor={`${baseId}-plugin`}
                >
                  插件
                </label>
                <select
                  id={`${baseId}-plugin`}
                  className={cn('plugin-select', nativeSelectClass)}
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
                <div className="plugin-index-card flex min-w-0 flex-col gap-2 rounded-lg border border-border bg-surface p-2.5">
                  <div className="plugin-index-head flex min-w-0 flex-wrap items-center gap-1.5">
                    <span className="plugin-index-name text-ui-sm font-medium text-foreground">
                      {selected.name}
                    </span>
                    <code className={cn('plugin-code', codeClass)}>
                      {selected.id}
                    </code>
                    {installedIds.has(selected.id) && (
                      <span
                        className={cn(
                          'plugin-chip plugin-chip-muted',
                          chipBaseClass,
                          neutralChipClass,
                        )}
                      >
                        已安装
                      </span>
                    )}
                  </div>
                  {selected.description.length > 0 && (
                    <p className="plugin-index-desc m-0 text-ui-xs leading-5 text-foreground-subtle">
                      {selected.description}
                    </p>
                  )}
                  <dl className="plugin-meta grid grid-cols-[52px_minmax(0,1fr)] gap-x-2 gap-y-1 text-ui-xs">
                    <dt className="text-foreground-subtle">版本</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      v{selected.version || '—'}
                    </dd>
                    <dt className="text-foreground-subtle">来源</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      <code className={cn('plugin-code', codeClass)}>
                        {sourceLabel(selected.source)}
                      </code>
                    </dd>
                    <dt className="text-foreground-subtle">兼容</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      {selected.enginesWitcode || '未声明'}
                    </dd>
                    <dt className="text-foreground-subtle">consent</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      revision {selected.consentRevision}
                    </dd>
                    {selected.integrity !== null && (
                      <>
                        <dt className="text-foreground-subtle">integrity</dt>
                        <dd
                          className="min-w-0 text-foreground-subtle"
                          title={selected.integrity}
                        >
                          <code className={cn('plugin-code', codeClass)}>
                            {shortDigest(selected.integrity)}
                          </code>
                        </dd>
                      </>
                    )}
                  </dl>
                  {selected.tags.length > 0 && (
                    <div className="plugin-tags flex flex-wrap gap-1">
                      {selected.tags.map((tag) => (
                        <span
                          key={tag}
                          className={cn(
                            'plugin-chip plugin-chip-muted',
                            chipBaseClass,
                            neutralChipClass,
                          )}
                        >
                          {tag}
                        </span>
                      ))}
                    </div>
                  )}
                </div>
              )}

              <div className="plugin-actions flex flex-wrap items-center gap-1.5">
                <Button
                  type="button"
                  size="sm"
                  className="plugin-primary h-6 gap-1 px-2.5 text-ui-xs"
                  disabled={installing || selectedId === null}
                  onClick={onInstall}
                >
                  <PackagePlus className="size-3" aria-hidden="true" />
                  {installing ? '安装中…' : '安装插件'}
                </Button>
                {selected !== null && installedIds.has(selected.id) && (
                  <span className={cn('plugin-hint', hintClass)}>
                    已安装插件不会被覆盖；请用列表中的“更新”。
                  </span>
                )}
              </div>

              {installError !== null && (
                <div className={cn('plugin-error', errorAlertClass)} role="alert">
                  <span>安装失败：{installError}</span>
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
                    onClick={onInstall}
                    disabled={installing}
                  >
                    重试
                  </Button>
                </div>
              )}
            </>
          )}
        </>
      )}
    </section>
  )
}

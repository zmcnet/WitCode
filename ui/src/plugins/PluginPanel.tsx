import { useEffect, useMemo, useState } from 'react'
import {
  Package,
  Power,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  Upload,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import { formatTimestamp } from '../panels/panelUtils'
import {
  chipBaseClass,
  codeClass,
  dangerChipClass,
  errorAlertClass,
  errorBoxClass,
  ghostActionClass,
  hintClass,
  neutralChipClass,
  noticeAlertClass,
  sectionHeaderClass,
  sectionTitleClass,
  successChipClass,
  warningAlertClass,
  warningChipClass,
} from '../panels/fieldStyles'
import { InstallForm } from './InstallForm'
import { GrantDialog } from './GrantDialog'
import { IsolationPanel, type HostStatusEntry } from './IsolationPanel'
import { SlotList, type SlotRenderState } from './Slots'
import {
  createPluginApi,
  pluginErrorMessage,
  type PluginApi,
  type PluginHostApi,
} from './api'
import {
  needsConsent,
  shortDigest,
  signatureLabelText,
  type InstalledPlugin,
  type PluginGrants,
  type PluginHostStatus,
  type PluginIndexEntry,
  type SlotView,
} from './types'
import './plugin.css'

export interface PluginPanelProps {
  /** Injectable host adapter; defaults to the Tauri/mock transport. */
  api?: PluginApi
}

interface HostStatusRecord {
  generation: number
  entry: HostStatusEntry
}

const BADGE_TONE: Record<'ok' | 'warn' | 'muted' | 'danger', string> = {
  ok: successChipClass,
  warn: warningChipClass,
  muted: neutralChipClass,
  danger: dangerChipClass,
}

/**
 * Plugin tab: local-index install, installed-plugin lifecycle, consent grants
 * and trusted slot cards. Every host failure stays visible and retryable.
 */
export function PluginPanel({ api }: PluginPanelProps) {
  const [pluginApi] = useState<PluginApi>(() => api ?? createPluginApi())

  const [installed, setInstalled] = useState<InstalledPlugin[]>([])
  const [installedLoading, setInstalledLoading] = useState(true)
  const [installedError, setInstalledError] = useState<string | null>(null)
  const [installedReload, setInstalledReload] = useState(0)

  const [slots, setSlots] = useState<SlotView[]>([])
  const [slotsLoading, setSlotsLoading] = useState(true)
  const [slotsError, setSlotsError] = useState<string | null>(null)
  const [slotsReload, setSlotsReload] = useState(0)
  const [slotContents, setSlotContents] = useState<
    Record<string, SlotRenderState>
  >({})

  const [hostStatuses, setHostStatuses] = useState<
    Record<string, HostStatusRecord>
  >({})
  const [hostStatusReload, setHostStatusReload] = useState(0)

  const installedIdsKey = installed.map((plugin) => plugin.id).join('\u0000')
  const hostApi: PluginHostApi | null = pluginApi.host ?? null

  const [indexPath, setIndexPath] = useState('')
  const [indexEntries, setIndexEntries] = useState<PluginIndexEntry[] | null>(
    null,
  )
  const [indexLoading, setIndexLoading] = useState(false)
  const [indexError, setIndexError] = useState<string | null>(null)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [installing, setInstalling] = useState(false)
  const [installError, setInstallError] = useState<string | null>(null)

  const [actionBusy, setActionBusy] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [uninstallTarget, setUninstallTarget] = useState<string | null>(null)

  const [grantTarget, setGrantTarget] = useState<InstalledPlugin | null>(null)
  const [grantBusy, setGrantBusy] = useState(false)
  const [grantError, setGrantError] = useState<string | null>(null)

  useEffect(() => {
    let cancelled = false
    void pluginApi
      .list()
      .then((list) => {
        if (!cancelled) setInstalled(list)
      })
      .catch((error: unknown) => {
        if (!cancelled) setInstalledError(pluginErrorMessage(error))
      })
      .finally(() => {
        if (!cancelled) setInstalledLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [pluginApi, installedReload])

  useEffect(() => {
    let cancelled = false
    void pluginApi
      .slots()
      .then((list) => {
        if (cancelled) return
        setSlots(list)
        setSlotsLoading(false)
        for (const slot of list) {
          setSlotContents((current) => ({
            ...current,
            [slot.id]: { status: 'loading' },
          }))
          void pluginApi
            .renderSlot(slot.id)
            .then((content) => {
              if (cancelled) return
              if (content === null) {
                setSlotContents((current) => ({
                  ...current,
                  [slot.id]: {
                    status: 'error',
                    message: '宿主未返回卡片内容',
                  },
                }))
                return
              }
              setSlotContents((current) => ({
                ...current,
                [slot.id]: { status: 'ok', content },
              }))
            })
            .catch((error: unknown) => {
              if (cancelled) return
              setSlotContents((current) => ({
                ...current,
                [slot.id]: {
                  status: 'error',
                  message: pluginErrorMessage(error),
                },
              }))
            })
        }
      })
      .catch((error: unknown) => {
        if (cancelled) return
        setSlotsError(pluginErrorMessage(error))
        setSlotsLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [pluginApi, slotsReload])

  useEffect(() => {
    const ids =
      installedIdsKey.length === 0
        ? []
        : installedIdsKey.split('\u0000')
    const host = pluginApi.host
    if (ids.length === 0 || host === undefined) return
    let cancelled = false
    for (const id of ids) {
      void host
        .status(id)
        .then((data) => {
          if (cancelled) return
          setHostStatuses((current) => ({
            ...current,
            [id]: {
              generation: hostStatusReload,
              entry: { status: 'ok', data },
            },
          }))
        })
        .catch((error: unknown) => {
          if (cancelled) return
          setHostStatuses((current) => ({
            ...current,
            [id]: {
              generation: hostStatusReload,
              entry: {
                status: 'error',
                message: pluginErrorMessage(error),
              },
            },
          }))
        })
    }
    return () => {
      cancelled = true
    }
  }, [pluginApi, installedIdsKey, hostStatusReload])

  const installedIds = useMemo(
    () => new Set(installed.map((plugin) => plugin.id)),
    [installed],
  )

  const reloadInstalled = () => {
    setHostStatuses({})
    setInstalledLoading(true)
    setInstalledError(null)
    setInstalledReload((value) => value + 1)
  }
  const reloadSlots = () => {
    setSlotsLoading(true)
    setSlotsError(null)
    setSlotContents({})
    setSlotsReload((value) => value + 1)
  }
  const reloadAll = () => {
    reloadInstalled()
    reloadSlots()
  }
  const refreshHostStatuses = () => {
    setHostStatusReload((value) => value + 1)
  }
  const refreshInstalledQuietly = () => {
    void pluginApi
      .list()
      .then((list) => setInstalled(list))
      .catch(() => {
        // Keep the current snapshot; explicit reloads surface hard failures.
      })
  }
  const applyHostStatus = (pluginId: string, status: PluginHostStatus) => {
    setHostStatuses((current) => ({
      ...current,
      [pluginId]: {
        generation: hostStatusReload,
        entry: { status: 'ok', data: status },
      },
    }))
    if (status.state === 'crashed') {
      // Decision 0019 §3: a crash auto-disables the plugin; reflect that
      // without resetting the isolation rows we just updated.
      refreshInstalledQuietly()
    }
  }
  const afterHostCall = () => {
    setHostStatusReload((value) => value + 1)
    refreshInstalledQuietly()
  }

  const loadIndex = async () => {
    const trimmed = indexPath.trim()
    if (trimmed.length === 0) {
      setIndexError('请输入本地索引路径。')
      return
    }
    setIndexLoading(true)
    setIndexError(null)
    setInstallError(null)
    try {
      const entries = await pluginApi.listIndex(trimmed)
      setIndexEntries(entries)
      setSelectedId((current) => {
        if (current !== null && entries.some((entry) => entry.id === current)) {
          return current
        }
        return entries[0]?.id ?? null
      })
      if (entries.length === 0) {
        setNotice('索引中没有可安装插件。')
      }
    } catch (error: unknown) {
      setIndexError(pluginErrorMessage(error))
    } finally {
      setIndexLoading(false)
    }
  }

  const installPlugin = async () => {
    if (selectedId === null) {
      setInstallError('请选择要安装的插件。')
      return
    }
    setInstalling(true)
    setInstallError(null)
    try {
      await pluginApi.install(indexPath.trim(), selectedId)
      setNotice(`已安装 ${selectedId}；请先信任并确认授权，卡片才会渲染。`)
      reloadAll()
    } catch (error: unknown) {
      setInstallError(pluginErrorMessage(error))
    } finally {
      setInstalling(false)
    }
  }

  const runAction = async (
    key: string,
    label: string,
    action: () => Promise<void>,
    success: string,
  ) => {
    if (actionBusy !== null) return
    setActionBusy(key)
    setActionError(null)
    setNotice(null)
    try {
      await action()
      setNotice(success)
      reloadAll()
    } catch (error: unknown) {
      setActionError(`${label}失败：${pluginErrorMessage(error)}`)
    } finally {
      setActionBusy(null)
    }
  }

  const updatePlugin = (plugin: InstalledPlugin) => {
    if (indexPath.trim().length === 0) {
      setActionError('更新需要先在“安装插件”中填写本地索引路径。')
      return
    }
    void runAction(
      `update:${plugin.id}`,
      '更新',
      async () => {
        await pluginApi.update(indexPath.trim(), plugin.id)
      },
      `已更新 ${plugin.id}；digest 变化后需要重新信任。`,
    )
  }

  const confirmUninstall = async () => {
    if (uninstallTarget === null) return
    const pluginId = uninstallTarget
    setActionBusy(`uninstall:${pluginId}`)
    setActionError(null)
    try {
      await pluginApi.uninstall(pluginId)
      setUninstallTarget(null)
      setNotice(`已卸载 ${pluginId}。`)
      reloadAll()
    } catch (error: unknown) {
      setActionError(`卸载失败：${pluginErrorMessage(error)}`)
    } finally {
      setActionBusy(null)
    }
  }

  const saveGrants = async (grants: PluginGrants) => {
    if (grantTarget === null) return
    setGrantBusy(true)
    setGrantError(null)
    try {
      await pluginApi.setGrants(grantTarget.id, grants)
      setGrantTarget(null)
      setNotice(`已保存 ${grantTarget.id} 的授权。`)
      reloadAll()
    } catch (error: unknown) {
      setGrantError(`保存授权失败：${pluginErrorMessage(error)}`)
    } finally {
      setGrantBusy(false)
    }
  }

  const actionsDisabled = actionBusy !== null

  return (
    <div className="plugin-panel flex min-w-0 flex-col gap-2.5">
      {actionError !== null && (
        <div className={cn('plugin-error', errorAlertClass)} role="alert">
          <span>{actionError}</span>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            onClick={() => setActionError(null)}
          >
            关闭
          </Button>
        </div>
      )}
      {notice !== null && (
        <div className={cn('plugin-notice', noticeAlertClass)} role="status">
          <span>{notice}</span>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            onClick={() => setNotice(null)}
          >
            关闭
          </Button>
        </div>
      )}

      <InstallForm
        indexPath={indexPath}
        indexEntries={indexEntries}
        indexLoading={indexLoading}
        indexError={indexError}
        selectedId={selectedId}
        installing={installing}
        installError={installError}
        installedIds={installedIds}
        onIndexPathChange={setIndexPath}
        onLoadIndex={() => void loadIndex()}
        onSelect={setSelectedId}
        onInstall={() => void installPlugin()}
      />

      <section
        className="plugin-section flex min-w-0 flex-col gap-2"
        aria-label="已安装插件"
      >
        <div className={sectionHeaderClass}>
          <h3 className={cn('plugin-section-title', sectionTitleClass)}>
            <Package
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            已安装插件 · {installed.length}
          </h3>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className={cn('plugin-link-button', ghostActionClass)}
            onClick={reloadInstalled}
            disabled={installedLoading}
          >
            <RefreshCw className="size-3" aria-hidden="true" />
            {installedLoading ? '加载中…' : '刷新插件列表'}
          </Button>
        </div>

        {installedLoading && installed.length === 0 && (
          <p className={cn('plugin-hint', hintClass)}>正在加载已安装插件…</p>
        )}
        {installedError !== null && (
          <div className={cn('plugin-error', errorAlertClass)} role="alert">
            <span>插件列表加载失败：{installedError}</span>
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={reloadInstalled}
            >
              重试
            </Button>
          </div>
        )}
        {!installedLoading &&
          installedError === null &&
          installed.length === 0 && (
            <p className={cn('plugin-hint', hintClass)}>
              还没有安装插件；填写本地索引路径后可安装。
            </p>
          )}

        {installed.length > 0 && (
          <ul className="plugin-list flex min-w-0 flex-col gap-2">
            {installed.map((plugin) => {
              const consent = needsConsent(plugin)
              const hostRecord = hostStatuses[plugin.id]
              const hostEntry: HostStatusEntry =
                hostApi === null
                  ? {
                      status: 'error',
                      message:
                        '宿主未提供 plugin_host_* 命令（隔离后端未就绪）。',
                    }
                  : hostRecord !== undefined &&
                      hostRecord.generation === hostStatusReload
                    ? hostRecord.entry
                    : { status: 'loading' }
              return (
                <li
                  key={plugin.id}
                  className="plugin-card flex min-w-0 flex-col gap-2.5 rounded-xl border border-border bg-card p-3"
                  aria-label={`插件 ${plugin.id}`}
                  data-plugin-id={plugin.id}
                >
                  <div className="plugin-card-head flex min-w-0 items-start justify-between gap-2">
                    <div className="plugin-card-title-wrap flex min-w-0 flex-col gap-0.5">
                      <span className="plugin-card-title text-ui-base font-medium break-words text-foreground">
                        {plugin.name}
                      </span>
                      <code
                        className={cn(
                          'plugin-code self-start',
                          codeClass,
                        )}
                      >
                        {plugin.id}
                      </code>
                    </div>
                    <div className="plugin-badges flex shrink-0 flex-wrap justify-end gap-1">
                      <span
                        className={cn(
                          'plugin-badge',
                          plugin.trust === 'trusted'
                            ? 'plugin-badge-ok'
                            : 'plugin-badge-warn',
                          chipBaseClass,
                          plugin.trust === 'trusted'
                            ? BADGE_TONE.ok
                            : BADGE_TONE.warn,
                        )}
                      >
                        {plugin.trust === 'trusted' ? '已信任' : '待信任'}
                      </span>
                      <span
                        className={cn(
                          'plugin-badge',
                          plugin.enabled
                            ? 'plugin-badge-ok'
                            : 'plugin-badge-muted',
                          chipBaseClass,
                          plugin.enabled ? BADGE_TONE.ok : BADGE_TONE.muted,
                        )}
                      >
                        {plugin.enabled ? '已启用' : '已禁用'}
                      </span>
                      {consent && (
                        <span
                          className={cn(
                            'plugin-badge plugin-badge-warn',
                            chipBaseClass,
                            BADGE_TONE.warn,
                          )}
                        >
                          待重新授权
                        </span>
                      )}
                      <span
                        className={cn(
                          'plugin-badge',
                          plugin.integrityOk
                            ? 'plugin-badge-ok'
                            : 'plugin-badge-danger',
                          chipBaseClass,
                          plugin.integrityOk
                            ? BADGE_TONE.ok
                            : BADGE_TONE.danger,
                        )}
                      >
                        {plugin.integrityOk ? '完整性通过' : '完整性失败'}
                      </span>
                      <span
                        className={cn(
                          'plugin-badge',
                          plugin.signatureLabel === 'official' ||
                            plugin.signatureLabel === 'verified'
                            ? 'plugin-badge-ok'
                            : 'plugin-badge-muted',
                          chipBaseClass,
                          plugin.signatureLabel === 'official' ||
                            plugin.signatureLabel === 'verified'
                            ? BADGE_TONE.ok
                            : BADGE_TONE.muted,
                        )}
                        title={
                          plugin.signatureAlgorithm === null
                            ? '未记录签名算法'
                            : `签名算法：${plugin.signatureAlgorithm}`
                        }
                      >
                        {signatureLabelText(plugin.signatureLabel)}
                      </span>
                    </div>
                  </div>

                  {plugin.description.length > 0 && (
                    <p className="plugin-card-desc m-0 text-ui-xs leading-5 text-foreground-subtle">
                      {plugin.description}
                    </p>
                  )}

                  {!plugin.integrityOk && (
                    <div
                      className={cn('plugin-integrity-error', errorBoxClass)}
                      role="alert"
                    >
                      <strong className="text-ui-xs font-semibold">
                        完整性校验失败
                      </strong>
                      <span>
                        插件文件在安装后被改动，信任、启用和更新会被拒绝；
                        请卸载后从可信来源重新安装。
                      </span>
                    </div>
                  )}

                  <dl className="plugin-meta grid grid-cols-[52px_minmax(0,1fr)] gap-x-2 gap-y-1 text-ui-xs">
                    <dt className="text-foreground-subtle">版本</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      v{plugin.version || '—'}
                    </dd>
                    <dt className="text-foreground-subtle">签名</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      <code className={cn('plugin-code', codeClass)}>
                        {plugin.signatureAlgorithm ?? '未记录'}
                      </code>
                      {plugin.signatureLabel === null
                        ? ' · 无签名标签'
                        : ` · ${signatureLabelText(plugin.signatureLabel)}`}
                    </dd>
                    <dt className="text-foreground-subtle">digest</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      <code
                        className={cn('plugin-code', codeClass)}
                        title={plugin.digest}
                      >
                        {shortDigest(plugin.digest)}
                      </code>
                    </dd>
                    <dt className="text-foreground-subtle">路径</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      <code
                        className={cn(
                          'plugin-code plugin-path',
                          codeClass,
                          'inline-block max-w-full',
                        )}
                      >
                        {plugin.path || '—'}
                      </code>
                    </dd>
                    <dt className="text-foreground-subtle">安装于</dt>
                    <dd className="min-w-0 text-foreground-subtle">
                      {formatTimestamp(plugin.installedAt)}
                    </dd>
                  </dl>

                  {consent && (
                    <div
                      className={cn(
                        'plugin-consent-warning flex items-start justify-between gap-2',
                        warningAlertClass,
                      )}
                      role="status"
                    >
                      <span>
                        授权声明已更新（consent revision{' '}
                        {plugin.consentedRevision} → {plugin.consentRevision}），
                        请重新确认授权。
                      </span>
                      <Button
                        type="button"
                        variant="ghost"
                        size="xs"
                        className="plugin-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
                        disabled={actionsDisabled}
                        onClick={() => {
                          setGrantError(null)
                          setGrantTarget(plugin)
                        }}
                      >
                        重新确认授权
                      </Button>
                    </div>
                  )}

                  <IsolationPanel
                    plugin={plugin}
                    entry={hostEntry}
                    host={hostApi}
                    onRetryStatus={refreshHostStatuses}
                    onStatusChanged={(status) =>
                      applyHostStatus(plugin.id, status)
                    }
                    onAfterCall={afterHostCall}
                    onNotice={setNotice}
                  />

                  <div className="plugin-actions flex flex-wrap items-center gap-1.5">
                    {plugin.trust === 'pending' && (
                      <Button
                        type="button"
                        size="sm"
                        className="plugin-primary h-6 gap-1 px-2.5 text-ui-xs"
                        aria-label={`信任插件 ${plugin.id}`}
                        disabled={actionsDisabled}
                        onClick={() =>
                          void runAction(
                            `trust:${plugin.id}`,
                            '信任',
                            () => pluginApi.trust(plugin.id),
                            `已信任 ${plugin.id}。`,
                          )
                        }
                      >
                        <ShieldCheck className="size-3" aria-hidden="true" />
                        {actionBusy === `trust:${plugin.id}`
                          ? '信任中…'
                          : '信任'}
                      </Button>
                    )}
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="plugin-secondary h-6 gap-1 px-2.5 text-ui-xs"
                      aria-label={`授权插件 ${plugin.id}`}
                      disabled={actionsDisabled}
                      onClick={() => {
                        setGrantError(null)
                        setGrantTarget(plugin)
                      }}
                    >
                      <ShieldAlert className="size-3" aria-hidden="true" />
                      授权
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="plugin-secondary h-6 gap-1 px-2.5 text-ui-xs"
                      aria-label={`${
                        plugin.enabled ? '禁用' : '启用'
                      }插件 ${plugin.id}`}
                      disabled={actionsDisabled}
                      onClick={() =>
                        void runAction(
                          `toggle:${plugin.id}`,
                          plugin.enabled ? '禁用' : '启用',
                          () =>
                            plugin.enabled
                              ? pluginApi.disable(plugin.id)
                              : pluginApi.enable(plugin.id),
                          plugin.enabled
                            ? `已禁用 ${plugin.id}。`
                            : `已启用 ${plugin.id}。`,
                        )
                      }
                    >
                      <Power className="size-3" aria-hidden="true" />
                      {actionBusy === `toggle:${plugin.id}`
                        ? '处理中…'
                        : plugin.enabled
                          ? '禁用'
                          : '启用'}
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="plugin-secondary h-6 gap-1 px-2.5 text-ui-xs"
                      aria-label={`更新插件 ${plugin.id}`}
                      disabled={actionsDisabled}
                      onClick={() => updatePlugin(plugin)}
                    >
                      <Upload className="size-3" aria-hidden="true" />
                      {actionBusy === `update:${plugin.id}`
                        ? '更新中…'
                        : '更新'}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="plugin-secondary plugin-danger h-6 gap-1 px-2.5 text-ui-xs text-destructive hover:bg-destructive-surface hover:text-destructive"
                      aria-label={`卸载插件 ${plugin.id}`}
                      disabled={actionsDisabled}
                      onClick={() => setUninstallTarget(plugin.id)}
                    >
                      <Trash2 className="size-3" aria-hidden="true" />
                      卸载
                    </Button>
                  </div>

                  {uninstallTarget === plugin.id && (
                    <div
                      className={cn(
                        'plugin-confirm flex flex-col gap-2 rounded-lg border border-destructive/40 bg-destructive-surface p-2.5 text-destructive-surface-foreground',
                      )}
                      role="alertdialog"
                      aria-label={`确认卸载插件 ${plugin.id}`}
                    >
                      <p className="m-0 text-ui-xs leading-5">
                        确认卸载 {plugin.id}？安装目录与记录会一起删除，审计事件保留。
                      </p>
                      <div className="plugin-actions flex flex-wrap items-center gap-1.5">
                        <Button
                          type="button"
                          variant="destructive"
                          size="sm"
                          className="plugin-danger-button h-6 px-2.5 text-ui-xs"
                          aria-label={`确认卸载插件 ${plugin.id}`}
                          disabled={actionBusy !== null}
                          onClick={() => void confirmUninstall()}
                        >
                          {actionBusy === `uninstall:${plugin.id}`
                            ? '卸载中…'
                            : '确认卸载'}
                        </Button>
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          className="plugin-secondary h-6 px-2.5 text-ui-xs"
                          aria-label={`取消卸载插件 ${plugin.id}`}
                          disabled={actionBusy !== null}
                          onClick={() => setUninstallTarget(null)}
                        >
                          取消
                        </Button>
                      </div>
                    </div>
                  )}
                </li>
              )
            })}
          </ul>
        )}
      </section>

      <SlotList
        slots={slots}
        installed={installed}
        pluginsLoading={installedLoading}
        contents={slotContents}
        loading={slotsLoading}
        error={slotsError}
        onRetry={reloadSlots}
      />

      {grantTarget !== null && (
        <GrantDialog
          key={grantTarget.id}
          pluginId={grantTarget.id}
          initial={grantTarget.grants}
          consentedRevision={grantTarget.consentedRevision}
          consentRevision={grantTarget.consentRevision}
          busy={grantBusy}
          error={grantError}
          onSave={(grants) => void saveGrants(grants)}
          onClose={() => {
            if (!grantBusy) setGrantTarget(null)
          }}
        />
      )}
    </div>
  )
}

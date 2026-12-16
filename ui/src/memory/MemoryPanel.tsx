import { useEffect, useId, useMemo, useState, type FormEvent } from 'react'
import {
  Brain,
  Clock,
  Inbox,
  LockKeyhole,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  Trash2,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import { Input } from '../components/ui/input'
import { Textarea } from '../components/ui/textarea'
import { formatTimestamp } from '../panels/panelUtils'
import {
  chipBaseClass,
  errorAlertClass,
  errorBoxClass,
  fieldLabelClass,
  ghostActionClass,
  hintClass,
  infoChipClass,
  nativeCheckboxClass,
  nativeSelectClass,
  neutralChipClass,
  noticeAlertClass,
  sectionCardClass,
  sectionHeaderClass,
  sectionTitleClass,
} from '../panels/fieldStyles'
import { draftToWrite, memoryErrorMessage, type MemoryApi } from './api'
import {
  MEMORY_DURABILITY_LABELS,
  MEMORY_KIND_LABELS,
  MEMORY_KINDS,
  MEMORY_SCOPE_LABELS,
  MEMORY_SCOPES,
  MEMORY_TOP_K_MAX,
  memoryDraftFromRecord,
  parseTagsInput,
  requiresScopeKey,
  type MemoryCandidateView,
  type MemoryDraft,
  type MemoryDurability,
  type MemoryKind,
  type MemoryRecordView,
  type MemoryScope,
  type RecalledMemoryView,
} from './types'
import './memory.css'

export interface MemoryPanelProps {
  sessionId: string | null
  api: MemoryApi
}

interface MemoryFormState {
  editingId: string | null
  scope: MemoryScope
  scopeKey: string
  kind: MemoryKind
  durability: MemoryDurability
  importance: string
  tags: string
  content: string
}

interface ScopeSubgroup {
  key: string
  scopeKey: string | null
  records: MemoryRecordView[]
}

interface ScopeGroupView {
  scope: MemoryScope
  entries: ScopeSubgroup[]
}

function emptyForm(): MemoryFormState {
  return {
    editingId: null,
    scope: 'user',
    scopeKey: '',
    kind: 'fact',
    durability: 'long',
    importance: '0.7',
    tags: '',
    content: '',
  }
}

function groupRecords(records: MemoryRecordView[]): ScopeGroupView[] {
  const byScope = new Map<MemoryScope, Map<string, MemoryRecordView[]>>()
  for (const record of records) {
    const scopeMap = byScope.get(record.scope) ?? new Map()
    const key = record.scopeKey ?? ''
    const bucket = scopeMap.get(key) ?? []
    bucket.push(record)
    scopeMap.set(key, bucket)
    byScope.set(record.scope, scopeMap)
  }
  const groups: ScopeGroupView[] = []
  for (const scope of MEMORY_SCOPES) {
    const scopeMap = byScope.get(scope)
    if (scopeMap === undefined) continue
    const entries: ScopeSubgroup[] = []
    for (const [key, bucket] of scopeMap) {
      entries.push({
        key: key.length > 0 ? key : scope,
        scopeKey: key.length > 0 ? key : null,
        records: bucket,
      })
    }
    groups.push({ scope, entries })
  }
  return groups
}

/**
 * Memory tab: review candidates, browse active records by scope, write/edit
 * (new version), soft-forget, recall preview and the per-session incognito
 * switch. All host failures stay visible and retryable.
 */
export function MemoryPanel({ sessionId, api }: MemoryPanelProps) {
  const baseId = useId()
  const [records, setRecords] = useState<MemoryRecordView[]>([])
  const [recordsLoading, setRecordsLoading] = useState(true)
  const [recordsError, setRecordsError] = useState<string | null>(null)
  const [recordsLoad, setRecordsLoad] = useState(0)

  const [candidates, setCandidates] = useState<MemoryCandidateView[]>([])
  const [candidatesLoading, setCandidatesLoading] = useState(true)
  const [candidatesError, setCandidatesError] = useState<string | null>(null)
  const [candidatesLoad, setCandidatesLoad] = useState(0)
  const [busyCandidate, setBusyCandidate] = useState<string | null>(null)

  const [query, setQuery] = useState('')
  const [scopeFilter, setScopeFilter] = useState<'all' | MemoryScope>('all')
  const [notice, setNotice] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)

  const [form, setForm] = useState<MemoryFormState>(emptyForm)
  const [formOpen, setFormOpen] = useState(false)
  const [formError, setFormError] = useState<string | null>(null)
  const [formBusy, setFormBusy] = useState(false)

  const [forgetId, setForgetId] = useState<string | null>(null)
  const [forgetScopeTarget, setForgetScopeTarget] = useState<{
    scope: MemoryScope
    scopeKey: string | null
  } | null>(null)
  const [forgetBusy, setForgetBusy] = useState(false)

  const [recallQuery, setRecallQuery] = useState('')
  const [recallTopK, setRecallTopK] = useState('5')
  const [recallResults, setRecallResults] = useState<
    RecalledMemoryView[] | null
  >(null)
  const [recallLoading, setRecallLoading] = useState(false)
  const [recallError, setRecallError] = useState<string | null>(null)

  const [incognito, setIncognito] = useState(false)
  const [incognitoBusy, setIncognitoBusy] = useState(false)

  useEffect(() => {
    let cancelled = false
    void api
      .list({ status: 'active' })
      .then((list) => {
        if (!cancelled) setRecords(list)
      })
      .catch((error: unknown) => {
        if (!cancelled) setRecordsError(memoryErrorMessage(error))
      })
      .finally(() => {
        if (!cancelled) setRecordsLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [api, recordsLoad])

  useEffect(() => {
    let cancelled = false
    void api
      .candidates(sessionId)
      .then((list) => {
        if (!cancelled) setCandidates(list)
      })
      .catch((error: unknown) => {
        if (!cancelled) setCandidatesError(memoryErrorMessage(error))
      })
      .finally(() => {
        if (!cancelled) setCandidatesLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [api, sessionId, candidatesLoad])

  const retryRecords = () => {
    setRecordsLoading(true)
    setRecordsError(null)
    setRecordsLoad((value) => value + 1)
  }

  const retryCandidates = () => {
    setCandidatesLoading(true)
    setCandidatesError(null)
    setCandidatesLoad((value) => value + 1)
  }

  const refreshAll = () => {
    setRecordsLoad((value) => value + 1)
    setCandidatesLoad((value) => value + 1)
  }

  const visibleRecords = useMemo(() => {
    const needle = query.trim().toLowerCase()
    return records.filter((record) => {
      if (record.forgottenAt !== null || record.supersededBy !== null) {
        return false
      }
      if (scopeFilter !== 'all' && record.scope !== scopeFilter) return false
      if (needle.length === 0) return true
      return (
        record.content.toLowerCase().includes(needle) ||
        record.tags.some((tag) => tag.toLowerCase().includes(needle)) ||
        (record.scopeKey ?? '').toLowerCase().includes(needle)
      )
    })
  }, [records, query, scopeFilter])

  const groups = useMemo(() => groupRecords(visibleRecords), [visibleRecords])

  const openCreate = () => {
    setForm(emptyForm())
    setFormError(null)
    setFormOpen(true)
  }

  const openEdit = (record: MemoryRecordView) => {
    const draft = memoryDraftFromRecord(record)
    setForm({
      editingId: record.memoryId,
      scope: draft.scope,
      scopeKey: draft.scopeKey ?? '',
      kind: draft.kind,
      durability: draft.durability,
      importance: draft.importance.toFixed(2),
      tags: draft.tags.join(', '),
      content: draft.content,
    })
    setFormError(null)
    setFormOpen(true)
  }

  const handleFormSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const content = form.content.trim()
    if (content.length === 0) {
      setFormError('记忆内容不能为空。')
      return
    }
    if (content.length > 8_000) {
      setFormError('记忆内容不能超过 8000 字符。')
      return
    }
    if (requiresScopeKey(form.scope) && form.scopeKey.trim().length === 0) {
      setFormError('项目/工作区记忆必须填写 scope key。')
      return
    }
    const importance = Number(form.importance)
    if (!Number.isFinite(importance) || importance < 0 || importance > 1) {
      setFormError('重要度必须在 0–1 之间。')
      return
    }
    const draft: MemoryDraft = {
      scope: form.scope,
      scopeKey: requiresScopeKey(form.scope) ? form.scopeKey.trim() : null,
      kind: form.kind,
      durability: form.durability,
      importance,
      tags: parseTagsInput(form.tags),
      content,
    }
    const editingId = form.editingId
    const submit = async () => {
      setFormBusy(true)
      setFormError(null)
      try {
        await api.add(draftToWrite(draft, editingId !== null ? [editingId] : []))
        setFormOpen(false)
        setForm(emptyForm())
        setNotice(
          editingId !== null
            ? '已写入新版本；旧记录被取代，不再参与召回。'
            : '记忆已保存。',
        )
        setActionError(null)
        setRecordsLoad((value) => value + 1)
      } catch (error: unknown) {
        setFormError(`保存失败：${memoryErrorMessage(error)}`)
      } finally {
        setFormBusy(false)
      }
    }
    void submit()
  }

  const answerCandidate = async (candidateId: string, accept: boolean) => {
    setBusyCandidate(candidateId)
    setActionError(null)
    try {
      if (accept) await api.confirm(candidateId)
      else await api.reject(candidateId)
      setNotice(accept ? '已确认并写入记忆。' : '已拒绝候选。')
      refreshAll()
    } catch (error: unknown) {
      setActionError(
        `${accept ? '确认' : '拒绝'}失败：${memoryErrorMessage(error)}`,
      )
    } finally {
      setBusyCandidate(null)
    }
  }

  const confirmForget = async () => {
    if (forgetId === null) return
    setForgetBusy(true)
    setActionError(null)
    try {
      await api.forget(forgetId)
      setForgetId(null)
      setNotice('已遗忘该记忆（软删除，不再参与召回）。')
      setRecordsLoad((value) => value + 1)
    } catch (error: unknown) {
      setActionError(`遗忘失败：${memoryErrorMessage(error)}`)
    } finally {
      setForgetBusy(false)
    }
  }

  const confirmForgetScope = async () => {
    if (forgetScopeTarget === null) return
    setForgetBusy(true)
    setActionError(null)
    try {
      const count = await api.forgetScope(
        forgetScopeTarget.scope,
        forgetScopeTarget.scopeKey,
      )
      setForgetScopeTarget(null)
      setNotice(`已级联遗忘 ${count} 条记忆（软删除）。`)
      setRecordsLoad((value) => value + 1)
    } catch (error: unknown) {
      setActionError(`级联遗忘失败：${memoryErrorMessage(error)}`)
    } finally {
      setForgetBusy(false)
    }
  }

  const runRecall = async () => {
    const trimmed = recallQuery.trim()
    if (trimmed.length === 0) {
      setRecallError('请输入召回查询。')
      return
    }
    const topK = Number(recallTopK)
    if (!Number.isInteger(topK) || topK < 1 || topK > MEMORY_TOP_K_MAX) {
      setRecallError(`召回 top-k 必须是 1–${MEMORY_TOP_K_MAX} 的整数。`)
      return
    }
    setRecallLoading(true)
    setRecallError(null)
    try {
      setRecallResults(await api.recall(trimmed, topK))
    } catch (error: unknown) {
      setRecallError(`召回失败：${memoryErrorMessage(error)}`)
    } finally {
      setRecallLoading(false)
    }
  }

  const toggleIncognito = async (enabled: boolean) => {
    if (sessionId === null) return
    setIncognitoBusy(true)
    setActionError(null)
    try {
      await api.setIncognito(sessionId, enabled)
      setIncognito(enabled)
      setNotice(
        enabled
          ? 'Incognito 已开启：本会话零召回、零抽取、零写入。'
          : 'Incognito 已关闭。',
      )
    } catch (error: unknown) {
      setActionError(`Incognito 切换失败：${memoryErrorMessage(error)}`)
    } finally {
      setIncognitoBusy(false)
    }
  }

  return (
    <div className="memory-panel flex min-w-0 flex-col gap-2.5">
      <section
        className={cn('memory-section', sectionCardClass)}
        aria-labelledby={`${baseId}-incognito`}
      >
        <h3
          id={`${baseId}-incognito`}
          className={cn('memory-section-title', sectionTitleClass)}
        >
          <LockKeyhole
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          隐私
        </h3>
        <label
          className={cn(
            'memory-toggle flex items-center gap-2.5 text-ui-sm font-medium text-foreground',
            sessionId === null && 'text-foreground-subtle',
          )}
        >
          <input
            type="checkbox"
            className={nativeCheckboxClass}
            checked={incognito}
            disabled={sessionId === null || incognitoBusy}
            onChange={(event) => void toggleIncognito(event.target.checked)}
          />
          <span>Incognito（当前会话）</span>
        </label>
        <p className={cn('memory-hint', hintClass)}>
          {sessionId === null
            ? '打开会话后可切换 Incognito。'
            : incognito
              ? '本会话零召回、零抽取、零写入；关闭后恢复。'
              : '默认关闭；开启后本会话零召回、零抽取、零写入。'}
        </p>
      </section>

      {actionError !== null && (
        <div className={cn('memory-error', errorAlertClass)} role="alert">
          <span>{actionError}</span>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="memory-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            onClick={() => setActionError(null)}
          >
            关闭
          </Button>
        </div>
      )}
      {notice !== null && (
        <div className={cn('memory-notice', noticeAlertClass)} role="status">
          <span>{notice}</span>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="memory-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
            onClick={() => setNotice(null)}
          >
            关闭
          </Button>
        </div>
      )}

      <section
        className={cn('memory-section', sectionCardClass)}
        aria-labelledby={`${baseId}-candidates`}
      >
        <div className={sectionHeaderClass}>
          <h3
            id={`${baseId}-candidates`}
            className={cn('memory-section-title', sectionTitleClass)}
          >
            <Inbox
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            待审核候选 · {candidates.length}
          </h3>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className={cn('memory-link-button', ghostActionClass)}
            onClick={retryCandidates}
            disabled={candidatesLoading}
          >
            <RefreshCw className="size-3" aria-hidden="true" />
            刷新
          </Button>
        </div>

        {sessionId === null ? (
          <p className={cn('memory-hint', hintClass)}>
            打开会话后可审核自动抽取的记忆候选。
          </p>
        ) : (
          <>
            {candidatesLoading && (
              <p className={cn('memory-hint', hintClass)}>正在加载候选…</p>
            )}
            {candidatesError !== null && (
              <div className={cn('memory-error', errorAlertClass)} role="alert">
                <span>候选加载失败：{candidatesError}</span>
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  className="memory-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
                  onClick={retryCandidates}
                >
                  重试
                </Button>
              </div>
            )}
            {!candidatesLoading &&
              candidatesError === null &&
              candidates.length === 0 && (
                <p className={cn('memory-hint', hintClass)}>暂无待审核记忆。</p>
              )}
            {candidates.length > 0 && (
              <ul className="memory-candidate-list flex min-w-0 flex-col gap-1.5">
                {candidates.map((candidate) => (
                  <li
                    key={candidate.candidateId}
                    className="memory-candidate flex min-w-0 flex-col gap-1.5 rounded-lg border border-border bg-surface p-2.5"
                    aria-label={`候选 ${candidate.candidateId}`}
                  >
                    <div className="memory-candidate-head flex flex-wrap items-center gap-1.5">
                      <span
                        className={cn(
                          'memory-confidence',
                          chipBaseClass,
                          infoChipClass,
                        )}
                      >
                        置信度 {(candidate.confidence * 100).toFixed(0)}%
                      </span>
                      <span
                        className={cn(
                          'memory-chip',
                          chipBaseClass,
                          neutralChipClass,
                        )}
                      >
                        {MEMORY_SCOPE_LABELS[candidate.record.scope]}
                      </span>
                      <span
                        className={cn(
                          'memory-chip',
                          chipBaseClass,
                          neutralChipClass,
                        )}
                      >
                        {MEMORY_KIND_LABELS[candidate.record.kind]}
                      </span>
                    </div>
                    <p className="memory-content m-0 text-ui-sm leading-5 break-words whitespace-pre-wrap text-foreground">
                      {candidate.record.content}
                    </p>
                    {candidate.reason.length > 0 && (
                      <p className={cn('memory-hint', hintClass)}>
                        抽取理由：{candidate.reason}
                      </p>
                    )}
                    <div className="memory-record-actions flex flex-wrap items-center gap-1.5">
                      <Button
                        type="button"
                        size="sm"
                        className="memory-primary h-6 px-2.5 text-ui-xs"
                        disabled={busyCandidate !== null}
                        onClick={() =>
                          void answerCandidate(candidate.candidateId, true)
                        }
                      >
                        {busyCandidate === candidate.candidateId
                          ? '处理中…'
                          : '确认'}
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="memory-secondary h-6 px-2.5 text-ui-xs"
                        disabled={busyCandidate !== null}
                        onClick={() =>
                          void answerCandidate(candidate.candidateId, false)
                        }
                      >
                        拒绝
                      </Button>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
      </section>

      <section
        className={cn('memory-section', sectionCardClass)}
        aria-labelledby={`${baseId}-active`}
      >
        <div className={sectionHeaderClass}>
          <h3
            id={`${baseId}-active`}
            className={cn('memory-section-title', sectionTitleClass)}
          >
            <Brain
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            活跃记忆 · {visibleRecords.length}
          </h3>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="memory-link-button h-6 gap-1 px-2 text-ui-xs"
            onClick={openCreate}
          >
            <Plus className="size-3" aria-hidden="true" />
            新增记忆
          </Button>
        </div>

        <div className="memory-filters grid grid-cols-[minmax(0,1fr)_7.5rem] items-end gap-2">
          <div className="memory-field flex min-w-0 flex-col gap-1">
            <label
              className={cn('memory-label', fieldLabelClass)}
              htmlFor={`${baseId}-search`}
            >
              搜索记忆
            </label>
            <Input
              id={`${baseId}-search`}
              size="sm"
              className="memory-input text-ui-sm"
              value={query}
              placeholder="按内容、标签或 scope key 过滤"
              onChange={(event) => setQuery(event.target.value)}
            />
          </div>
          <div className="memory-field memory-field-narrow flex min-w-0 flex-col gap-1">
            <label
              className={cn('memory-label', fieldLabelClass)}
              htmlFor={`${baseId}-scope-filter`}
            >
              按作用域筛选
            </label>
            <select
              id={`${baseId}-scope-filter`}
              className={cn('memory-select', nativeSelectClass)}
              value={scopeFilter}
              onChange={(event) => {
                const value = event.target.value
                if (value === 'all') {
                  setScopeFilter('all')
                  return
                }
                if (
                  value === 'user' ||
                  value === 'project' ||
                  value === 'workspace' ||
                  value === 'local'
                ) {
                  setScopeFilter(value)
                }
              }}
            >
              <option value="all">全部作用域</option>
              {MEMORY_SCOPES.map((scope) => (
                <option key={scope} value={scope}>
                  {MEMORY_SCOPE_LABELS[scope]}
                </option>
              ))}
            </select>
          </div>
        </div>

        {formOpen && (
          <form
            className="memory-form flex min-w-0 flex-col gap-2.5 rounded-lg border border-border bg-surface p-2.5"
            aria-label={form.editingId === null ? '新增记忆' : '编辑记忆'}
            onSubmit={handleFormSubmit}
          >
            <h4 className="memory-form-title m-0 text-ui-sm font-medium text-foreground">
              {form.editingId === null ? '新增记忆' : '编辑记忆'}
            </h4>
            {form.editingId !== null && (
              <p className={cn('memory-hint', hintClass)}>
                保存会写入新版本并取代 memory:{form.editingId}；旧记录保留审计但不参与召回。
              </p>
            )}

            <div className="memory-form-row grid grid-cols-2 gap-2">
              <div
                className={cn(
                  'memory-field flex min-w-0 flex-col gap-1',
                  !requiresScopeKey(form.scope) && 'col-span-2',
                )}
              >
                <label
                  className={cn('memory-label', fieldLabelClass)}
                  htmlFor={`${baseId}-form-scope`}
                >
                  作用域
                </label>
                <select
                  id={`${baseId}-form-scope`}
                  className={cn('memory-select', nativeSelectClass)}
                  value={form.scope}
                  onChange={(event) => {
                    const value = event.target.value
                    if (
                      value === 'user' ||
                      value === 'project' ||
                      value === 'workspace' ||
                      value === 'local'
                    ) {
                      setForm((current) => ({ ...current, scope: value }))
                    }
                  }}
                >
                  {MEMORY_SCOPES.map((scope) => (
                    <option key={scope} value={scope}>
                      {MEMORY_SCOPE_LABELS[scope]}
                    </option>
                  ))}
                </select>
              </div>

              {requiresScopeKey(form.scope) && (
                <div className="memory-field flex min-w-0 flex-col gap-1">
                  <label
                    className={cn('memory-label', fieldLabelClass)}
                    htmlFor={`${baseId}-form-scope-key`}
                  >
                    scope key（仓库/工作区标识）
                  </label>
                  <Input
                    id={`${baseId}-form-scope-key`}
                    size="sm"
                    className="memory-input text-ui-sm"
                    value={form.scopeKey}
                    placeholder="如 witcode"
                    onChange={(event) =>
                      setForm((current) => ({
                        ...current,
                        scopeKey: event.target.value,
                      }))
                    }
                  />
                </div>
              )}
            </div>

            <div className="memory-form-row grid grid-cols-2 gap-2">
              <div className="memory-field flex min-w-0 flex-col gap-1">
                <label
                  className={cn('memory-label', fieldLabelClass)}
                  htmlFor={`${baseId}-form-kind`}
                >
                  类型
                </label>
                <select
                  id={`${baseId}-form-kind`}
                  className={cn('memory-select', nativeSelectClass)}
                  value={form.kind}
                  onChange={(event) => {
                    const value = event.target.value as MemoryKind
                    if (MEMORY_KINDS.includes(value)) {
                      setForm((current) => ({ ...current, kind: value }))
                    }
                  }}
                >
                  {MEMORY_KINDS.map((kind) => (
                    <option key={kind} value={kind}>
                      {MEMORY_KIND_LABELS[kind]}
                    </option>
                  ))}
                </select>
              </div>

              <div className="memory-field flex min-w-0 flex-col gap-1">
                <label
                  className={cn('memory-label', fieldLabelClass)}
                  htmlFor={`${baseId}-form-durability`}
                >
                  持久性
                </label>
                <select
                  id={`${baseId}-form-durability`}
                  className={cn('memory-select', nativeSelectClass)}
                  value={form.durability}
                  onChange={(event) => {
                    const value = event.target.value
                    if (
                      value === 'permanent' ||
                      value === 'long' ||
                      value === 'session'
                    ) {
                      setForm((current) => ({
                        ...current,
                        durability: value,
                      }))
                    }
                  }}
                >
                  {(['permanent', 'long', 'session'] as const).map(
                    (durability) => (
                      <option key={durability} value={durability}>
                        {MEMORY_DURABILITY_LABELS[durability]}
                      </option>
                    ),
                  )}
                </select>
              </div>
            </div>

            <div className="memory-form-row grid grid-cols-[7rem_minmax(0,1fr)] gap-2">
              <div className="memory-field memory-field-narrow flex min-w-0 flex-col gap-1">
                <label
                  className={cn('memory-label', fieldLabelClass)}
                  htmlFor={`${baseId}-form-importance`}
                >
                  重要度（0–1）
                </label>
                <Input
                  id={`${baseId}-form-importance`}
                  size="sm"
                  className="memory-input text-ui-sm"
                  type="number"
                  min={0}
                  max={1}
                  step="0.05"
                  value={form.importance}
                  onChange={(event) =>
                    setForm((current) => ({
                      ...current,
                      importance: event.target.value,
                    }))
                  }
                />
              </div>
              <div className="memory-field flex min-w-0 flex-col gap-1">
                <label
                  className={cn('memory-label', fieldLabelClass)}
                  htmlFor={`${baseId}-form-tags`}
                >
                  标签（逗号分隔）
                </label>
                <Input
                  id={`${baseId}-form-tags`}
                  size="sm"
                  className="memory-input text-ui-sm"
                  value={form.tags}
                  placeholder="如 rust, ui"
                  onChange={(event) =>
                    setForm((current) => ({
                      ...current,
                      tags: event.target.value,
                    }))
                  }
                />
              </div>
            </div>

            <div className="memory-field flex min-w-0 flex-col gap-1">
              <label
                className={cn('memory-label', fieldLabelClass)}
                htmlFor={`${baseId}-form-content`}
              >
                内容
              </label>
              <Textarea
                id={`${baseId}-form-content`}
                className="memory-textarea min-h-20 resize-y text-ui-sm"
                rows={4}
                value={form.content}
                placeholder="写清可复用的事实、约定或决策；不要包含密钥。"
                onChange={(event) =>
                  setForm((current) => ({
                    ...current,
                    content: event.target.value,
                  }))
                }
              />
            </div>

            {formError !== null && (
              <div className={cn('memory-error', errorBoxClass)} role="alert">
                {formError}
              </div>
            )}

            <div className="memory-record-actions flex flex-wrap items-center gap-1.5">
              <Button
                type="submit"
                size="sm"
                className="memory-primary h-6 px-2.5 text-ui-xs"
                disabled={formBusy}
              >
                {formBusy
                  ? '保存中…'
                  : form.editingId === null
                    ? '保存记忆'
                    : '保存新版本'}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="memory-secondary h-6 px-2.5 text-ui-xs"
                onClick={() => {
                  setFormOpen(false)
                  setFormError(null)
                }}
              >
                取消
              </Button>
            </div>
          </form>
        )}

        {recordsLoading && (
          <p className={cn('memory-hint', hintClass)}>正在加载记忆…</p>
        )}
        {recordsError !== null && (
          <div className={cn('memory-error', errorAlertClass)} role="alert">
            <span>记忆加载失败：{recordsError}</span>
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="memory-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={retryRecords}
            >
              重试
            </Button>
          </div>
        )}
        {!recordsLoading &&
          recordsError === null &&
          visibleRecords.length === 0 && (
            <p className={cn('memory-hint', hintClass)}>
              {records.length === 0
                ? '暂无活跃记忆；对话中抽取的候选会先进入审核区。'
                : '没有符合筛选条件的记忆。'}
            </p>
          )}

        {groups.map((group) => (
          <div
            key={group.scope}
            className="memory-group flex min-w-0 flex-col gap-1.5"
            aria-label={`${MEMORY_SCOPE_LABELS[group.scope]}作用域记忆`}
          >
            <h4 className="memory-group-title flex items-center gap-1.5 text-ui-xs font-semibold tracking-wide text-foreground-subtle">
              {MEMORY_SCOPE_LABELS[group.scope]}
              <span className="memory-group-count inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-surface px-1.5 text-ui-2xs font-medium tabular-nums text-foreground-subtle">
                {group.entries.reduce(
                  (total, entry) => total + entry.records.length,
                  0,
                )}
              </span>
            </h4>

            {group.entries.map((entry) => (
              <div
                key={`${group.scope}:${entry.key}`}
                className="memory-subgroup flex min-w-0 flex-col gap-1.5"
              >
                <div className="memory-subgroup-head flex min-w-0 items-center justify-between gap-2">
                  {entry.scopeKey !== null ? (
                    <code
                      className={cn(
                        'memory-scope-key min-w-0 truncate font-mono text-ui-2xs text-foreground-subtle',
                      )}
                    >
                      scope key: {entry.scopeKey}
                    </code>
                  ) : (
                    <span className={cn('memory-hint', hintClass)}>
                      无 scope key
                    </span>
                  )}
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    className="memory-link-button memory-danger h-5 shrink-0 gap-1 px-1.5 text-ui-2xs text-destructive hover:bg-destructive-surface hover:text-destructive"
                    onClick={() =>
                      setForgetScopeTarget({
                        scope: group.scope,
                        scopeKey: entry.scopeKey,
                      })
                    }
                  >
                    <Trash2 className="size-3" aria-hidden="true" />
                    遗忘此作用域
                  </Button>
                </div>

                {forgetScopeTarget !== null &&
                  forgetScopeTarget.scope === group.scope &&
                  forgetScopeTarget.scopeKey === entry.scopeKey && (
                    <div
                      className={cn(
                        'memory-confirm flex flex-col gap-2 rounded-lg border border-destructive/40 bg-destructive-surface p-2.5',
                        'text-destructive-surface-foreground',
                      )}
                      role="alertdialog"
                      aria-label="确认级联遗忘"
                    >
                      <p className="m-0 text-ui-xs leading-5">
                        确认遗忘 {MEMORY_SCOPE_LABELS[group.scope]} 作用域
                        {entry.scopeKey !== null
                          ? `（${entry.scopeKey}）`
                          : ''}
                        下的全部活跃记忆？该操作为级联软删除。
                      </p>
                      <div className="memory-record-actions flex flex-wrap items-center gap-1.5">
                        <Button
                          type="button"
                          variant="destructive"
                          size="sm"
                          className="memory-danger-button h-6 px-2.5 text-ui-xs"
                          disabled={forgetBusy}
                          onClick={() => void confirmForgetScope()}
                        >
                          {forgetBusy ? '处理中…' : '确认级联遗忘'}
                        </Button>
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          className="memory-secondary h-6 px-2.5 text-ui-xs"
                          disabled={forgetBusy}
                          onClick={() => setForgetScopeTarget(null)}
                        >
                          取消
                        </Button>
                      </div>
                    </div>
                  )}

                <ul className="memory-record-list flex min-w-0 flex-col gap-1.5">
                  {entry.records.map((record) => (
                    <li
                      key={record.memoryId}
                      className="memory-record flex min-w-0 flex-col gap-1.5 rounded-lg border border-border bg-surface p-2.5"
                      aria-label={`记忆 ${record.memoryId}`}
                    >
                      <div className="memory-record-head flex flex-wrap items-center gap-1.5">
                        <span
                          className={cn(
                            'memory-chip',
                            chipBaseClass,
                            neutralChipClass,
                          )}
                        >
                          {MEMORY_KIND_LABELS[record.kind]}
                        </span>
                        <span
                          className={cn(
                            'memory-chip',
                            chipBaseClass,
                            neutralChipClass,
                          )}
                        >
                          {MEMORY_DURABILITY_LABELS[record.durability]}
                        </span>
                        <span className="memory-importance ml-auto text-ui-2xs text-foreground-subtle">
                          重要度 {record.importance.toFixed(2)}
                        </span>
                      </div>

                      <p className="memory-content m-0 text-ui-sm leading-5 break-words whitespace-pre-wrap text-foreground">
                        {record.content}
                      </p>

                      {record.tags.length > 0 && (
                        <div className="memory-tags flex flex-wrap gap-1">
                          {record.tags.map((tag) => (
                            <span
                              key={tag}
                              className={cn(
                                'memory-tag',
                                chipBaseClass,
                                neutralChipClass,
                                'font-mono',
                              )}
                            >
                              {tag}
                            </span>
                          ))}
                        </div>
                      )}

                      <div className="memory-meta flex flex-wrap items-center gap-x-2 gap-y-0.5 text-ui-2xs text-foreground-subtle">
                        <span className="memory-citation font-mono">
                          [memory:<code>{record.memoryId}</code>]
                        </span>
                        <span>
                          来源：{record.source.sessionId ?? '—'}
                        </span>
                        <span className="inline-flex items-center gap-1">
                          <Clock
                            className="size-3 text-foreground-subtlest"
                            aria-hidden="true"
                          />
                          {formatTimestamp(record.createdAt)}
                        </span>
                      </div>

                      <div className="memory-record-actions flex flex-wrap items-center gap-1.5">
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          className="memory-secondary h-6 gap-1 px-2.5 text-ui-xs"
                          onClick={() => openEdit(record)}
                        >
                          <Pencil className="size-3" aria-hidden="true" />
                          编辑
                        </Button>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="memory-secondary memory-danger h-6 gap-1 px-2.5 text-ui-xs text-destructive hover:bg-destructive-surface hover:text-destructive"
                          onClick={() => setForgetId(record.memoryId)}
                        >
                          <Trash2 className="size-3" aria-hidden="true" />
                          遗忘
                        </Button>
                      </div>

                      {forgetId === record.memoryId && (
                        <div
                          className={cn(
                            'memory-confirm flex flex-col gap-2 rounded-lg border border-destructive/40 bg-destructive-surface p-2.5',
                            'text-destructive-surface-foreground',
                          )}
                          role="alertdialog"
                          aria-label="确认遗忘记忆"
                        >
                          <p className="m-0 text-ui-xs leading-5">
                            确认遗忘这条记忆？遗忘为软删除，之后不再参与召回。
                          </p>
                          <div className="memory-record-actions flex flex-wrap items-center gap-1.5">
                            <Button
                              type="button"
                              variant="destructive"
                              size="sm"
                              className="memory-danger-button h-6 px-2.5 text-ui-xs"
                              disabled={forgetBusy}
                              onClick={() => void confirmForget()}
                            >
                              {forgetBusy ? '处理中…' : '确认遗忘'}
                            </Button>
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              className="memory-secondary h-6 px-2.5 text-ui-xs"
                              disabled={forgetBusy}
                              onClick={() => setForgetId(null)}
                            >
                              取消
                            </Button>
                          </div>
                        </div>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            ))}
          </div>
        ))}
      </section>

      <section
        className={cn('memory-section', sectionCardClass)}
        aria-labelledby={`${baseId}-recall`}
      >
        <h3
          id={`${baseId}-recall`}
          className={cn('memory-section-title', sectionTitleClass)}
        >
          <Search
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          召回预览
        </h3>
        <div className="memory-filters grid grid-cols-[minmax(0,1fr)_6rem] items-end gap-2">
          <div className="memory-field flex min-w-0 flex-col gap-1">
            <label
              className={cn('memory-label', fieldLabelClass)}
              htmlFor={`${baseId}-recall-query`}
            >
              召回查询
            </label>
            <Input
              id={`${baseId}-recall-query`}
              size="sm"
              className="memory-input text-ui-sm"
              value={recallQuery}
              placeholder="输入查询，预览会命中的记忆"
              onChange={(event) => setRecallQuery(event.target.value)}
            />
          </div>
          <div className="memory-field memory-field-narrow flex min-w-0 flex-col gap-1">
            <label
              className={cn('memory-label', fieldLabelClass)}
              htmlFor={`${baseId}-recall-topk`}
            >
              召回 top-k
            </label>
            <Input
              id={`${baseId}-recall-topk`}
              size="sm"
              className="memory-input text-ui-sm"
              type="number"
              min={1}
              max={MEMORY_TOP_K_MAX}
              value={recallTopK}
              onChange={(event) => setRecallTopK(event.target.value)}
            />
          </div>
        </div>
        <div className="memory-record-actions flex flex-wrap items-center gap-1.5">
          <Button
            type="button"
            size="sm"
            className="memory-primary h-6 gap-1 px-2.5 text-ui-xs"
            disabled={recallLoading}
            onClick={() => void runRecall()}
          >
            <Search className="size-3" aria-hidden="true" />
            {recallLoading ? '召回中…' : '预览召回'}
          </Button>
        </div>

        {recallError !== null && (
          <div className={cn('memory-error', errorAlertClass)} role="alert">
            <span>{recallError}</span>
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="memory-link-button h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={() => void runRecall()}
            >
              重试
            </Button>
          </div>
        )}

        {recallResults !== null && recallResults.length === 0 && (
          <p className={cn('memory-hint', hintClass)}>没有命中的记忆。</p>
        )}
        {recallResults !== null && recallResults.length > 0 && (
          <ul className="memory-recall-list flex min-w-0 flex-col gap-1.5">
            {recallResults.map((item, index) => (
              <li
                key={`${item.record.memoryId}-${index}`}
                className="memory-recall-item flex min-w-0 flex-col gap-1 rounded-lg border border-border bg-surface p-2.5"
              >
                <div className="memory-recall-head flex flex-wrap items-center justify-between gap-1.5">
                  <span
                    className={cn(
                      'memory-score',
                      chipBaseClass,
                      infoChipClass,
                      'font-mono',
                    )}
                  >
                    得分 {item.score.toFixed(3)}
                  </span>
                  <span className="memory-citation font-mono text-ui-2xs text-foreground-subtle">
                    [memory:<code>{item.record.memoryId}</code>]
                  </span>
                </div>
                <p className="memory-content m-0 text-ui-sm leading-5 break-words whitespace-pre-wrap text-foreground">
                  {item.record.content}
                </p>
                {item.matchedTerms.length > 0 && (
                  <p className={cn('memory-hint', hintClass)}>
                    命中：{item.matchedTerms.join('、')}
                  </p>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  )
}

import { useEffect, useId, useMemo, useState, type FormEvent } from 'react'
import { formatTimestamp } from '../panels/panelUtils'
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
    <div className="memory-panel">
      <section className="memory-section" aria-labelledby={`${baseId}-incognito`}>
        <h3 id={`${baseId}-incognito`} className="memory-section-title">
          隐私
        </h3>
        <label className="memory-toggle">
          <input
            type="checkbox"
            checked={incognito}
            disabled={sessionId === null || incognitoBusy}
            onChange={(event) => void toggleIncognito(event.target.checked)}
          />
          <span>Incognito（当前会话）</span>
        </label>
        <p className="memory-hint">
          {sessionId === null
            ? '打开会话后可切换 Incognito。'
            : incognito
              ? '本会话零召回、零抽取、零写入；关闭后恢复。'
              : '默认关闭；开启后本会话零召回、零抽取、零写入。'}
        </p>
      </section>

      {actionError !== null && (
        <div className="memory-error" role="alert">
          <span>{actionError}</span>
          <button
            type="button"
            className="memory-link-button"
            onClick={() => setActionError(null)}
          >
            关闭
          </button>
        </div>
      )}
      {notice !== null && (
        <div className="memory-notice" role="status">
          <span>{notice}</span>
          <button
            type="button"
            className="memory-link-button"
            onClick={() => setNotice(null)}
          >
            关闭
          </button>
        </div>
      )}

      <section
        className="memory-section"
        aria-labelledby={`${baseId}-candidates`}
      >
        <div className="memory-section-head">
          <h3 id={`${baseId}-candidates`} className="memory-section-title">
            待审核候选 · {candidates.length}
          </h3>
          <button
            type="button"
            className="memory-link-button"
            onClick={retryCandidates}
            disabled={candidatesLoading}
          >
            刷新
          </button>
        </div>

        {sessionId === null ? (
          <p className="memory-hint">打开会话后可审核自动抽取的记忆候选。</p>
        ) : (
          <>
            {candidatesLoading && (
              <p className="memory-hint">正在加载候选…</p>
            )}
            {candidatesError !== null && (
              <div className="memory-error" role="alert">
                <span>候选加载失败：{candidatesError}</span>
                <button
                  type="button"
                  className="memory-link-button"
                  onClick={retryCandidates}
                >
                  重试
                </button>
              </div>
            )}
            {!candidatesLoading &&
              candidatesError === null &&
              candidates.length === 0 && (
                <p className="memory-hint">暂无待审核记忆。</p>
              )}
            {candidates.length > 0 && (
              <ul className="memory-candidate-list">
                {candidates.map((candidate) => (
                  <li
                    key={candidate.candidateId}
                    className="memory-candidate"
                    aria-label={`候选 ${candidate.candidateId}`}
                  >
                    <div className="memory-candidate-head">
                      <span className="memory-confidence">
                        置信度 {(candidate.confidence * 100).toFixed(0)}%
                      </span>
                      <span className="memory-chip">
                        {MEMORY_SCOPE_LABELS[candidate.record.scope]}
                      </span>
                      <span className="memory-chip">
                        {MEMORY_KIND_LABELS[candidate.record.kind]}
                      </span>
                    </div>
                    <p className="memory-content">
                      {candidate.record.content}
                    </p>
                    {candidate.reason.length > 0 && (
                      <p className="memory-hint">抽取理由：{candidate.reason}</p>
                    )}
                    <div className="memory-record-actions">
                      <button
                        type="button"
                        className="memory-primary"
                        disabled={busyCandidate !== null}
                        onClick={() =>
                          void answerCandidate(candidate.candidateId, true)
                        }
                      >
                        {busyCandidate === candidate.candidateId
                          ? '处理中…'
                          : '确认'}
                      </button>
                      <button
                        type="button"
                        className="memory-secondary"
                        disabled={busyCandidate !== null}
                        onClick={() =>
                          void answerCandidate(candidate.candidateId, false)
                        }
                      >
                        拒绝
                      </button>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
      </section>

      <section className="memory-section" aria-labelledby={`${baseId}-active`}>
        <div className="memory-section-head">
          <h3 id={`${baseId}-active`} className="memory-section-title">
            活跃记忆 · {visibleRecords.length}
          </h3>
          <button type="button" className="memory-link-button" onClick={openCreate}>
            新增记忆
          </button>
        </div>

        <div className="memory-filters">
          <div className="memory-field">
            <label className="memory-label" htmlFor={`${baseId}-search`}>
              搜索记忆
            </label>
            <input
              id={`${baseId}-search`}
              className="memory-input"
              value={query}
              placeholder="按内容、标签或 scope key 过滤"
              onChange={(event) => setQuery(event.target.value)}
            />
          </div>
          <div className="memory-field memory-field-narrow">
            <label className="memory-label" htmlFor={`${baseId}-scope-filter`}>
              按作用域筛选
            </label>
            <select
              id={`${baseId}-scope-filter`}
              className="memory-select"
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
            className="memory-form"
            aria-label={form.editingId === null ? '新增记忆' : '编辑记忆'}
            onSubmit={handleFormSubmit}
          >
            <h4 className="memory-form-title">
              {form.editingId === null ? '新增记忆' : '编辑记忆'}
            </h4>
            {form.editingId !== null && (
              <p className="memory-hint">
                保存会写入新版本并取代 memory:{form.editingId}；旧记录保留审计但不参与召回。
              </p>
            )}

            <div className="memory-form-row">
              <div className="memory-field">
                <label className="memory-label" htmlFor={`${baseId}-form-scope`}>
                  作用域
                </label>
                <select
                  id={`${baseId}-form-scope`}
                  className="memory-select"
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
                <div className="memory-field">
                  <label
                    className="memory-label"
                    htmlFor={`${baseId}-form-scope-key`}
                  >
                    scope key（仓库/工作区标识）
                  </label>
                  <input
                    id={`${baseId}-form-scope-key`}
                    className="memory-input"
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

            <div className="memory-form-row">
              <div className="memory-field">
                <label className="memory-label" htmlFor={`${baseId}-form-kind`}>
                  类型
                </label>
                <select
                  id={`${baseId}-form-kind`}
                  className="memory-select"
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

              <div className="memory-field">
                <label
                  className="memory-label"
                  htmlFor={`${baseId}-form-durability`}
                >
                  持久性
                </label>
                <select
                  id={`${baseId}-form-durability`}
                  className="memory-select"
                  value={form.durability}
                  onChange={(event) => {
                    const value = event.target.value
                    if (value === 'permanent' || value === 'long' || value === 'session') {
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

              <div className="memory-field memory-field-narrow">
                <label
                  className="memory-label"
                  htmlFor={`${baseId}-form-importance`}
                >
                  重要度（0–1）
                </label>
                <input
                  id={`${baseId}-form-importance`}
                  className="memory-input"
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
            </div>

            <div className="memory-field">
              <label className="memory-label" htmlFor={`${baseId}-form-tags`}>
                标签（逗号分隔）
              </label>
              <input
                id={`${baseId}-form-tags`}
                className="memory-input"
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

            <div className="memory-field">
              <label className="memory-label" htmlFor={`${baseId}-form-content`}>
                内容
              </label>
              <textarea
                id={`${baseId}-form-content`}
                className="memory-textarea"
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
              <div className="memory-error" role="alert">
                {formError}
              </div>
            )}

            <div className="memory-record-actions">
              <button
                type="submit"
                className="memory-primary"
                disabled={formBusy}
              >
                {formBusy
                  ? '保存中…'
                  : form.editingId === null
                    ? '保存记忆'
                    : '保存新版本'}
              </button>
              <button
                type="button"
                className="memory-secondary"
                onClick={() => {
                  setFormOpen(false)
                  setFormError(null)
                }}
              >
                取消
              </button>
            </div>
          </form>
        )}

        {recordsLoading && <p className="memory-hint">正在加载记忆…</p>}
        {recordsError !== null && (
          <div className="memory-error" role="alert">
            <span>记忆加载失败：{recordsError}</span>
            <button
              type="button"
              className="memory-link-button"
              onClick={retryRecords}
            >
              重试
            </button>
          </div>
        )}
        {!recordsLoading &&
          recordsError === null &&
          visibleRecords.length === 0 && (
            <p className="memory-hint">
              {records.length === 0
                ? '暂无活跃记忆；对话中抽取的候选会先进入审核区。'
                : '没有符合筛选条件的记忆。'}
            </p>
          )}

        {groups.map((group) => (
          <div
            key={group.scope}
            className="memory-group"
            aria-label={`${MEMORY_SCOPE_LABELS[group.scope]}作用域记忆`}
          >
            <h4 className="memory-group-title">
              {MEMORY_SCOPE_LABELS[group.scope]}
              <span className="memory-group-count">
                {group.entries.reduce(
                  (total, entry) => total + entry.records.length,
                  0,
                )}
              </span>
            </h4>

            {group.entries.map((entry) => (
              <div key={`${group.scope}:${entry.key}`} className="memory-subgroup">
                <div className="memory-subgroup-head">
                  {entry.scopeKey !== null ? (
                    <code className="memory-scope-key">
                      scope key: {entry.scopeKey}
                    </code>
                  ) : (
                    <span className="memory-hint">无 scope key</span>
                  )}
                  <button
                    type="button"
                    className="memory-link-button memory-danger"
                    onClick={() =>
                      setForgetScopeTarget({
                        scope: group.scope,
                        scopeKey: entry.scopeKey,
                      })
                    }
                  >
                    遗忘此作用域
                  </button>
                </div>

                {forgetScopeTarget !== null &&
                  forgetScopeTarget.scope === group.scope &&
                  forgetScopeTarget.scopeKey === entry.scopeKey && (
                    <div
                      className="memory-confirm"
                      role="alertdialog"
                      aria-label="确认级联遗忘"
                    >
                      <p>
                        确认遗忘 {MEMORY_SCOPE_LABELS[group.scope]} 作用域
                        {entry.scopeKey !== null
                          ? `（${entry.scopeKey}）`
                          : ''}
                        下的全部活跃记忆？该操作为级联软删除。
                      </p>
                      <div className="memory-record-actions">
                        <button
                          type="button"
                          className="memory-danger-button"
                          disabled={forgetBusy}
                          onClick={() => void confirmForgetScope()}
                        >
                          {forgetBusy ? '处理中…' : '确认级联遗忘'}
                        </button>
                        <button
                          type="button"
                          className="memory-secondary"
                          disabled={forgetBusy}
                          onClick={() => setForgetScopeTarget(null)}
                        >
                          取消
                        </button>
                      </div>
                    </div>
                  )}

                <ul className="memory-record-list">
                  {entry.records.map((record) => (
                    <li
                      key={record.memoryId}
                      className="memory-record"
                      aria-label={`记忆 ${record.memoryId}`}
                    >
                      <div className="memory-record-head">
                        <span className="memory-chip">
                          {MEMORY_KIND_LABELS[record.kind]}
                        </span>
                        <span className="memory-chip">
                          {MEMORY_DURABILITY_LABELS[record.durability]}
                        </span>
                        <span className="memory-importance">
                          重要度 {record.importance.toFixed(2)}
                        </span>
                      </div>

                      <p className="memory-content">{record.content}</p>

                      {record.tags.length > 0 && (
                        <div className="memory-tags">
                          {record.tags.map((tag) => (
                            <span key={tag} className="memory-tag">
                              {tag}
                            </span>
                          ))}
                        </div>
                      )}

                      <div className="memory-meta">
                        <span className="memory-citation">
                          [memory:<code>{record.memoryId}</code>]
                        </span>
                        <span>
                          来源：{record.source.sessionId ?? '—'}
                        </span>
                        <span>{formatTimestamp(record.createdAt)}</span>
                      </div>

                      <div className="memory-record-actions">
                        <button
                          type="button"
                          className="memory-secondary"
                          onClick={() => openEdit(record)}
                        >
                          编辑
                        </button>
                        <button
                          type="button"
                          className="memory-secondary memory-danger"
                          onClick={() => setForgetId(record.memoryId)}
                        >
                          遗忘
                        </button>
                      </div>

                      {forgetId === record.memoryId && (
                        <div
                          className="memory-confirm"
                          role="alertdialog"
                          aria-label="确认遗忘记忆"
                        >
                          <p>
                            确认遗忘这条记忆？遗忘为软删除，之后不再参与召回。
                          </p>
                          <div className="memory-record-actions">
                            <button
                              type="button"
                              className="memory-danger-button"
                              disabled={forgetBusy}
                              onClick={() => void confirmForget()}
                            >
                              {forgetBusy ? '处理中…' : '确认遗忘'}
                            </button>
                            <button
                              type="button"
                              className="memory-secondary"
                              disabled={forgetBusy}
                              onClick={() => setForgetId(null)}
                            >
                              取消
                            </button>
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

      <section className="memory-section" aria-labelledby={`${baseId}-recall`}>
        <h3 id={`${baseId}-recall`} className="memory-section-title">
          召回预览
        </h3>
        <div className="memory-filters">
          <div className="memory-field">
            <label className="memory-label" htmlFor={`${baseId}-recall-query`}>
              召回查询
            </label>
            <input
              id={`${baseId}-recall-query`}
              className="memory-input"
              value={recallQuery}
              placeholder="输入查询，预览会命中的记忆"
              onChange={(event) => setRecallQuery(event.target.value)}
            />
          </div>
          <div className="memory-field memory-field-narrow">
            <label className="memory-label" htmlFor={`${baseId}-recall-topk`}>
              召回 top-k
            </label>
            <input
              id={`${baseId}-recall-topk`}
              className="memory-input"
              type="number"
              min={1}
              max={MEMORY_TOP_K_MAX}
              value={recallTopK}
              onChange={(event) => setRecallTopK(event.target.value)}
            />
          </div>
        </div>
        <div className="memory-record-actions">
          <button
            type="button"
            className="memory-primary"
            disabled={recallLoading}
            onClick={() => void runRecall()}
          >
            {recallLoading ? '召回中…' : '预览召回'}
          </button>
        </div>

        {recallError !== null && (
          <div className="memory-error" role="alert">
            <span>{recallError}</span>
            <button
              type="button"
              className="memory-link-button"
              onClick={() => void runRecall()}
            >
              重试
            </button>
          </div>
        )}

        {recallResults !== null && recallResults.length === 0 && (
          <p className="memory-hint">没有命中的记忆。</p>
        )}
        {recallResults !== null && recallResults.length > 0 && (
          <ul className="memory-recall-list">
            {recallResults.map((item, index) => (
              <li
                key={`${item.record.memoryId}-${index}`}
                className="memory-recall-item"
              >
                <div className="memory-recall-head">
                  <span className="memory-score">
                    得分 {item.score.toFixed(3)}
                  </span>
                  <span className="memory-citation">
                    [memory:<code>{item.record.memoryId}</code>]
                  </span>
                </div>
                <p className="memory-content">{item.record.content}</p>
                {item.matchedTerms.length > 0 && (
                  <p className="memory-hint">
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

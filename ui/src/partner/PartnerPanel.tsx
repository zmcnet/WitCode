import { useEffect, useId, useState, type FormEvent } from 'react'
import {
  History,
  MessageSquareText,
  RefreshCw,
  Sparkles,
  Users,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
import { Button } from '../components/ui/button'
import { Textarea } from '../components/ui/textarea'
import { formatTimestamp } from '../panels/panelUtils'
import {
  chipBaseClass,
  codeClass,
  errorAlertClass,
  fieldLabelClass,
  ghostActionClass,
  hintClass,
  nativeCheckboxClass,
  nativeSelectClass,
  neutralChipClass,
  sectionCardClass,
  sectionHeaderClass,
  sectionTitleClass,
} from '../panels/fieldStyles'
import { ConsultResultCard } from './ConsultResultCard'
import {
  partnerErrorMessage,
  type ConsultInput,
  type PartnerApi,
} from './api'
import {
  PARTNER_VERDICT_LABELS,
  QUORUM_LABELS,
  VERBOSITY_LABELS,
  normalizeConsultPanel,
  panelKey,
  parsePartnerVerdict,
  type ConsultPanelView,
  type PartnerProfileView,
  type ProjectionVerbosity,
  type QuorumKind,
} from './types'
import { verdictChipClass } from './visuals'
import './partner.css'

export interface PartnerPanelProps {
  sessionId: string | null
  api: PartnerApi
}

const QUORUM_OPTIONS: readonly QuorumKind[] = ['any', 'majority', 'all']
const VERBOSITY_OPTIONS: readonly ProjectionVerbosity[] = ['min', 'std', 'deep']

function panelVerdict(panel: ConsultPanelView) {
  const synthesisVerdict = parsePartnerVerdict(panel.synthesis?.verdict)
  if (synthesisVerdict !== null) return synthesisVerdict
  const first = panel.envelopes.find(
    (envelope) => envelope.result !== null,
  )?.result
  return first?.verdict ?? null
}

/** `partner_panels` currently omits panel time; fall back to the first attempt. */
function panelTimestamp(panel: ConsultPanelView): string | null {
  if (panel.createdAt !== null) return panel.createdAt
  return (
    panel.envelopes.find((envelope) => envelope.startedAt !== null)?.startedAt ??
    null
  )
}

/**
 * Partner tab: registry list, a consult form (question/verbosity/quorum) and
 * the session history rebuilt from `partner/consulted`. Everything is
 * read-only against the workspace; failures stay on screen with a retry path.
 */
export function PartnerPanel({ sessionId, api }: PartnerPanelProps) {
  const baseId = useId()
  const [profiles, setProfiles] = useState<PartnerProfileView[]>([])
  const [profilesLoading, setProfilesLoading] = useState(true)
  const [profilesError, setProfilesError] = useState<string | null>(null)
  const [profilesLoad, setProfilesLoad] = useState(0)
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set())

  const [question, setQuestion] = useState('')
  const [verbosity, setVerbosity] = useState<ProjectionVerbosity>('std')
  const [quorum, setQuorum] = useState<QuorumKind>('any')
  const [submitting, setSubmitting] = useState(false)
  const [submitError, setSubmitError] = useState<string | null>(null)
  const [lastInput, setLastInput] = useState<ConsultInput | null>(null)
  const [result, setResult] = useState<ConsultPanelView | null>(null)

  const [history, setHistory] = useState<ConsultPanelView[]>([])
  const [historyLoading, setHistoryLoading] = useState(true)
  const [historyError, setHistoryError] = useState<string | null>(null)
  const [historyLoad, setHistoryLoad] = useState(0)
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set())

  useEffect(() => {
    let cancelled = false
    void api
      .list()
      .then((list) => {
        if (cancelled) return
        setProfiles(list)
        setSelected(
          new Set(
            list.filter((profile) => profile.enabled).map((profile) => profile.id),
          ),
        )
      })
      .catch((error: unknown) => {
        if (!cancelled) setProfilesError(partnerErrorMessage(error))
      })
      .finally(() => {
        if (!cancelled) setProfilesLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [api, profilesLoad])

  useEffect(() => {
    let cancelled = false
    void api
      .panels(sessionId)
      .then((panels) => {
        if (!cancelled) setHistory(panels)
      })
      .catch((error: unknown) => {
        if (!cancelled) setHistoryError(partnerErrorMessage(error))
      })
      .finally(() => {
        if (!cancelled) setHistoryLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [api, sessionId, historyLoad])

  const retryProfiles = () => {
    setProfilesLoading(true)
    setProfilesError(null)
    setProfilesLoad((value) => value + 1)
  }

  const retryHistory = () => {
    setHistoryLoading(true)
    setHistoryError(null)
    setHistoryLoad((value) => value + 1)
  }

  const enabledCount = profiles.filter((profile) => profile.enabled).length
  const canConsult =
    sessionId !== null &&
    question.trim().length > 0 &&
    selected.size > 0 &&
    !submitting
  // Hosts rebuild history in event order (oldest first); the panel shows the
  // newest consultation first.
  const orderedHistory = [...history].sort((left, right) =>
    (panelTimestamp(right) ?? '').localeCompare(panelTimestamp(left) ?? ''),
  )

  const togglePartner = (id: string) => {
    setSelected((current) => {
      const next = new Set(current)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const toggleHistory = (key: string) => {
    setExpanded((current) => {
      const next = new Set(current)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }

  const runConsult = async (input: ConsultInput) => {
    setSubmitting(true)
    setSubmitError(null)
    setLastInput(input)
    try {
      const panel = normalizeConsultPanel(await api.consult(input))
      setResult(panel)
      setHistory((current) => {
        const key = panel.decisionPointId
        const rest =
          key.length > 0
            ? current.filter((item) => item.decisionPointId !== key)
            : current
        return [panel, ...rest]
      })
      setHistoryError(null)
    } catch (error: unknown) {
      setSubmitError(partnerErrorMessage(error))
    } finally {
      setSubmitting(false)
    }
  }

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const trimmed = question.trim()
    if (trimmed.length === 0) {
      setSubmitError('请输入要咨询的问题。')
      setLastInput(null)
      return
    }
    if (selected.size === 0) {
      setSubmitError('请至少选择一个伙伴。')
      setLastInput(null)
      return
    }
    void runConsult({
      question: trimmed,
      quorum,
      verbosity,
      partnerIds: [...selected],
    })
  }

  return (
    <div className="partner-panel flex min-w-0 flex-col gap-2.5">
      <section
        className={cn('partner-section', sectionCardClass)}
        aria-labelledby={`${baseId}-list`}
      >
        <div className={sectionHeaderClass}>
          <h3
            id={`${baseId}-list`}
            className={cn('partner-section-title', sectionTitleClass)}
          >
            <Users
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            伙伴
            {profiles.length > 0 && (
              <span className="text-ui-sm font-normal tabular-nums text-foreground-subtle">
                {profiles.length}
              </span>
            )}
          </h3>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className={cn('partner-link-button', ghostActionClass)}
            onClick={retryProfiles}
            disabled={profilesLoading}
          >
            <RefreshCw className="size-3" aria-hidden="true" />
            刷新
          </Button>
        </div>

        {profilesLoading && (
          <p className={cn('partner-hint', hintClass)}>正在加载伙伴…</p>
        )}
        {profilesError !== null && (
          <div className={cn('partner-error', errorAlertClass)} role="alert">
            <span>伙伴列表加载失败：{profilesError}</span>
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="partner-retry h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={retryProfiles}
            >
              重试
            </Button>
          </div>
        )}
        {!profilesLoading && profilesError === null && profiles.length === 0 && (
          <p className={cn('partner-hint', hintClass)}>宿主未配置伙伴。</p>
        )}
        {profiles.length > 0 && (
          <ul className="partner-profiles flex min-w-0 flex-col gap-1.5">
            {profiles.map((profile) => (
              <li
                key={profile.id}
                className={cn(
                  'partner-profile rounded-lg border border-border bg-surface px-2.5 py-2 transition-colors',
                  profile.enabled
                    ? 'hover:border-border-hover'
                    : 'partner-profile-disabled opacity-60',
                )}
              >
                <label
                  className={cn(
                    'partner-profile-label flex items-start gap-2.5',
                    profile.enabled ? 'cursor-pointer' : 'cursor-default',
                  )}
                >
                  <input
                    type="checkbox"
                    className={cn('mt-0.5', nativeCheckboxClass)}
                    aria-label={`选择伙伴 ${profile.displayName}`}
                    checked={selected.has(profile.id)}
                    disabled={!profile.enabled || submitting}
                    onChange={() => togglePartner(profile.id)}
                  />
                  <span className="partner-profile-main flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="partner-profile-head flex min-w-0 items-center gap-1.5">
                      <span className="partner-profile-name truncate text-ui-sm font-medium text-foreground">
                        {profile.displayName}
                      </span>
                      {!profile.enabled && (
                        <span
                          className={cn(
                            'partner-profile-off',
                            chipBaseClass,
                            neutralChipClass,
                          )}
                        >
                          已停用
                        </span>
                      )}
                    </span>
                    {profile.description.length > 0 && (
                      <span className="partner-profile-desc text-ui-xs leading-5 text-foreground-subtle">
                        {profile.description}
                      </span>
                    )}
                    {profile.tags.length > 0 && (
                      <span className="partner-tags mt-0.5 flex flex-wrap gap-1">
                        {profile.tags.map((tag) => (
                          <span
                            key={tag}
                            className={cn(
                              'partner-tag',
                              chipBaseClass,
                              neutralChipClass,
                              'font-mono',
                            )}
                          >
                            {tag}
                          </span>
                        ))}
                      </span>
                    )}
                  </span>
                </label>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section
        className={cn('partner-section', sectionCardClass)}
        aria-labelledby={`${baseId}-form`}
      >
        <h3
          id={`${baseId}-form`}
          className={cn('partner-section-title', sectionTitleClass)}
        >
          <MessageSquareText
            className="size-3.5 text-foreground-subtle"
            aria-hidden="true"
          />
          发起咨询
        </h3>
        <form
          className="partner-form flex min-w-0 flex-col gap-2.5"
          aria-label="伙伴咨询"
          onSubmit={handleSubmit}
        >
          <div className="partner-field flex min-w-0 flex-col gap-1">
            <label
              className={cn('partner-label', fieldLabelClass)}
              htmlFor={`${baseId}-question`}
            >
              问题
            </label>
            <Textarea
              id={`${baseId}-question`}
              className="partner-textarea min-h-20 resize-y text-ui-sm"
              rows={4}
              value={question}
              disabled={submitting}
              placeholder="描述需要伙伴评估的决策点、约束与已知风险。"
              onChange={(event) => setQuestion(event.target.value)}
            />
          </div>

          <div className="partner-form-row grid grid-cols-2 gap-2">
            <div className="partner-field flex min-w-0 flex-col gap-1">
              <label
                className={cn('partner-label', fieldLabelClass)}
                htmlFor={`${baseId}-verbosity`}
              >
                投影详细度
              </label>
              <select
                id={`${baseId}-verbosity`}
                className={cn('partner-select', nativeSelectClass)}
                value={verbosity}
                disabled={submitting}
                onChange={(event) => {
                  const parsed = event.target.value
                  if (parsed === 'min' || parsed === 'std' || parsed === 'deep') {
                    setVerbosity(parsed)
                  }
                }}
              >
                {VERBOSITY_OPTIONS.map((option) => (
                  <option key={option} value={option}>
                    {VERBOSITY_LABELS[option]}
                  </option>
                ))}
              </select>
            </div>

            <div className="partner-field flex min-w-0 flex-col gap-1">
              <label
                className={cn('partner-label', fieldLabelClass)}
                htmlFor={`${baseId}-quorum`}
              >
                裁决门槛
              </label>
              <select
                id={`${baseId}-quorum`}
                className={cn('partner-select', nativeSelectClass)}
                value={quorum}
                disabled={submitting}
                onChange={(event) => {
                  const parsed = event.target.value
                  if (
                    parsed === 'any' ||
                    parsed === 'majority' ||
                    parsed === 'all'
                  ) {
                    setQuorum(parsed)
                  }
                }}
              >
                {QUORUM_OPTIONS.map((option) => (
                  <option key={option} value={option}>
                    {QUORUM_LABELS[option]}
                  </option>
                ))}
              </select>
            </div>
          </div>

          <p className={cn('partner-hint', hintClass)}>
            {sessionId === null
              ? '请先打开一个会话再发起咨询。'
              : `已选 ${selected.size} / ${enabledCount} 个伙伴。咨询只返回裁决与证据，不会执行工具或写入工作区。`}
          </p>

          <div className="partner-form-actions flex justify-end">
            <Button
              type="submit"
              size="sm"
              className="partner-primary h-7 gap-1.5 px-3 text-ui-sm"
              disabled={!canConsult}
            >
              {submitting ? (
                <>
                  <Sparkles className="size-3.5" aria-hidden="true" />
                  咨询中…
                </>
              ) : (
                '咨询'
              )}
            </Button>
          </div>

          {submitError !== null && (
            <div
              className={cn('partner-error', errorAlertClass)}
              role="alert"
            >
              <span>{submitError}</span>
              {lastInput !== null && !submitting && (
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  className="partner-retry h-5 shrink-0 px-1.5 text-ui-2xs"
                  onClick={() => void runConsult(lastInput)}
                >
                  重试
                </Button>
              )}
            </div>
          )}
        </form>
      </section>

      {result !== null && (
        <section
          className={cn('partner-section', sectionCardClass)}
          aria-labelledby={`${baseId}-latest`}
        >
          <h3
            id={`${baseId}-latest`}
            className={cn('partner-section-title', sectionTitleClass)}
          >
            <Sparkles
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            最近一次咨询
          </h3>
          <ConsultResultCard panel={result} />
        </section>
      )}

      <section
        className={cn('partner-section', sectionCardClass)}
        aria-labelledby={`${baseId}-history`}
      >
        <div className={sectionHeaderClass}>
          <h3
            id={`${baseId}-history`}
            className={cn('partner-section-title', sectionTitleClass)}
          >
            <History
              className="size-3.5 text-foreground-subtle"
              aria-hidden="true"
            />
            咨询历史
            {history.length > 0 && (
              <span className="text-ui-sm font-normal tabular-nums text-foreground-subtle">
                {history.length}
              </span>
            )}
          </h3>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className={cn('partner-link-button', ghostActionClass)}
            onClick={retryHistory}
            disabled={historyLoading}
          >
            <RefreshCw className="size-3" aria-hidden="true" />
            刷新
          </Button>
        </div>

        {historyLoading && (
          <p className={cn('partner-hint', hintClass)}>正在加载咨询历史…</p>
        )}
        {historyError !== null && (
          <div className={cn('partner-error', errorAlertClass)} role="alert">
            <span>咨询历史加载失败：{historyError}</span>
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="partner-retry h-5 shrink-0 px-1.5 text-ui-2xs"
              onClick={retryHistory}
            >
              重试
            </Button>
          </div>
        )}
        {!historyLoading && historyError === null && history.length === 0 && (
          <p className={cn('partner-hint', hintClass)}>本会话暂无咨询记录。</p>
        )}

        {history.length > 0 && (
          <ul className="partner-history-list flex min-w-0 flex-col gap-1.5">
            {orderedHistory.map((panel, index) => {
              const key = panelKey(panel, index)
              const open = expanded.has(key)
              const verdict = panelVerdict(panel)
              const okCount = panel.envelopes.filter(
                (envelope) => envelope.status === 'ok',
              ).length
              const bodyId = `${baseId}-history-${index}`
              return (
                <li
                  key={key}
                  className="partner-history-item overflow-hidden rounded-lg border border-border bg-surface transition-colors hover:border-border-hover"
                >
                  <button
                    type="button"
                    className="partner-history-row flex w-full min-w-0 items-center gap-1.5 px-2.5 py-2 text-left outline-none transition-colors hover:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                    aria-expanded={open}
                    aria-controls={bodyId}
                    onClick={() => toggleHistory(key)}
                  >
                    <span
                      className={cn(
                        'partner-history-decision min-w-0 flex-1 truncate font-mono text-ui-xs text-foreground',
                        codeClass,
                        'bg-transparent px-0',
                      )}
                    >
                      {panel.decisionPointId.length > 0
                        ? panel.decisionPointId
                        : '（无决策点）'}
                    </span>
                    {verdict === null ? (
                      <span
                        className={cn(
                          'partner-verdict partner-verdict-unknown',
                          chipBaseClass,
                          neutralChipClass,
                        )}
                      >
                        无结论
                      </span>
                    ) : (
                      <span
                        className={cn(
                          'partner-verdict',
                          `partner-verdict-${verdict}`,
                          chipBaseClass,
                          verdictChipClass(verdict),
                        )}
                      >
                        {PARTNER_VERDICT_LABELS[verdict]}
                      </span>
                    )}
                    <span className="partner-history-meta flex-none text-ui-2xs whitespace-nowrap text-foreground-subtle">
                      {okCount}/{panel.envelopes.length} 完成
                    </span>
                    <span className="partner-history-time flex-none text-ui-2xs whitespace-nowrap text-foreground-subtle">
                      {formatTimestamp(panelTimestamp(panel))}
                    </span>
                  </button>
                  {open && (
                    <div
                      id={bodyId}
                      className="partner-history-body border-t border-border/50 bg-card p-2.5"
                    >
                      <ConsultResultCard panel={panel} />
                    </div>
                  )}
                </li>
              )
            })}
          </ul>
        )}
      </section>
    </div>
  )
}

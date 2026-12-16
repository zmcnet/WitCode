import { cn } from '../components/lib/utils'
import {
  hintClass,
  neutralChipClass,
  successChipClass,
} from '../panels/fieldStyles'
import {
  CONSULT_STATUS_LABELS,
  PARTNER_VERDICT_LABELS,
  QUORUM_LABELS,
  RISK_SEVERITY_LABELS,
  TRANSPORT_LABELS,
  type ConsultPanelView,
  type PartnerRiskView,
} from './types'
import {
  badgeClass,
  riskBorderClass,
  severityChipClass,
  statusChipClass,
  verdictChipClass,
} from './visuals'

export interface ConsultResultCardProps {
  panel: ConsultPanelView
  className?: string
}

function uniqueStrings(values: readonly string[]): string[] {
  const result: string[] = []
  for (const value of values) {
    const trimmed = value.trim()
    if (trimmed.length > 0 && !result.includes(trimmed)) result.push(trimmed)
  }
  return result
}

function collectRisks(panel: ConsultPanelView): PartnerRiskView[] {
  const source = [
    ...(panel.synthesis?.blockingRisks ?? []),
    ...panel.envelopes.flatMap((envelope) => envelope.result?.risks ?? []),
  ]
  const seen = new Set<string>()
  const risks: PartnerRiskView[] = []
  for (const risk of source) {
    const key = `${risk.severity}:${risk.description}`
    if (seen.has(key)) continue
    seen.add(key)
    risks.push(risk)
  }
  return risks
}

function evidenceLocation(
  evidence: PartnerRiskView['evidence'][number],
): string {
  if (evidence.startLine === null) return evidence.path
  if (evidence.endLine === null || evidence.endLine === evidence.startLine) {
    return `${evidence.path}:${evidence.startLine}`
  }
  return `${evidence.path}:${evidence.startLine}-${evidence.endLine}`
}

const SUBTITLE_CLASS =
  'm-0 text-ui-xs font-medium tracking-wide text-foreground-subtle'

/**
 * Read-only rendering of one consult panel: verdict/quorum header, risks with
 * snapshot-anchored evidence, assumptions, requested info, dissent and the
 * per-partner envelopes (status, transport and attempt are always visible).
 */
export function ConsultResultCard({
  panel,
  className,
}: ConsultResultCardProps) {
  const firstResult =
    panel.envelopes.find((envelope) => envelope.result !== null)?.result ?? null
  const verdict = panel.synthesis?.verdict ?? firstResult?.verdict ?? null
  const guidance =
    (panel.synthesis?.guidance ?? '').trim().length > 0
      ? (panel.synthesis?.guidance ?? '')
      : (firstResult?.guidance ?? '')
  const risks = collectRisks(panel)
  const assumptions = uniqueStrings(
    panel.envelopes.flatMap(
      (envelope) => envelope.result?.assumptions ?? [],
    ),
  )
  const requestedInfo = uniqueStrings(
    panel.envelopes.flatMap(
      (envelope) => envelope.result?.requestedInfo ?? [],
    ),
  )
  const dissent = uniqueStrings(panel.synthesis?.dissent ?? [])
  const confidence = firstResult?.confidence ?? null

  return (
    <article
      className={cn(
        'partner-result flex min-w-0 flex-col gap-2.5 rounded-lg border border-border bg-surface p-2.5',
        className,
      )}
      aria-label="伙伴咨询结果"
    >
      <header className="partner-result-head flex flex-wrap items-center gap-1.5">
        {verdict === null ? (
          <span
            className={cn(
              'partner-verdict partner-verdict-unknown',
              badgeClass,
              verdictChipClass(null),
            )}
          >
            无结论
          </span>
        ) : (
          <span
            className={cn(
              'partner-verdict',
              `partner-verdict-${verdict}`,
              badgeClass,
              verdictChipClass(verdict),
            )}
          >
            {PARTNER_VERDICT_LABELS[verdict]}
          </span>
        )}
        <span
          className={cn(
            'partner-quorum-chip',
            badgeClass,
            panel.quorumMet ? successChipClass : neutralChipClass,
          )}
        >
          {panel.quorumMet ? '达到门槛' : '未达门槛'}
        </span>
        <span className="partner-quorum-hint text-ui-2xs text-foreground-subtle">
          {QUORUM_LABELS[panel.quorum.kind]} · 最少 {panel.quorum.min} 个伙伴
        </span>
        {confidence !== null && (
          <span className="partner-confidence ml-auto text-ui-2xs text-foreground-subtle">
            置信度 {(confidence * 100).toFixed(0)}%
          </span>
        )}
      </header>

      {panel.synthesis === null && (
        <p className={cn('partner-hint', hintClass)}>
          宿主未返回汇总结果；以下按首个有效伙伴结果展示。
        </p>
      )}

      {guidance.length > 0 && (
        <p className="partner-guidance m-0 text-ui-sm leading-6 break-words whitespace-pre-wrap text-foreground">
          {guidance}
        </p>
      )}

      {risks.length > 0 && (
        <section
          className="partner-result-section flex min-w-0 flex-col gap-1.5"
          aria-label="风险"
        >
          <h4 className={cn('partner-subtitle', SUBTITLE_CLASS)}>风险</h4>
          <ul className="partner-risk-list flex min-w-0 flex-col gap-1.5">
            {risks.map((risk, index) => (
              <li
                key={`${risk.severity}-${risk.description}-${index}`}
                className={cn(
                  'partner-risk flex min-w-0 flex-col gap-1 rounded-md border border-l-2 border-border bg-card p-2',
                  `partner-risk-${risk.severity}`,
                  riskBorderClass(risk.severity),
                )}
              >
                <div className="partner-risk-head flex min-w-0 items-start gap-1.5">
                  <span
                    className={cn(
                      'partner-severity',
                      `partner-severity-${risk.severity}`,
                      badgeClass,
                      severityChipClass(risk.severity),
                    )}
                  >
                    {RISK_SEVERITY_LABELS[risk.severity]}
                  </span>
                  <span className="partner-risk-description min-w-0 text-ui-xs leading-5 break-words text-foreground-subtle">
                    {risk.description}
                  </span>
                </div>
                {risk.evidence.length > 0 && (
                  <ul className="partner-evidence-list flex min-w-0 flex-col gap-1">
                    {risk.evidence.map((evidence, evidenceIndex) => (
                      <li
                        key={`${evidence.path}-${evidenceIndex}`}
                        className="partner-evidence flex min-w-0 flex-col gap-0.5"
                        title={evidence.excerpt ?? undefined}
                      >
                        <code className="font-mono text-ui-2xs break-all text-foreground-subtle">
                          {evidenceLocation(evidence)}
                        </code>
                        {evidence.excerpt !== null &&
                          evidence.excerpt.trim().length > 0 && (
                            <span className="partner-evidence-excerpt text-ui-2xs leading-4 break-words text-foreground-subtle italic">
                              {evidence.excerpt}
                            </span>
                          )}
                      </li>
                    ))}
                  </ul>
                )}
              </li>
            ))}
          </ul>
        </section>
      )}

      {assumptions.length > 0 && (
        <section
          className="partner-result-section flex min-w-0 flex-col gap-1.5"
          aria-label="假设"
        >
          <h4 className={cn('partner-subtitle', SUBTITLE_CLASS)}>假设</h4>
          <ul className="partner-bullet-list flex min-w-0 flex-col gap-1">
            {assumptions.map((item) => (
              <li
                key={item}
                className="flex min-w-0 gap-1.5 text-ui-xs leading-5 text-foreground-subtle"
              >
                <span
                  className="mt-2 size-1 shrink-0 rounded-full bg-foreground-subtlest"
                  aria-hidden="true"
                />
                <span className="min-w-0 break-words">{item}</span>
              </li>
            ))}
          </ul>
        </section>
      )}

      {requestedInfo.length > 0 && (
        <section
          className="partner-result-section flex min-w-0 flex-col gap-1.5"
          aria-label="需要补充的信息"
        >
          <h4 className={cn('partner-subtitle', SUBTITLE_CLASS)}>
            需要补充的信息
          </h4>
          <ul className="partner-bullet-list flex min-w-0 flex-col gap-1">
            {requestedInfo.map((item) => (
              <li
                key={item}
                className="flex min-w-0 gap-1.5 text-ui-xs leading-5 text-foreground-subtle"
              >
                <span
                  className="mt-2 size-1 shrink-0 rounded-full bg-foreground-subtlest"
                  aria-hidden="true"
                />
                <span className="min-w-0 break-words">{item}</span>
              </li>
            ))}
          </ul>
        </section>
      )}

      {dissent.length > 0 && (
        <section
          className="partner-result-section flex min-w-0 flex-col gap-1.5"
          aria-label="少数派意见"
        >
          <h4 className={cn('partner-subtitle', SUBTITLE_CLASS)}>
            少数派意见
          </h4>
          <ul className="partner-dissent-list flex min-w-0 flex-col gap-1">
            {dissent.map((item) => (
              <li
                key={item}
                className="border-l-2 border-warning pl-2 text-ui-xs leading-5 break-words text-foreground-subtle"
              >
                {item}
              </li>
            ))}
          </ul>
        </section>
      )}

      <section
        className="partner-result-section flex min-w-0 flex-col gap-1.5"
        aria-label="伙伴调用"
      >
        <h4 className={cn('partner-subtitle', SUBTITLE_CLASS)}>伙伴调用</h4>
        <ul className="partner-envelope-list flex min-w-0 flex-col gap-1.5">
          {panel.envelopes.map((envelope, index) => (
            <li
              key={`${envelope.partnerId}-${index}`}
              className="partner-envelope flex min-w-0 flex-col gap-1 rounded-md border border-border bg-card px-2 py-1.5"
            >
              <div className="partner-envelope-head flex flex-wrap items-center gap-1.5">
                <span className="partner-envelope-partner font-mono text-ui-xs font-medium text-foreground">
                  {envelope.partnerId.length > 0
                    ? envelope.partnerId
                    : '未知伙伴'}
                </span>
                <span
                  className={cn(
                    'partner-status',
                    `partner-status-${envelope.status}`,
                    badgeClass,
                    statusChipClass(envelope.status),
                  )}
                >
                  {CONSULT_STATUS_LABELS[envelope.status]}
                </span>
                <span className="partner-envelope-meta text-ui-2xs text-foreground-subtle">
                  {TRANSPORT_LABELS[envelope.transport]} · 第{' '}
                  {envelope.attempt} 次
                </span>
              </div>
              {envelope.validationErrors.length > 0 && (
                <p className="partner-envelope-errors m-0 text-ui-2xs leading-4 break-words text-destructive">
                  校验未通过：{envelope.validationErrors.join('；')}
                </p>
              )}
            </li>
          ))}
        </ul>
      </section>
    </article>
  )
}

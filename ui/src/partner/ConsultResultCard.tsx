import {
  CONSULT_STATUS_LABELS,
  PARTNER_VERDICT_LABELS,
  QUORUM_LABELS,
  RISK_SEVERITY_LABELS,
  TRANSPORT_LABELS,
  type ConsultPanelView,
  type PartnerRiskView,
} from './types'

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
      className={`partner-result ${className ?? ''}`.trim()}
      aria-label="伙伴咨询结果"
    >
      <header className="partner-result-head">
        {verdict === null ? (
          <span className="partner-verdict partner-verdict-unknown">无结论</span>
        ) : (
          <span className={`partner-verdict partner-verdict-${verdict}`}>
            {PARTNER_VERDICT_LABELS[verdict]}
          </span>
        )}
        <span
          className={`partner-quorum-chip ${
            panel.quorumMet ? 'partner-quorum-met' : 'partner-quorum-missed'
          }`}
        >
          {panel.quorumMet ? '达到门槛' : '未达门槛'}
        </span>
        <span className="partner-quorum-hint">
          {QUORUM_LABELS[panel.quorum.kind]} · 最少 {panel.quorum.min} 个伙伴
        </span>
        {confidence !== null && (
          <span className="partner-confidence">
            置信度 {(confidence * 100).toFixed(0)}%
          </span>
        )}
      </header>

      {panel.synthesis === null && (
        <p className="partner-hint">
          宿主未返回汇总结果；以下按首个有效伙伴结果展示。
        </p>
      )}

      {guidance.length > 0 && <p className="partner-guidance">{guidance}</p>}

      {risks.length > 0 && (
        <section className="partner-result-section" aria-label="风险">
          <h4 className="partner-subtitle">风险</h4>
          <ul className="partner-risk-list">
            {risks.map((risk, index) => (
              <li
                key={`${risk.severity}-${risk.description}-${index}`}
                className={`partner-risk partner-risk-${risk.severity}`}
              >
                <div className="partner-risk-head">
                  <span
                    className={`partner-severity partner-severity-${risk.severity}`}
                  >
                    {RISK_SEVERITY_LABELS[risk.severity]}
                  </span>
                  <span className="partner-risk-description">
                    {risk.description}
                  </span>
                </div>
                {risk.evidence.length > 0 && (
                  <ul className="partner-evidence-list">
                    {risk.evidence.map((evidence, evidenceIndex) => (
                      <li
                        key={`${evidence.path}-${evidenceIndex}`}
                        className="partner-evidence"
                        title={evidence.excerpt ?? undefined}
                      >
                        <code>{evidenceLocation(evidence)}</code>
                        {evidence.excerpt !== null &&
                          evidence.excerpt.trim().length > 0 && (
                            <span className="partner-evidence-excerpt">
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
        <section className="partner-result-section" aria-label="假设">
          <h4 className="partner-subtitle">假设</h4>
          <ul className="partner-bullet-list">
            {assumptions.map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ul>
        </section>
      )}

      {requestedInfo.length > 0 && (
        <section className="partner-result-section" aria-label="需要补充的信息">
          <h4 className="partner-subtitle">需要补充的信息</h4>
          <ul className="partner-bullet-list">
            {requestedInfo.map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ul>
        </section>
      )}

      {dissent.length > 0 && (
        <section className="partner-result-section" aria-label="少数派意见">
          <h4 className="partner-subtitle">少数派意见</h4>
          <ul className="partner-dissent-list">
            {dissent.map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ul>
        </section>
      )}

      <section className="partner-result-section" aria-label="伙伴调用">
        <h4 className="partner-subtitle">伙伴调用</h4>
        <ul className="partner-envelope-list">
          {panel.envelopes.map((envelope, index) => (
            <li
              key={`${envelope.partnerId}-${index}`}
              className="partner-envelope"
            >
              <div className="partner-envelope-head">
                <span className="partner-envelope-partner">
                  {envelope.partnerId.length > 0
                    ? envelope.partnerId
                    : '未知伙伴'}
                </span>
                <span
                  className={`partner-status partner-status-${envelope.status}`}
                >
                  {CONSULT_STATUS_LABELS[envelope.status]}
                </span>
                <span className="partner-envelope-meta">
                  {TRANSPORT_LABELS[envelope.transport]} · 第{' '}
                  {envelope.attempt} 次
                </span>
              </div>
              {envelope.validationErrors.length > 0 && (
                <p className="partner-envelope-errors">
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

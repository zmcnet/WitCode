//! Quorum evaluation and panel synthesis (SPEC §13, decision 0016 §1).
//!
//! Only `status == Ok && result.is_some()` envelopes count toward quorum.
//! Synthesis priority is `reject > conditional > insufficient_info > approve`;
//! minority guidance is retained in `dissent`, and blocking/high-severity risks
//! are lifted into `blocking_risks`.

use super::{
    ConsultEnvelope, ConsultPanel, ConsultStatus, ConsultSynthesis, PartnerConsultResult,
    PartnerRisk, Quorum, RiskSeverity,
};

/// Evaluates a quorum over all attempts and synthesises the panel.
///
/// `quorum_met` uses the number of attempted envelopes as the denominator:
/// `majority` requires a strict majority of attempts, `all` requires every
/// attempt to be valid. An empty panel never meets quorum.
#[must_use]
pub fn evaluate_quorum(quorum: Quorum, envelopes: &[ConsultEnvelope]) -> ConsultPanel {
    let valid: Vec<&PartnerConsultResult> = envelopes
        .iter()
        .filter_map(|envelope| {
            if envelope.status == ConsultStatus::Ok {
                envelope.result.as_ref()
            } else {
                None
            }
        })
        .collect();

    let required = quorum.required_for(envelopes.len());
    let quorum_met = !envelopes.is_empty() && valid.len() >= required;

    let decision_point_id = envelopes
        .first()
        .map(|envelope| envelope.request.decision_point_id.clone())
        .unwrap_or_default();

    let synthesis = synthesize(&valid);

    ConsultPanel {
        decision_point_id,
        quorum,
        quorum_met,
        envelopes: envelopes.to_vec(),
        synthesis,
    }
}

fn synthesize(valid: &[&PartnerConsultResult]) -> Option<ConsultSynthesis> {
    let top_priority = valid.iter().map(|result| result.verdict.priority()).max()?;
    let top_verdict = valid
        .iter()
        .find(|result| result.verdict.priority() == top_priority)?
        .verdict;

    let mut guidance_parts: Vec<String> = Vec::new();
    let mut dissent: Vec<String> = Vec::new();
    let mut blocking_risks: Vec<PartnerRisk> = Vec::new();

    for result in valid {
        if result.verdict.priority() == top_priority {
            let guidance = result.guidance.trim();
            if !guidance.is_empty() && !guidance_parts.iter().any(|part| part == guidance) {
                guidance_parts.push(guidance.to_owned());
            }
        } else {
            let guidance = result.guidance.trim();
            if !guidance.is_empty() && !dissent.iter().any(|part| part == guidance) {
                dissent.push(guidance.to_owned());
            }
        }

        for risk in &result.risks {
            if (result.blocking || risk.severity == RiskSeverity::High)
                && !blocking_risks.contains(risk)
            {
                blocking_risks.push(risk.clone());
            }
        }
    }

    blocking_risks.sort_by(|left, right| {
        right
            .severity
            .cmp(&left.severity)
            .then_with(|| left.description.cmp(&right.description))
    });

    Some(ConsultSynthesis {
        verdict: top_verdict,
        guidance: guidance_parts.join("\n\n"),
        dissent,
        blocking_risks,
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::super::{
        ConsultBudget, ConsultRequest, ConsultScope, PartnerProfile, PartnerVerdict, SnapshotRef,
        TransportKind,
    };
    use super::*;

    fn profile(id: &str) -> PartnerProfile {
        PartnerProfile::new(id, id, "model")
    }

    fn request(decision: &str) -> ConsultRequest {
        ConsultRequest {
            consult_id: uuid::Uuid::now_v7(),
            decision_point_id: decision.to_owned(),
            partner_id: "p".to_owned(),
            question: "q".to_owned(),
            snapshot: SnapshotRef {
                id: "snap".to_owned(),
                digest: "sha256:abc".to_owned(),
            },
            scope: ConsultScope {
                paths: Vec::new(),
                diff_ref: None,
                profile_digest: "profile".to_owned(),
            },
            deadline_ms: 1_000,
            budget: ConsultBudget::default(),
        }
    }

    fn ok_envelope(id: &str, verdict: PartnerVerdict, guidance: &str) -> ConsultEnvelope {
        ConsultEnvelope::ok(
            request("dp-1"),
            &profile(id),
            PartnerConsultResult::new(verdict, guidance),
            super::super::synthetic_usage(&profile(id)),
        )
        .with_attempt(0)
        .with_transport(TransportKind::Primary)
    }

    #[test]
    fn any_quorum_uses_highest_priority_verdict() {
        let envelopes = vec![
            ok_envelope("a", PartnerVerdict::Approve, "go"),
            ok_envelope("b", PartnerVerdict::Reject, "stop"),
        ];
        let panel = evaluate_quorum(Quorum::any(), &envelopes);
        assert!(panel.quorum_met);
        let synthesis = panel.synthesis.expect("synthesis");
        assert_eq!(synthesis.verdict, PartnerVerdict::Reject);
        assert_eq!(synthesis.guidance, "stop");
        assert_eq!(synthesis.dissent, vec!["go".to_owned()]);
    }

    #[test]
    fn majority_and_all_use_attempted_envelopes() {
        let envelopes = vec![
            ok_envelope("a", PartnerVerdict::Approve, "go"),
            ok_envelope("b", PartnerVerdict::Approve, "go too"),
            ConsultEnvelope::synthetic(
                request("dp-1"),
                &profile("c"),
                ConsultStatus::Timeout,
                vec!["deadline".to_owned()],
            ),
        ];
        let majority = evaluate_quorum(Quorum::majority(), &envelopes);
        assert!(majority.quorum_met);

        let all = evaluate_quorum(Quorum::all(), &envelopes);
        assert!(!all.quorum_met);
        assert_eq!(all.synthesis.expect("synthesis").guidance, "go\n\ngo too");
    }

    #[test]
    fn empty_panel_never_meets_quorum() {
        let panel = evaluate_quorum(Quorum::any(), &[]);
        assert!(!panel.quorum_met);
        assert!(panel.synthesis.is_none());
    }
}

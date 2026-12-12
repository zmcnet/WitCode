//! Strict partner-result validation (SPEC §13, decision 0016 §1).
//!
//! Unknown fields are tolerated but reported as warnings (decision 0016 leaves
//! `deny_unknown_fields` optional; production hosts still want an audit trail).
//! Everything that can invalidate a verdict fails closed:
//!
//! - malformed JSON / missing required fields;
//! - unknown verdict or severity (serde rejects the closed set);
//! - empty guidance;
//! - `confidence` outside `0.0..=1.0` (or non-finite);
//! - evidence whose `snapshot_digest` differs from the frozen request digest.

use serde_json::Value;

use super::error::PartnerError;
use super::{EvidenceRef, PartnerConsultResult, PartnerRisk};

const RESULT_FIELDS: &[&str] = &[
    "verdict",
    "guidance",
    "risks",
    "confidence",
    "assumptions",
    "blocking",
    "requested_info",
];
const RISK_FIELDS: &[&str] = &["description", "severity", "evidence"];
const EVIDENCE_FIELDS: &[&str] = &[
    "path",
    "start_line",
    "end_line",
    "excerpt",
    "snapshot_digest",
];

/// Result of a successful validation plus tolerated diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationOutcome {
    /// Parsed and semantically validated result.
    pub result: PartnerConsultResult,
    /// Unknown-field warnings (tolerated, recorded for the envelope/audit).
    pub warnings: Vec<String>,
}

/// Validates raw partner JSON against the frozen snapshot digest.
///
/// Unknown fields are accepted; prefer [`validate_result_detailed`] when the
/// host wants to record them in `ConsultEnvelope::validation_errors`.
pub fn validate_result(
    raw: &str,
    snapshot_digest: &str,
) -> Result<PartnerConsultResult, PartnerError> {
    validate_result_detailed(raw, snapshot_digest).map(|outcome| outcome.result)
}

/// Like [`validate_result`] but returns unknown-field warnings.
pub fn validate_result_detailed(
    raw: &str,
    snapshot_digest: &str,
) -> Result<ValidationOutcome, PartnerError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| PartnerError::InvalidOutput(format!("malformed partner JSON: {error}")))?;
    if !value.is_object() {
        return Err(PartnerError::InvalidOutput(
            "partner result must be a JSON object".to_owned(),
        ));
    }

    let mut warnings = Vec::new();
    collect_unknown_fields(&value, RESULT_FIELDS, "result", &mut warnings);
    if let Some(risks) = value.get("risks").and_then(Value::as_array) {
        for (index, risk) in risks.iter().enumerate() {
            let path = format!("result.risks[{index}]");
            collect_unknown_fields(risk, RISK_FIELDS, &path, &mut warnings);
            if let Some(evidence) = risk.get("evidence").and_then(Value::as_array) {
                for (evidence_index, item) in evidence.iter().enumerate() {
                    collect_unknown_fields(
                        item,
                        EVIDENCE_FIELDS,
                        &format!("{path}.evidence[{evidence_index}]"),
                        &mut warnings,
                    );
                }
            }
        }
    }

    let result: PartnerConsultResult = serde_json::from_value(value).map_err(|error| {
        PartnerError::InvalidOutput(format!("partner result schema mismatch: {error}"))
    })?;
    validate_parsed_result(&result, snapshot_digest)?;
    Ok(ValidationOutcome { result, warnings })
}

/// Semantic validation for an already-parsed result.
///
/// Used by [`super::PartnerBroker`] to re-check whatever a [`super::PartnerCaller`]
/// returns, so a caller cannot smuggle stale evidence into an `Ok` envelope.
pub fn validate_parsed_result(
    result: &PartnerConsultResult,
    snapshot_digest: &str,
) -> Result<(), PartnerError> {
    let mut errors = Vec::new();
    if result.guidance.trim().is_empty() {
        errors.push("guidance must not be empty".to_owned());
    }
    if let Some(confidence) = result.confidence {
        if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
            errors.push(format!(
                "confidence must be finite and within [0, 1], got {confidence}"
            ));
        }
    }
    for (risk_index, risk) in result.risks.iter().enumerate() {
        if risk.description.trim().is_empty() {
            errors.push(format!("risks[{risk_index}].description must not be empty"));
        }
        for (evidence_index, evidence) in risk.evidence.iter().enumerate() {
            validate_evidence(
                evidence,
                risk_index,
                evidence_index,
                snapshot_digest,
                &mut errors,
            );
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(PartnerError::InvalidOutput(errors.join("; ")))
    }
}

fn validate_evidence(
    evidence: &EvidenceRef,
    risk_index: usize,
    evidence_index: usize,
    snapshot_digest: &str,
    errors: &mut Vec<String>,
) {
    let path = format!("risks[{risk_index}].evidence[{evidence_index}]");
    if evidence.path.trim().is_empty() {
        errors.push(format!("{path}.path must not be empty"));
    }
    if evidence.snapshot_digest.is_empty() || evidence.snapshot_digest != snapshot_digest {
        errors.push(format!(
            "{path}.snapshot_digest `{}` does not match request digest `{snapshot_digest}`",
            evidence.snapshot_digest
        ));
    }
    if let (Some(start), Some(end)) = (evidence.start_line, evidence.end_line) {
        if end < start {
            errors.push(format!(
                "{path} has end_line {end} before start_line {start}"
            ));
        }
    }
}

fn collect_unknown_fields(value: &Value, allowed: &[&str], path: &str, warnings: &mut Vec<String>) {
    let Some(object) = value.as_object() else {
        return;
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            warnings.push(format!("unknown field `{key}` at {path}"));
        }
    }
}

/// Convenience helper for callers that want to validate risks in isolation.
pub fn validate_risks(risks: &[PartnerRisk], snapshot_digest: &str) -> Result<(), PartnerError> {
    let result = PartnerConsultResult {
        verdict: super::PartnerVerdict::Approve,
        guidance: "risk validation".to_owned(),
        risks: risks.to_vec(),
        confidence: None,
        assumptions: Vec::new(),
        blocking: false,
        requested_info: Vec::new(),
    };
    validate_parsed_result(&result, snapshot_digest)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    const DIGEST: &str = "sha256:abc";

    fn valid() -> Value {
        json!({
            "verdict": "approve",
            "guidance": "looks safe",
            "risks": [{
                "description": "minor race",
                "severity": "medium",
                "evidence": [{
                    "path": "src/lib.rs",
                    "start_line": 3,
                    "end_line": 9,
                    "snapshot_digest": DIGEST
                }]
            }],
            "confidence": 0.8,
            "assumptions": [],
            "blocking": false,
            "requested_info": []
        })
    }

    #[test]
    fn accepts_valid_result() {
        let result = validate_result(&valid().to_string(), DIGEST).expect("valid");
        assert_eq!(result.verdict, super::super::PartnerVerdict::Approve);
        assert_eq!(result.risks.len(), 1);
    }

    #[test]
    fn rejects_empty_guidance_and_bad_confidence() {
        let mut value = valid();
        value["guidance"] = json!("   ");
        assert!(validate_result(&value.to_string(), DIGEST).is_err());

        let mut value = valid();
        value["confidence"] = json!(1.4);
        assert!(validate_result(&value.to_string(), DIGEST).is_err());
    }

    #[test]
    fn rejects_evidence_digest_mismatch() {
        let mut value = valid();
        value["risks"][0]["evidence"][0]["snapshot_digest"] = json!("sha256:other");
        let error = validate_result(&value.to_string(), DIGEST).expect_err("mismatch");
        assert!(error.to_string().contains("does not match"));
    }

    #[test]
    fn rejects_unknown_verdict_and_severity() {
        let mut value = valid();
        value["verdict"] = json!("maybe");
        assert!(validate_result(&value.to_string(), DIGEST).is_err());

        let mut value = valid();
        value["risks"][0]["severity"] = json!("critical");
        assert!(validate_result(&value.to_string(), DIGEST).is_err());
    }

    #[test]
    fn unknown_fields_are_tolerated_and_reported() {
        let mut value = valid();
        value["extra"] = json!(1);
        value["risks"][0]["extra_risk"] = json!(2);
        value["risks"][0]["evidence"][0]["extra_evidence"] = json!(3);
        let outcome = validate_result_detailed(&value.to_string(), DIGEST).expect("tolerated");
        assert_eq!(outcome.warnings.len(), 3);
        assert!(validate_result(&value.to_string(), DIGEST).is_ok());
    }
}

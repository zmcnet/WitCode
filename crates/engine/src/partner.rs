//! Partner consult caller backed by a model adapter (decision 0016 §1/§3).
//!
//! The caller owns transport only: it serializes the frozen projection into a
//! strict JSON request, performs one non-streaming completion, extracts one
//! JSON object from the response and hands it to the core validator. Every
//! failure (timeout, transport, invalid output) becomes a [`ConsultEnvelope`];
//! `consult` never panics and never aborts the main loop.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{json, Value};

use witcode_core::budget::{AgentKind, Cost, Operation, Usage, UsageRecord, UsageSource};
use witcode_core::partner::{
    validate_result, ConsultEnvelope, ConsultRequest, ConsultStatus, PartnerConsultResult,
    PartnerError, PartnerProfile, PartnerRegistry, Projection, ProjectionVerbosity, TransportKind,
};
use witcode_llm::usage::compute_cost;
use witcode_llm::{ChatMessage, ChatRequest, LlmErrorKind, ModelAdapter, Usage as LlmUsage};

/// Upper bound for partner output, regardless of profile settings.
pub const MAX_PARTNER_OUTPUT_TOKENS: u32 = 8_192;

/// Canonical digest of the profile list used for a consult.
///
/// The host puts this in `ConsultRequest.scope.profile_digest`; envelopes copy
/// it so a panel records exactly which profile set answered.
#[must_use]
pub fn profile_digest(profiles: &[PartnerProfile]) -> String {
    use sha2::{Digest, Sha256};
    let canonical = serde_json::to_string(profiles).unwrap_or_default();
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    format!("sha256:{hex}")
}

/// Built-in partner profiles (host may replace them).
///
/// The model field is filled from the active provider so a single configured
/// provider serves the main loop and partners in P14.
#[must_use]
pub fn builtin_partner_profiles(model: &str) -> Vec<PartnerProfile> {
    let model = if model.trim().is_empty() {
        "default"
    } else {
        model
    };
    vec![
        PartnerProfile::new("architect", "架构师", model)
            .with_description("评估方案边界、依赖方向与长期可维护性")
            .with_tags(vec!["architecture".to_owned(), "design".to_owned()])
            .with_projection(ProjectionVerbosity::Std)
            .with_deadline_ms(60_000)
            .with_max_tokens(8_000)
            .with_max_usd(0.10),
        PartnerProfile::new("reviewer", "代码审阅", model)
            .with_description("关注正确性、测试覆盖、回归风险与回滚路径")
            .with_tags(vec!["review".to_owned(), "tests".to_owned()])
            .with_projection(ProjectionVerbosity::Std)
            .with_deadline_ms(60_000)
            .with_max_tokens(8_000)
            .with_max_usd(0.10),
        PartnerProfile::new("security", "安全审阅", model)
            .with_description("检查权限边界、密钥处理、危险命令与数据泄露风险")
            .with_tags(vec!["security".to_owned(), "risk".to_owned()])
            .with_projection(ProjectionVerbosity::Deep)
            .with_deadline_ms(90_000)
            .with_max_tokens(16_000)
            .with_max_usd(0.20),
    ]
}

/// Registry of the built-in profiles.
#[must_use]
pub fn builtin_partner_registry(model: &str) -> PartnerRegistry {
    PartnerRegistry::from_profiles(builtin_partner_profiles(model))
}

/// Adapter-backed [`witcode_core::partner::PartnerCaller`].
pub struct LlmPartnerCaller {
    adapter: Arc<dyn ModelAdapter>,
    session_id: String,
    provider: String,
}

impl LlmPartnerCaller {
    /// Creates a caller bound to one session (for usage accounting).
    pub fn new(adapter: Arc<dyn ModelAdapter>, session_id: impl Into<String>) -> Self {
        let provider = adapter.id().to_owned();
        Self {
            adapter,
            session_id: session_id.into(),
            provider,
        }
    }

    /// Builds the strict JSON request shown to the partner.
    ///
    /// Both the consult request and the projection are embedded verbatim; the
    /// projection is never re-derived so evidence stays anchored to the frozen
    /// snapshot digest.
    pub fn build_prompt(
        request: &ConsultRequest,
        projection: &Projection,
    ) -> Result<(String, String), PartnerError> {
        let projection = serde_json::to_value(projection)
            .map_err(|error| PartnerError::Internal(format!("projection encoding: {error}")))?;
        let body = json!({
            "schema_version": 1,
            "response_schema": {
                "verdict": "approve | reject | conditional | insufficient_info",
                "guidance": "non-empty string; no patches, only guidance",
                "risks": [{
                    "description": "string",
                    "severity": "low | medium | high",
                    "evidence": [{
                        "path": "string",
                        "start_line": "optional u32",
                        "end_line": "optional u32",
                        "excerpt": "optional string",
                        "snapshot_digest": "must equal request.snapshot.digest"
                    }]
                }],
                "confidence": "optional 0..1",
                "assumptions": ["string"],
                "blocking": "bool",
                "requested_info": ["string"]
            },
            "request": request,
            "projection": projection,
        });
        let system = concat!(
            "You are a WitCode consulting partner. You review a frozen projection of an ",
            "engineering session and return one verdict. You have no tools and cannot execute ",
            "commands or write files. Answer with exactly one JSON object and nothing else: no ",
            "markdown fences, no prose outside the object. Use only the closed enum values from ",
            "the schema. Every evidence entry must repeat the request snapshot digest verbatim. ",
            "Guidance must be actionable and must not contain patches."
        );
        Ok((system.to_owned(), body.to_string()))
    }

    /// Parses one model response into a validated result.
    pub fn parse_response(
        raw: &str,
        snapshot_digest: &str,
    ) -> Result<PartnerConsultResult, PartnerError> {
        let json_text = extract_json_object(raw).ok_or_else(|| {
            PartnerError::InvalidOutput("response does not contain a JSON object".to_owned())
        })?;
        validate_result(json_text, snapshot_digest)
    }

    fn budget_tokens(&self, profile: &PartnerProfile, request: &ConsultRequest) -> u64 {
        let capabilities = self.adapter.capabilities();
        let cap = u64::from(capabilities.max_output_tokens);
        profile
            .max_tokens
            .min(request.budget.max_tokens)
            .min(cap)
            .min(u64::from(MAX_PARTNER_OUTPUT_TOKENS))
    }

    fn usage_record(
        &self,
        request: &ConsultRequest,
        profile: &PartnerProfile,
        usage: Option<&LlmUsage>,
        latency_ms: u64,
    ) -> UsageRecord {
        let capabilities = self.adapter.capabilities();
        let llm_usage = usage.cloned().unwrap_or_default();
        let (cost, source) = match compute_cost(&llm_usage, &capabilities.cost_table) {
            Ok(cost) => (cost, UsageSource::Provider),
            Err(_) => (witcode_llm::UsageCost::default(), UsageSource::Estimated),
        };
        UsageRecord {
            id: uuid::Uuid::now_v7().to_string(),
            session_id: self.session_id.clone(),
            turn_id: request.consult_id.to_string(),
            step_id: None,
            agent_id: format!("partner:{}", profile.id),
            agent_kind: AgentKind::Partner,
            parent_agent_id: None,
            profile_id: profile.id.clone(),
            profile_version: "p14".to_owned(),
            provider: self.provider.clone(),
            model: profile.model.clone(),
            request_id: None,
            operation: Operation::PartnerConsult,
            usage: Usage {
                input_tokens: llm_usage.input_tokens,
                cached_input_tokens: llm_usage.cached_input_tokens,
                cache_write_input_tokens: llm_usage.cache_write_input_tokens,
                output_tokens: llm_usage.output_tokens,
                reasoning_tokens: llm_usage.reasoning_tokens,
            },
            usage_semantics: capabilities.usage_semantics.clone(),
            cost: Cost {
                input: cost.input,
                cached_input: cost.cached_input,
                cache_write: cost.cache_write,
                output: cost.output,
                total: cost.total,
                currency: cost.currency,
            },
            price_table_version: cost.price_table_version,
            source,
            latency_ms: Some(latency_ms),
            ttft_ms: None,
            retry_count: 0,
            failover_from: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn envelope(
        &self,
        request: &ConsultRequest,
        profile: &PartnerProfile,
        status: ConsultStatus,
        result: Option<PartnerConsultResult>,
        usage: UsageRecord,
        started: chrono::DateTime<Utc>,
        validation_errors: Vec<String>,
    ) -> ConsultEnvelope {
        let snapshot_digest = request.snapshot.digest.clone();
        let profile_digest = request.scope.profile_digest.clone();
        let mut envelope = ConsultEnvelope {
            request: request.clone(),
            partner_id: profile.id.clone(),
            profile_id: profile.id.clone(),
            profile_digest,
            snapshot_digest,
            transport: TransportKind::Primary,
            attempt: 0,
            status,
            result,
            usage,
            started_at: started,
            ended_at: Utc::now(),
            validation_errors,
        };
        // `ConsultEnvelope::ok`/`synthetic` leave digests empty by design; the
        // caller is the only layer that knows the frozen snapshot.
        envelope.snapshot_digest = request.snapshot.digest.clone();
        envelope.profile_digest = request.scope.profile_digest.clone();
        envelope
    }

    fn execute(
        &self,
        profile: &PartnerProfile,
        request: &ConsultRequest,
        projection: &Projection,
    ) -> ConsultEnvelope {
        let started_at = Utc::now();
        let started = Instant::now();
        let tokens = self.budget_tokens(profile, request);
        if tokens == 0 {
            let usage = self.usage_record(request, profile, None, 0);
            return self.envelope(
                request,
                profile,
                ConsultStatus::BudgetExhausted,
                None,
                usage,
                started_at,
                vec!["token budget is zero".to_owned()],
            );
        }

        let (system, user) = match Self::build_prompt(request, projection) {
            Ok(prompt) => prompt,
            Err(error) => {
                let usage = self.usage_record(request, profile, None, 0);
                return self.envelope(
                    request,
                    profile,
                    ConsultStatus::Unavailable,
                    None,
                    usage,
                    started_at,
                    vec![error.to_string()],
                );
            }
        };

        let chat_request = ChatRequest::new(
            profile.model.clone(),
            vec![ChatMessage::system(system), ChatMessage::user(user)],
        )
        .with_temperature(0.0)
        .with_max_tokens(u32::try_from(tokens).unwrap_or(MAX_PARTNER_OUTPUT_TOKENS));

        let deadline_ms = request.deadline_ms.max(1).min(profile.deadline_ms.max(1));
        let (sender, receiver) = mpsc::channel();
        let adapter = Arc::clone(&self.adapter);
        // The adapter is blocking and has no cancellation hook; a timed-out
        // call is abandoned (its result is dropped) and reported as Timeout.
        std::thread::spawn(move || {
            let _ = sender.send(adapter.complete(chat_request));
        });

        let response = match receiver.recv_timeout(Duration::from_millis(deadline_ms)) {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                let status = match error.kind {
                    LlmErrorKind::Timeout => ConsultStatus::Timeout,
                    LlmErrorKind::Cancelled => ConsultStatus::Cancelled,
                    _ => ConsultStatus::Unavailable,
                };
                let latency = latency_ms(started);
                let usage = self.usage_record(request, profile, None, latency);
                return self.envelope(
                    request,
                    profile,
                    status,
                    None,
                    usage,
                    started_at,
                    vec![error.to_string()],
                );
            }
            Err(RecvTimeoutError::Timeout) => {
                let latency = latency_ms(started);
                let usage = self.usage_record(request, profile, None, latency);
                return self.envelope(
                    request,
                    profile,
                    ConsultStatus::Timeout,
                    None,
                    usage,
                    started_at,
                    vec![format!("deadline of {deadline_ms} ms elapsed")],
                );
            }
            Err(RecvTimeoutError::Disconnected) => {
                let latency = latency_ms(started);
                let usage = self.usage_record(request, profile, None, latency);
                return self.envelope(
                    request,
                    profile,
                    ConsultStatus::Unavailable,
                    None,
                    usage,
                    started_at,
                    vec!["adapter worker exited without a response".to_owned()],
                );
            }
        };

        let latency = latency_ms(started);
        let usage = self.usage_record(request, profile, response.usage.as_ref(), latency);
        match Self::parse_response(&response.text, &request.snapshot.digest) {
            Ok(result) => self.envelope(
                request,
                profile,
                ConsultStatus::Ok,
                Some(result),
                usage,
                started_at,
                Vec::new(),
            ),
            Err(error) => {
                let message = error.to_string();
                self.envelope(
                    request,
                    profile,
                    ConsultStatus::InvalidOutput,
                    None,
                    usage,
                    started_at,
                    vec![message],
                )
            }
        }
    }
}

impl witcode_core::partner::PartnerCaller for LlmPartnerCaller {
    fn consult(
        &self,
        profile: &PartnerProfile,
        request: &ConsultRequest,
        projection: &Projection,
    ) -> Result<ConsultEnvelope, PartnerError> {
        Ok(self.execute(profile, request, projection))
    }
}

fn latency_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Extracts the outermost JSON object from a model reply.
///
/// Tolerates code fences and surrounding prose; returns `None` when no
/// balanced `{...}` pair exists.
pub fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    Some(&raw[start..=end])
}

/// Serializes the request+projection summary used in events and logs.
#[must_use]
pub fn consult_payload(envelope: &ConsultEnvelope) -> Value {
    json!({
        "partner_id": envelope.partner_id,
        "profile_id": envelope.profile_id,
        "decision_point_id": envelope.request.decision_point_id,
        "consult_id": envelope.request.consult_id.to_string(),
        "status": envelope.status.as_str(),
        "verdict": envelope.result.as_ref().map(|result| result.verdict.as_str()),
        "transport": envelope.transport.as_str(),
        "attempt": envelope.attempt,
        "validation_errors": envelope.validation_errors,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use witcode_core::partner::{
        project, DecisionPoint, PartnerCaller, PartnerVerdict, ProjectionBudget,
        ProjectionVerbosity, SnapshotRef,
    };
    use witcode_llm::{
        AdapterCapabilities, ChatRequest, ChatResponse, ModelAdapter, PriceTable, StreamEvent,
        Usage as LlmUsage,
    };

    use super::*;

    struct FakeAdapter {
        capabilities: AdapterCapabilities,
        reply: Result<ChatResponse, witcode_llm::LlmError>,
        delay: Duration,
        requests: Mutex<Vec<ChatRequest>>,
    }

    impl FakeAdapter {
        fn new(reply: Result<ChatResponse, witcode_llm::LlmError>) -> Arc<Self> {
            Self::with_delay(reply, Duration::ZERO)
        }

        fn with_delay(
            reply: Result<ChatResponse, witcode_llm::LlmError>,
            delay: Duration,
        ) -> Arc<Self> {
            Arc::new(Self {
                capabilities: AdapterCapabilities {
                    streaming: false,
                    tool_calls: false,
                    vision: false,
                    context_window: 32_000,
                    max_input_tokens: 32_000,
                    max_output_tokens: 8_192,
                    usage_semantics: "test.partner.v1".to_owned(),
                    cost_table: PriceTable {
                        version: "test-v1".to_owned(),
                        input_per_mtok: 1.0,
                        cached_input_per_mtok: 1.0,
                        cache_write_per_mtok: 1.0,
                        output_per_mtok: 1.0,
                        currency: "USD".to_owned(),
                    },
                },
                reply,
                delay,
                requests: Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<ChatRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl ModelAdapter for FakeAdapter {
        fn id(&self) -> &str {
            "fake-partner"
        }

        fn capabilities(&self) -> &AdapterCapabilities {
            &self.capabilities
        }

        fn complete(&self, request: ChatRequest) -> Result<ChatResponse, witcode_llm::LlmError> {
            self.requests.lock().unwrap().push(request);
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            self.reply.clone()
        }

        fn stream(
            &self,
            _request: ChatRequest,
        ) -> Result<
            Box<dyn Iterator<Item = Result<StreamEvent, witcode_llm::LlmError>> + Send>,
            witcode_llm::LlmError,
        > {
            Err(witcode_llm::LlmError::new(
                witcode_llm::LlmErrorKind::NotImplemented,
                "stream is unused",
            ))
        }
    }

    fn projection() -> Projection {
        project(
            &[],
            &DecisionPoint::new("dp-1", "goal", "should we ship?"),
            ProjectionVerbosity::Std,
            ProjectionBudget::default(),
        )
    }

    fn request(budget_tokens: u64, deadline_ms: u64) -> ConsultRequest {
        let mut request = ConsultRequest::new(
            "dp-1",
            "architect",
            "should we ship?",
            SnapshotRef {
                id: "snapshot-1".to_owned(),
                digest: "sha256:digest".to_owned(),
            },
        );
        request.budget.max_tokens = budget_tokens;
        request.deadline_ms = deadline_ms;
        request
    }

    fn profile() -> PartnerProfile {
        PartnerProfile::new("architect", "Architect", "test-model")
            .with_max_tokens(4_000)
            .with_deadline_ms(1_000)
            .with_max_usd(1.0)
    }

    fn valid_result() -> String {
        serde_json::json!({
            "verdict": "conditional",
            "guidance": "ship after the ACL test",
            "risks": [{
                "description": "temporary panic path",
                "severity": "medium",
                "evidence": [{
                    "path": "crates/core/src/partner/broker.rs",
                    "start_line": 1,
                    "end_line": 2,
                    "snapshot_digest": "sha256:digest"
                }]
            }],
            "confidence": 0.8,
            "assumptions": ["single process"],
            "blocking": false,
            "requested_info": []
        })
        .to_string()
    }

    fn response(text: &str) -> ChatResponse {
        ChatResponse {
            text: text.to_owned(),
            tool_calls: Vec::new(),
            finish_reason: Some("stop".to_owned()),
            usage: Some(LlmUsage {
                input_tokens: 100,
                output_tokens: 50,
                ..LlmUsage::default()
            }),
        }
    }

    #[test]
    fn profile_digest_is_stable_and_profile_sensitive() {
        let profiles = builtin_partner_profiles("m");
        let first = profile_digest(&profiles);
        assert_eq!(first, profile_digest(&profiles));
        assert!(first.starts_with("sha256:"));
        assert_eq!(first.len(), "sha256:".len() + 64);

        let mut changed = profiles.clone();
        changed[0].enabled = false;
        assert_ne!(first, profile_digest(&changed));
    }

    #[test]
    fn builtin_profiles_have_at_least_two_enabled_entries() {
        let profiles = builtin_partner_profiles("m");
        assert!(profiles.len() >= 2);
        assert!(profiles.iter().filter(|profile| profile.enabled).count() >= 2);
        assert!(profiles.iter().all(|profile| profile.model == "m"));
        let registry = builtin_partner_registry("m");
        assert_eq!(registry.len(), profiles.len());
    }

    #[test]
    fn prompt_embeds_request_projection_and_strict_schema() {
        let projection = projection();
        let request = request(4_000, 1_000);
        let (system, user) = LlmPartnerCaller::build_prompt(&request, &projection).unwrap();
        assert!(system.contains("exactly one JSON object"));
        let body: Value = serde_json::from_str(&user).unwrap();
        assert_eq!(body["schema_version"], json!(1));
        assert_eq!(
            body["request"]["snapshot"]["digest"],
            json!("sha256:digest")
        );
        assert_eq!(
            body["projection"]["decision_point_id"],
            json!(projection.decision_point_id)
        );
        assert_eq!(
            body["response_schema"]["verdict"],
            json!("approve | reject | conditional | insufficient_info")
        );
    }

    #[test]
    fn parse_accepts_plain_and_fenced_json() {
        let plain = valid_result();
        let parsed = LlmPartnerCaller::parse_response(&plain, "sha256:digest").unwrap();
        assert_eq!(parsed.verdict, PartnerVerdict::Conditional);
        assert_eq!(parsed.risks[0].evidence[0].snapshot_digest, "sha256:digest");

        let fenced = format!("```json\n{plain}\n```");
        let parsed = LlmPartnerCaller::parse_response(&fenced, "sha256:digest").unwrap();
        assert_eq!(parsed.verdict, PartnerVerdict::Conditional);
    }

    #[test]
    fn parse_rejects_invalid_verdict_stale_evidence_and_empty_guidance() {
        let wrong_verdict = valid_result().replace("conditional", "ship_it");
        assert!(matches!(
            LlmPartnerCaller::parse_response(&wrong_verdict, "sha256:digest"),
            Err(PartnerError::InvalidOutput(_))
        ));

        let stale = valid_result().replace("sha256:digest", "sha256:other");
        assert!(matches!(
            LlmPartnerCaller::parse_response(&stale, "sha256:digest"),
            Err(PartnerError::InvalidOutput(_))
        ));

        let empty_guidance = valid_result().replace("ship after the ACL test", "  ");
        assert!(matches!(
            LlmPartnerCaller::parse_response(&empty_guidance, "sha256:digest"),
            Err(PartnerError::InvalidOutput(_))
        ));

        assert!(matches!(
            LlmPartnerCaller::parse_response("no json here", "sha256:digest"),
            Err(PartnerError::InvalidOutput(_))
        ));
    }

    #[test]
    fn successful_consult_fills_digests_usage_and_result() {
        let adapter = FakeAdapter::new(Ok(response(&valid_result())));
        let caller = LlmPartnerCaller::new(adapter.clone(), "sess-partner");
        let envelope = caller
            .consult(&profile(), &request(4_000, 1_000), &projection())
            .unwrap();
        assert_eq!(envelope.status, ConsultStatus::Ok);
        assert_eq!(envelope.snapshot_digest, "sha256:digest");
        assert_eq!(envelope.partner_id, "architect");
        assert_eq!(envelope.usage.session_id, "sess-partner");
        assert_eq!(envelope.usage.agent_kind, AgentKind::Partner);
        assert_eq!(envelope.usage.usage.input_tokens, 100);
        assert_eq!(
            envelope.result.unwrap().verdict,
            PartnerVerdict::Conditional
        );
        assert_eq!(adapter.requests().len(), 1);
        assert_eq!(adapter.requests()[0].max_tokens, Some(4_000));
    }

    #[test]
    fn invalid_output_becomes_an_envelope_not_an_error() {
        let adapter = FakeAdapter::new(Ok(response("not json at all")));
        let caller = LlmPartnerCaller::new(adapter, "sess");
        let envelope = caller
            .consult(&profile(), &request(4_000, 1_000), &projection())
            .unwrap();
        assert_eq!(envelope.status, ConsultStatus::InvalidOutput);
        assert!(envelope.result.is_none());
        assert!(!envelope.validation_errors.is_empty());
    }

    #[test]
    fn adapter_error_becomes_a_status_envelope() {
        let adapter = FakeAdapter::new(Err(witcode_llm::LlmError::new(
            witcode_llm::LlmErrorKind::Authentication,
            "bad key",
        )));
        let caller = LlmPartnerCaller::new(adapter, "sess");
        let envelope = caller
            .consult(&profile(), &request(4_000, 1_000), &projection())
            .unwrap();
        assert_eq!(envelope.status, ConsultStatus::Unavailable);
    }

    #[test]
    fn deadline_is_enforced_even_when_the_adapter_blocks() {
        let adapter =
            FakeAdapter::with_delay(Ok(response(&valid_result())), Duration::from_secs(2));
        let caller = LlmPartnerCaller::new(adapter, "sess");
        let started = Instant::now();
        let envelope = caller
            .consult(&profile(), &request(4_000, 100), &projection())
            .unwrap();
        assert_eq!(envelope.status, ConsultStatus::Timeout);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!envelope.validation_errors.is_empty());
    }

    #[test]
    fn zero_token_budget_never_calls_the_adapter() {
        let adapter = FakeAdapter::new(Ok(response(&valid_result())));
        let caller = LlmPartnerCaller::new(adapter.clone(), "sess");
        let envelope = caller
            .consult(&profile(), &request(0, 1_000), &projection())
            .unwrap();
        assert_eq!(envelope.status, ConsultStatus::BudgetExhausted);
        assert!(adapter.requests().is_empty());
        assert!(envelope.result.is_none());
    }
}

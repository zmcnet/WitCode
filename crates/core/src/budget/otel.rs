//! OpenTelemetry span attributes for budget/observability (P13).
//!
//! Contract: `data/decisions/0013-p13-budget-contract.md` §5 and
//! `data/SPEC-v2.md` §11.4.
//!
//! P13 deliberately does **not** depend on an OTel SDK. This module only owns
//! the attribute data model and its serialization to a string-keyed map:
//! the host (or a future exporter bridge) is responsible for turning
//! [`SpanAttributes::to_attributes`] into an actual span. Keeping the shape
//! here means the keys and value types are covered by tests and cannot drift
//! between the model call path, the tool path and the compaction path.
//!
//! Standard keys follow the GenAI semantic conventions (`gen_ai.*`) plus the
//! WitCode-specific `witcode.*` keys agreed in decision 0013:
//!
//! | key | value |
//! |---|---|
//! | `gen_ai.operation.name` | `chat` / `execute_tool` |
//! | `gen_ai.provider.name` | provider id |
//! | `gen_ai.request.model` | requested model |
//! | `gen_ai.response.model` | model that actually answered |
//! | `gen_ai.usage.input_tokens` | input tokens |
//! | `gen_ai.usage.output_tokens` | output tokens |
//! | `gen_ai.agent.name` / `gen_ai.agent.id` | agent identity |
//! | `gen_ai.conversation.id` | session id |
//! | `witcode.agent.kind` | `main` / `partner` / `sub` |
//! | `witcode.parent_agent.id` | parent agent (sub-agents) |
//! | `witcode.profile.id` | mounted engine profile |
//! | `witcode.budget.remaining` | remaining budget in USD |
//! | `witcode.cache.hit_ratio` | cached input / input, 0.0–1.0 |
//! | `witcode.compaction.layer` | `L0`–`L3` |
//! | `witcode.tokens.reclaimed` | tokens freed by compaction |
//! | `witcode.operation` | `compact` (non-chat model operations) |
//!
//! Attribute keys are stable constants in [`keys`] so tests (and future
//! dashboards) never hand-write a dotted string.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::usage::{AgentKind, Operation};
use crate::context::Layer;

/// Attribute keys emitted by [`SpanAttributes::to_attributes`].
pub mod keys {
    /// GenAI operation name (`chat`, `execute_tool`).
    pub const GEN_AI_OPERATION_NAME: &str = "gen_ai.operation.name";
    /// Provider identifier.
    pub const GEN_AI_PROVIDER_NAME: &str = "gen_ai.provider.name";
    /// Model requested by the caller.
    pub const GEN_AI_REQUEST_MODEL: &str = "gen_ai.request.model";
    /// Model that actually produced the response.
    pub const GEN_AI_RESPONSE_MODEL: &str = "gen_ai.response.model";
    /// Input token count.
    pub const GEN_AI_USAGE_INPUT_TOKENS: &str = "gen_ai.usage.input_tokens";
    /// Output token count.
    pub const GEN_AI_USAGE_OUTPUT_TOKENS: &str = "gen_ai.usage.output_tokens";
    /// Agent display name.
    pub const GEN_AI_AGENT_NAME: &str = "gen_ai.agent.name";
    /// Agent id.
    pub const GEN_AI_AGENT_ID: &str = "gen_ai.agent.id";
    /// Conversation id (the session id).
    pub const GEN_AI_CONVERSATION_ID: &str = "gen_ai.conversation.id";
    /// Agent kind (`main` / `partner` / `sub`).
    pub const WITCODE_AGENT_KIND: &str = "witcode.agent.kind";
    /// Parent agent id.
    pub const WITCODE_PARENT_AGENT_ID: &str = "witcode.parent_agent.id";
    /// Engine profile id.
    pub const WITCODE_PROFILE_ID: &str = "witcode.profile.id";
    /// Remaining budget in USD.
    pub const WITCODE_BUDGET_REMAINING: &str = "witcode.budget.remaining";
    /// Cache hit ratio (cached input / input).
    pub const WITCODE_CACHE_HIT_RATIO: &str = "witcode.cache.hit_ratio";
    /// Compaction layer (`L0`–`L3`).
    pub const WITCODE_COMPACTION_LAYER: &str = "witcode.compaction.layer";
    /// Tokens reclaimed by compaction.
    pub const WITCODE_TOKENS_RECLAIMED: &str = "witcode.tokens.reclaimed";
    /// Non-chat WitCode operation (`compact`).
    pub const WITCODE_OPERATION: &str = "witcode.operation";
}

/// `gen_ai.operation.name` value for a model call.
pub const OP_CHAT: &str = "chat";
/// `gen_ai.operation.name` value for a tool execution span.
pub const OP_EXECUTE_TOOL: &str = "execute_tool";
/// `witcode.operation` value for a compaction span.
pub const OP_COMPACT: &str = "compact";

/// A typed OpenTelemetry attribute value.
///
/// The variants mirror the scalar types accepted by OTel attributes; arrays and
/// nested maps are not used by the P13 contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AttributeValue {
    /// UTF-8 string attribute.
    String(String),
    /// Signed 64-bit integer attribute.
    Int(i64),
    /// Double attribute.
    Double(f64),
    /// Boolean attribute.
    Bool(bool),
}

impl AttributeValue {
    /// Borrow as a string when the value is [`AttributeValue::String`].
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// Return the integer when the value is [`AttributeValue::Int`].
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            _ => None,
        }
    }

    /// Return the double when the value is [`AttributeValue::Double`].
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Double(value) => Some(*value),
            _ => None,
        }
    }

    /// Return the boolean when the value is [`AttributeValue::Bool`].
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

impl From<String> for AttributeValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for AttributeValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<i64> for AttributeValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<u64> for AttributeValue {
    fn from(value: u64) -> Self {
        // Token counts are far below i64::MAX in practice; saturate instead of
        // wrapping so an absurd value can never turn negative in telemetry.
        Self::Int(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

impl From<u32> for AttributeValue {
    fn from(value: u32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<f64> for AttributeValue {
    fn from(value: f64) -> Self {
        Self::Double(value)
    }
}

impl From<bool> for AttributeValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

/// Span attributes for one model call, tool execution or compaction.
///
/// Construct with [`SpanAttributes::model_call`], [`SpanAttributes::tool_call`]
/// or [`SpanAttributes::compaction`], then add optional context with the
/// builder methods. Only set fields are emitted; unset fields are absent from
/// the map rather than serialized as null, so exporters can rely on presence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanAttributes {
    /// `gen_ai.operation.name`; always emitted.
    pub operation_name: String,
    /// `gen_ai.provider.name`.
    pub provider: Option<String>,
    /// `gen_ai.request.model`.
    pub request_model: Option<String>,
    /// `gen_ai.response.model`.
    pub response_model: Option<String>,
    /// `gen_ai.usage.input_tokens`.
    pub input_tokens: Option<u64>,
    /// `gen_ai.usage.output_tokens`.
    pub output_tokens: Option<u64>,
    /// `gen_ai.agent.name`.
    pub agent_name: Option<String>,
    /// `gen_ai.agent.id`.
    pub agent_id: Option<String>,
    /// `gen_ai.conversation.id` (session id).
    pub conversation_id: Option<String>,
    /// `witcode.agent.kind` (`main` / `partner` / `sub`).
    pub agent_kind: Option<AgentKind>,
    /// `witcode.parent_agent.id`.
    pub parent_agent_id: Option<String>,
    /// `witcode.profile.id`.
    pub profile_id: Option<String>,
    /// `witcode.budget.remaining` (USD).
    pub budget_remaining_usd: Option<f64>,
    /// `witcode.cache.hit_ratio` (0.0–1.0).
    pub cache_hit_ratio: Option<f64>,
    /// `witcode.compaction.layer`.
    pub compaction_layer: Option<Layer>,
    /// `witcode.tokens.reclaimed`.
    pub tokens_reclaimed: Option<u64>,
    /// `witcode.operation` (`compact`); absent for ordinary chat spans.
    pub operation: Option<Operation>,
}

impl Default for SpanAttributes {
    fn default() -> Self {
        Self {
            operation_name: OP_CHAT.to_owned(),
            provider: None,
            request_model: None,
            response_model: None,
            input_tokens: None,
            output_tokens: None,
            agent_name: None,
            agent_id: None,
            conversation_id: None,
            agent_kind: None,
            parent_agent_id: None,
            profile_id: None,
            budget_remaining_usd: None,
            cache_hit_ratio: None,
            compaction_layer: None,
            tokens_reclaimed: None,
            operation: None,
        }
    }
}

impl SpanAttributes {
    /// A chat span (`gen_ai.operation.name=chat`).
    #[must_use]
    pub fn model_call() -> Self {
        Self::default()
    }

    /// A tool execution span (`gen_ai.operation.name=execute_tool`).
    #[must_use]
    pub fn tool_call() -> Self {
        Self {
            operation_name: OP_EXECUTE_TOOL.to_owned(),
            ..Self::default()
        }
    }

    /// A compaction span: a chat-model call tagged with
    /// `witcode.operation=compact` and the layer that produced it.
    #[must_use]
    pub fn compaction(layer: Layer, tokens_reclaimed: u64) -> Self {
        Self {
            operation: Some(Operation::Compact),
            compaction_layer: Some(layer),
            tokens_reclaimed: Some(tokens_reclaimed),
            ..Self::default()
        }
    }

    /// Set the provider and requested/actual model.
    #[must_use]
    pub fn with_model(
        mut self,
        provider: impl Into<String>,
        request_model: impl Into<String>,
    ) -> Self {
        self.provider = Some(provider.into());
        self.request_model = Some(request_model.into());
        self
    }

    /// Set the model that actually answered (after routing/failover).
    #[must_use]
    pub fn with_response_model(mut self, model: impl Into<String>) -> Self {
        self.response_model = Some(model.into());
        self
    }

    /// Set input/output token usage.
    #[must_use]
    pub fn with_usage(mut self, input_tokens: u64, output_tokens: u64) -> Self {
        self.input_tokens = Some(input_tokens);
        self.output_tokens = Some(output_tokens);
        self
    }

    /// Set agent identity.
    #[must_use]
    pub fn with_agent(
        mut self,
        agent_id: impl Into<String>,
        agent_name: impl Into<String>,
        kind: AgentKind,
    ) -> Self {
        self.agent_id = Some(agent_id.into());
        self.agent_name = Some(agent_name.into());
        self.agent_kind = Some(kind);
        self
    }

    /// Set the parent agent id (sub-agents only).
    #[must_use]
    pub fn with_parent_agent(mut self, parent_agent_id: impl Into<String>) -> Self {
        self.parent_agent_id = Some(parent_agent_id.into());
        self
    }

    /// Set the conversation (session) id.
    #[must_use]
    pub fn with_conversation(mut self, conversation_id: impl Into<String>) -> Self {
        self.conversation_id = Some(conversation_id.into());
        self
    }

    /// Set the mounted engine profile id.
    #[must_use]
    pub fn with_profile(mut self, profile_id: impl Into<String>) -> Self {
        self.profile_id = Some(profile_id.into());
        self
    }

    /// Set the remaining budget in USD.
    #[must_use]
    pub fn with_budget_remaining(mut self, remaining_usd: f64) -> Self {
        self.budget_remaining_usd = Some(remaining_usd);
        self
    }

    /// Set the cache hit ratio; values outside `0.0..=1.0` are recorded
    /// verbatim (the emitter is expected to normalize) but non-finite values
    /// are dropped by [`Self::to_attributes`].
    #[must_use]
    pub fn with_cache_hit_ratio(mut self, ratio: f64) -> Self {
        self.cache_hit_ratio = Some(ratio);
        self
    }

    /// Convert to the OTel attribute map.
    ///
    /// Keys are stable constants from [`keys`]; the map is a `BTreeMap` so
    /// serialization order is deterministic (useful for snapshot tests and
    /// logs). Empty/blank strings and non-finite doubles are omitted: an
    /// attribute that cannot be represented is better absent than lying.
    #[must_use]
    pub fn to_attributes(&self) -> BTreeMap<String, AttributeValue> {
        let mut attributes = BTreeMap::new();

        attributes.insert(
            keys::GEN_AI_OPERATION_NAME.to_owned(),
            self.operation_name.clone().into(),
        );

        if let Some(value) = non_blank(&self.provider) {
            attributes.insert(keys::GEN_AI_PROVIDER_NAME.to_owned(), value.into());
        }
        if let Some(value) = non_blank(&self.request_model) {
            attributes.insert(keys::GEN_AI_REQUEST_MODEL.to_owned(), value.into());
        }
        if let Some(value) = non_blank(&self.response_model) {
            attributes.insert(keys::GEN_AI_RESPONSE_MODEL.to_owned(), value.into());
        }
        if let Some(value) = self.input_tokens {
            attributes.insert(keys::GEN_AI_USAGE_INPUT_TOKENS.to_owned(), value.into());
        }
        if let Some(value) = self.output_tokens {
            attributes.insert(keys::GEN_AI_USAGE_OUTPUT_TOKENS.to_owned(), value.into());
        }
        if let Some(value) = non_blank(&self.agent_name) {
            attributes.insert(keys::GEN_AI_AGENT_NAME.to_owned(), value.into());
        }
        if let Some(value) = non_blank(&self.agent_id) {
            attributes.insert(keys::GEN_AI_AGENT_ID.to_owned(), value.into());
        }
        if let Some(value) = non_blank(&self.conversation_id) {
            attributes.insert(keys::GEN_AI_CONVERSATION_ID.to_owned(), value.into());
        }
        if let Some(value) = self.agent_kind {
            attributes.insert(keys::WITCODE_AGENT_KIND.to_owned(), value.as_str().into());
        }
        if let Some(value) = non_blank(&self.parent_agent_id) {
            attributes.insert(keys::WITCODE_PARENT_AGENT_ID.to_owned(), value.into());
        }
        if let Some(value) = non_blank(&self.profile_id) {
            attributes.insert(keys::WITCODE_PROFILE_ID.to_owned(), value.into());
        }
        if let Some(value) = self.budget_remaining_usd.filter(|v| v.is_finite()) {
            attributes.insert(keys::WITCODE_BUDGET_REMAINING.to_owned(), value.into());
        }
        if let Some(value) = self.cache_hit_ratio.filter(|v| v.is_finite()) {
            attributes.insert(keys::WITCODE_CACHE_HIT_RATIO.to_owned(), value.into());
        }
        if let Some(value) = self.compaction_layer {
            attributes.insert(
                keys::WITCODE_COMPACTION_LAYER.to_owned(),
                value.as_str().into(),
            );
        }
        if let Some(value) = self.tokens_reclaimed {
            attributes.insert(keys::WITCODE_TOKENS_RECLAIMED.to_owned(), value.into());
        }
        if let Some(value) = self.operation {
            attributes.insert(keys::WITCODE_OPERATION.to_owned(), value.as_str().into());
        }

        attributes
    }

    /// Serialize [`Self::to_attributes`] to a JSON object.
    ///
    /// # Errors
    ///
    /// Returns the `serde_json` error if a value cannot be represented; the
    /// caller may drop the span attributes but must not fail the model call.
    pub fn to_json(&self) -> serde_json::Result<serde_json::Value> {
        serde_json::to_value(self.to_attributes())
    }
}

/// Clone a non-empty, non-whitespace string; used to keep attributes honest.
fn non_blank(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|trimmed| !trimmed.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_span() -> SpanAttributes {
        SpanAttributes::model_call()
            .with_model("openai", "gpt-4.1")
            .with_response_model("gpt-4.1-2025-04-14")
            .with_usage(1_234, 567)
            .with_agent("agent-1", "main-agent", AgentKind::Main)
            .with_conversation("session-9")
            .with_profile("profile-codex")
            .with_budget_remaining(4.25)
            .with_cache_hit_ratio(0.5)
    }

    #[test]
    fn chat_span_emits_all_standard_and_custom_keys() {
        let attributes = full_span().to_attributes();

        assert_eq!(
            attributes
                .get(keys::GEN_AI_OPERATION_NAME)
                .and_then(AttributeValue::as_str),
            Some("chat")
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_PROVIDER_NAME)
                .and_then(AttributeValue::as_str),
            Some("openai")
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_REQUEST_MODEL)
                .and_then(AttributeValue::as_str),
            Some("gpt-4.1")
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_RESPONSE_MODEL)
                .and_then(AttributeValue::as_str),
            Some("gpt-4.1-2025-04-14")
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_USAGE_INPUT_TOKENS)
                .and_then(AttributeValue::as_i64),
            Some(1_234)
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_USAGE_OUTPUT_TOKENS)
                .and_then(AttributeValue::as_i64),
            Some(567)
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_AGENT_NAME)
                .and_then(AttributeValue::as_str),
            Some("main-agent")
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_AGENT_ID)
                .and_then(AttributeValue::as_str),
            Some("agent-1")
        );
        assert_eq!(
            attributes
                .get(keys::GEN_AI_CONVERSATION_ID)
                .and_then(AttributeValue::as_str),
            Some("session-9")
        );
        assert_eq!(
            attributes
                .get(keys::WITCODE_AGENT_KIND)
                .and_then(AttributeValue::as_str),
            Some("main")
        );
        assert_eq!(
            attributes
                .get(keys::WITCODE_PROFILE_ID)
                .and_then(AttributeValue::as_str),
            Some("profile-codex")
        );
        assert!(
            (attributes
                .get(keys::WITCODE_BUDGET_REMAINING)
                .and_then(AttributeValue::as_f64)
                .expect("budget remaining")
                - 4.25)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (attributes
                .get(keys::WITCODE_CACHE_HIT_RATIO)
                .and_then(AttributeValue::as_f64)
                .expect("cache ratio")
                - 0.5)
                .abs()
                < f64::EPSILON
        );
        assert_eq!(attributes.len(), 13);
    }

    #[test]
    fn unset_optionals_are_absent_not_null() {
        let attributes = SpanAttributes::model_call().to_attributes();

        assert_eq!(attributes.len(), 1);
        assert_eq!(
            attributes
                .get(keys::GEN_AI_OPERATION_NAME)
                .and_then(AttributeValue::as_str),
            Some("chat")
        );

        let json = SpanAttributes::model_call().to_json().expect("json");
        assert_eq!(json, serde_json::json!({"gen_ai.operation.name": "chat"}));
    }

    #[test]
    fn tool_span_uses_execute_tool_operation_name() {
        let attributes = SpanAttributes::tool_call()
            .with_agent("agent-2", "sub-agent", AgentKind::Sub)
            .with_parent_agent("agent-1")
            .to_attributes();

        assert_eq!(
            attributes
                .get(keys::GEN_AI_OPERATION_NAME)
                .and_then(AttributeValue::as_str),
            Some("execute_tool")
        );
        assert_eq!(
            attributes
                .get(keys::WITCODE_AGENT_KIND)
                .and_then(AttributeValue::as_str),
            Some("sub")
        );
        assert_eq!(
            attributes
                .get(keys::WITCODE_PARENT_AGENT_ID)
                .and_then(AttributeValue::as_str),
            Some("agent-1")
        );
    }

    #[test]
    fn compaction_span_tags_operation_layer_and_reclaimed_tokens() {
        let attributes = SpanAttributes::compaction(Layer::L2, 4_096).to_attributes();

        assert_eq!(
            attributes
                .get(keys::WITCODE_OPERATION)
                .and_then(AttributeValue::as_str),
            Some(OP_COMPACT)
        );
        assert_eq!(
            attributes
                .get(keys::WITCODE_COMPACTION_LAYER)
                .and_then(AttributeValue::as_str),
            Some("L2")
        );
        assert_eq!(
            attributes
                .get(keys::WITCODE_TOKENS_RECLAIMED)
                .and_then(AttributeValue::as_i64),
            Some(4_096)
        );
        // Compaction is still a model call for OTel purposes.
        assert_eq!(
            attributes
                .get(keys::GEN_AI_OPERATION_NAME)
                .and_then(AttributeValue::as_str),
            Some("chat")
        );
    }

    #[test]
    fn blank_strings_and_non_finite_doubles_are_dropped() {
        let attributes = SpanAttributes::model_call()
            .with_model("  ", "")
            .with_agent("", " ", AgentKind::Main)
            .with_budget_remaining(f64::NAN)
            .with_cache_hit_ratio(f64::INFINITY)
            .to_attributes();

        assert!(!attributes.contains_key(keys::GEN_AI_PROVIDER_NAME));
        assert!(!attributes.contains_key(keys::GEN_AI_REQUEST_MODEL));
        assert!(!attributes.contains_key(keys::GEN_AI_AGENT_ID));
        assert!(!attributes.contains_key(keys::GEN_AI_AGENT_NAME));
        assert!(!attributes.contains_key(keys::WITCODE_BUDGET_REMAINING));
        assert!(!attributes.contains_key(keys::WITCODE_CACHE_HIT_RATIO));
        // Non-blank values on the same builder calls still survive.
        assert_eq!(
            attributes
                .get(keys::WITCODE_AGENT_KIND)
                .and_then(AttributeValue::as_str),
            Some("main")
        );
    }

    #[test]
    fn attributes_json_round_trip_preserves_types() {
        let attributes = full_span().to_attributes();
        let json = serde_json::to_string(&attributes).expect("serialize");
        let decoded: BTreeMap<String, AttributeValue> =
            serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, attributes);
    }

    #[test]
    fn u64_token_conversion_saturates_instead_of_wrapping() {
        let value: AttributeValue = u64::MAX.into();
        assert_eq!(value, AttributeValue::Int(i64::MAX));
    }
}

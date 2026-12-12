//! Semantic validation for settings and provider configurations
//! (decision 0014 §2).
//!
//! Every rule fails closed with [`SettingsError::Invalid`]; credential-like
//! keys are rejected earlier, while parsing (see [`super::store`]).

use super::error::SettingsError;
use super::schema::{
    PricingConfig, ProviderConfig, Settings, MAX_PROVIDER_ID_LEN, MAX_SYSTEM_PROMPT_CHARS,
    SETTINGS_VERSION,
};

/// Recognised cost classes (kept in sync with `witcode_llm::types::CostClass`).
const COST_CLASSES: [&str; 3] = ["frontier", "standard", "economy"];

fn invalid(field: &'static str, message: impl Into<String>) -> SettingsError {
    SettingsError::Invalid {
        field,
        message: message.into(),
    }
}

impl Settings {
    /// Validates the whole document.
    ///
    /// `max_steps_per_turn` is clamped by [`Settings::normalize`], not rejected
    /// here; every other rule is a hard failure.
    ///
    /// # Errors
    ///
    /// - [`SettingsError::UnsupportedVersion`] for `version != 1`;
    /// - [`SettingsError::Invalid`] for any invalid field.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.version != SETTINGS_VERSION {
            return Err(SettingsError::UnsupportedVersion {
                version: self.version,
            });
        }

        if self.system_prompt.chars().count() > MAX_SYSTEM_PROMPT_CHARS {
            return Err(invalid(
                "system_prompt",
                format!("must be at most {MAX_SYSTEM_PROMPT_CHARS} characters"),
            ));
        }

        if let Some(budget) = self.session_budget_usd {
            if !budget.is_finite() || budget <= 0.0 {
                return Err(invalid(
                    "session_budget_usd",
                    "must be a finite positive number when set",
                ));
            }
        }

        if !self.memory_policy.min_score.is_finite()
            || !(0.0..=1.0).contains(&self.memory_policy.min_score)
        {
            return Err(invalid(
                "memory_policy.min_score",
                "must be finite and within 0..=1",
            ));
        }
        self.memory_policy
            .validate()
            .map_err(|error| invalid("memory_policy", error.to_string()))?;
        if !(1..=50).contains(&self.memory_policy.inject_top_k) {
            return Err(invalid(
                "memory_policy.inject_top_k",
                "must be within 1..=50",
            ));
        }

        let mut ids: Vec<&str> = Vec::with_capacity(self.providers.len());
        for provider in &self.providers {
            provider.validate()?;
            if ids.contains(&provider.id.as_str()) {
                return Err(invalid(
                    "providers.id",
                    format!("duplicate provider id: {}", provider.id),
                ));
            }
            ids.push(provider.id.as_str());
        }

        if let Some(active) = self.active_provider.as_deref() {
            if !ids.contains(&active) {
                return Err(invalid(
                    "active_provider",
                    format!("provider {active} is not configured"),
                ));
            }
        }

        Ok(())
    }
}

impl ProviderConfig {
    /// Validates a single provider entry.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Invalid`] naming the offending field.
    pub fn validate(&self) -> Result<(), SettingsError> {
        validate_provider_id(&self.id)?;

        if self.model.trim().is_empty() {
            return Err(invalid("model", "must not be empty"));
        }

        validate_base_url(&self.base_url)?;

        if self.context_window == 0 {
            return Err(invalid("context_window", "must be greater than zero"));
        }
        if self.max_input_tokens == 0 {
            return Err(invalid(
                "max_input_tokens",
                "must be greater than zero (omit it to default to context_window)",
            ));
        }
        if self.max_input_tokens > self.context_window {
            return Err(invalid(
                "max_input_tokens",
                "must not exceed context_window",
            ));
        }
        if self.max_output_tokens == 0 {
            return Err(invalid("max_output_tokens", "must be greater than zero"));
        }
        if self.max_output_tokens > self.context_window {
            return Err(invalid(
                "max_output_tokens",
                "must not exceed context_window",
            ));
        }

        if !COST_CLASSES.contains(&self.cost_class.as_str()) {
            return Err(invalid(
                "cost_class",
                "must be one of frontier, standard, economy",
            ));
        }

        if self.request_timeout_secs == 0 {
            return Err(invalid("request_timeout_secs", "must be greater than zero"));
        }
        if self.stream_idle_timeout_secs == 0 {
            return Err(invalid(
                "stream_idle_timeout_secs",
                "must be greater than zero",
            ));
        }

        self.pricing.validate()?;

        // Protocol is an enum, so no additional protocol-specific rule exists
        // beyond what deserialization already enforces.
        Ok(())
    }
}

impl PricingConfig {
    /// Validates per-million-token prices and the pricing header.
    ///
    /// All four prices must be finite and non-negative (all-zero is valid and
    /// means "pricing not configured"). `currency` must be exactly three
    /// uppercase ASCII letters and `version` must be non-empty after trimming.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Invalid`] naming the offending `pricing.*` field.
    pub fn validate(&self) -> Result<(), SettingsError> {
        for (field, value) in [
            ("pricing.input_per_mtok", self.input_per_mtok),
            ("pricing.cached_input_per_mtok", self.cached_input_per_mtok),
            ("pricing.cache_write_per_mtok", self.cache_write_per_mtok),
            ("pricing.output_per_mtok", self.output_per_mtok),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(invalid(field, "must be a finite non-negative number"));
            }
        }

        if self.currency.len() != 3 || !self.currency.bytes().all(|byte| byte.is_ascii_uppercase())
        {
            return Err(invalid(
                "pricing.currency",
                "must be exactly three uppercase ASCII letters",
            ));
        }

        if self.version.trim().is_empty() {
            return Err(invalid("pricing.version", "must not be empty"));
        }

        Ok(())
    }
}

fn validate_provider_id(id: &str) -> Result<(), SettingsError> {
    if id.is_empty() {
        return Err(invalid("providers.id", "must not be empty"));
    }
    if id.chars().count() > MAX_PROVIDER_ID_LEN {
        return Err(invalid(
            "providers.id",
            format!("must be at most {MAX_PROVIDER_ID_LEN} characters"),
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(invalid(
            "providers.id",
            "must match [a-z0-9-] (lowercase letters, digits, hyphen)",
        ));
    }
    Ok(())
}

/// Requires an absolute `http(s)` URL without userinfo or fragment.
fn validate_base_url(base_url: &str) -> Result<(), SettingsError> {
    if base_url.trim() != base_url || base_url.chars().any(char::is_whitespace) {
        return Err(invalid("base_url", "must not contain whitespace"));
    }

    let rest = base_url
        .strip_prefix("https://")
        .or_else(|| base_url.strip_prefix("http://"))
        .ok_or_else(|| invalid("base_url", "must start with http:// or https://"))?;

    if rest.contains('#') {
        return Err(invalid("base_url", "must not contain a fragment"));
    }

    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(invalid("base_url", "must include a host"));
    }
    if authority.contains('@') {
        return Err(invalid("base_url", "must not contain userinfo"));
    }

    let host = if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: `[::1]` or `[::1]:8080`.
        match rest.split_once(']') {
            Some((host, _)) => host,
            None => return Err(invalid("base_url", "has an unterminated IPv6 host")),
        }
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        return Err(invalid("base_url", "must include a host"));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]

    use super::*;
    use crate::settings::ProviderProtocol;

    fn provider() -> ProviderConfig {
        ProviderConfig {
            id: "local".to_owned(),
            display_name: "Local".to_owned(),
            protocol: ProviderProtocol::OpenAiCompatible,
            base_url: "http://127.0.0.1:8080".to_owned(),
            model: "mock".to_owned(),
            context_window: 8_192,
            max_input_tokens: 8_192,
            max_output_tokens: 1_024,
            cost_class: "economy".to_owned(),
            request_timeout_secs: 30,
            stream_idle_timeout_secs: 30,
            pricing: PricingConfig::default(),
            embedding_model: None,
        }
    }

    #[test]
    fn accepts_reference_provider() {
        let mut settings = Settings::default();
        settings.providers.push(provider());
        settings.active_provider = Some("local".to_owned());
        settings.validate().expect("valid settings");
    }

    #[test]
    fn base_url_accepts_https_paths_queries_and_ipv6() {
        for url in [
            "https://api.anthropic.com",
            "https://example.com/proxy",
            "https://example.com?tenant=1",
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
        ] {
            let mut p = provider();
            p.base_url = url.to_owned();
            p.validate()
                .unwrap_or_else(|err| panic!("{url} rejected: {err}"));
        }
    }

    #[test]
    fn base_url_rejects_unsafe_shapes() {
        for url in [
            "",
            "api.anthropic.com",
            "ftp://example.com",
            "https://",
            "https://user:secret@example.com",
            "https://example.com/path#fragment",
            "https://exa mple.com",
            "https://:8080",
            "https://[::1",
        ] {
            let mut p = provider();
            p.base_url = url.to_owned();
            assert!(p.validate().is_err(), "{url} must be rejected");
        }
    }

    #[test]
    fn provider_id_requires_lowercase_charset_and_length() {
        for id in ["", "Upper", "with space", "under_score", "dot.ted"] {
            let mut p = provider();
            p.id = id.to_owned();
            assert!(p.validate().is_err(), "{id} must be rejected");
        }

        let mut p = provider();
        p.id = "a".repeat(MAX_PROVIDER_ID_LEN);
        p.validate().expect("40 characters are accepted");

        p.id.push('a');
        assert!(p.validate().is_err(), "41 characters must be rejected");
    }

    #[test]
    fn duplicate_ids_and_dangling_active_provider_are_rejected() {
        let mut settings = Settings::default();
        settings.providers = vec![provider(), provider()];
        assert!(settings.validate().is_err());

        let mut settings = Settings::default();
        settings.providers = vec![provider()];
        settings.active_provider = Some("missing".to_owned());
        assert!(settings.validate().is_err());
    }

    #[test]
    fn token_limits_must_fit_the_context_window() {
        let mut p = provider();
        p.context_window = 0;
        assert!(p.validate().is_err());

        let mut p = provider();
        p.max_input_tokens = 0;
        assert!(p.validate().is_err());

        let mut p = provider();
        p.max_input_tokens = p.context_window + 1;
        assert!(p.validate().is_err());

        let mut p = provider();
        p.max_output_tokens = 0;
        assert!(p.validate().is_err());

        let mut p = provider();
        p.max_output_tokens = p.context_window + 1;
        assert!(p.validate().is_err());
    }

    #[test]
    fn cost_class_and_timeouts_are_closed_sets() {
        let mut p = provider();
        p.cost_class = "premium".to_owned();
        assert!(p.validate().is_err());

        let mut p = provider();
        p.request_timeout_secs = 0;
        assert!(p.validate().is_err());

        let mut p = provider();
        p.stream_idle_timeout_secs = 0;
        assert!(p.validate().is_err());
    }

    #[test]
    fn budget_must_be_finite_and_positive() {
        for budget in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut settings = Settings::default();
            settings.session_budget_usd = Some(budget);
            assert!(settings.validate().is_err(), "{budget} must be rejected");
        }

        let mut settings = Settings::default();
        settings.session_budget_usd = Some(1.5);
        settings.validate().expect("positive budget is accepted");
    }

    #[test]
    fn system_prompt_is_bounded() {
        let mut settings = Settings::default();
        settings.system_prompt = "x".repeat(MAX_SYSTEM_PROMPT_CHARS);
        settings.validate().expect("exactly 64k characters");

        settings.system_prompt.push('x');
        assert!(settings.validate().is_err());
    }

    #[test]
    fn version_must_match() {
        let mut settings = Settings::default();
        settings.version = 2;
        assert!(matches!(
            settings.validate(),
            Err(SettingsError::UnsupportedVersion { version: 2 })
        ));
    }
}

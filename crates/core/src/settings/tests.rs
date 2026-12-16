//! Unit tests for the settings model, validation, secret guard and store
//! (decision 0014 §2, §7-A).

// Tests intentionally build a default document and then tweak one field to make
// each rejection case obvious.
#![allow(clippy::field_reassign_with_default)]

use std::fs;

use serde_json::json;
use tempfile::tempdir;

use super::schema::LEGACY_DEFAULT_SYSTEM_PROMPT;
use super::{
    PricingConfig, ProviderConfig, ProviderProtocol, Settings, SettingsError, SettingsStore,
    DEFAULT_CONTEXT_WINDOW, DEFAULT_COST_CLASS, DEFAULT_MAX_OUTPUT_TOKENS,
    DEFAULT_MAX_STEPS_PER_TURN, DEFAULT_PRICING_CURRENCY, DEFAULT_PRICING_VERSION,
    DEFAULT_REQUEST_TIMEOUT_SECS, DEFAULT_STREAM_IDLE_TIMEOUT_SECS, DEFAULT_SYSTEM_PROMPT,
    MAX_MAX_STEPS_PER_TURN, MAX_SYSTEM_PROMPT_CHARS, MIN_MAX_STEPS_PER_TURN, SETTINGS_VERSION,
};

fn provider() -> ProviderConfig {
    ProviderConfig {
        id: "local".to_owned(),
        display_name: "Local mock".to_owned(),
        protocol: ProviderProtocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:8080".to_owned(),
        model: "mock-model".to_owned(),
        context_window: 16_384,
        max_input_tokens: 15_000,
        max_output_tokens: 2_048,
        cost_class: "economy".to_owned(),
        request_timeout_secs: 30,
        stream_idle_timeout_secs: 20,
        pricing: PricingConfig::default(),
        embedding_model: None,
    }
}

fn sample_settings() -> Settings {
    Settings {
        version: SETTINGS_VERSION,
        active_provider: Some("local".to_owned()),
        providers: vec![provider()],
        workspace_root: Some("C:/work/demo".to_owned()),
        session_budget_usd: Some(2.5),
        max_steps_per_turn: 8,
        system_prompt: "custom prompt".to_owned(),
        memory_policy: crate::memory::MemoryPolicy::default(),
        streaming_enabled: false,
    }
}

fn write_raw(store: &SettingsStore, text: &str) {
    if let Some(parent) = store.path().parent() {
        fs::create_dir_all(parent).expect("create data root");
    }
    fs::write(store.path(), text).expect("write raw settings");
}

#[test]
fn defaults_match_the_contract() {
    let settings = Settings::default();
    assert_eq!(settings.version, 1);
    assert_eq!(settings.active_provider, None);
    assert!(settings.providers.is_empty());
    assert_eq!(settings.workspace_root, None);
    assert_eq!(settings.session_budget_usd, None);
    assert_eq!(settings.max_steps_per_turn, 16);
    assert!(!settings.system_prompt.is_empty());
    assert_eq!(
        settings.memory_policy,
        crate::memory::MemoryPolicy::default()
    );
    assert!(
        settings.streaming_enabled,
        "streaming defaults to enabled (P20)"
    );
    settings.validate().expect("defaults are valid");
}

#[test]
fn streaming_enabled_defaults_to_true_and_round_trips() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    // Older settings files omit the field: streaming stays on.
    write_raw(&store, r#"{"version":1,"providers":[]}"#);
    assert!(store.load().expect("load").streaming_enabled);

    let mut settings = Settings::default();
    settings.streaming_enabled = false;
    store.save(&settings).expect("save");
    assert!(!store.load().expect("load").streaming_enabled);

    let raw = fs::read_to_string(store.path()).expect("read settings");
    let persisted: serde_json::Value = serde_json::from_str(&raw).expect("settings JSON");
    assert_eq!(
        persisted.get("streaming_enabled"),
        Some(&serde_json::Value::Bool(false)),
        "field must be persisted under its frozen name: {raw}"
    );
}

#[test]
fn missing_file_loads_defaults() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(&dir.path().join("does-not-exist"));
    assert!(store.path().ends_with("settings.json"));
    assert_eq!(store.load().expect("defaults"), Settings::default());
}

#[test]
fn round_trip_preserves_every_field() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let settings = sample_settings();

    store.save(&settings).expect("save");
    let loaded = store.load().expect("load");

    assert_eq!(loaded, settings);
}

#[test]
fn save_creates_missing_parent_directories() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(&dir.path().join("nested").join("data"));
    store.save(&Settings::default()).expect("save");
    assert!(store.path().is_file());
}

#[test]
fn omitted_provider_fields_get_contract_defaults() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    write_raw(
        &store,
        r#"{
            "version": 1,
            "providers": [{
                "id": "claude",
                "protocol": "anthropic",
                "base_url": "https://api.anthropic.com",
                "model": "claude-sonnet"
            }]
        }"#,
    );

    let settings = store.load().expect("load");
    let provider = &settings.providers[0];
    assert_eq!(provider.display_name, "");
    assert_eq!(provider.context_window, DEFAULT_CONTEXT_WINDOW);
    assert_eq!(provider.max_input_tokens, DEFAULT_CONTEXT_WINDOW);
    assert_eq!(provider.max_output_tokens, DEFAULT_MAX_OUTPUT_TOKENS);
    assert_eq!(provider.cost_class, DEFAULT_COST_CLASS);
    assert_eq!(provider.request_timeout_secs, DEFAULT_REQUEST_TIMEOUT_SECS);
    assert_eq!(
        provider.stream_idle_timeout_secs,
        DEFAULT_STREAM_IDLE_TIMEOUT_SECS
    );
    assert_eq!(settings.max_steps_per_turn, DEFAULT_MAX_STEPS_PER_TURN);
}

#[test]
fn zero_max_input_tokens_defaults_to_the_context_window() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    write_raw(
        &store,
        r#"{
            "version": 1,
            "providers": [{
                "id": "p",
                "protocol": "openai_compatible",
                "base_url": "http://localhost:9000",
                "model": "m",
                "context_window": 4096,
                "max_input_tokens": 0,
                "max_output_tokens": 512
            }]
        }"#,
    );

    let settings = store.load().expect("load");
    assert_eq!(settings.providers[0].max_input_tokens, 4096);
}

#[test]
fn step_budget_is_clamped_on_load_and_save() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    write_raw(
        &store,
        r#"{"version":1,"providers":[],"max_steps_per_turn":0}"#,
    );
    assert_eq!(
        store.load().expect("load").max_steps_per_turn,
        MIN_MAX_STEPS_PER_TURN
    );

    write_raw(
        &store,
        r#"{"version":1,"providers":[],"max_steps_per_turn":999}"#,
    );
    assert_eq!(
        store.load().expect("load").max_steps_per_turn,
        MAX_MAX_STEPS_PER_TURN
    );

    let mut settings = Settings::default();
    settings.max_steps_per_turn = 0;
    store.save(&settings).expect("save");
    assert_eq!(store.load().expect("load").max_steps_per_turn, 1);
}

#[test]
fn rejects_duplicate_and_invalid_provider_ids() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let mut settings = Settings::default();
    settings.providers = vec![provider(), provider()];
    assert!(matches!(
        store.save(&settings),
        Err(SettingsError::Invalid {
            field: "providers.id",
            ..
        })
    ));

    for id in ["", "UPPER", "with space", "sym_bol"] {
        let mut settings = Settings::default();
        let mut p = provider();
        p.id = id.to_owned();
        settings.providers.push(p);
        assert!(store.save(&settings).is_err(), "{id} must be rejected");
    }
}

#[test]
fn rejects_invalid_base_urls() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    for url in [
        "",
        "api.example.com",
        "ftp://example.com",
        "https://user:pass@example.com",
        "https://example.com/path#frag",
    ] {
        let mut settings = Settings::default();
        let mut p = provider();
        p.base_url = url.to_owned();
        settings.providers.push(p);
        assert!(
            matches!(
                store.save(&settings),
                Err(SettingsError::Invalid {
                    field: "base_url",
                    ..
                })
            ),
            "{url} must be rejected"
        );
    }
}

#[test]
fn rejects_dangling_active_provider_and_invalid_budget() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let mut settings = Settings::default();
    settings.providers = vec![provider()];
    settings.active_provider = Some("missing".to_owned());
    assert!(store.save(&settings).is_err());

    let mut settings = Settings::default();
    settings.session_budget_usd = Some(0.0);
    assert!(store.save(&settings).is_err());
}

#[test]
fn rejects_secret_looking_keys_recursively() {
    for key in [
        "api_key",
        "apiKey",
        "API_KEY",
        "access_token",
        "client_secret",
        "password",
    ] {
        let dir = tempdir().expect("tempdir");
        let store = SettingsStore::new(dir.path());
        let raw = format!(
            r#"{{"version":1,"providers":[],"nested":[{{"{key}":"sk-should-not-be-here"}}]}}"#
        );
        write_raw(&store, &raw);

        match store.load() {
            Err(SettingsError::SecretInSettings { key: reported }) => {
                assert_eq!(reported, key);
                assert!(!format!("{reported:?}").contains("sk-should-not-be-here"));
            }
            other => panic!("expected SecretInSettings for {key}, got {other:?}"),
        }
    }
}

#[test]
fn token_limit_keys_are_not_mistaken_for_credentials() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    write_raw(
        &store,
        r#"{
            "version": 1,
            "providers": [{
                "id": "p",
                "protocol": "openai_compatible",
                "base_url": "http://localhost:9000",
                "model": "m",
                "context_window": 4096,
                "max_input_tokens": 4096,
                "max_output_tokens": 512
            }],
            "max_steps_per_turn": 4
        }"#,
    );

    let settings = store.load().expect("token limits are not secrets");
    assert_eq!(settings.providers[0].max_output_tokens, 512);
}

#[test]
fn unsupported_version_and_bad_json_are_rejected() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    write_raw(&store, r#"{"version":2,"providers":[]}"#);
    assert!(matches!(
        store.load(),
        Err(SettingsError::UnsupportedVersion { version: 2 })
    ));

    write_raw(&store, "{not json");
    assert!(matches!(store.load(), Err(SettingsError::Parse { .. })));

    fs::write(store.path(), [0xff, 0xfe, 0x00]).expect("write non-utf8");
    assert!(matches!(store.load(), Err(SettingsError::Parse { .. })));
}

#[test]
fn failed_save_keeps_the_previous_file() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    store.save(&sample_settings()).expect("initial save");

    let mut invalid = Settings::default();
    let mut p = provider();
    p.base_url = "not-a-url".to_owned();
    invalid.providers.push(p);
    assert!(store.save(&invalid).is_err());

    let loaded = store.load().expect("previous file is intact");
    assert_eq!(loaded, sample_settings());
}

#[test]
fn failed_validation_does_not_create_a_file() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let mut invalid = Settings::default();
    let mut p = provider();
    p.model = String::new();
    invalid.providers.push(p);
    assert!(store.save(&invalid).is_err());
    assert!(!store.path().exists());
}

#[test]
fn atomic_write_leaves_no_temporary_files() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    store.save(&Settings::default()).expect("first save");
    store.save(&sample_settings()).expect("second save");

    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
}

#[test]
fn protocol_wire_names_are_stable_and_accept_legacy_alias() {
    assert_eq!(
        serde_json::to_value(ProviderProtocol::OpenAiCompatible).unwrap(),
        json!("openai_compatible")
    );
    assert_eq!(
        serde_json::to_value(ProviderProtocol::Anthropic).unwrap(),
        json!("anthropic")
    );
    assert_eq!(
        serde_json::from_value::<ProviderProtocol>(json!("open_ai_compatible")).unwrap(),
        ProviderProtocol::OpenAiCompatible
    );
    assert_eq!(
        serde_json::from_value::<ProviderProtocol>(json!("openai-compatible")).unwrap(),
        ProviderProtocol::OpenAiCompatible
    );
}

#[test]
fn missing_pricing_field_loads_zero_defaults() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    write_raw(
        &store,
        r#"{
            "version": 1,
            "providers": [{
                "id": "local",
                "protocol": "openai_compatible",
                "base_url": "http://127.0.0.1:8080",
                "model": "mock",
                "context_window": 8192,
                "max_input_tokens": 8192,
                "max_output_tokens": 1024
            }]
        }"#,
    );

    let settings = store.load().expect("load");
    let pricing = &settings.providers[0].pricing;
    assert_eq!(*pricing, PricingConfig::default());
    assert_eq!(pricing.input_per_mtok, 0.0);
    assert_eq!(pricing.cached_input_per_mtok, 0.0);
    assert_eq!(pricing.cache_write_per_mtok, 0.0);
    assert_eq!(pricing.output_per_mtok, 0.0);
    assert_eq!(pricing.currency, DEFAULT_PRICING_CURRENCY);
    assert_eq!(pricing.version, DEFAULT_PRICING_VERSION);
}

#[test]
fn pricing_round_trips_through_json() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let mut settings = sample_settings();
    settings.providers[0].pricing = PricingConfig {
        input_per_mtok: 3.0,
        cached_input_per_mtok: 0.3,
        cache_write_per_mtok: 3.75,
        output_per_mtok: 15.0,
        currency: "USD".to_owned(),
        version: "user-v1".to_owned(),
    };

    store.save(&settings).expect("save");
    assert_eq!(store.load().expect("load"), settings);
}

#[test]
fn all_zero_pricing_is_valid() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let mut settings = Settings::default();
    settings.providers.push(provider());

    settings
        .validate()
        .expect("zero pricing means not configured");
    store.save(&settings).expect("save");
    assert_eq!(
        store.load().expect("load").providers[0].pricing,
        PricingConfig::default()
    );
}

#[test]
fn invalid_prices_are_rejected_with_field_names() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let bad_prices = [
        (
            "pricing.input_per_mtok",
            PricingConfig {
                input_per_mtok: -0.01,
                ..PricingConfig::default()
            },
        ),
        (
            "pricing.cached_input_per_mtok",
            PricingConfig {
                cached_input_per_mtok: f64::NAN,
                ..PricingConfig::default()
            },
        ),
        (
            "pricing.cache_write_per_mtok",
            PricingConfig {
                cache_write_per_mtok: f64::INFINITY,
                ..PricingConfig::default()
            },
        ),
        (
            "pricing.output_per_mtok",
            PricingConfig {
                output_per_mtok: f64::NEG_INFINITY,
                ..PricingConfig::default()
            },
        ),
        (
            "pricing.output_per_mtok",
            PricingConfig {
                output_per_mtok: -1.0,
                ..PricingConfig::default()
            },
        ),
    ];

    for (expected_field, pricing) in bad_prices {
        let mut settings = sample_settings();
        settings.providers[0].pricing = pricing;
        match store.save(&settings) {
            Err(SettingsError::Invalid { field, .. }) => assert_eq!(field, expected_field),
            other => panic!("expected Invalid for {expected_field}, got {other:?}"),
        }
    }
}

#[test]
fn invalid_pricing_currency_and_version_are_rejected() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    for currency in ["", "usd", "US", "USDX", "12A", "ÜSD"] {
        let mut settings = sample_settings();
        settings.providers[0].pricing.currency = currency.to_owned();
        match store.save(&settings) {
            Err(SettingsError::Invalid { field, .. }) => assert_eq!(field, "pricing.currency"),
            other => panic!("expected pricing.currency rejection for {currency:?}, got {other:?}"),
        }
    }

    for version in ["", "   "] {
        let mut settings = sample_settings();
        settings.providers[0].pricing.version = version.to_owned();
        match store.save(&settings) {
            Err(SettingsError::Invalid { field, .. }) => assert_eq!(field, "pricing.version"),
            other => panic!("expected pricing.version rejection for {version:?}, got {other:?}"),
        }
    }
}

#[test]
fn omitted_memory_policy_loads_contract_defaults() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    write_raw(&store, r#"{"version":1,"providers":[]}"#);

    let settings = store.load().expect("load");
    assert_eq!(
        settings.memory_policy,
        crate::memory::MemoryPolicy::default()
    );
    assert_eq!(settings.memory_policy.inject_top_k, 10);
    assert!((settings.memory_policy.min_score - 0.7).abs() < f64::EPSILON);
}

#[test]
fn memory_policy_round_trips_through_settings_json() {
    use crate::memory::{MemoryAutoExtract, MemoryScope};

    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let mut settings = sample_settings();
    settings.memory_policy.auto_extract = MemoryAutoExtract::Off;
    settings.memory_policy.require_review = true;
    settings.memory_policy.inject_top_k = 3;
    settings.memory_policy.min_score = 0.35;
    settings.memory_policy.incognito_default = true;
    settings.memory_policy.scopes_enabled = vec![MemoryScope::User, MemoryScope::Project];

    store.save(&settings).expect("save");
    let loaded = store.load().expect("load");
    assert_eq!(loaded.memory_policy, settings.memory_policy);
}

#[test]
fn invalid_memory_policy_values_are_rejected() {
    let mut settings = Settings::default();
    settings.memory_policy.min_score = 1.5;
    match settings.validate() {
        Err(SettingsError::Invalid { field, .. }) => {
            assert_eq!(field, "memory_policy.min_score");
        }
        other => panic!("min_score must be rejected, got {other:?}"),
    }

    let mut settings = Settings::default();
    settings.memory_policy.inject_top_k = 0;
    match settings.validate() {
        Err(SettingsError::Invalid { field, .. }) => {
            assert_eq!(field, "memory_policy.inject_top_k");
        }
        other => panic!("zero top_k must be rejected, got {other:?}"),
    }

    let mut settings = Settings::default();
    settings.memory_policy.inject_top_k = 51;
    match settings.validate() {
        Err(SettingsError::Invalid { field, .. }) => {
            assert_eq!(field, "memory_policy.inject_top_k");
        }
        other => panic!("top_k > 50 must be rejected, got {other:?}"),
    }

    let mut settings = Settings::default();
    settings.memory_policy.min_score = 0.5;
    settings.memory_policy.inject_top_k = 50;
    settings.validate().expect("boundary values are valid");
}

// ---------------------------------------------------------------------------
// Default system prompt (Claude Code Chinese prompt) and legacy migration
// ---------------------------------------------------------------------------

#[test]
fn default_and_omitted_system_prompt_use_the_chinese_default() {
    let settings = Settings::default();
    assert_eq!(settings.system_prompt, DEFAULT_SYSTEM_PROMPT);
    settings.validate().expect("default prompt validates");

    let omitted: Settings = serde_json::from_value(json!({})).expect("empty object uses defaults");
    assert_eq!(omitted.system_prompt, DEFAULT_SYSTEM_PROMPT);

    let len = DEFAULT_SYSTEM_PROMPT.chars().count();
    assert!(len > 0, "default prompt must not be empty");
    assert!(
        len * 4 < MAX_SYSTEM_PROMPT_CHARS,
        "default prompt ({len} chars) must stay well below the {MAX_SYSTEM_PROMPT_CHARS}-char cap"
    );
}

#[test]
fn default_system_prompt_has_resolved_chinese_sections() {
    for heading in ["# 语调和风格", "# 专业客观性", "# 工具使用策略"] {
        assert!(
            DEFAULT_SYSTEM_PROMPT.contains(heading),
            "missing heading `{heading}`"
        );
    }
    assert!(
        !DEFAULT_SYSTEM_PROMPT.contains("${"),
        "resolved prompt must not contain template placeholders"
    );
    for tool in ["read_file", "edit", "write_file", "shell_exec"] {
        assert!(
            DEFAULT_SYSTEM_PROMPT.contains(tool),
            "missing mapped WitCode tool name `{tool}`"
        );
    }
}

#[test]
fn load_migrates_legacy_default_system_prompt() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let mut value = serde_json::to_value(Settings::default()).expect("serialize settings");
    value["system_prompt"] = json!(LEGACY_DEFAULT_SYSTEM_PROMPT);
    write_raw(&store, &value.to_string());

    let loaded = store.load().expect("load migrates legacy prompt");
    assert_eq!(loaded.system_prompt, DEFAULT_SYSTEM_PROMPT);
    assert_ne!(loaded.system_prompt, LEGACY_DEFAULT_SYSTEM_PROMPT);
}

#[test]
fn load_preserves_custom_system_prompt() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let mut settings = Settings::default();
    settings.system_prompt = "custom prompt".to_owned();
    store.save(&settings).expect("save");
    assert_eq!(store.load().expect("load").system_prompt, "custom prompt");

    // Also for a hand-written file that contains the custom prompt verbatim.
    let mut value = serde_json::to_value(Settings::default()).expect("serialize settings");
    value["system_prompt"] = json!("another custom prompt");
    write_raw(&store, &value.to_string());
    assert_eq!(
        store.load().expect("load").system_prompt,
        "another custom prompt"
    );
}

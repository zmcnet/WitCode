//! H1-D settings store integration tests (decision 0014 §2, §7).
//!
//! Exercises the public `witcode_core::settings` surface only: defaults,
//! JSON round-trip, atomic write, validation rejections and the "no secrets in
//! settings.json" scanner. All files live in per-test temporary directories.

use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use witcode_core::settings::{
    PricingConfig, ProviderConfig, ProviderProtocol, Settings, SettingsError, SettingsStore,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn provider(id: &str) -> ProviderConfig {
    ProviderConfig {
        id: id.to_owned(),
        display_name: "Test Provider".to_owned(),
        protocol: ProviderProtocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:8080".to_owned(),
        model: "mock-model".to_owned(),
        context_window: 32_000,
        max_input_tokens: 24_000,
        max_output_tokens: 4_096,
        cost_class: "standard".to_owned(),
        request_timeout_secs: 30,
        stream_idle_timeout_secs: 15,
        pricing: PricingConfig::default(),
        embedding_model: None,
    }
}

fn valid_settings() -> Settings {
    Settings {
        version: 1,
        active_provider: Some("local".to_owned()),
        providers: vec![provider("local")],
        workspace_root: Some("workspace".to_owned()),
        session_budget_usd: Some(2.5),
        max_steps_per_turn: 8,
        system_prompt: "You are a test assistant.".to_owned(),
        memory_policy: witcode_core::memory::MemoryPolicy::default(),
        streaming_enabled: true,
    }
}

fn write_settings_file(dir: &Path, value: &Value) {
    fs::write(
        dir.join("settings.json"),
        serde_json::to_vec_pretty(value).expect("serialize settings fixture"),
    )
    .expect("write settings fixture");
}

fn assert_invalid(label: &str, settings: &Settings) {
    match settings.validate() {
        Ok(()) => panic!("`{label}` should be rejected by validate()"),
        Err(error) => {
            assert!(
                !format!("{error:?}").contains("sk-should-not-appear"),
                "validation error leaked secret material"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Defaults and round-trip
// ---------------------------------------------------------------------------

#[test]
fn defaults_are_usable_and_budget_free() {
    let settings = Settings::default();

    assert_eq!(settings.version, 1);
    assert!(settings.active_provider.is_none());
    assert!(settings.providers.is_empty());
    assert!(settings.workspace_root.is_none());
    assert!(settings.session_budget_usd.is_none());
    assert_eq!(settings.max_steps_per_turn, 16);
    assert!(
        !settings.system_prompt.trim().is_empty(),
        "the default system prompt must be a non-empty built-in prompt"
    );
    settings.validate().expect("defaults must validate");
}

#[test]
fn missing_file_loads_defaults() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let loaded = store.load().expect("missing settings must load defaults");

    assert_eq!(loaded.version, 1);
    assert!(loaded.active_provider.is_none());
    assert!(loaded.providers.is_empty());
    assert_eq!(loaded.max_steps_per_turn, 16);
    assert!(!loaded.system_prompt.trim().is_empty());
}

#[test]
fn save_load_round_trips_every_field() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let settings = valid_settings();

    store.save(&settings).expect("save succeeds");
    let loaded = store.load().expect("load succeeds");

    assert_eq!(loaded.version, settings.version);
    assert_eq!(loaded.active_provider.as_deref(), Some("local"));
    assert_eq!(loaded.workspace_root.as_deref(), Some("workspace"));
    assert_eq!(loaded.session_budget_usd, Some(2.5));
    assert_eq!(loaded.max_steps_per_turn, 8);
    assert_eq!(loaded.system_prompt, "You are a test assistant.");
    assert_eq!(loaded.providers.len(), 1);

    let saved = &loaded.providers[0];
    assert_eq!(saved.id, "local");
    assert_eq!(saved.display_name, "Test Provider");
    assert!(matches!(saved.protocol, ProviderProtocol::OpenAiCompatible));
    assert_eq!(saved.base_url, "http://127.0.0.1:8080");
    assert_eq!(saved.model, "mock-model");
    assert_eq!(saved.context_window, 32_000);
    assert_eq!(saved.max_input_tokens, 24_000);
    assert_eq!(saved.max_output_tokens, 4_096);
    assert_eq!(saved.cost_class, "standard");
    assert_eq!(saved.request_timeout_secs, 30);
    assert_eq!(saved.stream_idle_timeout_secs, 15);
}

#[test]
fn provider_fields_fall_back_to_documented_defaults() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let mut value = serde_json::to_value(valid_settings()).expect("serialize settings");
    let provider = value["providers"][0]
        .as_object_mut()
        .expect("provider must be an object");
    for field in [
        "context_window",
        "max_input_tokens",
        "max_output_tokens",
        "request_timeout_secs",
        "stream_idle_timeout_secs",
    ] {
        provider.remove(field);
    }
    write_settings_file(dir.path(), &value);

    let loaded = store.load().expect("load succeeds with omitted defaults");
    let provider = &loaded.providers[0];

    assert_eq!(provider.context_window, 128_000);
    assert_eq!(provider.max_input_tokens, 128_000);
    assert_eq!(provider.max_output_tokens, 8_192);
    assert_eq!(provider.request_timeout_secs, 120);
    assert_eq!(provider.stream_idle_timeout_secs, 60);
}

#[test]
fn provider_pricing_defaults_when_omitted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let mut value = serde_json::to_value(valid_settings()).expect("serialize settings");
    let provider = value["providers"][0]
        .as_object_mut()
        .expect("provider must be an object");
    provider
        .remove("pricing")
        .expect("fixture must serialize a pricing block");

    write_settings_file(dir.path(), &value);

    let loaded = store
        .load()
        .expect("older settings files without pricing must still load");
    let pricing = &loaded.providers[0].pricing;

    assert_eq!(pricing.input_per_mtok, 0.0);
    assert_eq!(pricing.cached_input_per_mtok, 0.0);
    assert_eq!(pricing.cache_write_per_mtok, 0.0);
    assert_eq!(pricing.output_per_mtok, 0.0);
    assert_eq!(pricing.currency, "USD");
    assert_eq!(pricing.version, "user-v1");
}

#[test]
fn pricing_round_trips_every_field() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let mut settings = valid_settings();
    settings.providers[0].pricing = PricingConfig {
        input_per_mtok: 3.0,
        cached_input_per_mtok: 0.3,
        cache_write_per_mtok: 3.75,
        output_per_mtok: 15.0,
        currency: "EUR".to_owned(),
        version: "custom-v2".to_owned(),
    };

    store.save(&settings).expect("save succeeds");
    let loaded = store.load().expect("load succeeds");
    let pricing = &loaded.providers[0].pricing;

    assert_eq!(pricing.input_per_mtok, 3.0);
    assert_eq!(pricing.cached_input_per_mtok, 0.3);
    assert_eq!(pricing.cache_write_per_mtok, 3.75);
    assert_eq!(pricing.output_per_mtok, 15.0);
    assert_eq!(pricing.currency, "EUR");
    assert_eq!(pricing.version, "custom-v2");
}

#[test]
fn save_is_atomic_and_leaves_no_temporary_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    store.save(&valid_settings()).expect("first save");
    store.save(&valid_settings()).expect("second save");

    let entries: Vec<String> = fs::read_dir(dir.path())
        .expect("read data dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();

    assert_eq!(
        entries,
        vec!["settings.json".to_owned()],
        "atomic write must leave only the target file, found: {entries:?}"
    );
    let text = fs::read_to_string(dir.path().join("settings.json")).expect("read settings");
    let parsed: Value = serde_json::from_str(&text).expect("settings.json is valid JSON");
    assert_eq!(parsed["version"], json!(1));
    assert!(
        !text.contains("sk-should-not-appear"),
        "settings.json must never contain API keys"
    );
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

#[test]
fn rejects_bad_provider_ids() {
    let mut settings = valid_settings();
    settings.providers[0].id = String::new();
    assert_invalid("empty id", &settings);

    let mut settings = valid_settings();
    settings.providers[0].id = "Bad_ID".to_owned();
    assert_invalid("uppercase/underscore id", &settings);

    let mut settings = valid_settings();
    settings.providers[0].id = "x".repeat(41);
    assert_invalid("over-long id", &settings);
}

#[test]
fn rejects_duplicate_provider_ids() {
    let mut settings = valid_settings();
    settings.providers.push(provider("local"));
    assert_invalid("duplicate id", &settings);
}

#[test]
fn rejects_active_provider_that_does_not_exist() {
    let mut settings = valid_settings();
    settings.active_provider = Some("missing".to_owned());
    assert_invalid("dangling active_provider", &settings);
}

#[test]
fn rejects_bad_base_urls() {
    for base_url in [
        "",
        "ftp://example.com",
        "https://user:password@example.com",
        "https://example.com/v1#fragment",
        "example.com",
    ] {
        let mut settings = valid_settings();
        settings.providers[0].base_url = base_url.to_owned();
        assert_invalid(&format!("base_url `{base_url}`"), &settings);
    }
}

#[test]
fn rejects_empty_model_and_bad_windows() {
    let mut settings = valid_settings();
    settings.providers[0].model = String::new();
    assert_invalid("empty model", &settings);

    let mut settings = valid_settings();
    settings.providers[0].context_window = 0;
    assert_invalid("zero context_window", &settings);

    let mut settings = valid_settings();
    settings.providers[0].context_window = 1_000;
    settings.providers[0].max_output_tokens = 2_000;
    assert_invalid("max_output_tokens over context_window", &settings);

    let mut settings = valid_settings();
    settings.providers[0].context_window = 1_000;
    settings.providers[0].max_input_tokens = 2_000;
    assert_invalid("max_input_tokens over context_window", &settings);
}

#[test]
fn rejects_non_positive_session_budget() {
    for budget in [0.0, -1.0, f64::NAN] {
        let mut settings = valid_settings();
        settings.session_budget_usd = Some(budget);
        assert_invalid(&format!("budget {budget}"), &settings);
    }
}

#[test]
fn rejects_oversized_system_prompt() {
    let mut settings = valid_settings();
    settings.system_prompt = "x".repeat(65_537);
    assert_invalid("65 KiB system prompt", &settings);
}

#[test]
fn accepts_all_zero_pricing() {
    let mut settings = valid_settings();
    settings.providers[0].pricing = PricingConfig::default();
    settings
        .validate()
        .expect("all-zero pricing means unpriced, not invalid");

    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    store
        .save(&settings)
        .expect("zero pricing must be saveable");
    let loaded = store.load().expect("zero pricing must load");
    let pricing = &loaded.providers[0].pricing;
    assert_eq!(pricing.input_per_mtok, 0.0);
    assert_eq!(pricing.cached_input_per_mtok, 0.0);
    assert_eq!(pricing.cache_write_per_mtok, 0.0);
    assert_eq!(pricing.output_per_mtok, 0.0);
    assert_eq!(pricing.currency, "USD");
    assert_eq!(pricing.version, "user-v1");
}

#[test]
fn rejects_invalid_pricing() {
    let mut settings = valid_settings();
    settings.providers[0].pricing.input_per_mtok = -1.0;
    assert_invalid("negative input price", &settings);

    let mut settings = valid_settings();
    settings.providers[0].pricing.cached_input_per_mtok = -0.01;
    assert_invalid("negative cached input price", &settings);

    let mut settings = valid_settings();
    settings.providers[0].pricing.cache_write_per_mtok = -0.01;
    assert_invalid("negative cache write price", &settings);

    let mut settings = valid_settings();
    settings.providers[0].pricing.output_per_mtok = -1.0;
    assert_invalid("negative output price", &settings);

    let mut settings = valid_settings();
    settings.providers[0].pricing.input_per_mtok = f64::NAN;
    assert_invalid("NaN input price", &settings);

    let mut settings = valid_settings();
    settings.providers[0].pricing.cache_write_per_mtok = f64::NAN;
    assert_invalid("NaN cache write price", &settings);

    let mut settings = valid_settings();
    settings.providers[0].pricing.output_per_mtok = f64::NAN;
    assert_invalid("NaN output price", &settings);

    for currency in ["", "usd", "US", "USDD", "Usd", "U1D", "US$"] {
        let mut settings = valid_settings();
        settings.providers[0].pricing.currency = currency.to_owned();
        assert_invalid(&format!("currency `{currency}`"), &settings);
    }
}

// ---------------------------------------------------------------------------
// Secret scanner
// ---------------------------------------------------------------------------

#[test]
fn rejects_secret_keys_anywhere_in_settings_json() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    for key in ["api_key", "ApiKey", "TOKEN", "secret", "password"] {
        let mut value = serde_json::to_value(valid_settings()).expect("serialize settings");
        value["providers"][0][key] = json!("sk-should-not-appear");
        write_settings_file(dir.path(), &value);

        let error = store
            .load()
            .err()
            .unwrap_or_else(|| panic!("`{key}` must be rejected"));
        assert!(
            matches!(error, SettingsError::SecretInSettings { .. }),
            "key `{key}` produced {error:?}, expected SecretInSettings"
        );
    }
}

#[test]
fn rejects_nested_secret_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let mut value = serde_json::to_value(valid_settings()).expect("serialize settings");
    value["providers"][0]["extra"] = json!({
        "nested": {
            "access_token": "sk-should-not-appear"
        }
    });
    write_settings_file(dir.path(), &value);

    let error = store
        .load()
        .expect_err("nested secret keys must be rejected");
    assert!(
        matches!(error, SettingsError::SecretInSettings { .. }),
        "nested secret produced {error:?}, expected SecretInSettings"
    );
}

#[test]
fn rejects_secret_key_at_top_level() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    let mut value = serde_json::to_value(valid_settings()).expect("serialize settings");
    value["client_secret"] = json!("sk-should-not-appear");
    write_settings_file(dir.path(), &value);

    let error = store
        .load()
        .expect_err("top-level secret keys must be rejected");
    assert!(
        matches!(error, SettingsError::SecretInSettings { .. }),
        "top-level secret produced {error:?}, expected SecretInSettings"
    );
}

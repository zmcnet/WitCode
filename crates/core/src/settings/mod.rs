//! Host settings persisted as `<data>/settings.json` (decision 0014 §2).
//!
//! The settings file is deliberately secret-free: API keys live in the
//! encrypted [`crate::secrets`] store, never here. [`SettingsStore::load`]
//! recursively rejects JSON object keys that look like credentials
//! (`api_key`/`apikey`/`token`/`secret`/`password`) so a hand-edited file
//! cannot smuggle a key into plaintext settings.
//!
//! Writes are atomic (same-directory temporary file + rename); a failed save
//! never truncates the previous file. Loading a missing file yields
//! [`Settings::default`]; loading an invalid file fails closed.
//!
//! `core` intentionally does not depend on `witcode-llm`; `cost_class` and
//! `protocol` are plain strings/enums here and are mapped by the host.

mod error;
mod schema;
mod store;
mod validate;

#[cfg(test)]
mod tests;

pub use error::SettingsError;
pub use schema::{
    PricingConfig, ProviderConfig, ProviderProtocol, Settings, DEFAULT_CONTEXT_WINDOW,
    DEFAULT_COST_CLASS, DEFAULT_MAX_OUTPUT_TOKENS, DEFAULT_MAX_STEPS_PER_TURN,
    DEFAULT_PRICING_CURRENCY, DEFAULT_PRICING_VERSION, DEFAULT_REQUEST_TIMEOUT_SECS,
    DEFAULT_STREAM_IDLE_TIMEOUT_SECS, DEFAULT_SYSTEM_PROMPT, MAX_MAX_STEPS_PER_TURN,
    MAX_PROVIDER_ID_LEN, MAX_SYSTEM_PROMPT_CHARS, MIN_MAX_STEPS_PER_TURN, SETTINGS_FILE_NAME,
    SETTINGS_VERSION,
};
pub use store::SettingsStore;

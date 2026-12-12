//! Local plugin ecosystem: index, installation, trust, consent and grants.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1–§2.
//!
//! P15 installs only `local` index sources; `git`/`npm` entries are parsed and
//! rejected with [`MarketError::UnsupportedSource`] at install time. Nothing
//! here downloads code or touches the network.
//!
//! Capability execution lives next door in [`crate::plugin::gateway`]; this
//! module owns the declaration lifecycle and the data needed by the gateway
//! (grant set and trust/enabled/consent state).

pub mod digest;
pub mod error;
pub mod index;
pub mod installer;
pub mod rules;
pub mod signing;

pub use digest::{
    canonical_digest, canonical_json, declaration_digest, digest_hex, normalize_sha256,
    DIGEST_PREFIX,
};
pub use error::MarketError;
pub use index::{
    load_index, load_index_location, parse_index, IndexPlugin, PluginIndex, PluginSource,
    SourceKind, INDEX_VERSION,
};
pub use installer::{
    Activation, InstalledPlugin, PluginEventHook, PluginInstaller, INSTALLED_FILE_NAME,
    INSTALLED_FILE_VERSION, PLUGINS_DIR_NAME, PLUGIN_MANIFEST_FILE,
};
pub use rules::{validate_restrict_only, APPROVAL_RULES_KEY};
pub use signing::{
    compute_signature, hmac_sha256, load_or_create_signing_key, load_signing_key,
    normalize_signature, signatures_match, signing_key_path, SIGNATURE_ALGORITHM, SIGNATURE_PREFIX,
    SIGNING_KEY_FILE, SIGNING_KEY_LEN,
};

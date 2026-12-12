//! Errors for local plugin index, installation and trust operations.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1–§2.
//! Error variants are stable because host commands and acceptance scripts
//! distinguish unsupported sources, consent requirements and inconsistent
//! installs.

use thiserror::Error;

use crate::plugin::error::PluginError;

/// Plugin market failure.
#[derive(Debug, Error)]
pub enum MarketError {
    /// Index JSON is malformed or violates the v1 contract.
    #[error("plugin index is invalid: {}", .diagnostics.join("; "))]
    InvalidIndex {
        /// One diagnostic per violation.
        diagnostics: Vec<String>,
    },

    /// The index points at a source kind that P15 cannot install offline.
    #[error("plugin source kind {kind:?} is not supported by local install")]
    UnsupportedSource {
        /// `git`, `npm` or `http`.
        kind: String,
    },

    /// The requested plugin id is not listed in the index.
    #[error("plugin {plugin_id:?} is not present in the index")]
    IndexPluginNotFound {
        /// Requested plugin id.
        plugin_id: String,
    },

    /// The plugin is already installed; install never overwrites.
    #[error("plugin {plugin_id} is already installed")]
    AlreadyInstalled {
        /// Plugin id.
        plugin_id: String,
    },

    /// No installation record exists for the plugin.
    #[error("plugin {plugin_id} is not installed")]
    NotInstalled {
        /// Plugin id.
        plugin_id: String,
    },

    /// The installation record, directory or declaration is inconsistent.
    #[error("installed plugin {plugin_id} is inconsistent: {reason}")]
    InvalidInstall {
        /// Plugin id (`<installed>` for registry-level failures).
        plugin_id: String,
        /// Short, content-free reason.
        reason: String,
    },

    /// Index `integrity` does not match the copied `plugin.json` digest.
    #[error("plugin {plugin_id} integrity mismatch: expected {expected}, got {actual}")]
    IntegrityMismatch {
        /// Plugin id.
        plugin_id: String,
        /// Declared integrity.
        expected: String,
        /// Computed digest.
        actual: String,
    },

    /// The plugin is installed but not trusted for the current digest.
    #[error("plugin {plugin_id} is not trusted")]
    TrustPending {
        /// Plugin id.
        plugin_id: String,
    },

    /// The plugin is disabled.
    #[error("plugin {plugin_id} is disabled")]
    PluginDisabled {
        /// Plugin id.
        plugin_id: String,
    },

    /// The manifest raised `consentRevision` above the recorded consent.
    #[error(
        "plugin {plugin_id} requires consent revision {required}, consented revision is {consented}"
    )]
    ConsentRequired {
        /// Plugin id.
        plugin_id: String,
        /// Revision the user consented to.
        consented: u64,
        /// Revision the current manifest requires.
        required: u64,
    },

    /// A plugin approval rule widens host policy instead of restricting it.
    #[error("plugin {plugin_id} declares a non-restrictive rule {rule:?}")]
    RuleNotRestrictive {
        /// Plugin id.
        plugin_id: String,
        /// Offending rule/effect (short token, no payload content).
        rule: String,
    },

    /// `update` found neither a new digest nor a new version.
    #[error("plugin {plugin_id} update would not change version or digest")]
    NoChange {
        /// Plugin id.
        plugin_id: String,
    },

    /// Manifest parsing/validation failed.
    #[error("plugin manifest: {0}")]
    Manifest(#[from] PluginError),

    /// Filesystem failure.
    #[error("plugin market I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization failure for records/indexes.
    #[error("plugin market JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl MarketError {
    /// Builds an [`MarketError::InvalidInstall`].
    #[must_use]
    pub fn invalid_install(plugin_id: &str, reason: impl Into<String>) -> Self {
        Self::InvalidInstall {
            plugin_id: plugin_id.to_owned(),
            reason: reason.into(),
        }
    }
}

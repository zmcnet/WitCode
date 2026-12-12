//! Plugin index format v1 (parse + validation).
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1.
//!
//! The index is a local JSON file (or a `file://` URL). `http(s)://` locations
//! are recognized and rejected with [`MarketError::UnsupportedSource`]: P15
//! never downloads code and never touches the network.
//!
//! Validation is fail-closed: every `source.kind` is parsed and structurally
//! checked (`git` needs a 40-hex commit, `npm` needs a package), but only
//! `local` sources can be installed.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use witcode_plugin_api::version::{parse_version, VersionRange};

use crate::plugin::manifest::is_valid_plugin_name;

use super::digest::normalize_sha256;
use super::error::MarketError;

/// Supported index schema version.
pub const INDEX_VERSION: u32 = 1;

/// Parsed index document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginIndex {
    /// Schema version; must equal [`INDEX_VERSION`].
    pub version: u32,
    /// Index display name.
    pub name: String,
    /// Plugin entries.
    #[serde(default)]
    pub plugins: Vec<IndexPlugin>,
    /// Unknown top-level keys, preserved for forward compatibility.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

/// One plugin entry in the index.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexPlugin {
    /// Plugin id; must match the manifest `name`.
    pub id: String,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Plugin version: `MAJOR.MINOR.PATCH`.
    pub version: String,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// License.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Free-form tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Engine requirement copied into diagnostics; the manifest is the
    /// authority at install time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engines: Option<witcode_plugin_api::EngineRequirement>,
    /// Where the plugin comes from.
    pub source: PluginSource,
    /// Optional `sha256:<hex>` integrity for the declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
    /// Consent revision declared by the index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent_revision: Option<u64>,
    /// Display-only signature label (`official`, `verified`, `community`).
    ///
    /// The label never lowers integrity checks or implies trust; the local
    /// HMAC signature is the only enforced integrity signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_label: Option<String>,
    /// Unknown entry keys, preserved for forward compatibility.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

/// Source kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    /// Local directory.
    Local,
    /// Git repository (parse-only in P15).
    Git,
    /// npm package (parse-only in P15).
    Npm,
}

impl SourceKind {
    /// Stable wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Git => "git",
            Self::Npm => "npm",
        }
    }
}

/// Source descriptor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSource {
    /// Source kind.
    pub kind: SourceKind,
    /// Local directory, relative to the index file (or absolute).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Git remote URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Git commit, exactly 40 hex characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// npm package name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// npm version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Unknown source keys, preserved.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

impl PluginSource {
    /// Whether this source can be installed offline.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.kind == SourceKind::Local
    }
}

impl PluginIndex {
    /// Looks up one entry by id.
    #[must_use]
    pub fn plugin(&self, id: &str) -> Option<&IndexPlugin> {
        self.plugins.iter().find(|plugin| plugin.id == id)
    }

    /// Validates the v1 contract.
    ///
    /// # Errors
    ///
    /// Returns [`MarketError::InvalidIndex`] with every diagnostic found.
    pub fn validate(&self) -> Result<(), MarketError> {
        let mut diagnostics = Vec::new();

        if self.version != INDEX_VERSION {
            diagnostics.push(format!(
                "index version {} is unsupported; expected {INDEX_VERSION}",
                self.version
            ));
        }
        if self.name.trim().is_empty() {
            diagnostics.push("index name must not be empty".to_owned());
        }

        let mut ids = BTreeSet::new();
        for plugin in &self.plugins {
            if !ids.insert(plugin.id.as_str()) {
                diagnostics.push(format!("duplicate plugin id {:?}", plugin.id));
            }
            validate_entry(plugin, &mut diagnostics);
        }

        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(MarketError::InvalidIndex { diagnostics })
        }
    }
}

/// Parses and validates index JSON.
///
/// # Errors
///
/// [`MarketError::InvalidIndex`] for malformed JSON or contract violations.
pub fn parse_index(json: &str) -> Result<PluginIndex, MarketError> {
    let index: PluginIndex =
        serde_json::from_str(json).map_err(|error| MarketError::InvalidIndex {
            diagnostics: vec![format!("index JSON is invalid: {error}")],
        })?;
    index.validate()?;
    Ok(index)
}

/// Reads, parses and validates an index file.
///
/// # Errors
///
/// [`MarketError::Io`] for read failures and [`MarketError::InvalidIndex`] for
/// malformed content.
pub fn load_index(path: &Path) -> Result<PluginIndex, MarketError> {
    let text = fs::read_to_string(path)?;
    parse_index(&text)
}

/// Loads an index from a path or a `file://` URL.
///
/// `http(s)://` locations return [`MarketError::UnsupportedSource`] without
/// making any network request.
///
/// # Errors
///
/// [`MarketError::UnsupportedSource`], [`MarketError::Io`] or
/// [`MarketError::InvalidIndex`].
pub fn load_index_location(location: &str) -> Result<PluginIndex, MarketError> {
    let trimmed = location.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Err(MarketError::UnsupportedSource {
            kind: "http".to_owned(),
        });
    }

    let path = if let Some(rest) = trimmed.strip_prefix("file://") {
        file_url_to_path(rest)
    } else {
        PathBuf::from(trimmed)
    };
    load_index(&path)
}

fn file_url_to_path(rest: &str) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(rest.trim_start_matches('/'))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(rest)
    }
}

fn validate_entry(plugin: &IndexPlugin, diagnostics: &mut Vec<String>) {
    if !is_valid_plugin_name(&plugin.id) {
        diagnostics.push(format!(
            "plugin id {:?} must match ^[a-z0-9][a-z0-9-]{{0,63}}$",
            plugin.id
        ));
    }

    if let Err(error) = parse_version(&plugin.version) {
        diagnostics.push(format!(
            "plugin {:?} version {:?} must be MAJOR.MINOR.PATCH: {error}",
            plugin.id, plugin.version
        ));
    }

    if let Some(engines) = &plugin.engines {
        if let Err(error) = VersionRange::parse(&engines.witcode) {
            diagnostics.push(format!(
                "plugin {:?} engines.witcode {:?} is invalid: {error}",
                plugin.id, engines.witcode
            ));
        }
    }

    validate_source(plugin, diagnostics);

    if let Some(integrity) = &plugin.integrity {
        if normalize_sha256(integrity).is_none() {
            diagnostics.push(format!(
                "plugin {:?} integrity must be sha256:<64 hex>",
                plugin.id
            ));
        }
    }

    if plugin.consent_revision == Some(0) {
        diagnostics.push(format!(
            "plugin {:?} consentRevision must be >= 1",
            plugin.id
        ));
    }
}

fn validate_source(plugin: &IndexPlugin, diagnostics: &mut Vec<String>) {
    let source = &plugin.source;
    match source.kind {
        SourceKind::Local => match source.path.as_deref() {
            Some(path) if path.trim().is_empty() => diagnostics.push(format!(
                "plugin {:?} local source path must not be empty",
                plugin.id
            )),
            Some(path) => {
                if Path::new(path)
                    .components()
                    .any(|component| component == Component::ParentDir)
                {
                    diagnostics.push(format!(
                        "plugin {:?} local source path must not contain '..'",
                        plugin.id
                    ));
                }
            }
            None => diagnostics.push(format!(
                "plugin {:?} local source requires a path",
                plugin.id
            )),
        },
        SourceKind::Git => {
            if source.url.as_deref().is_none_or(str::is_empty) {
                diagnostics.push(format!("plugin {:?} git source requires a url", plugin.id));
            }
            match source.commit.as_deref() {
                Some(commit)
                    if commit.len() == 40
                        && commit.bytes().all(|byte| byte.is_ascii_hexdigit()) => {}
                Some(commit) => diagnostics.push(format!(
                    "plugin {:?} git commit {commit:?} must be exactly 40 hex characters",
                    plugin.id
                )),
                None => diagnostics.push(format!(
                    "plugin {:?} git source requires a 40-hex commit",
                    plugin.id
                )),
            }
        }
        SourceKind::Npm => {
            if source.package.as_deref().is_none_or(str::is_empty) {
                diagnostics.push(format!(
                    "plugin {:?} npm source requires a package",
                    plugin.id
                ));
            }
            if let Some(version) = source.version.as_deref() {
                if let Err(error) = parse_version(version) {
                    diagnostics.push(format!(
                        "plugin {:?} npm version {version:?} is invalid: {error}",
                        plugin.id
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str) -> Value {
        json!({
            "id": id,
            "version": "0.1.0",
            "engines": { "witcode": "^0.1.0" },
            "source": { "kind": "local", "path": format!("plugins/{id}") }
        })
    }

    #[test]
    fn parses_all_source_kinds() {
        let index = parse_index(
            &json!({
                "version": 1,
                "name": "local-dev",
                "plugins": [
                    entry("alpha"),
                    {
                        "id": "beta",
                        "version": "1.2.3",
                        "source": {
                            "kind": "git",
                            "url": "https://example.invalid/beta.git",
                            "commit": "0123456789abcdef0123456789abcdef01234567"
                        }
                    },
                    {
                        "id": "gamma",
                        "version": "0.2.0",
                        "source": { "kind": "npm", "package": "@scope/gamma", "version": "0.2.0" }
                    }
                ]
            })
            .to_string(),
        )
        .expect("valid index");
        assert_eq!(index.plugins.len(), 3);
        assert_eq!(index.plugins[1].source.kind, SourceKind::Git);
        assert_eq!(index.plugins[2].source.kind, SourceKind::Npm);
        assert!(index.plugins[0].source.is_local());
    }

    #[test]
    fn rejects_contract_violations() {
        let duplicate = json!({
            "version": 1,
            "name": "local-dev",
            "plugins": [entry("alpha"), entry("alpha")]
        });
        let diagnostics = match parse_index(&duplicate.to_string()) {
            Err(MarketError::InvalidIndex { diagnostics }) => diagnostics,
            other => panic!("expected InvalidIndex, got {other:?}"),
        };
        assert!(diagnostics.iter().any(|line| line.contains("duplicate")));

        for bad in [
            json!({"version": 2, "name": "x", "plugins": []}),
            json!({"version": 1, "name": "", "plugins": []}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "Alpha", "version": "0.1.0", "source": {"kind": "local", "path": "p"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1", "source": {"kind": "local", "path": "p"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1.0",
                "engines": {"witcode": "~0.1.0"},
                "source": {"kind": "local", "path": "p"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1.0",
                "source": {"kind": "git", "url": "u"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1.0",
                "source": {"kind": "git", "url": "u", "commit": "abc"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1.0", "source": {"kind": "npm"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1.0",
                "integrity": "sha256:xyz",
                "source": {"kind": "local", "path": "p"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1.0", "consentRevision": 0,
                "source": {"kind": "local", "path": "p"}
            }]}),
            json!({"version": 1, "name": "x", "plugins": [{
                "id": "alpha", "version": "0.1.0",
                "source": {"kind": "local", "path": "../escape"}
            }]}),
        ] {
            let error = parse_index(&bad.to_string()).expect_err("must reject");
            assert!(matches!(error, MarketError::InvalidIndex { .. }), "{bad}");
        }
    }

    #[test]
    fn http_locations_never_network() {
        let error = load_index_location("https://example.invalid/index.json")
            .expect_err("http must be unsupported");
        assert!(matches!(
            error,
            MarketError::UnsupportedSource { ref kind } if kind == "http"
        ));
    }
}

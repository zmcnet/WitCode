//! Local plugin installer, trust, consent and activation gate.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1–§2.
//!
//! Layout:
//!
//! ```text
//! <data>/plugins/installed.json        installation records
//! <data>/plugins/signing.key           local HMAC key (32 bytes, 0600)
//! <data>/plugins/<id>/plugin.json      copied declaration
//! <data>/plugins/audit/<date>.jsonl    capability audit (see plugin::audit)
//! ```
//!
//! Install copies the declaration (never symlinks), records
//! `sha256(canonical plugin.json)` plus a local HMAC-SHA256 over the copied
//! files, and leaves the plugin **untrusted**. Only `trusted + enabled +
//! consent current` plugins can be activated; pending plugins are never parsed
//! into the contribution registry.
//!
//! Consistency rules:
//! - missing directory/manifest or unparseable declaration → `InvalidInstall`;
//! - a valid declaration whose digest changed (for example after an external
//!   replacement) resets trust to `pending` before it can be activated again;
//! - a changed non-declaration file breaks the HMAC signature → trust resets to
//!   `pending` and `InvalidInstall` is returned;
//! - `installed.json` itself must have a valid shape and id/path/digest format.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use witcode_plugin_api::version::parse_version;
use witcode_plugin_api::PluginManifest;

use crate::events::EventRegistry;
use crate::plugin::audit::PluginAuditLog;
use crate::plugin::grants::PluginGrants;
use crate::plugin::loader::{PluginManager, PluginSummary};
use crate::plugin::manifest::{is_valid_plugin_name, parse_manifest};
use crate::plugin::trust::WorkspaceTrust;

use super::digest::{declaration_digest, normalize_sha256};
use super::error::MarketError;
use super::index::{load_index, IndexPlugin, PluginIndex};
use super::rules::validate_restrict_only;
use super::signing::{
    compute_signature, load_or_create_signing_key, load_signing_key, normalize_signature,
    signatures_match, SIGNATURE_ALGORITHM,
};

/// Install root directory name.
pub const PLUGINS_DIR_NAME: &str = "plugins";
/// Installation record file name.
pub const INSTALLED_FILE_NAME: &str = "installed.json";
/// Plugin declaration file name.
pub const PLUGIN_MANIFEST_FILE: &str = "plugin.json";
/// `installed.json` schema version.
pub const INSTALLED_FILE_VERSION: u32 = 1;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Host event hook for `plugin/*` lifecycle events.
///
/// The installer does not own an [`EventBus`](crate::events::EventBus) or a
/// session id. The host adapter supplies both through this callback; payloads
/// never contain file contents or prompts.
pub type PluginEventHook = Arc<dyn Fn(&'static str, Value) + Send + Sync>;

/// One installation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPlugin {
    /// Plugin id (equals the manifest `name`).
    pub id: String,
    /// Installed version.
    pub version: String,
    /// `sha256:<hex>` of the canonical `plugin.json`.
    pub digest: String,
    /// Installed directory relative to the data root (`plugins/<id>`).
    pub path: String,
    /// Whether activation is enabled by the user.
    pub enabled: bool,
    /// Workspace trust bound to `digest`.
    pub trust: WorkspaceTrust,
    /// Consent revision the user confirmed.
    pub consented_revision: u64,
    /// Installation timestamp (updates keep the original value).
    pub installed_at: DateTime<Utc>,
    /// User-granted capabilities (persisted across restarts).
    #[serde(default)]
    pub grants: PluginGrants,
    /// `hmac-sha256:<hex>` over the declaration digest and installed files.
    ///
    /// Empty for records written before P18; the first consistent read
    /// establishes a baseline signature.
    #[serde(default)]
    pub signature: String,
    /// Signature algorithm (`hmac-sha256-local`).
    #[serde(default = "default_signature_algorithm")]
    pub signature_algorithm: String,
    /// Display-only index label (`official`/`verified`/`community`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_label: Option<String>,
    /// Whether the last integrity verification succeeded.
    #[serde(default)]
    pub integrity_ok: bool,
}

fn default_signature_algorithm() -> String {
    SIGNATURE_ALGORITHM.to_owned()
}

impl InstalledPlugin {
    /// Absolute installed directory under `data_root`.
    #[must_use]
    pub fn directory(&self, data_root: &Path) -> PathBuf {
        data_root.join(&self.path)
    }
}

/// Result of [`PluginInstaller::activation`].
#[derive(Debug, Clone)]
pub struct Activation {
    /// Plugin id.
    pub plugin_id: String,
    /// Installed version.
    pub version: String,
    /// Absolute installed directory.
    pub directory: PathBuf,
    /// Parsed declaration (already rule/grant validated).
    pub manifest: PluginManifest,
    /// Declaration digest.
    pub digest: String,
    /// Rights declared by the manifest.
    pub grants: PluginGrants,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstalledFile {
    version: u32,
    plugins: Vec<InstalledPlugin>,
}

struct Declaration {
    manifest: PluginManifest,
    digest: String,
    revision: u64,
    grants: PluginGrants,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntegrityState {
    /// The signature matches the installed content.
    Valid,
    /// No signature recorded yet (legacy baseline).
    Missing,
    /// The signature exists but does not match the installed content.
    Mismatch,
}

/// Local plugin installer.
pub struct PluginInstaller {
    data_root: PathBuf,
    audit: PluginAuditLog,
    event_hook: Option<PluginEventHook>,
    lock: Mutex<()>,
}

impl fmt::Debug for PluginInstaller {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginInstaller")
            .field("data_root", &self.data_root)
            .field("audit", &self.audit)
            .field("event_hook", &self.event_hook.is_some())
            .finish()
    }
}

impl PluginInstaller {
    /// Creates an installer rooted at `data_root`.
    ///
    /// Also sweeps audit files older than 30 days; cleanup failures are
    /// ignored because they must not block startup.
    #[must_use]
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        let data_root = data_root.into();
        let audit = PluginAuditLog::for_data_root(&data_root);
        let _ = audit.cleanup_expired();
        Self {
            data_root,
            audit,
            event_hook: None,
            lock: Mutex::new(()),
        }
    }

    /// Installs an event hook for lifecycle events.
    #[must_use]
    pub fn with_event_hook(mut self, hook: PluginEventHook) -> Self {
        self.event_hook = Some(hook);
        self
    }

    /// Sets/replaces the lifecycle event hook.
    pub fn set_event_hook(&mut self, hook: PluginEventHook) {
        self.event_hook = Some(hook);
    }

    /// Host data root.
    #[must_use]
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// `<data>/plugins`.
    #[must_use]
    pub fn plugins_root(&self) -> PathBuf {
        self.data_root.join(PLUGINS_DIR_NAME)
    }

    /// `<data>/plugins/installed.json`.
    #[must_use]
    pub fn installed_path(&self) -> PathBuf {
        self.plugins_root().join(INSTALLED_FILE_NAME)
    }

    /// Audit log handle.
    #[must_use]
    pub fn audit(&self) -> &PluginAuditLog {
        &self.audit
    }

    /// Installation records sorted by id.
    ///
    /// # Errors
    ///
    /// [`MarketError::InvalidInstall`] when `installed.json` is malformed or a
    /// record has an unsafe id/path/digest.
    pub fn list(&self) -> Result<Vec<InstalledPlugin>, MarketError> {
        let _guard = self.lock();
        self.load_records()
    }

    /// One installation record after a consistency check.
    ///
    /// A valid declaration change (new digest) resets trust to `pending` and
    /// updates the record; a missing/invalid declaration fails closed with
    /// [`MarketError::InvalidInstall`].
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`] or [`MarketError::InvalidInstall`].
    pub fn get(&self, plugin_id: &str) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let index = record_index(&records, plugin_id)?;
        let before = records[index].clone();
        self.ensure_consistent(&mut records, index)?;
        if records[index] != before {
            self.save_records(&records)?;
        }
        Ok(records[index].clone())
    }

    /// Installs a plugin from a local index file without overwriting.
    ///
    /// # Errors
    ///
    /// [`MarketError`] for invalid indexes, unsupported sources, integrity
    /// mismatches, existing installs and declaration failures.
    pub fn install_local(
        &self,
        index_path: &Path,
        plugin_id: &str,
    ) -> Result<InstalledPlugin, MarketError> {
        let index = load_index(index_path)?;
        let base = index_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        self.install_from_index(&index, base, plugin_id)
    }

    /// Installs a plugin from an already-parsed index.
    ///
    /// Relative source paths resolve against `index_dir`.
    ///
    /// # Errors
    ///
    /// [`MarketError`] for unsupported sources, integrity mismatches, existing
    /// installs and declaration failures.
    pub fn install_from_index(
        &self,
        index: &PluginIndex,
        index_dir: &Path,
        plugin_id: &str,
    ) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        index.validate()?;
        let entry =
            index
                .plugin(plugin_id)
                .cloned()
                .ok_or_else(|| MarketError::IndexPluginNotFound {
                    plugin_id: plugin_id.to_owned(),
                })?;
        let source_dir = resolve_source_dir(&entry, index_dir)?;
        let declaration = read_source_declaration(&entry.id, &source_dir)?;
        check_index_matches(&entry, &declaration)?;
        check_integrity(&entry, &declaration.digest)?;

        let mut records = self.load_records()?;
        let target = self.plugin_dir(plugin_id);
        if records.iter().any(|record| record.id == plugin_id) || target.exists() {
            return Err(MarketError::AlreadyInstalled {
                plugin_id: plugin_id.to_owned(),
            });
        }

        let temp = self
            .plugins_root()
            .join(format!(".install-{}-{}", plugin_id, temp_suffix()));
        if let Err(error) = copy_dir_all(&source_dir, &temp, plugin_id) {
            let _ = fs::remove_dir_all(&temp);
            return Err(error);
        }

        let copied = match read_installed_declaration(plugin_id, &temp) {
            Ok(copied) => copied,
            Err(error) => {
                let _ = fs::remove_dir_all(&temp);
                return Err(error);
            }
        };
        if copied.digest != declaration.digest
            || copied.manifest.version != declaration.manifest.version
        {
            let _ = fs::remove_dir_all(&temp);
            return Err(MarketError::invalid_install(
                plugin_id,
                "copied declaration does not match the source declaration",
            ));
        }

        let signing_key = match load_or_create_signing_key(&self.plugins_root()) {
            Ok(key) => key,
            Err(error) => {
                let _ = fs::remove_dir_all(&temp);
                return Err(error);
            }
        };
        let signature = match compute_signature(&signing_key, &temp, &declaration.digest) {
            Ok(signature) => signature,
            Err(error) => {
                let _ = fs::remove_dir_all(&temp);
                return Err(error);
            }
        };

        if let Err(error) = fs::rename(&temp, &target) {
            let _ = fs::remove_dir_all(&temp);
            return Err(error.into());
        }

        let record = InstalledPlugin {
            id: plugin_id.to_owned(),
            version: declaration.manifest.version.clone(),
            digest: declaration.digest.clone(),
            path: relative_plugin_path(plugin_id),
            enabled: true,
            trust: WorkspaceTrust::Pending,
            consented_revision: declaration
                .revision
                .max(entry.consent_revision.unwrap_or(0)),
            installed_at: Utc::now(),
            grants: PluginGrants::default(),
            signature,
            signature_algorithm: SIGNATURE_ALGORITHM.to_owned(),
            signature_label: entry.signature_label.clone(),
            integrity_ok: true,
        };
        records.push(record.clone());
        if let Err(error) = self.save_records(&records) {
            let _ = fs::remove_dir_all(&target);
            return Err(error);
        }

        self.emit(
            EventRegistry::PLUGIN_INSTALLED,
            json!({
                "pluginId": record.id,
                "version": record.version,
                "digest": record.digest,
            }),
        );
        Ok(record)
    }

    /// Updates an installed plugin from an index file.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`], [`MarketError::NoChange`],
    /// [`MarketError::UnsupportedSource`] or a declaration error.
    pub fn update(
        &self,
        index_path: &Path,
        plugin_id: &str,
    ) -> Result<InstalledPlugin, MarketError> {
        let index = load_index(index_path)?;
        let base = index_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        self.update_from_index(&index, base, plugin_id)
    }

    /// Updates an installed plugin from an already-parsed index.
    ///
    /// A successful update always resets trust to `pending` and preserves the
    /// recorded consent revision; a manifest that raises `consentRevision`
    /// therefore requires a fresh [`consent`](Self::consent) before activation.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`], [`MarketError::NoChange`], or a
    /// declaration/source error.
    pub fn update_from_index(
        &self,
        index: &PluginIndex,
        index_dir: &Path,
        plugin_id: &str,
    ) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        index.validate()?;
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        // Verify the currently installed content before replacing it: a
        // tampered install must be re-trusted (or reinstalled) first.
        let before = records[position].clone();
        self.ensure_consistent(&mut records, position)?;
        if records[position] != before {
            self.save_records(&records)?;
        }
        let entry =
            index
                .plugin(plugin_id)
                .cloned()
                .ok_or_else(|| MarketError::IndexPluginNotFound {
                    plugin_id: plugin_id.to_owned(),
                })?;
        let source_dir = resolve_source_dir(&entry, index_dir)?;
        let declaration = read_source_declaration(&entry.id, &source_dir)?;
        check_index_matches(&entry, &declaration)?;
        check_integrity(&entry, &declaration.digest)?;

        if declaration.digest == records[position].digest
            && declaration.manifest.version == records[position].version
        {
            return Err(MarketError::NoChange {
                plugin_id: plugin_id.to_owned(),
            });
        }

        let temp = self
            .plugins_root()
            .join(format!(".update-{}-{}", plugin_id, temp_suffix()));
        if let Err(error) = copy_dir_all(&source_dir, &temp, plugin_id) {
            let _ = fs::remove_dir_all(&temp);
            return Err(error);
        }
        let copied = match read_installed_declaration(plugin_id, &temp) {
            Ok(copied) => copied,
            Err(error) => {
                let _ = fs::remove_dir_all(&temp);
                return Err(error);
            }
        };
        if copied.digest != declaration.digest
            || copied.manifest.version != declaration.manifest.version
        {
            let _ = fs::remove_dir_all(&temp);
            return Err(MarketError::invalid_install(
                plugin_id,
                "copied declaration does not match the source declaration",
            ));
        }

        let signing_key = match load_or_create_signing_key(&self.plugins_root()) {
            Ok(key) => key,
            Err(error) => {
                let _ = fs::remove_dir_all(&temp);
                return Err(error);
            }
        };
        let signature = match compute_signature(&signing_key, &temp, &declaration.digest) {
            Ok(signature) => signature,
            Err(error) => {
                let _ = fs::remove_dir_all(&temp);
                return Err(error);
            }
        };

        let target = self.plugin_dir(plugin_id);
        let backup = self
            .plugins_root()
            .join(format!(".backup-{}-{}", plugin_id, temp_suffix()));
        let had_target = target.exists();
        if had_target {
            if let Err(error) = fs::rename(&target, &backup) {
                let _ = fs::remove_dir_all(&temp);
                return Err(error.into());
            }
        }
        if let Err(error) = fs::rename(&temp, &target) {
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            let _ = fs::remove_dir_all(&temp);
            return Err(error.into());
        }

        let previous_digest = records[position].digest.clone();
        records[position].version = declaration.manifest.version.clone();
        records[position].digest = declaration.digest.clone();
        records[position].trust = WorkspaceTrust::Pending;
        records[position].path = relative_plugin_path(plugin_id);
        records[position].signature = signature;
        records[position].signature_algorithm = SIGNATURE_ALGORITHM.to_owned();
        records[position].signature_label = entry.signature_label.clone();
        records[position].integrity_ok = true;
        let updated = records[position].clone();
        if let Err(error) = self.save_records(&records) {
            let _ = fs::remove_dir_all(&target);
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            return Err(error);
        }
        if had_target {
            let _ = fs::remove_dir_all(&backup);
        }

        self.emit(
            EventRegistry::PLUGIN_UPDATED,
            json!({
                "pluginId": updated.id,
                "version": updated.version,
                "digest": updated.digest,
                "previousDigest": previous_digest,
            }),
        );
        Ok(updated)
    }

    /// Deletes the installed directory and record.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`] or an I/O failure.
    pub fn uninstall(&self, plugin_id: &str) -> Result<(), MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        let directory = self.plugin_dir(plugin_id);
        let trash = self
            .plugins_root()
            .join(format!(".remove-{}-{}", plugin_id, temp_suffix()));
        let moved = if directory.exists() {
            fs::rename(&directory, &trash)?;
            true
        } else {
            false
        };

        records.remove(position);
        if let Err(error) = self.save_records(&records) {
            if moved {
                let _ = fs::rename(&trash, &directory);
            }
            return Err(error);
        }
        if moved {
            let _ = fs::remove_dir_all(&trash);
        }

        self.emit(
            EventRegistry::PLUGIN_UNINSTALLED,
            json!({ "pluginId": plugin_id }),
        );
        Ok(())
    }

    /// Disables activation without deleting anything.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`] or an I/O failure.
    pub fn disable(&self, plugin_id: &str) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        records[position].enabled = false;
        records[position].path = relative_plugin_path(plugin_id);
        self.save_records(&records)?;
        self.emit(
            EventRegistry::PLUGIN_DISABLED,
            json!({ "pluginId": plugin_id }),
        );
        Ok(records[position].clone())
    }

    /// Enables activation after the consistency and consent checks.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`], [`MarketError::InvalidInstall`] or
    /// [`MarketError::ConsentRequired`] (the plugin stays disabled until
    /// [`consent`](Self::consent) records the new revision).
    pub fn enable(&self, plugin_id: &str) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        self.ensure_consistent(&mut records, position)?;
        let directory = self.plugin_dir(plugin_id);
        let declaration = read_installed_declaration(plugin_id, &directory)?;

        if declaration.revision > records[position].consented_revision {
            self.save_records(&records)?;
            self.emit(
                EventRegistry::PLUGIN_CONSENT_REQUIRED,
                json!({
                    "pluginId": plugin_id,
                    "consented": records[position].consented_revision,
                    "required": declaration.revision,
                }),
            );
            return Err(MarketError::ConsentRequired {
                plugin_id: plugin_id.to_owned(),
                consented: records[position].consented_revision,
                required: declaration.revision,
            });
        }

        records[position].enabled = true;
        self.save_records(&records)?;
        self.emit(
            EventRegistry::PLUGIN_ENABLED,
            json!({ "pluginId": plugin_id }),
        );
        Ok(records[position].clone())
    }

    /// Records consent for the current manifest revision.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`] or [`MarketError::InvalidInstall`].
    pub fn consent(&self, plugin_id: &str) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        self.ensure_consistent(&mut records, position)?;
        let directory = self.plugin_dir(plugin_id);
        let declaration = read_installed_declaration(plugin_id, &directory)?;
        records[position].consented_revision = declaration.revision;
        self.save_records(&records)?;
        Ok(records[position].clone())
    }

    /// Persists the user-granted capability set for one plugin.
    ///
    /// The record is checked for declaration/signature consistency first; a
    /// tampered install is reset to `pending` and rejected instead of saving
    /// grants for content the user never approved.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`] or [`MarketError::InvalidInstall`].
    pub fn set_grants(
        &self,
        plugin_id: &str,
        grants: PluginGrants,
    ) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        self.ensure_consistent(&mut records, position)?;
        records[position].grants = grants.normalized();
        self.save_records(&records)?;
        Ok(records[position].clone())
    }

    /// Marks the current declaration digest trusted.
    ///
    /// The declaration digest and the local HMAC signature are checked first;
    /// an explicit trust re-signs content that changed through a *valid*
    /// declaration replacement, but never accepts a signature mismatch on the
    /// recorded digest.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`] or [`MarketError::InvalidInstall`].
    pub fn trust_plugin(&self, plugin_id: &str) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        self.ensure_consistent(&mut records, position)?;
        if records[position].signature.is_empty() {
            let directory = self.plugin_dir(plugin_id);
            let key = load_or_create_signing_key(&self.plugins_root())?;
            records[position].signature =
                compute_signature(&key, &directory, &records[position].digest)?;
        }
        records[position].signature_algorithm = SIGNATURE_ALGORITHM.to_owned();
        records[position].integrity_ok = true;
        records[position].trust = WorkspaceTrust::Trusted;
        self.save_records(&records)?;
        self.emit(
            EventRegistry::PLUGIN_TRUSTED,
            json!({
                "pluginId": plugin_id,
                "digest": records[position].digest,
            }),
        );
        Ok(records[position].clone())
    }

    /// Revokes trust; the next activation requires a fresh trust decision.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`] or an I/O failure.
    pub fn revoke_trust(&self, plugin_id: &str) -> Result<InstalledPlugin, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;
        records[position].trust = WorkspaceTrust::Pending;
        self.save_records(&records)?;
        Ok(records[position].clone())
    }

    /// Returns the activation gate after enabled/trust/consent checks.
    ///
    /// Pending trust returns [`MarketError::TrustPending`] **before** reading
    /// the declaration, so an untrusted plugin's contributions are never
    /// parsed. A valid digest change or an integrity-signature mismatch
    /// detected here resets trust and fails closed.
    ///
    /// # Errors
    ///
    /// [`MarketError::NotInstalled`], [`MarketError::PluginDisabled`],
    /// [`MarketError::TrustPending`], [`MarketError::InvalidInstall`] or
    /// [`MarketError::ConsentRequired`].
    pub fn activation(&self, plugin_id: &str) -> Result<Activation, MarketError> {
        let _guard = self.lock();
        let mut records = self.load_records()?;
        let position = record_index(&records, plugin_id)?;

        if !records[position].enabled {
            return Err(MarketError::PluginDisabled {
                plugin_id: plugin_id.to_owned(),
            });
        }
        if !records[position].trust.is_trusted() {
            return Err(MarketError::TrustPending {
                plugin_id: plugin_id.to_owned(),
            });
        }

        let before = records[position].clone();
        self.ensure_consistent(&mut records, position)?;
        if records[position] != before {
            self.save_records(&records)?;
        }
        if !records[position].trust.is_trusted() {
            return Err(MarketError::TrustPending {
                plugin_id: plugin_id.to_owned(),
            });
        }

        let directory = self.plugin_dir(plugin_id);
        if !directory.is_dir() {
            return Err(MarketError::invalid_install(
                plugin_id,
                "installed directory is missing",
            ));
        }
        let declaration = read_installed_declaration(plugin_id, &directory)?;

        if declaration.digest != records[position].digest
            || declaration.manifest.version != records[position].version
        {
            records[position].digest = declaration.digest;
            records[position].version = declaration.manifest.version;
            records[position].trust = WorkspaceTrust::Pending;
            records[position].integrity_ok = false;
            records[position].signature.clear();
            self.save_records(&records)?;
            return Err(MarketError::TrustPending {
                plugin_id: plugin_id.to_owned(),
            });
        }

        if declaration.revision > records[position].consented_revision {
            self.emit(
                EventRegistry::PLUGIN_CONSENT_REQUIRED,
                json!({
                    "pluginId": plugin_id,
                    "consented": records[position].consented_revision,
                    "required": declaration.revision,
                }),
            );
            return Err(MarketError::ConsentRequired {
                plugin_id: plugin_id.to_owned(),
                consented: records[position].consented_revision,
                required: declaration.revision,
            });
        }

        Ok(Activation {
            plugin_id: plugin_id.to_owned(),
            version: declaration.manifest.version.clone(),
            directory,
            manifest: declaration.manifest,
            digest: declaration.digest,
            grants: declaration.grants,
        })
    }

    /// Activation check followed by [`PluginManager::load`].
    ///
    /// # Errors
    ///
    /// [`MarketError`] for the activation gate or the manifest/contribution
    /// load (reported as [`MarketError::Manifest`]).
    pub fn activate_into(
        &self,
        manager: &mut PluginManager,
        plugin_id: &str,
    ) -> Result<PluginSummary, MarketError> {
        if let Some(summary) = manager
            .list()
            .into_iter()
            .find(|summary| summary.id() == plugin_id)
        {
            return Ok(summary);
        }
        let activation = self.activation(plugin_id)?;
        manager
            .load(&activation.directory)
            .map_err(MarketError::Manifest)
    }

    /// Unloads a plugin if it is currently loaded.
    ///
    /// # Errors
    ///
    /// [`MarketError::Manifest`] only for an unexpected unload failure.
    pub fn deactivate(
        &self,
        manager: &mut PluginManager,
        plugin_id: &str,
    ) -> Result<(), MarketError> {
        if !manager.is_loaded(plugin_id) {
            return Ok(());
        }
        manager.unload(plugin_id).map_err(MarketError::Manifest)
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn plugin_dir(&self, plugin_id: &str) -> PathBuf {
        self.plugins_root().join(plugin_id)
    }

    fn emit(&self, kind: &'static str, payload: Value) {
        if let Some(hook) = &self.event_hook {
            hook(kind, payload);
        }
    }

    /// Re-reads the installed declaration and integrity signature.
    ///
    /// A valid declaration change resets trust to `pending` and clears the old
    /// signature; the next explicit trust re-signs the new content. A changed
    /// non-declaration file (or any other signature mismatch) is tampering:
    /// trust is persisted as `pending` and [`MarketError::InvalidInstall`] is
    /// returned. Records written before P18 have no signature; the first
    /// consistent read establishes a local baseline.
    fn ensure_consistent(
        &self,
        records: &mut [InstalledPlugin],
        position: usize,
    ) -> Result<(), MarketError> {
        let id = records[position].id.clone();
        let directory = self.plugin_dir(&id);
        if !directory.is_dir() {
            records[position].trust = WorkspaceTrust::Pending;
            records[position].integrity_ok = false;
            self.save_records(records)?;
            return Err(MarketError::invalid_install(
                &id,
                "installed directory is missing",
            ));
        }
        let declaration = match read_installed_declaration(&id, &directory) {
            Ok(declaration) => declaration,
            Err(error) => {
                // An unreadable/invalid declaration is tampering: never leave
                // a previously trusted record trusted.
                records[position].trust = WorkspaceTrust::Pending;
                records[position].integrity_ok = false;
                self.save_records(records)?;
                return Err(error);
            }
        };
        let mut record = records[position].clone();
        if declaration.digest != record.digest || declaration.manifest.version != record.version {
            record.digest = declaration.digest;
            record.version = declaration.manifest.version;
            record.trust = WorkspaceTrust::Pending;
            record.integrity_ok = false;
            record.signature.clear();
        }
        record.path = relative_plugin_path(&id);
        record.signature_algorithm = SIGNATURE_ALGORITHM.to_owned();

        match self.verify_installed_signature(&record, &directory) {
            Ok(IntegrityState::Valid) => record.integrity_ok = true,
            Ok(IntegrityState::Missing) => {
                // Legacy/unsigned baseline (or a declaration change cleared the
                // old signature): sign the current content, but never grant
                // trust here. `trust_plugin` is the explicit user decision.
                let key = load_or_create_signing_key(&self.plugins_root())?;
                record.signature = compute_signature(&key, &directory, &record.digest)?;
                record.integrity_ok = true;
            }
            Ok(IntegrityState::Mismatch) => {
                record.trust = WorkspaceTrust::Pending;
                record.integrity_ok = false;
                records[position] = record;
                self.save_records(records)?;
                return Err(MarketError::invalid_install(
                    &id,
                    "installed files do not match the recorded signature",
                ));
            }
            Err(error) => {
                record.trust = WorkspaceTrust::Pending;
                record.integrity_ok = false;
                records[position] = record;
                self.save_records(records)?;
                return Err(error);
            }
        }
        records[position] = record;
        Ok(())
    }

    fn verify_installed_signature(
        &self,
        record: &InstalledPlugin,
        directory: &Path,
    ) -> Result<IntegrityState, MarketError> {
        if record.signature.is_empty() {
            return Ok(IntegrityState::Missing);
        }
        let Some(expected) = normalize_signature(&record.signature) else {
            return Ok(IntegrityState::Mismatch);
        };
        let key = load_signing_key(&self.plugins_root())?;
        let actual = compute_signature(&key, directory, &record.digest)?;
        if signatures_match(&expected, &actual) {
            Ok(IntegrityState::Valid)
        } else {
            Ok(IntegrityState::Mismatch)
        }
    }

    fn load_records(&self) -> Result<Vec<InstalledPlugin>, MarketError> {
        let path = self.installed_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let file: InstalledFile = serde_json::from_str(&text).map_err(|error| {
            MarketError::invalid_install(
                "<installed>",
                format!("installed.json is invalid: {error}"),
            )
        })?;
        if file.version != INSTALLED_FILE_VERSION {
            return Err(MarketError::invalid_install(
                "<installed>",
                format!(
                    "installed.json version {} is unsupported; expected {INSTALLED_FILE_VERSION}",
                    file.version
                ),
            ));
        }

        let mut ids = BTreeSet::new();
        for record in &file.plugins {
            validate_record(record)?;
            if !ids.insert(record.id.clone()) {
                return Err(MarketError::invalid_install(
                    &record.id,
                    "duplicate installation record",
                ));
            }
        }
        let mut records = file.plugins;
        records.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(records)
    }

    fn save_records(&self, records: &[InstalledPlugin]) -> Result<(), MarketError> {
        fs::create_dir_all(self.plugins_root())?;
        let mut plugins = records.to_vec();
        plugins.sort_by(|left, right| left.id.cmp(&right.id));
        let file = InstalledFile {
            version: INSTALLED_FILE_VERSION,
            plugins,
        };
        let bytes = serde_json::to_vec_pretty(&file)?;
        let temp = self
            .plugins_root()
            .join(format!(".installed.json.{}.tmp", temp_suffix()));
        fs::write(&temp, bytes)?;
        if let Err(error) = fs::rename(&temp, self.installed_path()) {
            let _ = fs::remove_file(&temp);
            return Err(error.into());
        }
        Ok(())
    }
}

fn record_index(records: &[InstalledPlugin], plugin_id: &str) -> Result<usize, MarketError> {
    records
        .iter()
        .position(|record| record.id == plugin_id)
        .ok_or_else(|| MarketError::NotInstalled {
            plugin_id: plugin_id.to_owned(),
        })
}

fn validate_record(record: &InstalledPlugin) -> Result<(), MarketError> {
    if !is_valid_plugin_name(&record.id) {
        return Err(MarketError::invalid_install(
            &record.id,
            "record id is not a valid plugin name",
        ));
    }
    if parse_version(&record.version).is_err() {
        return Err(MarketError::invalid_install(
            &record.id,
            "record version is not MAJOR.MINOR.PATCH",
        ));
    }
    if normalize_sha256(&record.digest).is_none() {
        return Err(MarketError::invalid_install(
            &record.id,
            "record digest is not sha256:<64 hex>",
        ));
    }
    if record.signature_algorithm != SIGNATURE_ALGORITHM {
        return Err(MarketError::invalid_install(
            &record.id,
            format!(
                "record signatureAlgorithm {:?} is unsupported",
                record.signature_algorithm
            ),
        ));
    }
    if !record.signature.is_empty() && normalize_signature(&record.signature).is_none() {
        return Err(MarketError::invalid_install(
            &record.id,
            "record signature is not hmac-sha256:<64 hex>",
        ));
    }
    if record.path.replace('\\', "/") != relative_plugin_path(&record.id) {
        return Err(MarketError::invalid_install(
            &record.id,
            "record path does not match its plugin id",
        ));
    }
    Ok(())
}

fn relative_plugin_path(plugin_id: &str) -> String {
    format!("{PLUGINS_DIR_NAME}/{plugin_id}")
}

fn temp_suffix() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn resolve_source_dir(entry: &IndexPlugin, index_dir: &Path) -> Result<PathBuf, MarketError> {
    if !entry.source.is_local() {
        return Err(MarketError::UnsupportedSource {
            kind: entry.source.kind.as_str().to_owned(),
        });
    }
    let raw =
        entry.source.path.as_deref().ok_or_else(|| {
            MarketError::invalid_install(&entry.id, "local source path is missing")
        })?;
    let path = Path::new(raw);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        index_dir.join(path)
    };
    if !path.is_dir() {
        return Err(MarketError::invalid_install(
            &entry.id,
            format!("source directory {} is missing", path.display()),
        ));
    }
    Ok(path)
}

fn check_index_matches(entry: &IndexPlugin, declaration: &Declaration) -> Result<(), MarketError> {
    if declaration.manifest.version != entry.version {
        return Err(MarketError::invalid_install(
            &entry.id,
            format!(
                "index version {} does not match manifest version {}",
                entry.version, declaration.manifest.version
            ),
        ));
    }
    Ok(())
}

fn check_integrity(entry: &IndexPlugin, digest: &str) -> Result<(), MarketError> {
    let Some(declared) = &entry.integrity else {
        return Ok(());
    };
    let declared = normalize_sha256(declared)
        .ok_or_else(|| MarketError::invalid_install(&entry.id, "index integrity is malformed"))?;
    let actual = normalize_sha256(digest)
        .ok_or_else(|| MarketError::invalid_install(&entry.id, "computed digest is malformed"))?;
    if declared != actual {
        return Err(MarketError::IntegrityMismatch {
            plugin_id: entry.id.clone(),
            expected: declared,
            actual,
        });
    }
    Ok(())
}

fn read_source_declaration(plugin_id: &str, directory: &Path) -> Result<Declaration, MarketError> {
    let path = directory.join(PLUGIN_MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|error| {
        MarketError::invalid_install(plugin_id, format!("plugin.json is unreadable: {error}"))
    })?;
    parse_declaration(plugin_id, &text)
}

fn read_installed_declaration(
    plugin_id: &str,
    directory: &Path,
) -> Result<Declaration, MarketError> {
    let path = directory.join(PLUGIN_MANIFEST_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return Err(MarketError::invalid_install(
                plugin_id,
                format!("plugin.json is unreadable: {error}"),
            ))
        }
    };
    parse_declaration(plugin_id, &text).map_err(|error| match error {
        MarketError::Manifest(error) => {
            MarketError::invalid_install(plugin_id, format!("plugin.json is invalid: {error}"))
        }
        MarketError::RuleNotRestrictive { rule, .. } => MarketError::invalid_install(
            plugin_id,
            format!("installed plugin declares non-restrictive rule {rule:?}"),
        ),
        other => other,
    })
}

fn parse_declaration(plugin_id: &str, text: &str) -> Result<Declaration, MarketError> {
    let manifest = parse_manifest(text)?;
    if manifest.name != plugin_id {
        return Err(MarketError::invalid_install(
            plugin_id,
            format!(
                "manifest name {:?} does not match the plugin id",
                manifest.name
            ),
        ));
    }
    validate_restrict_only(&manifest)?;
    let grants = manifest_grants(&manifest, plugin_id)?;
    let revision = manifest_consent_revision(&manifest, plugin_id)?;
    let digest = declaration_digest(text).map_err(|error| {
        MarketError::invalid_install(plugin_id, format!("plugin.json digest failed: {error}"))
    })?;
    Ok(Declaration {
        manifest,
        digest,
        revision,
        grants,
    })
}

fn manifest_grants(
    manifest: &PluginManifest,
    plugin_id: &str,
) -> Result<PluginGrants, MarketError> {
    let Some(extension) = &manifest.extension else {
        return Ok(PluginGrants::default());
    };
    PluginGrants::from_manifest_grants(&extension.grants).map_err(|diagnostics| {
        MarketError::invalid_install(
            plugin_id,
            format!("invalid grants: {}", diagnostics.join("; ")),
        )
    })
}

fn manifest_consent_revision(
    manifest: &PluginManifest,
    plugin_id: &str,
) -> Result<u64, MarketError> {
    let mut revision = 0;
    if let Some(value) = manifest.extra.get("consentRevision") {
        revision = revision.max(parse_revision(value, plugin_id, "consentRevision")?);
    }
    if let Some(extension) = &manifest.extension {
        if let Some(value) = extension.extra.get("consentRevision") {
            revision = revision.max(parse_revision(
                value,
                plugin_id,
                "extension.consentRevision",
            )?);
        }
    }
    Ok(revision)
}

fn parse_revision(value: &Value, plugin_id: &str, label: &str) -> Result<u64, MarketError> {
    value
        .as_u64()
        .filter(|revision| *revision >= 1)
        .ok_or_else(|| {
            MarketError::invalid_install(plugin_id, format!("{label} must be an integer >= 1"))
        })
}

fn copy_dir_all(source: &Path, destination: &Path, plugin_id: &str) -> Result<(), MarketError> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if file_type.is_symlink() {
            return Err(MarketError::invalid_install(
                plugin_id,
                "plugin sources must not contain symlinks",
            ));
        }
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target, plugin_id)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        } else {
            return Err(MarketError::invalid_install(
                plugin_id,
                "plugin sources must contain only files and directories",
            ));
        }
    }
    Ok(())
}

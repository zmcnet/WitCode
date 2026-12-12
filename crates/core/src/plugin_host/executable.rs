//! Executable plugin declaration validation (P17-A).
//!
//! Contract: `data/decisions/0019-p17-plugin-isolation.md` §1.
//!
//! A manifest with `extension.main` describes an executable plugin; one
//! without it stays declarative and keeps the P15 in-process loader. The main
//! entry must be a relative path that stays inside the plugin directory, must
//! exist as a file, and may be followed by `extension.host.args`. Absolute
//! paths, Windows drive-relative paths, `.` components that escape and `..`
//! are rejected before any process can be created.
//!
//! `extension.host` is not a known P3 field, so it lives in the manifest's
//! preserved `extra` map. This module reads `host.args` but never rewrites it.
//!
//! On Unix the main file must also carry an executable bit. Windows has no
//! portable executable bit, so there the enforceable check is "an existing
//! regular file inside the canonical plugin directory"; the sandbox launcher
//! owns actual execution and must report spawn failure.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use witcode_plugin_api::manifest::PluginManifest;

use super::error::HostError;
use super::types::PluginTrustTier;

/// Validated executable plugin entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutableEntry {
    /// Plugin id from the manifest `name`.
    pub plugin_id: String,
    /// Canonical plugin directory (working directory for the process).
    pub plugin_dir: PathBuf,
    /// Canonical executable path inside the plugin directory.
    pub main: PathBuf,
    /// Main path as declared in the manifest.
    pub main_relative: String,
    /// `extension.host.args`, in declaration order.
    pub args: Vec<String>,
    /// Always [`PluginTrustTier::ExecutableSandboxed`].
    pub trust_tier: PluginTrustTier,
    /// Display-only signature label; never used for trust decisions.
    pub signature_label: Option<String>,
}

/// Validates `extension.main` against the plugin directory.
///
/// The manifest is expected to have passed the P3 `parse_manifest` checks;
/// this function adds the P17 executable-entry checks only.
///
/// Returns `Ok(None)` when the manifest has no `extension`/`main` (a
/// declarative plugin). Returns `Ok(Some(entry))` for a valid executable
/// entry. Path traversal, absolute paths, missing files and files that
/// canonicalize outside the plugin directory are
/// [`HostError::InvalidManifest`].
pub fn validate_executable_entry(
    plugin_dir: &Path,
    manifest: &PluginManifest,
) -> Result<Option<ExecutableEntry>, HostError> {
    let Some(extension) = manifest.extension.as_ref() else {
        return Ok(None);
    };
    let Some(raw_main) = extension.main.as_deref() else {
        return Ok(None);
    };
    let raw_main = raw_main.trim();
    let mut diagnostics = Vec::new();

    if raw_main.is_empty() {
        diagnostics.push("extension.main must not be empty".to_owned());
    } else {
        if is_absolute_like(raw_main) {
            diagnostics.push(format!(
                "extension.main {raw_main:?} must be a relative path inside the plugin directory"
            ));
        }
        if has_parent_component(raw_main) {
            diagnostics.push(format!(
                "extension.main {raw_main:?} must not contain \"..\" components"
            ));
        }
    }

    let args = parse_host_args(extension.extra.get("host"), &mut diagnostics);
    if !diagnostics.is_empty() {
        return Err(HostError::InvalidManifest { diagnostics });
    }

    let plugin_dir = plugin_dir
        .canonicalize()
        .map_err(|error| HostError::InvalidManifest {
            diagnostics: vec![format!(
                "plugin directory {} is not accessible: {error}",
                plugin_dir.display()
            )],
        })?;

    let candidate = plugin_dir.join(raw_main);
    if !candidate.is_file() {
        return Err(HostError::InvalidManifest {
            diagnostics: vec![format!(
                "extension.main {raw_main:?} does not exist or is not a file at {}",
                candidate.display()
            )],
        });
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&candidate)
            .map_err(|error| HostError::InvalidManifest {
                diagnostics: vec![format!(
                    "extension.main {raw_main:?} metadata is not readable: {error}"
                )],
            })?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err(HostError::InvalidManifest {
                diagnostics: vec![format!(
                    "extension.main {raw_main:?} is not executable (mode {mode:o})"
                )],
            });
        }
    }

    let main = candidate
        .canonicalize()
        .map_err(|error| HostError::InvalidManifest {
            diagnostics: vec![format!(
                "extension.main {raw_main:?} cannot be resolved: {error}"
            )],
        })?;
    if !main.starts_with(&plugin_dir) {
        return Err(HostError::InvalidManifest {
            diagnostics: vec![format!(
                "extension.main {raw_main:?} resolves outside the plugin directory"
            )],
        });
    }

    Ok(Some(ExecutableEntry {
        plugin_id: manifest.name.clone(),
        plugin_dir,
        main,
        main_relative: raw_main.to_owned(),
        args,
        trust_tier: PluginTrustTier::ExecutableSandboxed,
        signature_label: signature_label(manifest),
    }))
}

fn is_absolute_like(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    raw.starts_with('/')
        || raw.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || Path::new(raw).is_absolute()
        || Path::new(raw)
            .components()
            .any(|component| matches!(component, Component::RootDir | Component::Prefix(_)))
}

fn has_parent_component(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|segment| segment == "..")
        || Path::new(raw)
            .components()
            .any(|component| component == Component::ParentDir)
}

fn parse_host_args(host: Option<&Value>, diagnostics: &mut Vec<String>) -> Vec<String> {
    let Some(host) = host else {
        return Vec::new();
    };
    let Some(object) = host.as_object() else {
        diagnostics.push("extension.host must be an object".to_owned());
        return Vec::new();
    };
    let Some(args) = object.get("args") else {
        return Vec::new();
    };
    let Some(array) = args.as_array() else {
        diagnostics.push("extension.host.args must be an array of strings".to_owned());
        return Vec::new();
    };
    let mut parsed = Vec::with_capacity(array.len());
    for (index, item) in array.iter().enumerate() {
        match item.as_str() {
            Some(arg) => parsed.push(arg.to_owned()),
            None => diagnostics.push(format!("extension.host.args[{index}] must be a string")),
        }
    }
    parsed
}

fn signature_label(manifest: &PluginManifest) -> Option<String> {
    manifest
        .extension
        .as_ref()?
        .extra
        .get("signature")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    fn manifest(main: Option<&str>, host: Option<Value>) -> PluginManifest {
        let mut extension = json!({
            "engines": { "witcode": "^0.1.0" },
            "activationEvents": [],
            "grants": [],
            "contributes": {}
        });
        if let Some(main) = main {
            extension["main"] = json!(main);
        }
        if let Some(host) = host {
            extension["host"] = host;
        }
        serde_json::from_value(json!({
            "name": "echo",
            "version": "0.1.0",
            "extension": extension
        }))
        .expect("manifest")
    }

    fn invalid_diagnostics(error: HostError) -> Vec<String> {
        match error {
            HostError::InvalidManifest { diagnostics } => diagnostics,
            other => panic!("expected InvalidManifest, got {other:?}"),
        }
    }

    #[test]
    fn declarative_manifest_has_no_executable_entry() {
        assert_eq!(
            validate_executable_entry(Path::new("plugins/echo"), &manifest(None, None))
                .expect("declarative"),
            None
        );
    }

    #[test]
    fn valid_main_and_host_args_become_an_executable_entry() {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("bin")).expect("mkdir");
        fs::write(dir.path().join("bin/echo.exe"), b"stub").expect("write main");

        let manifest = manifest(
            Some("bin/echo.exe"),
            Some(json!({ "args": ["--mode", "json"], "future": true })),
        );
        let entry = validate_executable_entry(dir.path(), &manifest)
            .expect("valid")
            .expect("executable");

        assert_eq!(entry.plugin_id, "echo");
        assert_eq!(entry.main_relative, "bin/echo.exe");
        assert!(entry.main.ends_with("echo.exe"));
        assert_eq!(entry.args, vec!["--mode".to_owned(), "json".to_owned()]);
        assert_eq!(entry.trust_tier, PluginTrustTier::ExecutableSandboxed);
        assert_eq!(
            entry.plugin_dir,
            dir.path().canonicalize().expect("canonical")
        );

        // Unknown `extension.host` fields stay in the manifest extra map.
        let host = manifest
            .extension
            .as_ref()
            .and_then(|extension| extension.extra.get("host"))
            .expect("host preserved");
        assert_eq!(host["future"], json!(true));
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let dir = tempdir().expect("tempdir");
        for main in [
            "../evil.exe",
            "..\\evil.exe",
            "bin/../../evil.exe",
            "/etc/passwd",
            "\\windows\\evil.exe",
            "C:\\Windows\\evil.exe",
            "C:evil.exe",
            "\\\\server\\share\\evil.exe",
        ] {
            let error = validate_executable_entry(dir.path(), &manifest(Some(main), None))
                .expect_err("path must be rejected");
            let diagnostics = invalid_diagnostics(error);
            assert!(
                diagnostics
                    .iter()
                    .any(|line| line.contains("extension.main")),
                "diagnostics must explain {main:?}: {diagnostics:?}"
            );
        }
    }

    #[test]
    fn rejects_missing_files_and_bad_host_args() {
        let dir = tempdir().expect("tempdir");
        let error = validate_executable_entry(dir.path(), &manifest(Some("missing.exe"), None))
            .expect_err("missing file");
        assert!(invalid_diagnostics(error)
            .iter()
            .any(|line| line.contains("does not exist")));

        let error = validate_executable_entry(
            dir.path(),
            &manifest(Some("missing.exe"), Some(json!({"args": "--json"}))),
        )
        .expect_err("bad args");
        assert!(invalid_diagnostics(error)
            .iter()
            .any(|line| line.contains("array of strings")));

        let error = validate_executable_entry(
            dir.path(),
            &manifest(Some("missing.exe"), Some(json!({"args": ["ok", 1]}))),
        )
        .expect_err("non-string arg");
        assert!(invalid_diagnostics(error)
            .iter()
            .any(|line| line.contains("args[1]")));

        let error = validate_executable_entry(
            dir.path(),
            &manifest(Some("missing.exe"), Some(json!("not-an-object"))),
        )
        .expect_err("bad host");
        assert!(invalid_diagnostics(error)
            .iter()
            .any(|line| line.contains("must be an object")));
    }

    #[test]
    fn signature_is_a_display_label_only() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("echo.exe"), b"stub").expect("write main");
        let mut value = serde_json::to_value(manifest(Some("echo.exe"), None)).expect("manifest");
        value["extension"]["signature"] = json!("label:demo");
        let manifest: PluginManifest = serde_json::from_value(value).expect("manifest");

        let entry = validate_executable_entry(dir.path(), &manifest)
            .expect("valid")
            .expect("executable");
        assert_eq!(entry.signature_label.as_deref(), Some("label:demo"));
        assert_eq!(entry.trust_tier, PluginTrustTier::for_executable(true));
        assert_eq!(entry.trust_tier, PluginTrustTier::for_executable(false));
    }
}

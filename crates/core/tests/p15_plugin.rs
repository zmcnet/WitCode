//! P15-A: local plugin index, install/trust/consent/grants, audit and the
//! capability gateway.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1–§3、§6、§9-A.
//! Tests use only public APIs and `tempfile`; no network and no repository
//! fixtures are mutated.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use serde_json::{json, Value};
use tempfile::TempDir;

use witcode_core::events::{DispatchMode, EventDomain, EventRegistry};
use witcode_core::plugin::audit::{AuditOutcome, PluginAuditLog, AUDIT_RETENTION_DAYS};
use witcode_core::plugin::gateway::{
    BackendError, BackendId, CapabilityBackend, CapabilityDef, CapabilityGateway, CapabilityKind,
    GatewayError, MemoryReadHost, CAP_NOTIFICATIONS_LIST, CAP_SESSIONS_EVENTS, CAP_SESSIONS_LIST,
    CAP_SESSION_MESSAGES, CAP_SESSION_SUMMARY, CAP_SLOT_RENDER,
};
use witcode_core::plugin::grants::{GrantLevel, PluginGrants};
use witcode_core::plugin::loader::PluginManager;
use witcode_core::plugin::manifest::host_version;
use witcode_core::plugin::registry::ContributionCounts;
use witcode_core::plugin::trust::WorkspaceTrust;
use witcode_core::plugin_market::{
    declaration_digest, load_index_location, parse_index, MarketError, PluginEventHook,
    PluginInstaller, SourceKind,
};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn plugin_manifest(id: &str, version: &str) -> Value {
    json!({
        "name": id,
        "version": version,
        "description": format!("{id} test plugin"),
        "extension": {
            "engines": { "witcode": "^0.1.0" },
            "activationEvents": ["onStartup"],
            "grants": ["sessions.read"],
            "contributes": {
                "tools": [{
                    "id": format!("{id}.echo"),
                    "name": format!("{}_echo", id.replace('-', "_")),
                    "description": "Echo the provided text.",
                    "input_schema": { "type": "object" },
                    "output_safety": "exact",
                    "risk_level": "low",
                    "side_effect_scope": "none"
                }],
                "ui_slots": [{
                    "id": format!("{id}.sidebar"),
                    "slot": "main.sidebar",
                    "cardinality": "many",
                    "scope": "session"
                }],
                "hooks": [{ "id": format!("{id}.audit"), "event": "session/created" }]
            }
        }
    })
}

fn local_entry(id: &str, version: &str, source: &str) -> Value {
    json!({
        "id": id,
        "name": id,
        "version": version,
        "engines": { "witcode": "^0.1.0" },
        "source": { "kind": "local", "path": source },
        "consentRevision": 1
    })
}

fn write_source_plugin(root: &Path, id: &str, manifest: &Value) -> PathBuf {
    let directory = root.join(id);
    fs::create_dir_all(&directory).expect("create source directory");
    fs::write(
        directory.join("plugin.json"),
        serde_json::to_vec_pretty(manifest).expect("serialize manifest"),
    )
    .expect("write plugin.json");
    fs::write(directory.join("main.json"), b"{}").expect("write extra file");
    directory
}

fn write_index(path: &Path, plugins: Vec<Value>) {
    let index = json!({
        "version": 1,
        "name": "local-dev",
        "plugins": plugins
    });
    fs::write(
        path,
        serde_json::to_vec_pretty(&index).expect("serialize index"),
    )
    .expect("write index");
}

fn data_root(temp: &TempDir) -> PathBuf {
    temp.path().join("data")
}

fn installer(temp: &TempDir) -> PluginInstaller {
    PluginInstaller::new(data_root(temp))
}

fn install_hello(temp: &TempDir) -> (PluginInstaller, PathBuf) {
    let source_root = temp.path().join("sources");
    write_source_plugin(&source_root, "hello", &plugin_manifest("hello", "0.1.0"));
    let index_path = temp.path().join("index.json");
    write_index(
        &index_path,
        vec![local_entry("hello", "0.1.0", "sources/hello")],
    );
    let installer = installer(temp);
    installer
        .install_local(&index_path, "hello")
        .expect("install hello");
    (installer, index_path)
}

fn installed_manifest_path(installer: &PluginInstaller, id: &str) -> PathBuf {
    installer
        .data_root()
        .join("plugins")
        .join(id)
        .join("plugin.json")
}

// ---------------------------------------------------------------------------
// index validation
// ---------------------------------------------------------------------------

#[test]
fn index_v1_validates_ids_semver_engines_sources_integrity_and_consent() {
    let index = parse_index(
        &json!({
            "version": 1,
            "name": "local-dev",
            "plugins": [
                local_entry("hello", "0.1.0", "plugins/hello"),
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
    assert_eq!(index.plugins[0].source.kind, SourceKind::Local);
    assert_eq!(index.plugins[1].source.kind, SourceKind::Git);
    assert_eq!(index.plugins[2].source.kind, SourceKind::Npm);

    let duplicate = json!({
        "version": 1,
        "name": "local-dev",
        "plugins": [local_entry("hello", "0.1.0", "a"), local_entry("hello", "0.1.0", "b")]
    });
    match parse_index(&duplicate.to_string()) {
        Err(MarketError::InvalidIndex { diagnostics }) => {
            assert!(diagnostics.iter().any(|line| line.contains("duplicate")));
        }
        other => panic!("expected InvalidIndex, got {other:?}"),
    }

    for bad in [
        json!({"version": 2, "name": "x", "plugins": []}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "Hello", "version": "0.1.0", "source": {"kind": "local", "path": "p"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1", "source": {"kind": "local", "path": "p"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1.0",
            "engines": {"witcode": "~0.1.0"},
            "source": {"kind": "local", "path": "p"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1.0", "source": {"kind": "git", "url": "u"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1.0",
            "source": {"kind": "git", "url": "u", "commit": "abc"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1.0", "source": {"kind": "npm"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1.0", "integrity": "sha256:xyz",
            "source": {"kind": "local", "path": "p"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1.0", "consentRevision": 0,
            "source": {"kind": "local", "path": "p"}
        }]}),
        json!({"version": 1, "name": "x", "plugins": [{
            "id": "hello", "version": "0.1.0",
            "source": {"kind": "local", "path": "../escape"}
        }]}),
    ] {
        assert!(
            matches!(
                parse_index(&bad.to_string()),
                Err(MarketError::InvalidIndex { .. })
            ),
            "expected rejection for {bad}"
        );
    }

    // Index ids must be unique and every entry must declare a source.
    let missing_source = json!({
        "version": 1, "name": "x",
        "plugins": [{"id": "hello", "version": "0.1.0"}]
    });
    assert!(matches!(
        parse_index(&missing_source.to_string()),
        Err(MarketError::InvalidIndex { .. })
    ));
}

#[test]
fn non_local_sources_are_unsupported_and_http_never_downloads() {
    let temp = TempDir::new().expect("tempdir");
    let index = parse_index(
        &json!({
            "version": 1,
            "name": "remote",
            "plugins": [
                {
                    "id": "beta",
                    "version": "0.1.0",
                    "source": {
                        "kind": "git",
                        "url": "https://example.invalid/beta.git",
                        "commit": "0123456789abcdef0123456789abcdef01234567"
                    }
                },
                {
                    "id": "gamma",
                    "version": "0.1.0",
                    "source": {"kind": "npm", "package": "gamma"}
                }
            ]
        })
        .to_string(),
    )
    .expect("parse-only index");

    let installer = installer(&temp);
    for (id, kind) in [("beta", "git"), ("gamma", "npm")] {
        match installer.install_from_index(&index, temp.path(), id) {
            Err(MarketError::UnsupportedSource { kind: actual }) => assert_eq!(actual, kind),
            other => panic!("expected UnsupportedSource, got {other:?}"),
        }
    }
    assert!(!installer.plugins_root().join("beta").exists());
    assert!(!installer.plugins_root().join("gamma").exists());

    match load_index_location("https://example.invalid/index.json") {
        Err(MarketError::UnsupportedSource { kind }) => assert_eq!(kind, "http"),
        other => panic!("expected UnsupportedSource, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// install / update / uninstall
// ---------------------------------------------------------------------------

#[test]
fn install_copies_declaration_records_digest_and_refuses_overwrite() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, index_path) = install_hello(&temp);

    let record = installer.get("hello").expect("record");
    assert_eq!(record.id, "hello");
    assert_eq!(record.version, "0.1.0");
    assert_eq!(record.path, "plugins/hello");
    assert!(record.enabled);
    assert_eq!(record.trust, WorkspaceTrust::Pending);
    assert_eq!(record.consented_revision, 1);
    assert!(record.directory(installer.data_root()).is_dir());

    let installed_dir = installer.data_root().join("plugins").join("hello");
    assert!(
        installed_dir.join("main.json").is_file(),
        "extra file copied"
    );
    let manifest_text = fs::read_to_string(installed_dir.join("plugin.json")).expect("manifest");
    assert_eq!(
        record.digest,
        declaration_digest(&manifest_text).expect("digest")
    );

    let raw: Value = serde_json::from_str(
        &fs::read_to_string(installer.installed_path()).expect("installed.json"),
    )
    .expect("parse installed.json");
    assert_eq!(raw["version"], json!(1));
    assert_eq!(raw["plugins"][0]["id"], json!("hello"));
    assert_eq!(raw["plugins"][0]["trust"], json!("pending"));
    assert_eq!(raw["plugins"][0]["consentedRevision"], json!(1));

    match installer.install_local(&index_path, "hello") {
        Err(MarketError::AlreadyInstalled { plugin_id }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected AlreadyInstalled, got {other:?}"),
    }

    match installer.install_local(&index_path, "missing") {
        Err(MarketError::IndexPluginNotFound { plugin_id }) => assert_eq!(plugin_id, "missing"),
        other => panic!("expected IndexPluginNotFound, got {other:?}"),
    }
}

#[test]
fn install_rejects_integrity_version_mismatch_and_malformed_grants() {
    let temp = TempDir::new().expect("tempdir");
    let source_root = temp.path().join("sources");
    write_source_plugin(&source_root, "hello", &plugin_manifest("hello", "0.1.0"));
    let installer = installer(&temp);

    let mut bad_integrity = local_entry("hello", "0.1.0", "sources/hello");
    bad_integrity["integrity"] =
        json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
    let index_path = temp.path().join("index-integrity.json");
    write_index(&index_path, vec![bad_integrity]);
    match installer.install_local(&index_path, "hello") {
        Err(MarketError::IntegrityMismatch { plugin_id, .. }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected IntegrityMismatch, got {other:?}"),
    }
    assert!(installer.list().expect("records").is_empty());

    let index_path = temp.path().join("index-version.json");
    write_index(
        &index_path,
        vec![local_entry("hello", "0.2.0", "sources/hello")],
    );
    match installer.install_local(&index_path, "hello") {
        Err(MarketError::InvalidInstall { plugin_id, .. }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected InvalidInstall, got {other:?}"),
    }

    let mut bad_grants = plugin_manifest("hello", "0.1.0");
    bad_grants["extension"]["grants"] = json!(["sessions.rw"]);
    let source_root = temp.path().join("sources-bad-grants");
    write_source_plugin(&source_root, "hello", &bad_grants);
    let index_path = temp.path().join("index-grants.json");
    write_index(
        &index_path,
        vec![local_entry("hello", "0.1.0", "sources-bad-grants/hello")],
    );
    match installer.install_local(&index_path, "hello") {
        Err(MarketError::InvalidInstall { reason, .. }) => assert!(reason.contains("grants")),
        other => panic!("expected InvalidInstall, got {other:?}"),
    }
    assert!(installer.list().expect("records").is_empty());
}

#[test]
fn update_requires_a_change_and_resets_trust_but_keeps_consent() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, index_path) = install_hello(&temp);
    let original = installer.get("hello").expect("record");
    installer.trust_plugin("hello").expect("trust");
    assert_eq!(
        installer.get("hello").expect("record").trust,
        WorkspaceTrust::Trusted
    );

    match installer.update(&index_path, "hello") {
        Err(MarketError::NoChange { plugin_id }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected NoChange, got {other:?}"),
    }

    let source_manifest = plugin_manifest("hello", "0.2.0");
    write_source_plugin(&temp.path().join("sources"), "hello", &source_manifest);
    write_index(
        &index_path,
        vec![local_entry("hello", "0.2.0", "sources/hello")],
    );
    let updated = installer.update(&index_path, "hello").expect("update");
    assert_eq!(updated.version, "0.2.0");
    assert_ne!(updated.digest, original.digest);
    assert_eq!(updated.trust, WorkspaceTrust::Pending);
    assert!(updated.enabled);
    assert_eq!(updated.consented_revision, original.consented_revision);
    assert_eq!(updated.installed_at, original.installed_at);

    match installer.update(&index_path, "missing") {
        Err(MarketError::NotInstalled { plugin_id }) => assert_eq!(plugin_id, "missing"),
        other => panic!("expected NotInstalled, got {other:?}"),
    }
}

#[test]
fn disable_enable_and_uninstall_update_records_and_directory() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, _index_path) = install_hello(&temp);

    assert!(!installer.disable("hello").expect("disable").enabled);
    assert!(installer.enable("hello").expect("enable").enabled);

    let record = installer.get("hello").expect("record");
    assert_eq!(record.trust, WorkspaceTrust::Pending);
    match installer.activation("hello") {
        Err(MarketError::TrustPending { plugin_id }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected TrustPending, got {other:?}"),
    }

    let directory = record.directory(installer.data_root());
    installer.uninstall("hello").expect("uninstall");
    assert!(!directory.exists());
    match installer.get("hello") {
        Err(MarketError::NotInstalled { plugin_id }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected NotInstalled, got {other:?}"),
    }
    assert!(installer.list().expect("list").is_empty());
    match installer.enable("hello") {
        Err(MarketError::NotInstalled { plugin_id }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected NotInstalled, got {other:?}"),
    }
}

#[test]
fn lifecycle_changes_emit_plugin_events() {
    let temp = TempDir::new().expect("tempdir");
    let source_root = temp.path().join("sources");
    write_source_plugin(&source_root, "hello", &plugin_manifest("hello", "0.1.0"));
    let index_path = temp.path().join("index.json");
    write_index(
        &index_path,
        vec![local_entry("hello", "0.1.0", "sources/hello")],
    );

    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let hook: PluginEventHook = Arc::new(move |kind, _payload| {
        sink.lock().expect("lock").push(kind.to_owned());
    });
    let installer = PluginInstaller::new(data_root(&temp)).with_event_hook(hook);

    installer
        .install_local(&index_path, "hello")
        .expect("install");
    installer.trust_plugin("hello").expect("trust");
    installer.disable("hello").expect("disable");
    installer.enable("hello").expect("enable");

    write_source_plugin(&source_root, "hello", &plugin_manifest("hello", "0.2.0"));
    write_index(
        &index_path,
        vec![local_entry("hello", "0.2.0", "sources/hello")],
    );
    installer.update(&index_path, "hello").expect("update");
    installer.uninstall("hello").expect("uninstall");

    let kinds = seen.lock().expect("lock").clone();
    for expected in [
        "plugin/installed",
        "plugin/trusted",
        "plugin/disabled",
        "plugin/enabled",
        "plugin/updated",
        "plugin/uninstalled",
    ] {
        assert!(
            kinds.iter().any(|kind| kind == expected),
            "missing {expected}; saw {kinds:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// trust / consent / rules
// ---------------------------------------------------------------------------

#[test]
fn trust_is_bound_to_digest_and_pending_plugins_never_activate() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, _index_path) = install_hello(&temp);
    let mut manager = PluginManager::new(host_version(), None);

    match installer.activation("hello") {
        Err(MarketError::TrustPending { plugin_id }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected TrustPending, got {other:?}"),
    }
    assert_eq!(manager.loaded_count(), 0, "pending plugin was activated");
    assert!(manager.registry().is_empty());
    match installer.activate_into(&mut manager, "hello") {
        Err(MarketError::TrustPending { .. }) => {}
        other => panic!("expected TrustPending, got {other:?}"),
    }
    assert!(manager.registry().is_empty());

    let trusted = installer.trust_plugin("hello").expect("trust");
    assert_eq!(trusted.trust, WorkspaceTrust::Trusted);
    let summary = installer
        .activate_into(&mut manager, "hello")
        .expect("activate trusted plugin");
    assert_eq!(
        summary.counts(),
        ContributionCounts {
            tools: 1,
            slots: 1,
            hooks: 1
        }
    );
    assert_eq!(manager.loaded_count(), 1);
    installer
        .deactivate(&mut manager, "hello")
        .expect("deactivate");
    assert_eq!(manager.loaded_count(), 0);

    // A valid declaration change is accepted as content, but trust resets.
    let manifest_path = installed_manifest_path(&installer, "hello");
    let mut changed = plugin_manifest("hello", "0.1.0");
    changed["description"] = json!("changed declaration");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&changed).expect("serialize"),
    )
    .expect("rewrite manifest");
    let record = installer.get("hello").expect("consistent record");
    assert_eq!(record.trust, WorkspaceTrust::Pending);
    assert_ne!(record.digest, trusted.digest);
    match installer.activation("hello") {
        Err(MarketError::TrustPending { .. }) => {}
        other => panic!("expected TrustPending after digest change, got {other:?}"),
    }
    assert_eq!(manager.loaded_count(), 0);

    installer.trust_plugin("hello").expect("retrust new digest");
    installer
        .activate_into(&mut manager, "hello")
        .expect("activate changed declaration");
    assert_eq!(manager.loaded_count(), 1);
    installer
        .deactivate(&mut manager, "hello")
        .expect("deactivate");

    // Invalid JSON and a missing manifest are tampering, not a new digest.
    fs::write(&manifest_path, b"{ this is not json").expect("tamper");
    match installer.get("hello") {
        Err(MarketError::InvalidInstall { plugin_id, .. }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected InvalidInstall, got {other:?}"),
    }
    match installer.enable("hello") {
        Err(MarketError::InvalidInstall { plugin_id, .. }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected InvalidInstall, got {other:?}"),
    }

    fs::remove_file(&manifest_path).expect("remove manifest");
    match installer.get("hello") {
        Err(MarketError::InvalidInstall { .. }) => {}
        other => panic!("expected InvalidInstall for missing manifest, got {other:?}"),
    }
}

#[test]
fn consent_revision_gates_enable_and_activation() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, _index_path) = install_hello(&temp);
    installer.trust_plugin("hello").expect("trust");
    installer.disable("hello").expect("disable");

    let mut bumped = plugin_manifest("hello", "0.1.0");
    bumped["description"] = json!("consent revision two");
    bumped["consentRevision"] = json!(2);
    fs::write(
        installed_manifest_path(&installer, "hello"),
        serde_json::to_vec_pretty(&bumped).expect("serialize"),
    )
    .expect("rewrite manifest");

    match installer.enable("hello") {
        Err(MarketError::ConsentRequired {
            plugin_id,
            consented,
            required,
        }) => {
            assert_eq!(plugin_id, "hello");
            assert_eq!(consented, 1);
            assert_eq!(required, 2);
        }
        other => panic!("expected ConsentRequired, got {other:?}"),
    }
    let record = installer.get("hello").expect("record");
    assert!(!record.enabled, "consent failure must not enable");
    assert_eq!(
        record.trust,
        WorkspaceTrust::Pending,
        "digest change reset trust"
    );

    let consented = installer.consent("hello").expect("consent");
    assert_eq!(consented.consented_revision, 2);
    let enabled = installer.enable("hello").expect("enable after consent");
    assert!(enabled.enabled);
    installer.trust_plugin("hello").expect("trust");

    let mut manager = PluginManager::new(host_version(), None);
    installer
        .activate_into(&mut manager, "hello")
        .expect("activate after consent");
    assert_eq!(manager.loaded_count(), 1);
    assert!(installer.activation("hello").is_ok());
}

#[test]
fn plugin_approval_rules_must_only_restrict() {
    let temp = TempDir::new().expect("tempdir");
    let source_root = temp.path().join("sources");

    let mut allowed = plugin_manifest("alpha", "0.1.0");
    allowed["approvalRules"] = json!([
        { "capability": "fs_write", "match": "src/**", "effect": "deny" },
        { "capability": "shell", "effect": "ask" }
    ]);
    write_source_plugin(&source_root, "alpha", &allowed);

    let mut allow_rule = plugin_manifest("beta", "0.1.0");
    allow_rule["approvalRules"] = json!([{ "capability": "fs_write", "effect": "allow" }]);
    write_source_plugin(&source_root, "beta", &allow_rule);

    let mut bypass_rule = plugin_manifest("gamma", "0.1.0");
    bypass_rule["extension"]["approvalRules"] = json!([{ "effect": "bypass" }]);
    write_source_plugin(&source_root, "gamma", &bypass_rule);

    let mut yolo_mode = plugin_manifest("delta", "0.1.0");
    yolo_mode["approvalRules"] = json!({ "mode": "yolo", "rules": [] });
    write_source_plugin(&source_root, "delta", &yolo_mode);

    let mut bypass_mode = plugin_manifest("epsilon", "0.1.0");
    bypass_mode["permissionMode"] = json!("bypass");
    write_source_plugin(&source_root, "epsilon", &bypass_mode);

    let index_path = temp.path().join("index.json");
    write_index(
        &index_path,
        vec![
            local_entry("alpha", "0.1.0", "sources/alpha"),
            local_entry("beta", "0.1.0", "sources/beta"),
            local_entry("gamma", "0.1.0", "sources/gamma"),
            local_entry("delta", "0.1.0", "sources/delta"),
            local_entry("epsilon", "0.1.0", "sources/epsilon"),
        ],
    );
    let installer = installer(&temp);

    installer
        .install_local(&index_path, "alpha")
        .expect("restrictive rules install");
    for id in ["beta", "gamma", "delta", "epsilon"] {
        match installer.install_local(&index_path, id) {
            Err(MarketError::RuleNotRestrictive { plugin_id, .. }) => assert_eq!(plugin_id, id),
            other => panic!("expected RuleNotRestrictive for {id}, got {other:?}"),
        }
        assert!(
            !installer.plugins_root().join(id).exists(),
            "rejected plugin {id} left files behind"
        );
    }
    assert_eq!(installer.list().expect("records").len(), 1);

    // An installed declaration that widens policy is tampering.
    let mut tampered = allowed;
    tampered["approvalRules"] = json!([{ "capability": "fs_write", "effect": "allow" }]);
    fs::write(
        installed_manifest_path(&installer, "alpha"),
        serde_json::to_vec_pretty(&tampered).expect("serialize"),
    )
    .expect("tamper installed manifest");
    match installer.get("alpha") {
        Err(MarketError::InvalidInstall { plugin_id, .. }) => assert_eq!(plugin_id, "alpha"),
        other => panic!("expected InvalidInstall, got {other:?}"),
    }
}

#[test]
fn grants_use_containment_chain_and_independent_switches() {
    let read = PluginGrants::from_levels([GrantLevel::SessionsRead]);
    let write = PluginGrants::from_levels([GrantLevel::SessionsWrite]);
    let full = PluginGrants::from_levels([GrantLevel::SessionsFullAccess]);

    assert!(read.allows(GrantLevel::SessionsRead));
    assert!(!read.allows(GrantLevel::SessionsWrite));
    assert!(write.allows(GrantLevel::SessionsRead));
    assert!(write.allows(GrantLevel::SessionsWrite));
    assert!(!write.allows(GrantLevel::SessionsFullAccess));
    assert!(full.allows(GrantLevel::SessionsRead));
    assert!(full.allows(GrantLevel::SessionsWrite));
    assert!(full.allows(GrantLevel::SessionsFullAccess));

    assert_eq!(read.levels(), vec![GrantLevel::SessionsRead]);
    assert_eq!(
        full.levels(),
        vec![
            GrantLevel::SessionsRead,
            GrantLevel::SessionsWrite,
            GrantLevel::SessionsFullAccess
        ]
    );

    let extras = PluginGrants::from_levels([
        GrantLevel::Notifications,
        GrantLevel::UiSlots,
        GrantLevel::Mcp,
    ]);
    assert!(!extras.sessions_read);
    assert!(extras.notifications && extras.ui_slots && extras.mcp);
    assert!(extras.allows(GrantLevel::Notifications));
    assert!(!extras.allows(GrantLevel::SessionsRead));

    assert_eq!(
        PluginGrants::from_manifest_grants(&[json!("sessions.write"), json!("mcp")])
            .expect("known grants")
            .levels(),
        vec![
            GrantLevel::SessionsRead,
            GrantLevel::SessionsWrite,
            GrantLevel::Mcp
        ]
    );
    assert!(PluginGrants::from_manifest_grants(&[json!("sessions.rw")]).is_err());
}

// ---------------------------------------------------------------------------
// capability gateway
// ---------------------------------------------------------------------------

fn gateway_with_host(temp: &TempDir) -> CapabilityGateway {
    let mut host = MemoryReadHost::new();
    host.insert_session(json!({"id": "s1", "title": "First"}));
    host.insert_session(json!({"id": "s2", "title": "Second"}));
    host.push_message("s1", json!({"role": "user", "text": "TOP-SECRET-PAYLOAD"}));
    host.insert_slot(
        "hello.sidebar",
        json!({"title": "Hello", "markdown": "**hi**", "pluginId": "hello"}),
    );
    host.push_notification(json!({"id": "n1", "text": "note"}));
    let audit = PluginAuditLog::for_data_root(&data_root(temp));
    CapabilityGateway::new(Arc::new(host), audit)
}

#[test]
fn gateway_enforces_table_schema_and_grants() {
    let temp = TempDir::new().expect("tempdir");
    let gateway = gateway_with_host(&temp);
    gateway.set_grants(
        "hello",
        PluginGrants::from_levels([
            GrantLevel::SessionsRead,
            GrantLevel::UiSlots,
            GrantLevel::Notifications,
        ]),
    );

    assert_eq!(
        gateway
            .call("hello", CAP_SESSIONS_LIST, json!({}))
            .expect("sessions.list")
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(
        gateway
            .call("hello", CAP_SESSION_SUMMARY, json!({"sessionId": "s1"}))
            .expect("session.summary")["id"],
        json!("s1")
    );
    assert_eq!(
        gateway
            .call(
                "hello",
                CAP_SESSION_MESSAGES,
                json!({"sessionId": "s1", "limit": 1})
            )
            .expect("session.messages")
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        gateway
            .call("hello", CAP_SLOT_RENDER, json!({"slotId": "hello.sidebar"}))
            .expect("slot.render")["title"],
        json!("Hello")
    );
    assert_eq!(
        gateway
            .call("hello", CAP_NOTIFICATIONS_LIST, json!({}))
            .expect("notifications.list")
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    assert!(matches!(
        gateway.call("hello", CAP_SESSIONS_LIST, json!({"unexpected": true})),
        Err(GatewayError::InputInvalid { .. })
    ));
    assert!(matches!(
        gateway.call("hello", CAP_SESSION_SUMMARY, json!({})),
        Err(GatewayError::InputInvalid { .. })
    ));
    assert!(matches!(
        gateway.call("hello", "fs.read", json!({})),
        Err(GatewayError::CapabilityNotFound { .. })
    ));
    assert!(matches!(
        gateway.call("stranger", CAP_SESSIONS_LIST, json!({})),
        Err(GatewayError::GrantDenied { .. })
    ));

    gateway.set_grants(
        "hello",
        PluginGrants::from_levels([GrantLevel::SessionsRead]),
    );
    assert!(matches!(
        gateway.call("hello", CAP_SLOT_RENDER, json!({"slotId": "hello.sidebar"})),
        Err(GatewayError::GrantDenied {
            required: GrantLevel::UiSlots,
            ..
        })
    ));

    let views = gateway.list_for_plugin("hello");
    assert!(
        views
            .iter()
            .find(|view| view.id == CAP_SESSIONS_LIST)
            .expect("sessions.list view")
            .granted
    );
    assert!(
        !views
            .iter()
            .find(|view| view.id == CAP_SLOT_RENDER)
            .expect("slot view")
            .granted
    );
    assert!(
        views
            .iter()
            .find(|view| view.id == CAP_SESSIONS_EVENTS)
            .expect("subscribe view")
            .kind
            == CapabilityKind::Subscribe
    );
}

#[test]
fn gateway_audit_is_content_free_and_retention_is_thirty_days() {
    let temp = TempDir::new().expect("tempdir");
    let gateway = gateway_with_host(&temp);
    gateway.set_grants(
        "hello",
        PluginGrants::from_levels([GrantLevel::SessionsRead]),
    );

    gateway
        .call("hello", CAP_SESSIONS_LIST, json!({}))
        .expect("list");
    gateway
        .call("hello", CAP_SESSION_MESSAGES, json!({"sessionId": "s1"}))
        .expect("messages");
    assert!(matches!(
        gateway.call("hello", CAP_SLOT_RENDER, json!({"slotId": "hello.sidebar"})),
        Err(GatewayError::GrantDenied { .. })
    ));

    let audit = PluginAuditLog::for_data_root(&data_root(&temp));
    let today = Utc::now().date_naive();
    let entries = audit.read_day(today).expect("read audit");
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|entry| entry.kind == "call"));
    assert!(entries.iter().all(|entry| entry.plugin_id == "hello"));
    assert!(entries
        .iter()
        .any(|entry| entry.outcome == AuditOutcome::Ok));
    let denied = entries
        .iter()
        .find(|entry| entry.outcome == AuditOutcome::Denied)
        .expect("denied audit entry");
    assert_eq!(denied.error_code.as_deref(), Some("grant_denied"));
    assert_eq!(denied.grant, "ui_slots");

    let raw = fs::read_to_string(audit.path_for_date(today)).expect("raw audit");
    assert!(
        !raw.contains("TOP-SECRET-PAYLOAD"),
        "payload leaked to audit"
    );
    assert!(!raw.contains("payload"));
    assert!(!raw.contains(&data_root(&temp).to_string_lossy().to_string()));
    assert!(!raw.contains("plugin.json"));

    assert_eq!(AUDIT_RETENTION_DAYS, 30);
    fs::create_dir_all(audit.dir()).expect("audit dir");
    let old = audit.dir().join("2020-01-01.jsonl");
    fs::write(&old, b"{}\n").expect("old audit");
    let removed = audit.cleanup_at(Utc::now()).expect("cleanup");
    assert!(removed >= 1);
    assert!(!old.exists());
    assert!(audit.path_for_date(today).exists(), "today must be kept");
}

#[test]
fn gateway_subscriptions_are_filtered_owned_and_revocable() {
    let temp = TempDir::new().expect("tempdir");
    let gateway = gateway_with_host(&temp);
    gateway.set_grants(
        "hello",
        PluginGrants::from_levels([GrantLevel::SessionsRead]),
    );
    gateway.set_grants(
        "other",
        PluginGrants::from_levels([GrantLevel::SessionsRead]),
    );

    let first = gateway
        .subscribe("hello", CAP_SESSIONS_EVENTS, json!({"sessionId": "s1"}))
        .expect("subscribe hello");
    let second = gateway
        .subscribe("other", CAP_SESSIONS_EVENTS, json!({"sessionId": "s2"}))
        .expect("subscribe other");
    assert_eq!(gateway.subscriptions("hello").len(), 1);
    assert_eq!(gateway.subscriptions("other").len(), 1);
    assert_eq!(
        gateway
            .matching_subscriptions(CAP_SESSIONS_EVENTS, &json!({"sessionId": "s1"}))
            .len(),
        1
    );
    assert_eq!(
        gateway
            .matching_subscriptions(CAP_SESSIONS_EVENTS, &json!({"sessionId": "s2"}))
            .len(),
        1
    );
    assert!(gateway
        .matching_subscriptions(CAP_SESSIONS_EVENTS, &json!({"sessionId": "s3"}))
        .is_empty());

    assert_eq!(
        gateway
            .unsubscribe("other", first)
            .expect_err("wrong owner"),
        GatewayError::SubscriptionNotFound {
            subscription_id: first
        }
    );
    gateway
        .unsubscribe("hello", first)
        .expect("owner unsubscribe");
    assert!(gateway.subscriptions("hello").is_empty());
    assert_ne!(first, second);

    gateway.set_grants(
        "hello",
        PluginGrants::from_levels([GrantLevel::SessionsRead]),
    );
    gateway
        .subscribe("hello", CAP_SESSIONS_EVENTS, json!({}))
        .expect("resubscribe");
    assert_eq!(gateway.unsubscribe_all("hello"), 1);
    assert_eq!(gateway.subscriptions("other").len(), 1);

    gateway
        .subscribe("hello", CAP_SESSIONS_EVENTS, json!({}))
        .expect("subscribe before revoke");
    gateway.revoke_grants("hello");
    assert!(gateway.subscriptions("hello").is_empty());
    assert!(gateway.grants("hello").is_none());
    assert_eq!(gateway.subscriptions("other").len(), 1);

    let audit = PluginAuditLog::for_data_root(&data_root(&temp));
    let entries = audit.read_day(Utc::now().date_naive()).expect("read audit");
    assert!(entries.iter().any(|entry| entry.kind == "subscribe"));
    assert!(entries.iter().any(|entry| entry.kind == "unsubscribe"));
}

struct WrongTypeBackend;

impl CapabilityBackend for WrongTypeBackend {
    fn dispatch(
        &self,
        _plugin_id: &str,
        _capability: &str,
        _payload: &Value,
    ) -> Result<Value, BackendError> {
        Ok(json!({"ok": "not-a-boolean"}))
    }
}

#[test]
fn gateway_validates_output_schema_and_custom_registrations() {
    let temp = TempDir::new().expect("tempdir");
    let mut gateway = gateway_with_host(&temp);
    gateway.register_backend(BackendId::new("test.wrong"), Arc::new(WrongTypeBackend));

    let def = CapabilityDef {
        id: "test.bool".to_owned(),
        kind: CapabilityKind::Call,
        input_schema: json!({"type": "object", "additionalProperties": false}),
        output_schema: json!({
            "type": "object",
            "required": ["ok"],
            "properties": { "ok": { "type": "boolean" } },
            "additionalProperties": false
        }),
        grant: GrantLevel::SessionsRead,
        backend: BackendId::new("test.wrong"),
    };
    gateway.register_capability(def.clone()).expect("register");

    match gateway.register_capability(def.clone()) {
        Err(GatewayError::DuplicateCapability { capability }) => {
            assert_eq!(capability, "test.bool");
        }
        other => panic!("expected DuplicateCapability, got {other:?}"),
    }
    let invalid = CapabilityDef {
        id: "test.invalid".to_owned(),
        input_schema: json!({"type": "object", "patternProperties": {}}),
        ..def.clone()
    };
    assert!(matches!(
        gateway.register_capability(invalid),
        Err(GatewayError::InvalidSchema { .. })
    ));

    gateway.set_grants(
        "hello",
        PluginGrants::from_levels([GrantLevel::SessionsRead]),
    );
    match gateway.call("hello", "test.bool", json!({})) {
        Err(GatewayError::OutputInvalid { diagnostics, .. }) => {
            assert!(diagnostics.iter().any(|line| line.contains("boolean")));
        }
        other => panic!("expected OutputInvalid, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// event kinds
// ---------------------------------------------------------------------------

#[test]
fn p15_event_kinds_are_registered_as_session_emit() {
    let registry = EventRegistry::v1();
    // P16 added 7 runtime kinds (decision 0018 §6); P17 added 5 host kinds
    // (decision 0019 §5); the earlier kinds remain.
    assert_eq!(registry.len(), 77);
    assert_eq!(EventRegistry::PLUGIN_KINDS.len(), 10);
    assert_eq!(EventRegistry::MCP_KINDS.len(), 3);
    assert_eq!(EventRegistry::WEB_KINDS.len(), 2);
    assert_eq!(EventRegistry::P15_KINDS.len(), 15);

    for kind in EventRegistry::P15_KINDS {
        let spec = registry.spec(kind).expect("P15 kind registered");
        assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
        assert_eq!(spec.mode, DispatchMode::Emit, "kind {kind}");
    }
    assert_eq!(EventRegistry::PLUGIN_INSTALLED, "plugin/installed");
    assert_eq!(
        EventRegistry::PLUGIN_CONSENT_REQUIRED,
        "plugin/consent_required"
    );
    assert_eq!(EventRegistry::MCP_CONFIRMED, "mcp/confirmed");
    assert_eq!(EventRegistry::WEB_SHARE_STOPPED, "web/share_stopped");
}

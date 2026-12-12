//! P18-A: session `updated_at`, persisted plugin grants and local HMAC
//! integrity signatures.
//!
//! Contract: `data/decisions/0020-p18-hardening.md` §1–§3、§8-A.
//! Tests use only public APIs and `tempfile`; no network and no repository
//! fixtures are mutated.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tempfile::TempDir;

use witcode_core::events::Event;
use witcode_core::plugin::audit::PluginAuditLog;
use witcode_core::plugin::gateway::{
    CapabilityGateway, GatewayError, MemoryReadHost, CAP_NOTIFICATIONS_LIST, CAP_SESSIONS_LIST,
};
use witcode_core::plugin::grants::{GrantLevel, PluginGrants};
use witcode_core::plugin::trust::WorkspaceTrust;
use witcode_core::plugin_market::{
    InstalledPlugin, MarketError, PluginInstaller, SIGNATURE_ALGORITHM, SIGNATURE_PREFIX,
    SIGNING_KEY_FILE, SIGNING_KEY_LEN,
};
use witcode_core::session::{SessionMeta, SessionPaths, SessionStore};

// ---------------------------------------------------------------------------
// session helpers
// ---------------------------------------------------------------------------

const SESSION_A: &str = "0199c0f0-0000-7000-8000-0000000000a1";
const SESSION_B: &str = "0199c0f0-0000-7000-8000-0000000000b2";

fn session_event(session_id: &str) -> Event {
    Event::new_session(session_id, "message/user", json!({ "text": "hello" }))
        .expect("valid session event")
}

fn recorded(store: &SessionStore, session_id: &str) -> SessionMeta {
    store
        .list_sessions()
        .expect("list sessions")
        .into_iter()
        .find(|meta| meta.session_id == session_id)
        .expect("session present")
}

#[test]
fn append_touches_updated_at_and_lists_by_recent_activity() {
    let dir = TempDir::new().expect("tempdir");
    let data_root = dir.path().join("data");
    let store = SessionStore::open(&data_root).expect("store");

    store
        .create_session(SessionMeta::new(SESSION_A, "wk", "/workspace"))
        .expect("create a");
    store
        .create_session(SessionMeta::new(SESSION_B, "wk", "/workspace"))
        .expect("create b");

    let before = recorded(&store, SESSION_A);
    assert_eq!(before.updated_at, before.created_at);

    store.append(session_event(SESSION_A)).expect("append a");
    let after = recorded(&store, SESSION_A);
    assert!(
        after.updated_at > before.updated_at,
        "append must advance updated_at"
    );
    assert!(after.updated_at >= after.created_at);

    // `meta.json` on disk is touched atomically, not only the index row.
    let paths = SessionPaths::new(store.root(), SESSION_A);
    let on_disk = SessionMeta::load(&paths).expect("meta.json");
    assert_eq!(on_disk.updated_at, after.updated_at);

    // A is the most recently active session; after appending to B the order
    // flips. No sleeps: the store keeps a strictly increasing activity clock.
    let listed = store.list_sessions().expect("list");
    assert_eq!(listed[0].session_id, SESSION_A);
    store.append(session_event(SESSION_B)).expect("append b");
    let listed = store.list_sessions().expect("list");
    assert_eq!(listed[0].session_id, SESSION_B);
    assert_eq!(listed[1].session_id, SESSION_A);
    assert!(listed[0].updated_at > listed[1].updated_at);

    // The touched timestamp survives reopening (SQLite row + meta.json).
    drop(store);
    let reopened = SessionStore::open(&data_root).expect("reopen");
    assert_eq!(
        recorded(&reopened, SESSION_B).updated_at,
        listed[0].updated_at
    );
}

// ---------------------------------------------------------------------------
// plugin helpers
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

fn with_signature_label(mut entry: Value, label: &str) -> Value {
    entry["signatureLabel"] = json!(label);
    entry
}

fn write_source_plugin(root: &Path, id: &str, manifest: &Value) {
    let directory = root.join(id);
    fs::create_dir_all(&directory).expect("create source directory");
    fs::write(
        directory.join("plugin.json"),
        serde_json::to_vec_pretty(manifest).expect("serialize manifest"),
    )
    .expect("write plugin.json");
    fs::write(directory.join("main.json"), b"{}").expect("write extra file");
}

fn write_index(path: &Path, plugins: Vec<Value>) {
    let index = json!({
        "version": 1,
        "name": "p18-local-dev",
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

fn install_hello(temp: &TempDir, label: Option<&str>) -> (PluginInstaller, PathBuf) {
    let source_root = temp.path().join("sources");
    write_source_plugin(&source_root, "hello", &plugin_manifest("hello", "0.1.0"));
    let entry = local_entry("hello", "0.1.0", "sources/hello");
    let entry = match label {
        Some(label) => with_signature_label(entry, label),
        None => entry,
    };
    let index_path = temp.path().join("index.json");
    write_index(&index_path, vec![entry]);
    let installer = PluginInstaller::new(data_root(temp));
    installer
        .install_local(&index_path, "hello")
        .expect("install hello");
    (installer, index_path)
}

fn record_of(installer: &PluginInstaller, plugin_id: &str) -> InstalledPlugin {
    installer
        .list()
        .expect("records")
        .into_iter()
        .find(|record| record.id == plugin_id)
        .expect("record")
}

fn raw_installed(installer: &PluginInstaller) -> Value {
    serde_json::from_str(&fs::read_to_string(installer.installed_path()).expect("installed.json"))
        .expect("parse installed.json")
}

// ---------------------------------------------------------------------------
// grants persistence
// ---------------------------------------------------------------------------

#[test]
fn grants_are_persisted_restored_and_still_enforced_by_the_gateway() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, _index_path) = install_hello(&temp, None);

    let installed = installer.get("hello").expect("record");
    assert!(
        installed.grants.is_empty(),
        "install must not grant anything"
    );

    let granted = PluginGrants::from_levels([GrantLevel::SessionsWrite, GrantLevel::Mcp]);
    let saved = installer
        .set_grants("hello", granted)
        .expect("persist grants");
    assert_eq!(saved.grants, granted.normalized());
    assert!(saved.grants.sessions_read, "containment chain is applied");

    let raw = raw_installed(&installer);
    assert_eq!(raw["plugins"][0]["grants"]["sessionsRead"], json!(true));
    assert_eq!(raw["plugins"][0]["grants"]["sessionsWrite"], json!(true));
    assert_eq!(raw["plugins"][0]["grants"]["notifications"], json!(false));

    // Reopening the installer (a host restart) restores the same record.
    drop(installer);
    let reopened = PluginInstaller::new(data_root(&temp));
    let restored = reopened.get("hello").expect("record after reopen");
    assert_eq!(restored.grants, granted.normalized());

    // Feeding the record into the gateway keeps the same fail-closed policy:
    // granted capabilities work, undeclared ones are denied.
    let audit = PluginAuditLog::for_data_root(reopened.data_root());
    let gateway = CapabilityGateway::new(Arc::new(MemoryReadHost::new()), audit);
    gateway.set_grants("hello", restored.grants);
    gateway
        .call("hello", CAP_SESSIONS_LIST, json!({}))
        .expect("sessions.list is granted");
    match gateway.call("hello", CAP_NOTIFICATIONS_LIST, json!({})) {
        Err(GatewayError::GrantDenied { required, .. }) => {
            assert_eq!(required, GrantLevel::Notifications);
        }
        other => panic!("expected GrantDenied for notifications.list, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// local HMAC integrity
// ---------------------------------------------------------------------------

#[test]
fn install_signs_content_and_any_file_change_fails_closed() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, index_path) = install_hello(&temp, Some("verified"));

    let record = installer.get("hello").expect("record");
    assert_eq!(record.signature_algorithm, SIGNATURE_ALGORITHM);
    assert!(record.signature.starts_with(SIGNATURE_PREFIX));
    assert!(record.integrity_ok);
    assert_eq!(record.signature_label.as_deref(), Some("verified"));

    let key_path = installer.plugins_root().join(SIGNING_KEY_FILE);
    let key = fs::read(&key_path).expect("signing key");
    assert_eq!(key.len(), SIGNING_KEY_LEN);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&key_path)
            .expect("key metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "signing key must not be group/world readable");
    }

    installer.trust_plugin("hello").expect("trust");
    assert!(installer.activation("hello").is_ok());

    // `plugin.json` canonical digest is unchanged by trailing whitespace, so
    // this is a pure file-content change: the HMAC must catch it.
    let manifest_path = installer
        .data_root()
        .join("plugins")
        .join("hello")
        .join("plugin.json");
    let mut bytes = fs::read(&manifest_path).expect("manifest bytes");
    bytes.push(b'\n');
    fs::write(&manifest_path, bytes).expect("tamper manifest");

    match installer.get("hello") {
        Err(MarketError::InvalidInstall { plugin_id, .. }) => assert_eq!(plugin_id, "hello"),
        other => panic!("expected InvalidInstall after tamper, got {other:?}"),
    }
    let pending = record_of(&installer, "hello");
    assert_eq!(pending.trust, WorkspaceTrust::Pending);
    assert!(!pending.integrity_ok);
    assert!(matches!(
        installer.trust_plugin("hello"),
        Err(MarketError::InvalidInstall { .. })
    ));
    assert!(matches!(
        installer.activation("hello"),
        Err(MarketError::TrustPending { .. })
    ));
    assert!(matches!(
        installer.update(&index_path, "hello"),
        Err(MarketError::InvalidInstall { .. })
    ));
}

#[test]
fn extra_file_change_is_detected_and_update_recomputes_the_signature() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, index_path) = install_hello(&temp, Some("community"));
    let original = installer.get("hello").expect("record");
    installer
        .set_grants(
            "hello",
            PluginGrants::from_levels([GrantLevel::SessionsRead]),
        )
        .expect("grant read");
    installer.trust_plugin("hello").expect("trust");
    assert!(installer.activation("hello").is_ok());

    // Mutating a non-declaration file keeps the digest but breaks the HMAC.
    let extra = installer
        .data_root()
        .join("plugins")
        .join("hello")
        .join("main.json");
    fs::write(&extra, b"{\"tampered\":true}").expect("tamper extra file");
    assert!(matches!(
        installer.get("hello"),
        Err(MarketError::InvalidInstall { .. })
    ));
    assert_eq!(
        record_of(&installer, "hello").trust,
        WorkspaceTrust::Pending
    );

    // Restoring the byte and re-trusting makes the install consistent again.
    fs::write(&extra, b"{}").expect("restore extra file");
    let retrusted = installer.trust_plugin("hello").expect("retrust restored");
    assert_eq!(retrusted.trust, WorkspaceTrust::Trusted);
    assert!(retrusted.integrity_ok);

    // Update from the index recomputes the signature and keeps grants.
    write_source_plugin(
        &temp.path().join("sources"),
        "hello",
        &plugin_manifest("hello", "0.2.0"),
    );
    write_index(
        &index_path,
        vec![with_signature_label(
            local_entry("hello", "0.2.0", "sources/hello"),
            "official",
        )],
    );
    let updated = installer.update(&index_path, "hello").expect("update");
    assert_eq!(updated.version, "0.2.0");
    assert_ne!(updated.signature, original.signature);
    assert!(updated.signature.starts_with(SIGNATURE_PREFIX));
    assert_eq!(updated.signature_algorithm, SIGNATURE_ALGORITHM);
    assert_eq!(updated.signature_label.as_deref(), Some("official"));
    assert_eq!(updated.trust, WorkspaceTrust::Pending);
    assert!(updated.integrity_ok);
    assert!(updated.grants.sessions_read, "grants survive update");
    assert!(matches!(
        installer.activation("hello"),
        Err(MarketError::TrustPending { .. })
    ));
    installer.trust_plugin("hello").expect("trust update");
    assert!(installer.activation("hello").is_ok());
}

#[test]
fn signature_label_is_display_only_and_missing_label_is_none() {
    let temp = TempDir::new().expect("tempdir");
    let (installer, _index_path) = install_hello(&temp, Some("official"));

    let raw = raw_installed(&installer);
    assert_eq!(raw["plugins"][0]["signatureLabel"], json!("official"));
    assert_eq!(
        raw["plugins"][0]["signatureAlgorithm"],
        json!(SIGNATURE_ALGORITHM)
    );
    assert_eq!(raw["plugins"][0]["integrityOk"], json!(true));

    // The label never reduces verification: tampering still fails closed.
    fs::write(
        installer
            .data_root()
            .join("plugins")
            .join("hello")
            .join("main.json"),
        b"{} ",
    )
    .expect("tamper");
    assert!(matches!(
        installer.get("hello"),
        Err(MarketError::InvalidInstall { .. })
    ));

    // A second install without a label gets `None`.
    let source_root = temp.path().join("sources-none");
    write_source_plugin(&source_root, "plain", &plugin_manifest("plain", "0.1.0"));
    let index_path = temp.path().join("index-plain.json");
    write_index(
        &index_path,
        vec![local_entry("plain", "0.1.0", "sources-none/plain")],
    );
    installer
        .install_local(&index_path, "plain")
        .expect("install plain");
    let plain = installer.get("plain").expect("plain record");
    assert_eq!(plain.signature_label, None);
    assert!(plain.signature.starts_with(SIGNATURE_PREFIX));
}

//! Unit tests for the encrypted secrets store (decision 0014 §3, §7-A).

use std::fs;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
use tempfile::tempdir;

use super::{SecretsError, SecretsStatus, SecretsStore, SECRETS_FILE_NAME};

const PASSWORD: &str = "correct horse battery staple";
const KEY: &str = "sk-ant-test-0123456789";
const PROVIDER: &str = "anthropic-main";

fn temp_store() -> (tempfile::TempDir, SecretsStore) {
    let dir = tempdir().expect("tempdir");
    let store = SecretsStore::new(dir.path().join(SECRETS_FILE_NAME));
    (dir, store)
}

fn read_json(store: &SecretsStore) -> Value {
    let bytes = fs::read(store.path()).expect("read secrets file");
    serde_json::from_slice(&bytes).expect("parse secrets file")
}

fn write_json(store: &SecretsStore, value: &Value) {
    fs::write(store.path(), serde_json::to_vec(value).expect("serialize")).expect("write secrets");
}

#[test]
fn initialize_persists_an_encrypted_envelope_and_unlocks() {
    let (_dir, store) = temp_store();
    assert_eq!(
        store.status().expect("status"),
        SecretsStatus::NotInitialized
    );

    let mut session = store.initialize(PASSWORD).expect("initialize");
    assert_eq!(store.status().expect("status"), SecretsStatus::Locked);
    assert!(store.path().is_file());
    assert_eq!(session.get(PROVIDER), None);

    session.set(PROVIDER, KEY).expect("set");
    session.save(&store).expect("save");

    let reopened = store.unlock(PASSWORD).expect("unlock");
    assert_eq!(reopened.get(PROVIDER), Some(KEY));
    assert_eq!(reopened.get("missing"), None);
}

#[test]
fn wrong_password_is_unlock_failed_without_leaking() {
    let (_dir, store) = temp_store();
    store.initialize(PASSWORD).expect("initialize");

    let error = store
        .unlock("definitely the wrong password")
        .expect_err("wrong password must fail");
    assert!(matches!(error, SecretsError::UnlockFailed));
    let debug = format!("{error:?}");
    assert!(!debug.contains(PASSWORD));
    assert!(!debug.contains("definitely"));
}

#[test]
fn session_debug_never_contains_the_password_or_api_key() {
    let (_dir, store) = temp_store();
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set(PROVIDER, KEY).expect("set");

    let debug = format!("{session:?}");
    assert!(!debug.contains(PASSWORD));
    assert!(!debug.contains(KEY));
    assert!(debug.contains("providers"));
}

#[test]
fn tampered_ciphertext_is_unlock_failed() {
    let (_dir, store) = temp_store();
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set(PROVIDER, KEY).expect("set");
    session.save(&store).expect("save");

    let mut value = read_json(&store);
    let encoded = value["aead"]["ciphertext"]
        .as_str()
        .expect("ciphertext string");
    let mut bytes = URL_SAFE_NO_PAD.decode(encoded).expect("decode ciphertext");
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    value["aead"]["ciphertext"] = json!(URL_SAFE_NO_PAD.encode(bytes));
    write_json(&store, &value);

    assert!(matches!(
        store.unlock(PASSWORD),
        Err(SecretsError::UnlockFailed)
    ));
}

#[test]
fn tampered_header_is_unlock_failed() {
    let (_dir, store) = temp_store();
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set(PROVIDER, KEY).expect("set");
    session.save(&store).expect("save");
    let original = fs::read(store.path()).expect("read original");

    // Salt tamper: same shape, different bytes.
    let mut value = read_json(&store);
    let salt = value["kdf"]["salt"].as_str().expect("salt").to_owned();
    let mut salt_bytes = URL_SAFE_NO_PAD.decode(&salt).expect("decode salt");
    salt_bytes[0] ^= 0x01;
    value["kdf"]["salt"] = json!(URL_SAFE_NO_PAD.encode(salt_bytes));
    write_json(&store, &value);
    assert!(matches!(
        store.unlock(PASSWORD),
        Err(SecretsError::UnlockFailed)
    ));

    // KDF parameter tamper: still valid JSON, but the AAD no longer matches.
    fs::write(store.path(), &original).expect("restore original");
    let mut value = read_json(&store);
    value["kdf"]["m_cost"] = json!(1);
    write_json(&store, &value);
    assert!(matches!(
        store.unlock(PASSWORD),
        Err(SecretsError::UnlockFailed)
    ));
}

#[test]
fn disk_contains_no_plaintext_key_or_provider_id() {
    let (_dir, store) = temp_store();
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set(PROVIDER, KEY).expect("set");
    session.save(&store).expect("save");

    let text = fs::read_to_string(store.path()).expect("read as utf8");
    assert!(!text.contains(KEY));
    assert!(!text.contains(PROVIDER));
    assert!(!text.contains("api_key"));
    assert!(!text.contains("\"secrets\""));
    assert!(text.contains("\"ciphertext\""));
}

#[test]
fn change_password_rotates_the_master_key() {
    let (_dir, store) = temp_store();
    let new_password = "an entirely new master password";
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set(PROVIDER, KEY).expect("set");

    assert!(matches!(
        session.change_password(&store, "short"),
        Err(SecretsError::WeakPassword)
    ));
    assert_eq!(
        store
            .unlock(PASSWORD)
            .expect("old password still works")
            .get(PROVIDER),
        None,
        "initialize wrote an empty store; nothing was saved yet"
    );

    session
        .change_password(&store, new_password)
        .expect("change password");

    assert!(matches!(
        store.unlock(PASSWORD),
        Err(SecretsError::UnlockFailed)
    ));
    let reopened = store.unlock(new_password).expect("new password");
    assert_eq!(reopened.get(PROVIDER), Some(KEY));
}

#[test]
fn remove_deletes_one_provider_and_reports_existence() {
    let (_dir, store) = temp_store();
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("one", "key-one").expect("set one");
    session.set("two", "key-two").expect("set two");

    assert!(session.remove("one").expect("remove one"));
    assert!(!session.remove("one").expect("remove again"));
    session.save(&store).expect("save");

    let reopened = store.unlock(PASSWORD).expect("unlock");
    assert_eq!(reopened.get("one"), None);
    assert_eq!(reopened.get("two"), Some("key-two"));
}

#[test]
fn every_save_uses_a_fresh_nonce_and_salt() {
    let (_dir, store) = temp_store();
    let mut session = store.initialize(PASSWORD).expect("initialize");

    let first = read_json(&store);
    session.set(PROVIDER, KEY).expect("set");
    session.save(&store).expect("save one");
    let second = read_json(&store);
    session.save(&store).expect("save two");
    let third = read_json(&store);

    assert_ne!(first["kdf"]["salt"], second["kdf"]["salt"]);
    assert_ne!(first["aead"]["nonce"], second["aead"]["nonce"]);
    assert_ne!(second["kdf"]["salt"], third["kdf"]["salt"]);
    assert_ne!(second["aead"]["nonce"], third["aead"]["nonce"]);
}

#[test]
fn weak_and_duplicate_initialization_are_rejected() {
    let (_dir, store) = temp_store();

    assert!(matches!(
        store.initialize("short7!"),
        Err(SecretsError::WeakPassword)
    ));
    assert_eq!(
        store.status().expect("status"),
        SecretsStatus::NotInitialized
    );
    assert!(!store.path().exists());

    store.initialize(PASSWORD).expect("initialize");
    assert!(matches!(
        store.initialize("another long password"),
        Err(SecretsError::AlreadyInitialized)
    ));
    store
        .unlock(PASSWORD)
        .expect("original password still works");
}

#[test]
fn unlock_before_initialize_is_not_initialized() {
    let (_dir, store) = temp_store();
    assert!(matches!(
        store.unlock(PASSWORD),
        Err(SecretsError::NotInitialized)
    ));
}

#[test]
fn corrupt_envelopes_are_rejected_without_touching_the_password() {
    let (_dir, store) = temp_store();
    store.initialize(PASSWORD).expect("initialize");
    let original = fs::read(store.path()).expect("read original");

    fs::write(store.path(), b"not json").expect("write garbage");
    assert_eq!(store.status().expect("status"), SecretsStatus::Locked);
    assert!(matches!(store.unlock(PASSWORD), Err(SecretsError::Corrupt)));

    // Rebuild from the valid envelope for the remaining structural cases.
    fs::write(store.path(), &original).expect("restore original");
    let value = read_json(&store);

    let mut wrong_version = value.clone();
    wrong_version["v"] = json!(2);
    write_json(&store, &wrong_version);
    assert!(matches!(store.unlock(PASSWORD), Err(SecretsError::Corrupt)));

    let mut wrong_algo = value.clone();
    wrong_algo["aead"]["algo"] = json!("aes-gcm");
    write_json(&store, &wrong_algo);
    assert!(matches!(store.unlock(PASSWORD), Err(SecretsError::Corrupt)));

    let mut short_nonce = value.clone();
    short_nonce["aead"]["nonce"] = json!("AAAA");
    write_json(&store, &short_nonce);
    assert!(matches!(store.unlock(PASSWORD), Err(SecretsError::Corrupt)));

    let mut short_salt = value;
    short_salt["kdf"]["salt"] = json!("AAAA");
    write_json(&store, &short_salt);
    assert!(matches!(store.unlock(PASSWORD), Err(SecretsError::Corrupt)));
}

#[test]
fn lock_wipes_state_and_blocks_mutations() {
    let (_dir, store) = temp_store();
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set(PROVIDER, KEY).expect("set");

    session.lock();
    assert!(session.is_locked());
    assert_eq!(session.get(PROVIDER), None);
    assert!(matches!(
        session.set(PROVIDER, KEY),
        Err(SecretsError::NotInitialized)
    ));
    assert!(matches!(
        session.remove(PROVIDER),
        Err(SecretsError::NotInitialized)
    ));
    assert!(matches!(
        session.save(&store),
        Err(SecretsError::NotInitialized)
    ));
    assert!(!format!("{session:?}").contains(KEY));
}

#[test]
fn for_data_root_uses_the_contract_file_name() {
    let dir = tempdir().expect("tempdir");
    let store = SecretsStore::for_data_root(dir.path());
    assert_eq!(store.path(), dir.path().join(SECRETS_FILE_NAME));
    assert_eq!(SECRETS_FILE_NAME, "secrets.enc.json");
}

#[cfg(unix)]
#[test]
fn unix_file_mode_is_0600() {
    use std::os::unix::fs::PermissionsExt;

    let (_dir, store) = temp_store();
    store.initialize(PASSWORD).expect("initialize");
    let mode = fs::metadata(store.path())
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

//! H1-D encrypted secrets store integration tests (decision 0014 §3, §7).
//!
//! Exercises `witcode_core::secrets` on the real filesystem with temporary
//! directories. No key material is ever written to the test output; the
//! assertions check the on-disk ciphertext does not contain plaintext.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use witcode_core::secrets::{SecretsError, SecretsStatus, SecretsStore};

const PASSWORD: &str = "correct horse battery staple";
const NEW_PASSWORD: &str = "a different long passphrase";
const API_KEY: &str = "sk-h1-super-secret-api-key";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn secret_path(dir: &Path) -> PathBuf {
    dir.join("secrets.enc.json")
}

fn store(dir: &Path) -> SecretsStore {
    SecretsStore::new(secret_path(dir))
}

fn read_file_value(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read secrets file");
    serde_json::from_str(&text).expect("secrets file is JSON")
}

fn write_file_value(path: &Path, value: &Value) {
    fs::write(
        path,
        serde_json::to_vec_pretty(value).expect("serialize secrets"),
    )
    .expect("write secrets file");
}

fn nonce(path: &Path) -> String {
    read_file_value(path)["aead"]["nonce"]
        .as_str()
        .expect("nonce is a string")
        .to_owned()
}

fn ciphertext(path: &Path) -> String {
    read_file_value(path)["aead"]["ciphertext"]
        .as_str()
        .expect("ciphertext is a string")
        .to_owned()
}

fn assert_unlock_failed(error: &SecretsError) {
    assert!(
        matches!(error, SecretsError::UnlockFailed),
        "expected UnlockFailed (wrong password and tampering are indistinguishable), got {error:?}"
    );
}

fn assert_file_has_no_plaintext(path: &Path) {
    let bytes = fs::read(path).expect("read sealed file");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        !text.contains(API_KEY),
        "sealed file contains the plaintext API key"
    );
    assert!(
        !bytes
            .windows(API_KEY.len())
            .any(|window| window == API_KEY.as_bytes()),
        "sealed file contains the raw API key bytes"
    );
    assert!(
        !text.contains("openai-test"),
        "sealed file leaks the plaintext provider id"
    );
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

#[test]
fn initialize_set_save_unlock_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());

    assert!(
        matches!(
            store.status().expect("status"),
            SecretsStatus::NotInitialized
        ),
        "a store without a file starts NotInitialized"
    );

    let mut session = store.initialize(PASSWORD).expect("initialize succeeds");
    session.set("openai-test", API_KEY).expect("set key");
    session.save(&store).expect("save succeeds");

    assert!(
        matches!(store.status().expect("status"), SecretsStatus::Locked),
        "an initialized store is Locked until explicitly unlocked"
    );
    assert!(secret_path(dir.path()).is_file());

    let unlocked = store.unlock(PASSWORD).expect("unlock succeeds");
    assert_eq!(unlocked.get("openai-test"), Some(API_KEY));
    assert_eq!(unlocked.get("missing-provider"), None);
}

#[test]
fn status_and_lifecycle_errors_are_fail_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());

    assert!(matches!(
        store
            .unlock(PASSWORD)
            .expect_err("unlock before init must fail"),
        SecretsError::NotInitialized
    ));

    store.initialize(PASSWORD).expect("initialize succeeds");
    assert!(matches!(
        store
            .initialize(PASSWORD)
            .expect_err("second initialize must fail"),
        SecretsError::AlreadyInitialized
    ));
}

#[test]
fn weak_passwords_are_rejected() {
    for weak in ["", "short", "1234567"] {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(dir.path());
        let error = store
            .initialize(weak)
            .err()
            .unwrap_or_else(|| panic!("password `{weak}` must be rejected"));
        assert!(
            matches!(error, SecretsError::WeakPassword),
            "expected WeakPassword for `{weak}`, got {error:?}"
        );
        assert!(
            !secret_path(dir.path()).exists(),
            "a rejected password must not create the secrets file"
        );
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    store
        .initialize("12345678")
        .expect("eight characters is the accepted boundary");
}

// ---------------------------------------------------------------------------
// On-disk protection
// ---------------------------------------------------------------------------

#[test]
fn sealed_file_contains_no_plaintext_key_or_provider_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");
    session.save(&store).expect("save");

    assert_file_has_no_plaintext(&secret_path(dir.path()));

    let value = read_file_value(&secret_path(dir.path()));
    assert_eq!(value["v"], json!(1));
    assert_eq!(value["kdf"]["algo"], json!("argon2id"));
    assert_eq!(value["kdf"]["m_cost"], json!(65_536));
    assert_eq!(value["kdf"]["t_cost"], json!(3));
    assert_eq!(value["kdf"]["p_cost"], json!(1));
    assert_eq!(value["aead"]["algo"], json!("xchacha20poly1305"));
    assert!(
        value["kdf"]["salt"]
            .as_str()
            .is_some_and(|salt| !salt.is_empty()),
        "salt must be present"
    );
    assert!(
        value["aead"]["nonce"]
            .as_str()
            .is_some_and(|nonce| !nonce.is_empty()),
        "nonce must be present"
    );
}

#[test]
fn wrong_password_is_unlock_failed_and_does_not_leak_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");
    session.save(&store).expect("save");

    let wrong = "definitely-not-the-password";
    let error = store.unlock(wrong).expect_err("wrong password must fail");
    assert_unlock_failed(&error);
    assert!(
        !format!("{error:?}").contains(wrong),
        "error Debug leaked the attempted password"
    );
    assert!(
        !error.to_string().contains(wrong),
        "error Display leaked the attempted password"
    );
    assert!(
        !format!("{error:?}").contains(API_KEY),
        "error Debug leaked the API key"
    );
}

#[test]
fn tampered_ciphertext_cannot_be_unlocked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");
    session.save(&store).expect("save");

    let path = secret_path(dir.path());
    let mut value = read_file_value(&path);
    let original = value["aead"]["ciphertext"]
        .as_str()
        .expect("ciphertext")
        .to_owned();
    let mut bytes = original.into_bytes();
    bytes[0] = if bytes[0] == b'A' { b'B' } else { b'A' };
    value["aead"]["ciphertext"] =
        json!(String::from_utf8(bytes).expect("ciphertext remains base64 text"));
    write_file_value(&path, &value);

    let error = store
        .unlock(PASSWORD)
        .expect_err("tampered ciphertext must fail");
    assert_unlock_failed(&error);
}

#[test]
fn tampered_kdf_header_cannot_be_unlocked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");
    session.save(&store).expect("save");

    let path = secret_path(dir.path());
    let mut value = read_file_value(&path);
    // Downgrade the KDF cost: the AAD binds these parameters, so the AEAD
    // open must fail instead of accepting the weaker header.
    value["kdf"]["m_cost"] = json!(32_768);
    write_file_value(&path, &value);

    let error = store
        .unlock(PASSWORD)
        .expect_err("downgraded KDF header must fail");
    assert_unlock_failed(&error);
}

// ---------------------------------------------------------------------------
// Password change, removal and nonce freshness
// ---------------------------------------------------------------------------

#[test]
fn change_password_invalidates_old_and_accepts_new() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");
    session.save(&store).expect("save");

    session
        .change_password(&store, NEW_PASSWORD)
        .expect("change password");

    let error = store
        .unlock(PASSWORD)
        .expect_err("old password must stop working");
    assert_unlock_failed(&error);

    let unlocked = store.unlock(NEW_PASSWORD).expect("new password works");
    assert_eq!(unlocked.get("openai-test"), Some(API_KEY));
}

#[test]
fn weak_new_password_is_rejected_and_old_password_still_works() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");
    session.save(&store).expect("save");

    let error = session
        .change_password(&store, "short")
        .expect_err("weak new password must be rejected");
    assert!(
        matches!(error, SecretsError::WeakPassword),
        "expected WeakPassword, got {error:?}"
    );

    let unlocked = store.unlock(PASSWORD).expect("old password still works");
    assert_eq!(unlocked.get("openai-test"), Some(API_KEY));
}

#[test]
fn remove_deletes_only_the_requested_provider() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("provider-a", "sk-a").expect("set a");
    session.set("provider-b", "sk-b").expect("set b");

    assert!(session.remove("provider-a").expect("remove a"));
    assert_eq!(session.get("provider-a"), None);
    assert_eq!(session.get("provider-b"), Some("sk-b"));
    assert!(
        !session.remove("provider-a").expect("remove missing"),
        "removing an absent key reports false"
    );

    session.save(&store).expect("save");
    let unlocked = store.unlock(PASSWORD).expect("unlock");
    assert_eq!(unlocked.get("provider-a"), None);
    assert_eq!(unlocked.get("provider-b"), Some("sk-b"));
}

#[test]
fn repeated_saves_use_fresh_nonces_and_ciphertexts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");

    session.save(&store).expect("first save");
    let path = secret_path(dir.path());
    let first_nonce = nonce(&path);
    let first_ciphertext = ciphertext(&path);

    session.save(&store).expect("second save");
    let second_nonce = nonce(&path);
    let second_ciphertext = ciphertext(&path);

    assert_ne!(
        first_nonce, second_nonce,
        "each save must generate a fresh random nonce"
    );
    assert_ne!(
        first_ciphertext, second_ciphertext,
        "fresh nonces must change the ciphertext even with unchanged plaintext"
    );
}

#[test]
fn locking_clears_in_memory_secrets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    let mut session = store.initialize(PASSWORD).expect("initialize");
    session.set("openai-test", API_KEY).expect("set key");

    assert_eq!(session.get("openai-test"), Some(API_KEY));
    session.lock();
    assert_eq!(
        session.get("openai-test"),
        None,
        "lock() must drop in-memory secrets"
    );
}

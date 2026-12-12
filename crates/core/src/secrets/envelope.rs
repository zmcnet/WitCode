//! v1 secrets envelope: Argon2id key derivation + XChaCha20-Poly1305
//! (decision 0014 §3).
//!
//! Wire format:
//!
//! ```json
//! {"v":1,
//!  "kdf":{"algo":"argon2id","salt":"<b64>","m_cost":65536,"t_cost":3,"p_cost":1},
//!  "aead":{"algo":"xchacha20poly1305","nonce":"<b64>","ciphertext":"<b64>"}}
//! ```
//!
//! The AEAD associated data binds the header so KDF parameters cannot be
//! downgraded:
//! `witcode-secrets-v1|argon2id|m=65536|t=3|p=1|salt=<b64url-no-pad>`.
//!
//! Decryption always derives the key with the contract constants (not the
//! values found in the file) while rebuilding the AAD from the values stated in
//! the file. Any header edit therefore changes the AAD and fails
//! authentication, which is reported as [`SecretsError::UnlockFailed`].

use std::collections::BTreeMap;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::error::SecretsError;

/// Envelope schema version.
pub(crate) const ENVELOPE_VERSION: u32 = 1;

/// Argon2id algorithm identifier on the wire.
pub(crate) const KDF_ALGO: &str = "argon2id";

/// XChaCha20-Poly1305 algorithm identifier on the wire.
pub(crate) const AEAD_ALGO: &str = "xchacha20poly1305";

/// Argon2id memory cost in KiB.
pub(crate) const KDF_M_COST: u32 = 65_536;

/// Argon2id time cost.
pub(crate) const KDF_T_COST: u32 = 3;

/// Argon2id parallelism.
pub(crate) const KDF_P_COST: u32 = 1;

/// Derived key length in bytes.
pub(crate) const KEY_LEN: usize = 32;

/// Generated salt length in bytes.
pub(crate) const SALT_LEN: usize = 16;

/// Argon2's minimum accepted salt length.
pub(crate) const MIN_SALT_LEN: usize = 8;

/// XChaCha20 nonce length in bytes.
pub(crate) const NONCE_LEN: usize = 24;

/// Poly1305 authentication tag length in bytes.
pub(crate) const TAG_LEN: usize = 16;

/// Parsed v1 envelope.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Envelope {
    v: u32,
    kdf: KdfHeader,
    aead: AeadHeader,
}

#[derive(Debug, Serialize, Deserialize)]
struct KdfHeader {
    algo: String,
    salt: String,
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct AeadHeader {
    algo: String,
    nonce: String,
    ciphertext: String,
}

/// Encrypts `secrets` with a fresh random salt and nonce.
pub(crate) fn seal(
    password: &str,
    secrets: &BTreeMap<String, Zeroizing<String>>,
) -> Result<Envelope, SecretsError> {
    let salt = random_bytes::<SALT_LEN>()?;
    let nonce = random_bytes::<NONCE_LEN>()?;
    let key = derive_key(password, &salt)?;

    let plaintext = Zeroizing::new(
        serde_json::to_vec(&SecretFile::from_map(secrets)).map_err(|_| SecretsError::Corrupt)?,
    );

    let aad = aad(KDF_M_COST, KDF_T_COST, KDF_P_COST, &salt);
    let ciphertext = XChaCha20Poly1305::new(Key::from_slice(&key[..]))
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &plaintext[..],
                aad: &aad,
            },
        )
        .map_err(|_| SecretsError::Corrupt)?;

    Ok(Envelope {
        v: ENVELOPE_VERSION,
        kdf: KdfHeader {
            algo: KDF_ALGO.to_owned(),
            salt: encode_b64(&salt),
            m_cost: KDF_M_COST,
            t_cost: KDF_T_COST,
            p_cost: KDF_P_COST,
        },
        aead: AeadHeader {
            algo: AEAD_ALGO.to_owned(),
            nonce: encode_b64(&nonce),
            ciphertext: encode_b64(&ciphertext),
        },
    })
}

/// Decrypts and parses an envelope.
///
/// Structural damage (unsupported version/algorithm, bad base64, wrong nonce
/// length) is [`SecretsError::Corrupt`]; any authentication failure, including
/// a wrong password, a tampered salt or changed KDF parameters, is
/// [`SecretsError::UnlockFailed`].
pub(crate) fn open(
    password: &str,
    envelope: &Envelope,
) -> Result<BTreeMap<String, Zeroizing<String>>, SecretsError> {
    if envelope.v != ENVELOPE_VERSION {
        return Err(SecretsError::Corrupt);
    }
    if envelope.kdf.algo != KDF_ALGO || envelope.aead.algo != AEAD_ALGO {
        return Err(SecretsError::Corrupt);
    }

    let salt = decode_b64(&envelope.kdf.salt).ok_or(SecretsError::Corrupt)?;
    if !(MIN_SALT_LEN..=64).contains(&salt.len()) {
        return Err(SecretsError::Corrupt);
    }
    let nonce = decode_b64(&envelope.aead.nonce).ok_or(SecretsError::Corrupt)?;
    if nonce.len() != NONCE_LEN {
        return Err(SecretsError::Corrupt);
    }
    let ciphertext = decode_b64(&envelope.aead.ciphertext).ok_or(SecretsError::Corrupt)?;
    if ciphertext.len() < TAG_LEN {
        return Err(SecretsError::Corrupt);
    }

    // Constants, not the file's values, determine the work factor. The file's
    // values still enter the AAD, so any edit breaks authentication.
    let key = derive_key(password, &salt)?;
    let aad = aad(
        envelope.kdf.m_cost,
        envelope.kdf.t_cost,
        envelope.kdf.p_cost,
        &salt,
    );
    let plaintext = XChaCha20Poly1305::new(Key::from_slice(&key[..]))
        .decrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| SecretsError::UnlockFailed)?;
    let plaintext = Zeroizing::new(plaintext);

    let file: SecretFile = serde_json::from_slice(&plaintext).map_err(|_| SecretsError::Corrupt)?;
    if file.v != ENVELOPE_VERSION {
        return Err(SecretsError::Corrupt);
    }
    Ok(file.into_map())
}

/// Canonical AAD for the v1 header.
fn aad(m_cost: u32, t_cost: u32, p_cost: u32, salt: &[u8]) -> Vec<u8> {
    let salt = URL_SAFE_NO_PAD.encode(salt);
    format!("witcode-secrets-v1|{KDF_ALGO}|m={m_cost}|t={t_cost}|p={p_cost}|salt={salt}")
        .into_bytes()
}

fn derive_key(password: &str, salt: &[u8]) -> Result<Zeroizing<[u8; KEY_LEN]>, SecretsError> {
    let params = Params::new(KDF_M_COST, KDF_T_COST, KDF_P_COST, Some(KEY_LEN))
        .map_err(|_| SecretsError::Corrupt)?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    argon2
        .hash_password_into(password.as_bytes(), salt, &mut key[..])
        .map_err(|_| SecretsError::Corrupt)?;
    Ok(key)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], SecretsError> {
    let mut bytes = [0u8; N];
    // Desktop entropy sources do not fail in practice; mapping the failure to
    // `Corrupt` keeps the contract error set closed and leaks nothing.
    getrandom::fill(&mut bytes).map_err(|_| SecretsError::Corrupt)?;
    Ok(bytes)
}

fn encode_b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Accepts URL-safe and standard base64, padded or unpadded, so hand-edited
/// test fixtures remain readable. New writes always use URL-safe no-pad.
fn decode_b64(value: &str) -> Option<Vec<u8>> {
    for engine in [&URL_SAFE_NO_PAD, &URL_SAFE, &STANDARD_NO_PAD, &STANDARD] {
        if let Ok(bytes) = engine.decode(value) {
            return Some(bytes);
        }
    }
    None
}

/// Plaintext document: `{"v":1,"secrets":{"<provider>":{"api_key":"..."}}}`.
///
/// No `Debug` implementation: the document holds live API keys.
#[derive(Serialize, Deserialize)]
struct SecretFile {
    v: u32,
    #[serde(default)]
    secrets: BTreeMap<String, SecretEntry>,
}

#[derive(Serialize, Deserialize)]
struct SecretEntry {
    #[serde(default = "empty_secret")]
    api_key: Zeroizing<String>,
}

fn empty_secret() -> Zeroizing<String> {
    Zeroizing::new(String::new())
}

impl SecretFile {
    fn from_map(map: &BTreeMap<String, Zeroizing<String>>) -> Self {
        let secrets = map
            .iter()
            .map(|(id, key)| {
                (
                    id.clone(),
                    SecretEntry {
                        api_key: Zeroizing::new(key.to_string()),
                    },
                )
            })
            .collect();
        Self {
            v: ENVELOPE_VERSION,
            secrets,
        }
    }

    fn into_map(self) -> BTreeMap<String, Zeroizing<String>> {
        self.secrets
            .into_iter()
            .map(|(id, entry)| (id, entry.api_key))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aad_matches_the_contract_string() {
        let value = aad(65_536, 3, 1, b"0123456789abcdef");
        assert_eq!(
            String::from_utf8(value).unwrap(),
            "witcode-secrets-v1|argon2id|m=65536|t=3|p=1|salt=MDEyMzQ1Njc4OWFiY2RlZg"
        );
    }

    #[test]
    fn base64_encoder_is_url_safe_without_padding() {
        let encoded = encode_b64(&[0xfb, 0xff, 0xfe]);
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
        assert!(!encoded.contains('='));
        assert_eq!(decode_b64(&encoded).unwrap(), vec![0xfb, 0xff, 0xfe]);
        assert_eq!(decode_b64("-__-").unwrap(), vec![0xfb, 0xff, 0xfe]);
    }

    #[test]
    fn decoding_accepts_standard_and_padded_forms() {
        assert_eq!(decode_b64("+/8=").unwrap(), vec![0xfb, 0xff]);
        assert_eq!(decode_b64("+/8").unwrap(), vec![0xfb, 0xff]);
        assert_eq!(decode_b64("-_8").unwrap(), vec![0xfb, 0xff]);
        assert!(decode_b64("not base64!").is_none());
    }

    #[test]
    fn derive_key_is_deterministic_and_constant_on_params() {
        let salt = b"0123456789abcdef";
        let first = derive_key("correct horse battery", salt).expect("derive");
        let second = derive_key("correct horse battery", salt).expect("derive");
        assert_eq!(first[..], second[..]);
        assert_eq!(first.len(), KEY_LEN);

        let other = derive_key("correct horse battery", b"fedcba9876543210").expect("derive");
        assert_ne!(first[..], other[..]);
    }
}

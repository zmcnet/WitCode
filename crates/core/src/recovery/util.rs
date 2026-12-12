//! Shared recovery helpers (metadata loading, hashing, path validation).

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::session::paths::is_valid_session_id;
use crate::session::{SessionMeta, SessionPaths};

use super::RecoveryError;

/// Loads `meta.json`, mapping a missing file to [`RecoveryError::SessionNotFound`].
pub(super) fn load_meta(
    paths: &SessionPaths,
    session_id: &str,
) -> Result<SessionMeta, RecoveryError> {
    match SessionMeta::load(paths) {
        Ok(meta) => {
            if meta.session_id != session_id {
                return Err(RecoveryError::InvalidClaim(format!(
                    "meta.json session id {:?} does not match {session_id:?}",
                    meta.session_id
                )));
            }
            Ok(meta)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(RecoveryError::SessionNotFound(session_id.to_owned()))
        }
        Err(err) => Err(RecoveryError::Io(err)),
    }
}

/// Rejects non-canonical session ids before they are used as path components.
pub(super) fn validate_session_id(session_id: &str) -> Result<(), RecoveryError> {
    if is_valid_session_id(session_id) {
        Ok(())
    } else {
        Err(RecoveryError::InvalidSessionId(session_id.to_owned()))
    }
}

/// Lowercase hex SHA-256.
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

/// Lowercase hex of arbitrary bytes.
pub(super) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Compares two byte slices without early exit on the first mismatch.
pub(super) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

/// Builds a 32-byte token from two UUID v4 values (244 random bits).
///
/// The workspace deliberately does not add a `rand`/`getrandom` dependency for
/// P11; `uuid` v4 already draws from the OS CSPRNG. This keeps the token at the
/// contract's 32-byte size while staying dependency-free.
pub(super) fn random_token_hex() -> String {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    hex_lower(&bytes)
}

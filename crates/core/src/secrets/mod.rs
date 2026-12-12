//! Encrypted local secrets store (decision 0014 §3).
//!
//! API keys never touch `settings.json`. They live in `<data>/secrets.enc.json`,
//! encrypted with a key derived from the user's master password:
//!
//! - Argon2id, `m = 65536 KiB`, `t = 3`, `p = 1`, 32-byte output;
//! - XChaCha20-Poly1305 with a fresh 24-byte nonce and 16-byte salt per write;
//! - header-bound AAD so KDF parameters and the salt cannot be downgraded;
//! - atomic replacement, temporary file created `0600` on Unix.
//!
//! Wrong passwords and tampered ciphertext/header are reported identically as
//! [`SecretsError::UnlockFailed`]. Errors and `Debug` output never contain a
//! password, API key or decrypted plaintext. Decrypted keys and the password
//! are wrapped in [`zeroize::Zeroizing`].
//!
//! Windows cannot express Unix `0600` through `std`; the file inherits the
//! data-directory ACL, which is recorded as a residual risk (decision 0014 §9).

mod atomic;
mod envelope;
mod error;
mod session;
mod store;

#[cfg(test)]
mod tests;

pub use error::SecretsError;
pub use session::SecretsSession;
pub use store::{SecretsStatus, SecretsStore, SECRETS_FILE_NAME};

/// Minimum master-password length, in characters.
pub const MIN_PASSWORD_CHARS: usize = 8;

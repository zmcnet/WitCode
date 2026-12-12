//! Unlocked secrets session (decision 0014 §3).
//!
//! The session owns the decrypted provider -> API key map and the master
//! password used to re-encrypt it. Both are wrapped in [`Zeroizing`] so they
//! are wiped on lock/drop; [`std::fmt::Debug`] never reveals either.
//!
//! A locked session behaves like an uninitialized store: reads return `None`
//! and mutations/saves return [`SecretsError::NotInitialized`]. Call
//! [`SecretsStore::unlock`](super::SecretsStore::unlock) again to get a fresh
//! session.

use std::collections::BTreeMap;
use std::fmt;

use zeroize::{Zeroize, Zeroizing};

use super::envelope;
use super::error::SecretsError;
use super::store::SecretsStore;
use super::MIN_PASSWORD_CHARS;

/// Decrypted secrets for the duration of one unlocked host session.
pub struct SecretsSession {
    password: Zeroizing<String>,
    secrets: BTreeMap<String, Zeroizing<String>>,
    locked: bool,
}

impl SecretsSession {
    pub(crate) fn new(password: &str, secrets: BTreeMap<String, Zeroizing<String>>) -> Self {
        Self {
            password: Zeroizing::new(password.to_owned()),
            secrets,
            locked: false,
        }
    }

    /// Returns the API key configured for `provider_id`, if any.
    #[must_use]
    pub fn get(&self, provider_id: &str) -> Option<&str> {
        if self.locked {
            return None;
        }
        self.secrets.get(provider_id).map(|key| key.as_str())
    }

    /// Sets (or replaces) the API key for `provider_id`.
    ///
    /// The change is only in memory until [`Self::save`] succeeds.
    ///
    /// # Errors
    ///
    /// [`SecretsError::NotInitialized`] when the session is locked.
    pub fn set(&mut self, provider_id: &str, api_key: &str) -> Result<(), SecretsError> {
        self.ensure_unlocked()?;
        self.secrets
            .insert(provider_id.to_owned(), Zeroizing::new(api_key.to_owned()));
        Ok(())
    }

    /// Removes the API key for `provider_id`, returning whether it existed.
    ///
    /// The removed value is zeroized when dropped. The change is only in memory
    /// until [`Self::save`] succeeds.
    ///
    /// # Errors
    ///
    /// [`SecretsError::NotInitialized`] when the session is locked.
    pub fn remove(&mut self, provider_id: &str) -> Result<bool, SecretsError> {
        self.ensure_unlocked()?;
        Ok(self.secrets.remove(provider_id).is_some())
    }

    /// Re-encrypts the current map with a fresh salt and nonce and atomically
    /// replaces the store file.
    ///
    /// # Errors
    ///
    /// [`SecretsError::NotInitialized`] when locked; [`SecretsError`] for a
    /// write or crypto failure.
    pub fn save(&self, store: &SecretsStore) -> Result<(), SecretsError> {
        self.ensure_unlocked()?;
        let envelope = envelope::seal(&self.password, &self.secrets)?;
        store.write_envelope(&envelope)
    }

    /// Rotates the master password, writing a fresh salt and nonce.
    ///
    /// The in-memory password is only replaced after the new file has been
    /// written, so a failed write leaves the session usable with the old
    /// password.
    ///
    /// # Errors
    ///
    /// [`SecretsError::WeakPassword`] for a new password under eight
    /// characters; [`SecretsError::NotInitialized`] when locked; I/O and crypto
    /// errors from the write.
    pub fn change_password(
        &mut self,
        store: &SecretsStore,
        new_password: &str,
    ) -> Result<(), SecretsError> {
        self.ensure_unlocked()?;
        if new_password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(SecretsError::WeakPassword);
        }
        let envelope = envelope::seal(new_password, &self.secrets)?;
        store.write_envelope(&envelope)?;
        self.password = Zeroizing::new(new_password.to_owned());
        Ok(())
    }

    /// Wipes the password and decrypted keys from memory.
    pub fn lock(&mut self) {
        self.locked = true;
        self.password.zeroize();
        for (_, mut key) in std::mem::take(&mut self.secrets) {
            key.zeroize();
        }
    }

    /// Whether [`Self::lock`] has been called.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    fn ensure_unlocked(&self) -> Result<(), SecretsError> {
        if self.locked {
            Err(SecretsError::NotInitialized)
        } else {
            Ok(())
        }
    }
}

impl fmt::Debug for SecretsSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretsSession")
            .field("locked", &self.locked)
            .field("providers", &self.secrets.len())
            .finish()
    }
}

impl Drop for SecretsSession {
    fn drop(&mut self) {
        // Zeroizing covers the password and each key, but be explicit for the
        // map container as well.
        self.password.zeroize();
        for (_, mut key) in std::mem::take(&mut self.secrets) {
            key.zeroize();
        }
    }
}

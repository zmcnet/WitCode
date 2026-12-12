//! Local HMAC-SHA256 integrity signatures for installed plugins.
//!
//! Contract: `data/decisions/0020-p18-hardening.md` §3.
//!
//! The key lives at `<data>/plugins/signing.key`: 32 random bytes generated on
//! the first install, mode `0600` on Unix and never printed. Signatures bind
//! the canonical `plugin.json` digest and every regular file inside the
//! installed plugin directory (sorted relative path + SHA-256), so replacing,
//! adding, removing or renaming any file invalidates the signature.
//!
//! This is **local tamper detection**, not publisher signing: the key is
//! readable by the same user that owns the data directory and the signature
//! label from an index is display-only.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::digest::digest_hex;
use super::error::MarketError;

/// Signing key file name under the plugins root.
pub const SIGNING_KEY_FILE: &str = "signing.key";
/// Required signing key length in bytes.
pub const SIGNING_KEY_LEN: usize = 32;
/// Signature value prefix.
pub const SIGNATURE_PREFIX: &str = "hmac-sha256:";
/// Algorithm recorded on installation records.
pub const SIGNATURE_ALGORITHM: &str = "hmac-sha256-local";

const HMAC_BLOCK_LEN: usize = 64;

/// HMAC-SHA256 (RFC 2104) over `data` with `key`.
#[must_use]
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; HMAC_BLOCK_LEN];
    if key.len() > HMAC_BLOCK_LEN {
        let hashed = Sha256::digest(key);
        block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let mut inner_pad = [0x36u8; HMAC_BLOCK_LEN];
    let mut outer_pad = [0x5cu8; HMAC_BLOCK_LEN];
    for index in 0..HMAC_BLOCK_LEN {
        inner_pad[index] ^= block[index];
        outer_pad[index] ^= block[index];
    }

    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(data);
    let inner = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner);
    let outer = outer.finalize();

    let mut output = [0u8; 32];
    output.copy_from_slice(&outer);
    output
}

/// Normalizes `hmac-sha256:<64 hex>` to lowercase.
///
/// Returns `None` for another algorithm, wrong length or non-hex input.
#[must_use]
pub fn normalize_signature(raw: &str) -> Option<String> {
    let hex = raw.trim().strip_prefix(SIGNATURE_PREFIX)?;
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut normalized = String::with_capacity(SIGNATURE_PREFIX.len() + 64);
    normalized.push_str(SIGNATURE_PREFIX);
    normalized.push_str(&hex.to_ascii_lowercase());
    Some(normalized)
}

/// Whether two normalized signature strings are equal in constant time.
#[must_use]
pub fn signatures_match(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

/// `<plugins_root>/signing.key`.
#[must_use]
pub fn signing_key_path(plugins_root: &Path) -> PathBuf {
    plugins_root.join(SIGNING_KEY_FILE)
}

/// Loads the existing signing key without creating one.
///
/// A missing or malformed key is [`MarketError::InvalidInstall`]: verification
/// must fail closed instead of silently rotating the key.
///
/// # Errors
///
/// [`MarketError::InvalidInstall`] for a missing/wrong-length key and
/// [`MarketError::Io`] for read/permission failures.
pub fn load_signing_key(plugins_root: &Path) -> Result<Vec<u8>, MarketError> {
    let path = signing_key_path(plugins_root);
    let bytes = fs::read(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            MarketError::invalid_install("<signing>", "signing key is missing")
        } else {
            MarketError::Io(error)
        }
    })?;
    if bytes.len() != SIGNING_KEY_LEN {
        return Err(MarketError::invalid_install(
            "<signing>",
            format!(
                "signing key must be {SIGNING_KEY_LEN} bytes, found {}",
                bytes.len()
            ),
        ));
    }
    tighten_key_permissions(&path)?;
    Ok(bytes)
}

/// Loads the signing key, generating a fresh 32-byte key on first use.
///
/// # Errors
///
/// [`MarketError::InvalidInstall`] for a malformed existing key and
/// [`MarketError::Io`] when the OS RNG, directory or file cannot be used.
pub fn load_or_create_signing_key(plugins_root: &Path) -> Result<Vec<u8>, MarketError> {
    fs::create_dir_all(plugins_root)?;
    let path = signing_key_path(plugins_root);
    match fs::read(&path) {
        Ok(bytes) => {
            if bytes.len() != SIGNING_KEY_LEN {
                return Err(MarketError::invalid_install(
                    "<signing>",
                    format!(
                        "signing key must be {SIGNING_KEY_LEN} bytes, found {}",
                        bytes.len()
                    ),
                ));
            }
            tighten_key_permissions(&path)?;
            Ok(bytes)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut bytes = [0u8; SIGNING_KEY_LEN];
            getrandom::fill(&mut bytes).map_err(|error| {
                MarketError::Io(std::io::Error::other(format!(
                    "signing key generation failed: {error}"
                )))
            })?;
            match create_key_file(&path, &bytes)? {
                Some(existing) => Ok(existing),
                None => Ok(bytes.to_vec()),
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Computes the local signature for `directory`.
///
/// The payload is the canonical declaration digest followed by every regular
/// file's normalized relative path and SHA-256, sorted by path. Symlinks and
/// special files fail closed.
///
/// # Errors
///
/// [`MarketError::InvalidInstall`] for symlinks/special files/non-Unicode
/// paths and [`MarketError::Io`] for traversal/read failures.
pub fn compute_signature(
    key: &[u8],
    directory: &Path,
    declaration_digest: &str,
) -> Result<String, MarketError> {
    let mut files = Vec::new();
    collect_files(directory, directory, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));

    let mut payload = String::new();
    payload.push_str(declaration_digest);
    payload.push('\n');
    for (path, hash) in files {
        payload.push_str(&path);
        payload.push('\0');
        payload.push_str(&hash);
        payload.push('\n');
    }

    let mac = hmac_sha256(key, payload.as_bytes());
    Ok(format!("{SIGNATURE_PREFIX}{}", hex_encode(&mac)))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut output, "{byte:02x}").expect("writing to a String cannot fail");
    }
    output
}

fn collect_files(
    root: &Path,
    directory: &Path,
    output: &mut Vec<(String, String)>,
) -> Result<(), MarketError> {
    let mut entries: Vec<_> = fs::read_dir(directory)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(MarketError::invalid_install(
                "<signature>",
                "plugin directory must not contain symlinks",
            ));
        }
        if file_type.is_dir() {
            collect_files(root, &entry.path(), output)?;
        } else if file_type.is_file() {
            let path = entry.path();
            let relative = path.strip_prefix(root).map_err(|_| {
                MarketError::invalid_install(
                    "<signature>",
                    "plugin file escaped the plugin directory",
                )
            })?;
            let mut normalized = String::new();
            for component in relative.components() {
                let part = component.as_os_str().to_str().ok_or_else(|| {
                    MarketError::invalid_install(
                        "<signature>",
                        "plugin file name is not valid UTF-8",
                    )
                })?;
                if !normalized.is_empty() {
                    normalized.push('/');
                }
                normalized.push_str(part);
            }
            if normalized.is_empty() {
                return Err(MarketError::invalid_install(
                    "<signature>",
                    "plugin file has an empty relative path",
                ));
            }
            let bytes = fs::read(entry.path())?;
            output.push((normalized, digest_hex(&bytes)));
        } else {
            return Err(MarketError::invalid_install(
                "<signature>",
                "plugin directory must contain only files and directories",
            ));
        }
    }
    Ok(())
}

/// Creates the key file and returns `None`, or returns the winning key when
/// another process created the file first.
fn create_key_file(
    path: &Path,
    bytes: &[u8; SIGNING_KEY_LEN],
) -> Result<Option<Vec<u8>>, MarketError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    match options.open(path) {
        Ok(mut file) => {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            tighten_key_permissions(path)?;
            Ok(None)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            // Another process won the race; use its key instead of rotating.
            let parent = path.parent().ok_or_else(|| {
                MarketError::invalid_install("<signing>", "signing key has no parent")
            })?;
            load_signing_key(parent).map(Some)
        }
        Err(error) => Err(error.into()),
    }
}

fn tighten_key_permissions(path: &Path) -> Result<(), MarketError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn hmac_matches_rfc_4231_case_1() {
        let key = [0x0bu8; 20];
        let mac = hmac_sha256(&key, b"Hi There");
        assert_eq!(
            hex_encode(&mac),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn signature_normalization_rejects_other_algorithms() {
        let value = format!("{SIGNATURE_PREFIX}{}", "AB".repeat(32));
        assert_eq!(
            normalize_signature(&value),
            Some(format!("{SIGNATURE_PREFIX}{}", "ab".repeat(32)))
        );
        assert!(normalize_signature("hmac-sha1:00").is_none());
        assert!(normalize_signature("hmac-sha256:xyz").is_none());
        assert!(normalize_signature("").is_none());
        assert!(signatures_match("abc", "abc"));
        assert!(!signatures_match("abc", "abd"));
        assert!(!signatures_match("abc", "abcd"));
    }

    #[test]
    fn key_is_32_bytes_and_0600_on_unix() {
        let dir = tempdir().expect("tempdir");
        let key = load_or_create_signing_key(dir.path()).expect("key");
        assert_eq!(key.len(), SIGNING_KEY_LEN);
        let path = signing_key_path(dir.path());
        assert_eq!(fs::read(&path).expect("key file").len(), SIGNING_KEY_LEN);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "signing key must be owner-only");
        }

        let again = load_or_create_signing_key(dir.path()).expect("stable key");
        assert_eq!(key, again);

        fs::write(&path, b"short").expect("tamper key");
        assert!(matches!(
            load_or_create_signing_key(dir.path()),
            Err(MarketError::InvalidInstall { .. })
        ));
        assert!(matches!(
            load_signing_key(dir.path()),
            Err(MarketError::InvalidInstall { .. })
        ));
    }

    #[test]
    fn signature_binds_paths_and_content_order_independently() {
        let dir = tempdir().expect("tempdir");
        let plugin = dir.path().join("plugin");
        fs::create_dir_all(plugin.join("nested")).expect("dirs");
        fs::write(plugin.join("plugin.json"), b"{}").expect("manifest");
        fs::write(plugin.join("nested").join("b.txt"), b"bee").expect("b");
        fs::write(plugin.join("nested").join("a.txt"), b"aye").expect("a");

        let key = [7u8; SIGNING_KEY_LEN];
        let first = compute_signature(&key, &plugin, "sha256:aa").expect("signature");
        let second = compute_signature(&key, &plugin, "sha256:aa").expect("stable");
        assert_eq!(first, second);
        assert!(first.starts_with(SIGNATURE_PREFIX));
        assert_ne!(
            first,
            compute_signature(&key, &plugin, "sha256:bb").expect("digest changes")
        );

        fs::write(plugin.join("nested").join("a.txt"), b"AYE").expect("mutate");
        let changed = compute_signature(&key, &plugin, "sha256:aa").expect("signature");
        assert_ne!(first, changed);
    }
}

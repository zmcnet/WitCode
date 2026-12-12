//! SID handling and per-workspace capability SID persistence.
//!
//! A capability SID is a SID under the current user's account domain that does
//! not correspond to a real account. It is only referenced from the DACL of the
//! allowed roots and from the restricted token's restricting-SID list. The SID
//! is persisted per canonical workspace so repeated calls and cleanup use the
//! same identity.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::{
    CopySid, GetLengthSid, GetTokenInformation, IsValidSid, TokenUser, PSID, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::handle::OwnedHandle;

/// Maximum size of a SID in bytes (documented Windows limit).
const MAX_SID_BYTES: usize = 68;

/// Owns a SID in 4-byte-aligned storage.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Sid {
    words: Vec<u32>,
    len: usize,
}

impl std::fmt::Debug for Sid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.string() {
            Ok(text) => f.write_str(&text),
            Err(_) => f.write_str("<invalid-sid>"),
        }
    }
}

impl Sid {
    /// Copies `bytes` into aligned storage and validates the SID.
    pub(crate) fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < 8 || bytes.len() > MAX_SID_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid SID length {}", bytes.len()),
            ));
        }
        let word_len = bytes.len().div_ceil(4);
        let mut words = vec![0u32; word_len];
        // SAFETY: destination has at least `bytes.len()` writable bytes and the
        // two allocations do not overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                words.as_mut_ptr() as *mut u8,
                bytes.len(),
            );
        }
        let sid = Self {
            words,
            len: bytes.len(),
        };
        if !sid.is_valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Windows rejected the SID",
            ));
        }
        Ok(sid)
    }

    /// Copies a raw SID pointer.
    ///
    /// # Safety
    /// `raw` must point to a valid SID for the duration of the call.
    pub(crate) unsafe fn copy_from_raw(raw: PSID) -> io::Result<Self> {
        if raw.is_null() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "null SID"));
        }
        let len = GetLengthSid(raw) as usize;
        if len == 0 || len > MAX_SID_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid SID length",
            ));
        }
        let mut bytes = vec![0u8; len];
        if CopySid(len as u32, bytes.as_mut_ptr() as PSID, raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        Self::from_bytes(&bytes)
    }

    pub(crate) fn as_ptr(&self) -> PSID {
        self.words.as_ptr() as PSID
    }

    fn as_bytes(&self) -> &[u8] {
        // SAFETY: the first `len` bytes were initialized by `from_bytes` and
        // remain valid for the lifetime of `self`.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr() as *const u8, self.len) }
    }

    fn is_valid(&self) -> bool {
        // SAFETY: pointer and length describe initialized storage.
        unsafe { IsValidSid(self.as_ptr()) != 0 }
    }

    pub(crate) fn string(&self) -> io::Result<String> {
        sid_to_string(self.as_ptr())
    }

    /// Returns the final sub-authority (the RID for account SIDs).
    fn last_subauthority(&self) -> Option<u32> {
        let bytes = self.as_bytes();
        let count = bytes[1] as usize;
        if count < 2 {
            return None;
        }
        let offset = 8 + (count - 1) * 4;
        let tail = bytes.get(offset..offset + 4)?;
        Some(u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]))
    }

    /// True when this SID shares the user's account domain (all but the final
    /// sub-authority) and uses the capability-SID RID range.
    fn is_capability_sid_for(&self, user: &Sid) -> bool {
        let bytes = self.as_bytes();
        let user_bytes = user.as_bytes();
        if bytes.len() < 12 || user_bytes.len() < 12 || bytes[1] != user_bytes[1] || bytes[1] < 2 {
            return false;
        }
        let count = bytes[1] as usize;
        let prefix = 8 + (count - 1) * 4;
        if prefix + 4 > bytes.len() || prefix + 4 > user_bytes.len() {
            return false;
        }
        bytes[..prefix] == user_bytes[..prefix]
            && self
                .last_subauthority()
                .is_some_and(|rid| rid >= 1_000_000_000)
    }

    /// Returns a copy with the final sub-authority replaced by `rid`.
    pub(crate) fn with_last_subauthority(&self, rid: u32) -> io::Result<Self> {
        let mut bytes = self.as_bytes().to_vec();
        let count = bytes[1] as usize;
        if count < 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "user SID has no account sub-authorities",
            ));
        }
        let offset = 8 + (count - 1) * 4;
        if offset + 4 > bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed user SID",
            ));
        }
        bytes[offset..offset + 4].copy_from_slice(&rid.to_le_bytes());
        Self::from_bytes(&bytes)
    }
}

/// Converts a SID to its `S-1-...` string form.
pub(crate) fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut out: *mut u16 = null_mut();
    // SAFETY: `sid` is valid for the call and `out` is a valid out-parameter.
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut out) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut len = 0usize;
    // SAFETY: ConvertSidToStringSidW returned a NUL-terminated string.
    unsafe {
        while *out.add(len) != 0 {
            len += 1;
        }
    }
    // SAFETY: the range is within the allocated string.
    let text = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(out, len)) };
    // SAFETY: the string was allocated by ConvertSidToStringSidW.
    unsafe {
        LocalFree(out as *mut c_void);
    }
    Ok(text)
}

/// Parses a `S-1-...` SID string.
pub(crate) fn sid_from_string(text: &str) -> io::Result<Sid> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut raw: PSID = null_mut();
    // SAFETY: `wide` is NUL-terminated and `raw` is a valid out-parameter.
    let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut raw) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = unsafe { Sid::copy_from_raw(raw) };
    // SAFETY: ConvertStringSidToSidW allocates the SID with LocalAlloc.
    unsafe {
        LocalFree(raw);
    }
    sid
}

/// Returns the SID of the current process token's user.
pub(crate) fn current_user_sid() -> io::Result<Sid> {
    let mut token: HANDLE = null_mut();
    // SAFETY: standard out-parameter pattern.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let Some(token) = OwnedHandle::from_raw(token) else {
        return Err(io::Error::other("OpenProcessToken returned a null handle"));
    };

    let mut needed = 0u32;
    // SAFETY: the first call only queries the required size.
    unsafe {
        GetTokenInformation(token.raw(), TokenUser, null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    // Allocate aligned storage: TOKEN_USER contains pointers.
    let words = usize::try_from(needed)
        .map_err(|_| io::Error::other("token information size overflow"))?
        .div_ceil(std::mem::size_of::<usize>());
    let mut buffer = vec![0usize; words];
    // SAFETY: buffer has at least `needed` bytes.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            buffer.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetTokenInformation(TokenUser) filled a TOKEN_USER.
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    // SAFETY: the SID pointer is owned by `buffer`, which outlives the copy.
    unsafe { Sid::copy_from_raw(user.User.Sid) }
}

/// Removes Windows verbatim prefixes and converts separators to backslashes.
///
/// `cmd.exe` and several developer tools reject `\\?\` paths as the current
/// directory, so spawn paths use this form. Case is preserved.
pub(crate) fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else if let Some(rest) = raw.strip_prefix(r"\??\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    stripped.replace('/', "\\")
}

/// Normalizes a path for hashing/comparison: [`display_path`] plus lowercase
/// (Windows paths are case-insensitive).
pub(crate) fn normalize_path(path: &Path) -> String {
    display_path(path).to_lowercase()
}

/// Stable 64-bit FNV-1a hash of the normalized workspace path.
pub(crate) fn workspace_hash(normalized_workspace: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in normalized_workspace.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Path of the persisted capability SID for a workspace.
pub(crate) fn cap_sid_path(data_dir: &Path, normalized_workspace: &str) -> PathBuf {
    let hash = workspace_hash(normalized_workspace);
    data_dir.join(format!("cap-{hash:016x}.sid"))
}

/// Loads or creates the capability SID for `workspace`.
///
/// The SID is derived from the current user's SID with a random final
/// sub-authority and persisted so ACL cleanup can find it later.
pub(crate) fn load_or_create_cap_sid(
    data_dir: &Path,
    canonical_workspace: &Path,
) -> io::Result<Sid> {
    let normalized = normalize_path(canonical_workspace);
    let path = cap_sid_path(data_dir, &normalized);
    let user = current_user_sid()?;
    if path.exists() {
        let text = std::fs::read_to_string(&path)?;
        let sid = sid_from_string(text.trim())?;
        if !sid.is_capability_sid_for(&user) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "persisted capability SID {} is not a valid capability SID for the current user",
                    path.display()
                ),
            ));
        }
        return Ok(sid);
    }

    let user_text = user.string()?;
    let seed = random_seed(&normalized, &user_text);
    let mut rid = 1_000_000_000u32.wrapping_add((seed % 1_000_000_000) as u32);
    if user.as_bytes().len() >= 12 {
        // Avoid accidentally reusing the user's own RID.
        let user_rid = user
            .as_bytes()
            .get(user.as_bytes().len() - 4..)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .unwrap_or(0);
        if rid == user_rid {
            rid = rid.wrapping_add(1);
        }
    }
    let sid = user.with_last_subauthority(rid)?;
    let text = sid.string()?;

    // Persist with create-new semantics so concurrent processes converge on one
    // SID instead of racing and orphaning ACLs.
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(text.as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            Ok(sid)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let existing = std::fs::read_to_string(&path)?;
            sid_from_string(existing.trim())
        }
        Err(error) => Err(error),
    }
}

fn random_seed(normalized_workspace: &str, user: &str) -> u64 {
    let mut hash = workspace_hash(normalized_workspace) ^ workspace_hash(user);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    hash ^= nanos;
    hash ^= u64::from(std::process::id()) << 32;
    // splitmix64 finalizer spreads the seed over the full 64-bit range.
    let mut z = hash.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Default sandbox data directory.
///
/// `WITCODE_SANDBOX_DATA_DIR` wins (tests/headless). Otherwise the Tauri app
/// data directory on Windows (`%APPDATA%\com.witcode.desktop\sandbox`).
pub(crate) fn default_data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("WITCODE_SANDBOX_DATA_DIR") {
        return PathBuf::from(path);
    }
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data)
            .join("com.witcode.desktop")
            .join("sandbox");
    }
    std::env::temp_dir().join("witcode-sandbox-data")
}

/// Creates the sandbox data directory if needed.
pub(crate) fn ensure_data_dir(data_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(data_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_verbatim_and_lowercases() {
        assert_eq!(
            normalize_path(Path::new(r"\\?\C:\Work\Repo")),
            r"c:\work\repo"
        );
        assert_eq!(
            normalize_path(Path::new(r"\\?\UNC\server\share\x")),
            r"\\server\share\x"
        );
        assert_eq!(normalize_path(Path::new("C:/A/B")), r"c:\a\b");
    }

    #[test]
    fn user_sid_round_trips_through_string() {
        let sid = current_user_sid().unwrap();
        let text = sid.string().unwrap();
        let parsed = sid_from_string(&text).unwrap();
        assert_eq!(parsed, sid);
    }

    #[test]
    fn capability_sid_is_persisted_and_stable() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let canonical = std::fs::canonicalize(&workspace).unwrap();
        let first = load_or_create_cap_sid(temp.path(), &canonical).unwrap();
        let second = load_or_create_cap_sid(temp.path(), &canonical).unwrap();
        assert_eq!(first, second);
        assert!(cap_sid_path(temp.path(), &normalize_path(&canonical)).exists());
    }

    #[test]
    fn tampered_capability_sid_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let canonical = std::fs::canonicalize(&workspace).unwrap();
        load_or_create_cap_sid(temp.path(), &canonical).unwrap();
        let path = cap_sid_path(temp.path(), &normalize_path(&canonical));
        std::fs::write(&path, "S-1-1-0").unwrap();
        assert!(load_or_create_cap_sid(temp.path(), &canonical).is_err());
    }

    #[test]
    fn workspace_hash_is_stable() {
        assert_eq!(workspace_hash("c:\\x"), workspace_hash("c:\\x"));
        assert_ne!(workspace_hash("c:\\x"), workspace_hash("c:\\y"));
    }
}

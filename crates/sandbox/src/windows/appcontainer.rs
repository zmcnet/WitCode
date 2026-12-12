//! AppContainer profile lifecycle for read-only execution.
//!
//! An AppContainer token runs at Low integrity, so it cannot write ordinary
//! (Medium-integrity) workspace files even if the DACL allows it. The workspace
//! gets a read/execute ACE for the package SID. Workspace-write cannot use this
//! mechanism in place and uses the restricted token instead.

use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{FreeSid, PSID};

use super::sid::{normalize_path, workspace_hash, Sid};

const ERROR_ALREADY_EXISTS_HRESULT: i32 = 0x8007_00b7u32 as i32;

/// A created or reused AppContainer profile.
#[derive(Debug, Clone)]
pub(crate) struct AppContainerProfile {
    pub name: String,
    pub sid: Sid,
}

/// Deterministic, valid AppContainer profile name for a canonical workspace.
pub(crate) fn profile_name(workspace: &Path) -> String {
    let hash = workspace_hash(&normalize_path(workspace));
    format!("WitCode.P10.{hash:016x}")
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hresult_to_io(hr: i32) -> io::Error {
    let code = hr as u32;
    if code & 0xffff_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::other(format!("HRESULT 0x{code:08X}"))
    }
}

/// Creates the workspace's AppContainer profile or derives its SID if the
/// profile already exists.
pub(crate) fn ensure_profile(workspace: &Path) -> io::Result<AppContainerProfile> {
    let name = profile_name(workspace);
    let name_wide = wide(&name);
    let description = wide("WitCode per-workspace read-only sandbox");

    let mut raw: PSID = null_mut();
    // SAFETY: strings are NUL-terminated; `raw` is a valid out-parameter.
    // No capability SIDs are granted (network access is therefore blocked by
    // the AppContainer default).
    let hr = unsafe {
        CreateAppContainerProfile(
            name_wide.as_ptr(),
            name_wide.as_ptr(),
            description.as_ptr(),
            null(),
            0,
            &mut raw,
        )
    };

    let sid = if hr >= 0 {
        // SAFETY: CreateAppContainerProfile returned an owned SID.
        let sid = unsafe { Sid::copy_from_raw(raw) };
        // SAFETY: the SID is freed exactly once here after copying it.
        unsafe {
            FreeSid(raw);
        }
        sid?
    } else if hr == ERROR_ALREADY_EXISTS_HRESULT {
        let mut derived: PSID = null_mut();
        // SAFETY: `name_wide` is NUL-terminated and `derived` is an out-parameter.
        let hr =
            unsafe { DeriveAppContainerSidFromAppContainerName(name_wide.as_ptr(), &mut derived) };
        if hr < 0 {
            return Err(hresult_to_io(hr));
        }
        // SAFETY: Derive returned an owned SID.
        let sid = unsafe { Sid::copy_from_raw(derived) };
        // SAFETY: free the derived SID after copying.
        unsafe {
            FreeSid(derived);
        }
        sid?
    } else {
        return Err(hresult_to_io(hr));
    };

    Ok(AppContainerProfile { name, sid })
}

/// Deletes an AppContainer profile. A missing profile is treated as success.
pub(crate) fn delete_profile(name: &str) -> io::Result<()> {
    let name_wide = wide(name);
    // SAFETY: `name_wide` is NUL-terminated.
    let hr = unsafe { DeleteAppContainerProfile(name_wide.as_ptr()) };
    if hr >= 0 {
        return Ok(());
    }
    let code = hr as u32 & 0xffff;
    if code == 2 || code == 3 || code == 1168 {
        return Ok(());
    }
    Err(hresult_to_io(hr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = std::fs::canonicalize(dir.path()).unwrap();
        let profile = ensure_profile(&workspace).unwrap();
        assert!(profile.sid.string().unwrap().starts_with("S-1-15-2-"));
        let again = ensure_profile(&workspace).unwrap();
        assert_eq!(profile.sid, again.sid);
        assert_eq!(profile.name, again.name);
        delete_profile(&profile.name).unwrap();
        delete_profile(&profile.name).unwrap();
    }
}

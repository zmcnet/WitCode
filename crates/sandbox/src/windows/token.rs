//! Restricted-token creation (`WRITE_RESTRICTED`).
//!
//! The restricted token keeps the user's normal SIDs for read access but adds
//! the workspace capability SID as a restricting SID. Because `WRITE_RESTRICTED`
//! evaluates restricting SIDs only for write access, the child can still read
//! normally while writes require an explicit ACE for the capability SID.

use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, LUA_TOKEN, SID_AND_ATTRIBUTES,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY, WRITE_RESTRICTED,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::handle::OwnedHandle;
use super::sid::Sid;

/// An owned restricted token.
pub(crate) struct RestrictedToken(OwnedHandle);

impl RestrictedToken {
    pub(crate) fn raw(&self) -> HANDLE {
        self.0.raw()
    }
}

/// Creates a restricted version of the current process token that restricts
/// writes to `cap_sid`.
pub(crate) fn create(cap_sid: &Sid) -> io::Result<RestrictedToken> {
    let mut process_token: HANDLE = null_mut();
    // SAFETY: standard out-parameter pattern.
    let ok = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
            &mut process_token,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let Some(process_token) = OwnedHandle::from_raw(process_token) else {
        return Err(io::Error::other("OpenProcessToken returned a null handle"));
    };

    let restricting = SID_AND_ATTRIBUTES {
        Sid: cap_sid.as_ptr(),
        Attributes: 0,
    };
    let mut new_token: HANDLE = null_mut();
    // SAFETY: one restricting SID is provided; the remaining lists are empty.
    // `process_token` outlives the call.
    let ok = unsafe {
        CreateRestrictedToken(
            process_token.raw(),
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED,
            0,
            null(),
            0,
            null(),
            1,
            &restricting,
            &mut new_token,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    OwnedHandle::from_raw(new_token)
        .map(RestrictedToken)
        .ok_or_else(|| io::Error::other("CreateRestrictedToken returned a null handle"))
}

/// Verifies that a restricted token can be created for `cap_sid`.
pub(crate) fn probe(cap_sid: &Sid) -> io::Result<()> {
    let token = create(cap_sid)?;
    drop(token);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::sid::current_user_sid;

    #[test]
    fn restricted_token_can_be_created_without_admin() {
        let sid = current_user_sid().unwrap();
        probe(&sid).unwrap();
    }
}

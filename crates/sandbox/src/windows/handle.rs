//! Small ownership wrapper for raw Windows handles.
//!
//! Windows handles are raw pointers in `windows-sys`; wrapping them makes the
//! error paths in this module leak-free without pulling in another crate.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

/// A non-null Windows handle that is closed on drop.
pub(crate) struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Takes ownership of `handle`.
    ///
    /// Returns `None` for null or `INVALID_HANDLE_VALUE`.
    pub(crate) fn from_raw(handle: HANDLE) -> Option<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    /// Borrows the raw handle.
    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    /// Transfers ownership to the caller without closing the handle.
    pub(crate) fn into_raw(self) -> HANDLE {
        let handle = self.0;
        std::mem::forget(self);
        handle
    }
}

// SAFETY: a Windows handle is a process-wide value; transferring ownership to
// another thread is allowed as long as it is closed exactly once (Drop).
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: the handle is owned by this value and closed exactly once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

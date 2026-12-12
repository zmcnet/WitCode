//! Streaming sandbox child process (P17).
//!
//! [`SandboxChild`] is the interactive counterpart of [`crate::ExecOutcome`]:
//! it exposes the child's stdin/stdout/stderr while the process is alive and
//! owns the process handle for `try_wait`/`wait`/`kill`. It is created only by
//! [`crate::ExecutionWorld::spawn_streaming`] through a provider's confined
//! spawn path; this module never starts a process itself.
//!
//! Handles are anonymous pipes duplicated into the child by the Windows
//! implementation. Dropping the child closes its handles and terminates a
//! still-running process, so a crashed plugin cannot leak an orphan.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::time::Duration;

use crate::error::SandboxError;

/// Child stdin pipe (host write end).
pub struct SandboxStdin {
    inner: Option<File>,
}

impl SandboxStdin {
    #[cfg(windows)]
    pub(crate) fn from_file(file: File) -> Self {
        Self { inner: Some(file) }
    }

    /// Duplicates the handle for a writer/transport thread.
    pub fn try_clone(&self) -> io::Result<Self> {
        let file = self
            .inner
            .as_ref()
            .ok_or_else(|| io::Error::other("sandbox stdin is closed"))?;
        Ok(Self {
            inner: Some(file.try_clone()?),
        })
    }

    /// Closes the write end, sending EOF to the child.
    pub fn close(&mut self) {
        self.inner.take();
    }
}

impl Write for SandboxStdin {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let file = self
            .inner
            .as_mut()
            .ok_or_else(|| io::Error::other("sandbox stdin is closed"))?;
        file.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        let file = self
            .inner
            .as_mut()
            .ok_or_else(|| io::Error::other("sandbox stdin is closed"))?;
        file.flush()
    }
}

impl fmt::Debug for SandboxStdin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SandboxStdin")
            .field("closed", &self.inner.is_none())
            .finish()
    }
}

/// Child stdout pipe (host read end).
pub struct SandboxStdout {
    inner: File,
}

impl SandboxStdout {
    #[cfg(windows)]
    pub(crate) fn from_file(file: File) -> Self {
        Self { inner: file }
    }

    /// Duplicates the handle for a reader thread.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            inner: self.inner.try_clone()?,
        })
    }
}

impl Read for SandboxStdout {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buffer)
    }
}

impl fmt::Debug for SandboxStdout {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SandboxStdout")
            .finish_non_exhaustive()
    }
}

/// Child stderr pipe (host read end).
pub struct SandboxStderr {
    inner: File,
}

impl SandboxStderr {
    #[cfg(windows)]
    pub(crate) fn from_file(file: File) -> Self {
        Self { inner: file }
    }

    /// Duplicates the handle for a stderr drain thread.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            inner: self.inner.try_clone()?,
        })
    }
}

impl Read for SandboxStderr {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buffer)
    }
}

impl fmt::Debug for SandboxStderr {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SandboxStderr")
            .finish_non_exhaustive()
    }
}

/// One live, sandboxed child process with protocol-capable stdio.
pub struct SandboxChild {
    /// Host write end of the child's stdin.
    pub stdin: SandboxStdin,
    /// Host read end of the child's stdout.
    pub stdout: SandboxStdout,
    /// Host read end of the child's stderr.
    pub stderr: SandboxStderr,
    /// Child process id (for logs and process-tree termination).
    pub pid: u32,
    #[cfg(windows)]
    process: crate::windows::handle::OwnedHandle,
    #[cfg(not(windows))]
    #[allow(dead_code)]
    _private: (),
}

impl fmt::Debug for SandboxChild {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SandboxChild")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl SandboxChild {
    #[cfg(windows)]
    pub(crate) fn new(
        pid: u32,
        process: crate::windows::handle::OwnedHandle,
        stdin: SandboxStdin,
        stdout: SandboxStdout,
        stderr: SandboxStderr,
    ) -> Self {
        Self {
            stdin,
            stdout,
            stderr,
            pid,
            process,
        }
    }

    /// Waits up to `timeout` for exit. A timeout kills the process tree and
    /// returns [`SandboxError::Timeout`]; a zero timeout waits indefinitely.
    pub fn wait(&mut self, timeout: Duration) -> Result<Option<i32>, SandboxError> {
        #[cfg(windows)]
        {
            self.wait_windows(timeout)
        }
        #[cfg(not(windows))]
        {
            let _ = timeout;
            Err(unsupported())
        }
    }

    /// Returns the exit code when the process has exited, `None` while it is
    /// still running.
    pub fn try_wait(&mut self) -> Result<Option<i32>, SandboxError> {
        #[cfg(windows)]
        {
            self.try_wait_windows()
        }
        #[cfg(not(windows))]
        {
            Err(unsupported())
        }
    }

    /// Terminates the process tree and reaps the direct child.
    pub fn kill(&mut self) -> Result<(), SandboxError> {
        #[cfg(windows)]
        {
            self.kill_windows()
        }
        #[cfg(not(windows))]
        {
            Err(unsupported())
        }
    }

    #[cfg(windows)]
    fn wait_windows(&mut self, timeout: Duration) -> Result<Option<i32>, SandboxError> {
        use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};

        let timeout_ms = if timeout.is_zero() {
            windows_sys::Win32::System::Threading::INFINITE
        } else {
            timeout_millis(timeout)
        };
        // SAFETY: the process handle is owned and valid for the call.
        let wait = unsafe { WaitForSingleObject(self.process.raw(), timeout_ms) };
        match wait {
            WAIT_OBJECT_0 => self.exit_code_windows(),
            WAIT_TIMEOUT => {
                crate::windows::exec::kill_process_tree(self.pid);
                // Give the tree a moment to release handles, then terminate
                // the direct child if taskkill was unavailable/blocked.
                // SAFETY: the process handle is valid.
                let second = unsafe { WaitForSingleObject(self.process.raw(), 5000) };
                if second == WAIT_TIMEOUT {
                    // SAFETY: the handle is valid; the call is a best-effort
                    // fallback after the tree kill already timed out.
                    unsafe {
                        TerminateProcess(self.process.raw(), 1);
                        WaitForSingleObject(self.process.raw(), 1000);
                    }
                }
                Err(SandboxError::Timeout {
                    timeout_ms: u64::from(timeout_ms),
                })
            }
            WAIT_FAILED => Err(SandboxError::Io(io::Error::last_os_error())),
            other => Err(SandboxError::Io(io::Error::other(format!(
                "unexpected WaitForSingleObject result {other}"
            )))),
        }
    }

    #[cfg(windows)]
    fn try_wait_windows(&mut self) -> Result<Option<i32>, SandboxError> {
        use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        // SAFETY: the process handle is owned and valid for the call.
        let wait = unsafe { WaitForSingleObject(self.process.raw(), 0) };
        match wait {
            WAIT_OBJECT_0 => self.exit_code_windows(),
            WAIT_TIMEOUT => Ok(None),
            WAIT_FAILED => Err(SandboxError::Io(io::Error::last_os_error())),
            other => Err(SandboxError::Io(io::Error::other(format!(
                "unexpected WaitForSingleObject result {other}"
            )))),
        }
    }

    #[cfg(windows)]
    fn exit_code_windows(&self) -> Result<Option<i32>, SandboxError> {
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;

        let mut code = 0u32;
        // SAFETY: the process handle is valid and `code` is a valid out-pointer.
        let ok = unsafe { GetExitCodeProcess(self.process.raw(), &mut code) };
        if ok == 0 {
            Err(SandboxError::Io(io::Error::last_os_error()))
        } else {
            Ok(Some(code as i32))
        }
    }

    #[cfg(windows)]
    fn kill_windows(&mut self) -> Result<(), SandboxError> {
        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};

        crate::windows::exec::kill_process_tree(self.pid);
        // SAFETY: the process handle is valid.
        let wait = unsafe { WaitForSingleObject(self.process.raw(), 5000) };
        if wait == WAIT_TIMEOUT {
            // SAFETY: the handle is valid; best-effort fallback.
            unsafe {
                TerminateProcess(self.process.raw(), 1);
                WaitForSingleObject(self.process.raw(), 1000);
            }
        }
        Ok(())
    }
}

impl Drop for SandboxChild {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            if matches!(self.try_wait(), Ok(None)) {
                let _ = self.kill();
            }
        }
    }
}

#[cfg(windows)]
fn timeout_millis(timeout: Duration) -> u32 {
    u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX)
}

#[cfg(not(windows))]
fn unsupported() -> SandboxError {
    SandboxError::PolicyViolation {
        reason: "streaming sandbox children are only implemented on Windows".to_owned(),
    }
}

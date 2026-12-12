//! Atomic, private (`0600` on Unix) file replacement for the secrets store.
//!
//! The temporary file is created in the target directory with mode `0600` from
//! the start, so the ciphertext is never world-readable even for an instant.
//! On Windows the mode cannot be expressed with `std`; the file inherits the
//! data directory ACL, which is recorded as a residual risk in decision 0014 §9.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::error::SecretsError;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_TEMP_ATTEMPTS: u32 = 16;

/// Unix permission bits for the secrets file.
#[cfg(unix)]
pub(crate) const PRIVATE_FILE_MODE: u32 = 0o600;

/// Atomically replaces `target` with `bytes`.
pub(crate) fn write_private(target: &Path, bytes: &[u8]) -> Result<(), SecretsError> {
    let parent = target
        .parent()
        .ok_or_else(|| io_error(target, "path has no parent"))?;
    fs::create_dir_all(parent).map_err(|source| SecretsError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let file_name = target
        .file_name()
        .ok_or_else(|| io_error(target, "path has no file name"))?;
    let (temp_path, mut file) = create_temp_file(parent, file_name, target)?;
    let mut guard = TempFileGuard {
        path: temp_path.clone(),
        armed: true,
    };

    file.write_all(bytes).map_err(|source| SecretsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    file.sync_all().map_err(|source| SecretsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    drop(file);

    // The rename replaces the destination on both Unix and Windows
    // (MoveFileExW(MOVEFILE_REPLACE_EXISTING)); the destination inherits the
    // temporary file's private mode.
    fs::rename(&temp_path, target).map_err(|source| SecretsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    guard.armed = false;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(target, fs::Permissions::from_mode(PRIVATE_FILE_MODE)).map_err(
            |source| SecretsError::Io {
                path: target.to_path_buf(),
                source,
            },
        )?;

        let dir = File::open(parent).map_err(|source| SecretsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        dir.sync_all().map_err(|source| SecretsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    Ok(())
}

fn create_temp_file(
    parent: &Path,
    file_name: &OsStr,
    target: &Path,
) -> Result<(PathBuf, File), SecretsError> {
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let candidate = temp_path(parent, file_name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(PRIVATE_FILE_MODE);
        }
        match options.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(SecretsError::Io {
                    path: target.to_path_buf(),
                    source,
                })
            }
        }
    }

    Err(SecretsError::Io {
        path: target.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique temporary file",
        ),
    })
}

fn temp_path(parent: &Path, file_name: &OsStr) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(file_name);
    name.push(format!(
        ".witcode-{}-{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    parent.join(name)
}

fn io_error(path: &Path, message: &str) -> SecretsError {
    SecretsError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, message.to_owned()),
    }
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

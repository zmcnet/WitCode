//! Atomic file replacement: same-directory temp file, fsync, rename.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::error::FsError;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_TEMP_ATTEMPTS: u32 = 16;

/// Atomically replaces `target` with `bytes`.
///
/// The temporary file lives in the target's directory so the final rename stays
/// on one filesystem. The original file is never truncated: until the rename
/// succeeds the old content is intact. On failure the temporary file is
/// removed.
pub(crate) fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), FsError> {
    let parent = target.parent().ok_or_else(|| FsError::NotAFile {
        path: target.to_path_buf(),
    })?;
    let file_name = target.file_name().ok_or_else(|| FsError::NotAFile {
        path: target.to_path_buf(),
    })?;

    let (temp_path, mut file) = create_temp_file(parent, file_name, target)?;
    let mut guard = TempFileGuard {
        path: temp_path.clone(),
        armed: true,
    };

    file.write_all(bytes).map_err(|source| FsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    file.sync_all().map_err(|source| FsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    drop(file);

    // On Windows `std::fs::rename` replaces an existing file via
    // MoveFileExW(MOVEFILE_REPLACE_EXISTING); it fails cleanly when the target
    // is read-only or held without delete sharing.
    fs::rename(&temp_path, target).map_err(|source| FsError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    guard.armed = false;

    // Windows has no portable directory fsync through std; Unix gets the
    // durability barrier for the rename itself.
    #[cfg(unix)]
    {
        let dir = File::open(parent).map_err(|source| FsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        dir.sync_all().map_err(|source| FsError::Io {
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
) -> Result<(PathBuf, File), FsError> {
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let candidate = temp_path(parent, file_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(FsError::Io {
                    path: target.to_path_buf(),
                    source,
                })
            }
        }
    }

    Err(FsError::Io {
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

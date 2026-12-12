//! Workspace-scoped path classification for checkpoints.
//!
//! A checkpoint only accepts existing regular files inside the workspace that
//! are not part of a nested Git repository, the Git metadata directory, or a
//! user home directory nested in the workspace. Every path is normalised
//! lexically first and every existing component is checked for symlinks /
//! Windows reparse points before it is followed (decision 0011 §3).

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use super::{CheckpointError, SkipReason, SkippedPath};

pub(super) struct WorkspaceScope {
    /// Canonical workspace root used for containment checks.
    root: PathBuf,
    /// Workspace root exactly as the caller/config spelled it (absolute).
    lexical_root: PathBuf,
    /// Canonical user home directory, when it can be resolved.
    home: Option<PathBuf>,
}

pub(super) enum Classified {
    Accepted(FileInfo),
    Skipped(SkippedPath),
}

pub(super) struct FileInfo {
    /// Canonical file path.
    pub absolute: PathBuf,
    /// Workspace-relative path with `/` separators.
    pub relative: PathBuf,
    /// Git index mode (`100644`/`100755`).
    pub mode: &'static str,
}

impl WorkspaceScope {
    pub(super) fn new(workspace_root: &Path) -> Result<Self, CheckpointError> {
        let absolute = if workspace_root.is_absolute() {
            workspace_root.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(CheckpointError::Io)?
                .join(workspace_root)
        };
        let lexical_root = normalize_lexically(&absolute);
        let meta = fs::metadata(&lexical_root).map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                CheckpointError::WorkspaceUnavailable(lexical_root.clone())
            } else {
                CheckpointError::Io(err)
            }
        })?;
        if !meta.is_dir() {
            return Err(CheckpointError::WorkspaceUnavailable(lexical_root));
        }
        let root = lexical_root
            .canonicalize()
            .map_err(|_| CheckpointError::WorkspaceUnavailable(lexical_root.clone()))?;
        let home = user_home_dir().and_then(|home| home.canonicalize().ok());
        Ok(Self {
            root,
            lexical_root,
            home,
        })
    }

    #[cfg(test)]
    pub(super) fn with_home(root: &Path, home: Option<PathBuf>) -> Result<Self, CheckpointError> {
        let mut scope = Self::new(root)?;
        scope.home = home.and_then(|home| home.canonicalize().ok());
        Ok(scope)
    }

    /// Root used for `git -C`/`--work-tree` (non-verbatim spelling).
    pub(super) fn operation_root(&self) -> &Path {
        &self.lexical_root
    }

    /// True when the workspace itself is the user's home directory.
    pub(super) fn is_home_workspace(&self) -> bool {
        self.home.as_deref() == Some(self.root.as_path())
    }

    pub(super) fn classify(&self, requested: &Path) -> Result<Classified, CheckpointError> {
        let absolute = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.lexical_root.join(requested)
        };
        let normalized = normalize_lexically(&absolute);
        let relative = match normalized.strip_prefix(&self.root) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) => match normalized.strip_prefix(&self.lexical_root) {
                Ok(relative) => relative.to_path_buf(),
                Err(_) => {
                    return Ok(Classified::Skipped(SkippedPath {
                        path: requested.to_path_buf(),
                        reason: SkipReason::OutsideWorkspace,
                    }));
                }
            },
        };

        if relative.as_os_str().is_empty() {
            return Ok(Classified::Skipped(SkippedPath {
                path: PathBuf::from("."),
                reason: SkipReason::NotRegularFile,
            }));
        }
        for component in relative.components() {
            match component {
                Component::Normal(name) if name.eq_ignore_ascii_case(".git") => {
                    return Ok(Classified::Skipped(SkippedPath {
                        path: slash_path(&relative),
                        reason: SkipReason::GitInternalPath,
                    }));
                }
                Component::Normal(_) => {}
                _ => {
                    return Ok(Classified::Skipped(SkippedPath {
                        path: requested.to_path_buf(),
                        reason: SkipReason::InvalidPath,
                    }));
                }
            }
        }

        let components: Vec<Component<'_>> = relative.components().collect();
        let mut probe = self.root.clone();
        for (index, component) in components.iter().enumerate() {
            let Component::Normal(name) = component else {
                return Ok(Classified::Skipped(SkippedPath {
                    path: requested.to_path_buf(),
                    reason: SkipReason::InvalidPath,
                }));
            };
            probe.push(name);
            let meta = match fs::symlink_metadata(&probe) {
                Ok(meta) => meta,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    return Ok(Classified::Skipped(SkippedPath {
                        path: slash_path(&relative),
                        reason: SkipReason::Missing,
                    }));
                }
                Err(err) => return Err(CheckpointError::Io(err)),
            };
            if is_link_like(&meta) {
                return Ok(Classified::Skipped(SkippedPath {
                    path: slash_path(&relative),
                    reason: SkipReason::Symlink,
                }));
            }
            if index + 1 != components.len() {
                if !meta.is_dir() {
                    return Ok(Classified::Skipped(SkippedPath {
                        path: slash_path(&relative),
                        reason: SkipReason::NotRegularFile,
                    }));
                }
                if probe.join(".git").exists() {
                    return Ok(Classified::Skipped(SkippedPath {
                        path: slash_path(&relative),
                        reason: SkipReason::NestedGitRepository,
                    }));
                }
                continue;
            }

            if !meta.is_file() {
                return Ok(Classified::Skipped(SkippedPath {
                    path: slash_path(&relative),
                    reason: SkipReason::NotRegularFile,
                }));
            }
            let canonical = probe.canonicalize().map_err(CheckpointError::Io)?;
            if !canonical.starts_with(&self.root) {
                return Ok(Classified::Skipped(SkippedPath {
                    path: slash_path(&relative),
                    reason: SkipReason::OutsideWorkspace,
                }));
            }
            if self
                .home
                .as_deref()
                .is_some_and(|home| home.starts_with(&self.root) && canonical.starts_with(home))
            {
                return Ok(Classified::Skipped(SkippedPath {
                    path: slash_path(&relative),
                    reason: SkipReason::HomeDirectory,
                }));
            }
            let canonical_relative = canonical.strip_prefix(&self.root).map_err(|_| {
                CheckpointError::InvalidPath(format!(
                    "{} escaped the workspace root",
                    canonical.display()
                ))
            })?;
            let relative = slash_path(canonical_relative);
            return Ok(Classified::Accepted(FileInfo {
                absolute: canonical,
                relative,
                mode: file_mode(&meta),
            }));
        }

        Ok(Classified::Skipped(SkippedPath {
            path: slash_path(&relative),
            reason: SkipReason::NotRegularFile,
        }))
    }
}

/// Lexically removes `.` and resolves `..` without following symlinks.
pub(super) fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Returns a workspace-relative path with `/` separators.
pub(super) fn slash_path(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().replace('\\', "/"))
}

fn file_mode(meta: &fs::Metadata) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            return "100755";
        }
    }
    let _ = meta;
    "100644"
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

pub(super) fn is_link_like(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        /// `FILE_ATTRIBUTE_REPARSE_POINT`.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

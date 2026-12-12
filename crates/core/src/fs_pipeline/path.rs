//! Workspace path resolution.
//!
//! Resolution is deliberately fail-closed:
//! 1. lexically normalise `..` *before* touching the filesystem (so we never
//!    follow `link/..` out of the workspace),
//! 2. walk the components inside the workspace root, rejecting symlinks and
//!    Windows reparse points (junctions),
//! 3. canonicalise the last existing prefix and require it to stay under the
//!    canonical workspace root.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use super::error::FsError;

/// A workspace root plus the lexical form the caller used.
#[derive(Debug, Clone)]
pub(crate) struct PathScope {
    root: PathBuf,
    lexical_root: PathBuf,
}

/// A validated path inside the workspace.
pub(crate) struct ResolvedPath {
    /// Canonical (or canonical-prefix + missing suffix) on-disk path.
    pub path: PathBuf,
    /// Whether every requested component already existed.
    pub existed: bool,
}

/// A write target that may lie inside or outside the workspace.
pub(crate) struct ScopedPath {
    /// Canonical (or canonical-prefix + missing suffix) on-disk path.
    pub path: PathBuf,
    /// Whether every requested component already existed.
    pub existed: bool,
    /// True when the canonical target is outside the workspace root.
    pub external: bool,
}

impl PathScope {
    pub(crate) fn new(root: PathBuf) -> Result<Self, FsError> {
        let absolute = if root.is_absolute() {
            root
        } else {
            std::env::current_dir()
                .map_err(|source| FsError::InvalidRoot {
                    path: root.clone(),
                    source,
                })?
                .join(root)
        };
        let lexical_root = normalize_lexically(&absolute);
        let canonical = lexical_root
            .canonicalize()
            .map_err(|source| FsError::InvalidRoot {
                path: lexical_root.clone(),
                source,
            })?;
        if !canonical.is_dir() {
            return Err(FsError::InvalidRoot {
                path: canonical,
                source: io::Error::other("workspace root is not a directory"),
            });
        }
        Ok(Self {
            root: canonical,
            lexical_root,
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn relative_display(&self, path: &Path) -> String {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        let display = relative.to_string_lossy().replace('\\', "/");
        if display.is_empty() {
            ".".to_string()
        } else {
            display
        }
    }

    pub(crate) fn resolve(&self, requested: &Path) -> Result<ResolvedPath, FsError> {
        let absolute = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.lexical_root.join(requested)
        };
        let normalized = normalize_lexically(&absolute);

        // Accept absolute paths spelled with the caller's root form (for
        // example `C:\ws\a` when the canonical root is `\\?\C:\ws`).
        let relative = if let Ok(relative) = normalized.strip_prefix(&self.root) {
            relative.to_path_buf()
        } else if let Ok(relative) = normalized.strip_prefix(&self.lexical_root) {
            relative.to_path_buf()
        } else {
            return Err(FsError::ExternalPath {
                path: requested.to_path_buf(),
            });
        };

        let components: Vec<Component<'_>> = relative.components().collect();
        let mut existing = self.root.clone();
        let mut missing = PathBuf::new();
        let mut existed = true;

        for (index, component) in components.iter().enumerate() {
            let Component::Normal(name) = component else {
                // `normalize_lexically` removes `.`/`..`; a prefix or root here
                // means the relative suffix is malformed.
                return Err(FsError::ExternalPath {
                    path: requested.to_path_buf(),
                });
            };
            let probe = existing.join(name);
            match fs::symlink_metadata(&probe) {
                Ok(meta) => {
                    if is_link_like(&meta) {
                        return Err(FsError::Symlink { path: probe });
                    }
                    if !meta.is_dir() && index + 1 != components.len() {
                        return Err(FsError::NotAFile { path: probe });
                    }
                    existing = probe;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    existed = false;
                    for rest in &components[index..] {
                        if let Component::Normal(name) = rest {
                            missing.push(name);
                        }
                    }
                    break;
                }
                Err(source) => {
                    return Err(FsError::Io {
                        path: probe,
                        source,
                    })
                }
            }
        }

        let canonical_existing = existing.canonicalize().map_err(|source| FsError::Io {
            path: existing.clone(),
            source,
        })?;
        if !canonical_existing.starts_with(&self.root) {
            return Err(FsError::ExternalPath {
                path: requested.to_path_buf(),
            });
        }

        let path = if missing.as_os_str().is_empty() {
            canonical_existing
        } else {
            canonical_existing.join(missing)
        };
        Ok(ResolvedPath { path, existed })
    }

    /// Resolves a write target, classifying it as inside or outside the
    /// workspace.
    ///
    /// External targets are canonicalised through their deepest existing
    /// ancestor, reject symlinks/junctions and protected components, and are
    /// returned with `external = true`. The caller decides whether an approval
    /// gate allows the write; no filesystem mutation happens here.
    pub(crate) fn resolve_write(&self, requested: &Path) -> Result<ScopedPath, FsError> {
        match self.resolve(requested) {
            Ok(resolved) => Ok(ScopedPath {
                path: resolved.path,
                existed: resolved.existed,
                external: false,
            }),
            Err(FsError::ExternalPath { .. }) => self.resolve_external(requested),
            Err(error) => Err(error),
        }
    }

    fn resolve_external(&self, requested: &Path) -> Result<ScopedPath, FsError> {
        let absolute = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.lexical_root.join(requested)
        };
        let normalized = normalize_lexically(&absolute);
        if !normalized.is_absolute() || normalized.file_name().is_none() {
            return Err(FsError::ExternalPath {
                path: requested.to_path_buf(),
            });
        }

        if let Some(component) = super::intent::protected_path_component(&normalized) {
            return Err(FsError::ProtectedPath {
                path: requested.to_path_buf(),
                component,
            });
        }

        // Walk up to the deepest existing ancestor. Reject every link-like
        // component on the way so an external write cannot be redirected by a
        // symlink or junction. Canonicalising the ancestor also normalises
        // short/long Windows names and junction targets.
        let mut existing = normalized.clone();
        let mut missing: Vec<OsString> = Vec::new();
        let mut existed = true;
        loop {
            match fs::symlink_metadata(&existing) {
                Ok(meta) => {
                    if is_link_like(&meta) {
                        return Err(FsError::Symlink { path: existing });
                    }
                    if !missing.is_empty() && !meta.is_dir() {
                        return Err(FsError::NotAFile { path: existing });
                    }
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    existed = false;
                    let Some(name) = existing.file_name() else {
                        return Err(FsError::ExternalPath {
                            path: requested.to_path_buf(),
                        });
                    };
                    missing.push(name.to_os_string());
                    if !existing.pop() {
                        return Err(FsError::ExternalPath {
                            path: requested.to_path_buf(),
                        });
                    }
                }
                Err(source) => {
                    return Err(FsError::Io {
                        path: existing,
                        source,
                    })
                }
            }
        }

        let canonical_existing = existing.canonicalize().map_err(|source| FsError::Io {
            path: existing.clone(),
            source,
        })?;
        if let Some(component) = super::intent::protected_path_component(&canonical_existing) {
            return Err(FsError::ProtectedPath {
                path: canonical_existing,
                component,
            });
        }

        let mut path = canonical_existing;
        for name in missing.iter().rev() {
            path.push(name);
        }

        // A junction may map an apparently external spelling back into the
        // workspace; treat it as an internal target (and skip the gate) only
        // when the canonical result is genuinely contained.
        let external = !(path.starts_with(&self.root) || path.starts_with(&self.lexical_root));
        Ok(ScopedPath {
            path,
            existed,
            external,
        })
    }
}

/// Lexically removes `.` and resolves `..` without following symlinks.
///
/// `PathBuf::pop` stops at a root prefix, so `..` cannot climb above the
/// filesystem root; escaping the workspace is caught by the later containment
/// check.
pub(crate) fn normalize_lexically(path: &Path) -> PathBuf {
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

fn is_link_like(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        /// `FILE_ATTRIBUTE_REPARSE_POINT`.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        // std does not expose the reparse tag, so any reparse point
        // (symlink, junction, mount point) is rejected. Cloud placeholder
        // files are therefore rejected too; that is the fail-closed choice.
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

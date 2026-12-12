//! Workspace path resolution for read-only tools (glob/grep) and ledger keys.
//!
//! The file pipeline owns write-path validation; this module mirrors its
//! fail-closed rules so search tools cannot escape the workspace either:
//! lexical `..` normalisation, symlink/junction rejection and a canonical
//! containment check.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Path validation failure.
#[derive(Debug)]
pub enum PathError {
    /// Empty path argument.
    Empty,
    /// The path resolves outside the workspace root.
    ExternalPath {
        /// Original path.
        path: PathBuf,
    },
    /// A symlink or Windows reparse point was encountered.
    Symlink {
        /// Link path.
        path: PathBuf,
    },
    /// The path does not exist.
    NotFound {
        /// Missing path.
        path: PathBuf,
    },
    /// The path exists but is not a directory.
    NotDirectory {
        /// Offending path.
        path: PathBuf,
    },
    /// Underlying filesystem error.
    Io {
        /// Path being inspected.
        path: PathBuf,
        /// Error message.
        message: String,
    },
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "path must not be empty"),
            Self::ExternalPath { path } => {
                write!(f, "path escapes the workspace root: {}", path.display())
            }
            Self::Symlink { path } => {
                write!(
                    f,
                    "symbolic links and junctions are not allowed: {}",
                    path.display()
                )
            }
            Self::NotFound { path } => write!(f, "path not found: {}", path.display()),
            Self::NotDirectory { path } => {
                write!(f, "path is not a directory: {}", path.display())
            }
            Self::Io { path, message } => {
                write!(f, "I/O error on {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for PathError {}

/// Resolves `raw` against `root`, allowing a missing final component.
pub fn resolve_any(root: &Path, raw: &str) -> Result<PathBuf, PathError> {
    if raw.is_empty() {
        return Err(PathError::Empty);
    }
    if raw.contains('\0') {
        return Err(PathError::Io {
            path: PathBuf::from(raw),
            message: "path contains NUL".to_owned(),
        });
    }

    let root_abs = absolute(root)?;
    let lexical_root = normalize_lexically(&root_abs);
    let canonical_root = lexical_root.canonicalize().map_err(|error| PathError::Io {
        path: lexical_root.clone(),
        message: error.to_string(),
    })?;

    let requested = Path::new(raw);
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        lexical_root.join(requested)
    };
    let normalized = normalize_lexically(&candidate);

    let relative = if let Ok(relative) = normalized.strip_prefix(&canonical_root) {
        relative.to_path_buf()
    } else if let Ok(relative) = normalized.strip_prefix(&lexical_root) {
        relative.to_path_buf()
    } else {
        return Err(PathError::ExternalPath {
            path: PathBuf::from(raw),
        });
    };

    let components: Vec<Component<'_>> = relative.components().collect();
    let mut existing = canonical_root.clone();
    let mut missing = PathBuf::new();
    let mut missing_started = false;

    for (index, component) in components.iter().enumerate() {
        let Component::Normal(name) = component else {
            return Err(PathError::ExternalPath {
                path: PathBuf::from(raw),
            });
        };
        if missing_started {
            missing.push(name);
            continue;
        }
        let probe = existing.join(name);
        match fs::symlink_metadata(&probe) {
            Ok(meta) => {
                if is_link_like(&meta) {
                    return Err(PathError::Symlink { path: probe });
                }
                if !meta.is_dir() && index + 1 != components.len() {
                    return Err(PathError::Io {
                        path: probe,
                        message: "intermediate component is not a directory".to_owned(),
                    });
                }
                existing = probe;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing_started = true;
                missing.push(name);
            }
            Err(error) => {
                return Err(PathError::Io {
                    path: probe,
                    message: error.to_string(),
                });
            }
        }
    }

    let existing = existing.canonicalize().map_err(|error| PathError::Io {
        path: existing.clone(),
        message: error.to_string(),
    })?;
    if !existing.starts_with(&canonical_root) {
        return Err(PathError::ExternalPath {
            path: PathBuf::from(raw),
        });
    }
    Ok(if missing.as_os_str().is_empty() {
        existing
    } else {
        existing.join(missing)
    })
}

/// Resolves `raw` and requires the target to exist.
pub fn resolve_existing(root: &Path, raw: &str) -> Result<PathBuf, PathError> {
    let path = resolve_any(root, raw)?;
    match fs::symlink_metadata(&path) {
        Ok(meta) if is_link_like(&meta) => Err(PathError::Symlink { path }),
        Ok(_) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(PathError::NotFound { path }),
        Err(error) => Err(PathError::Io {
            path,
            message: error.to_string(),
        }),
    }
}

/// Resolves `raw`, requires it to exist and be a file or directory.
pub fn resolve_existing_base(root: &Path, raw: &str) -> Result<PathBuf, PathError> {
    let path = resolve_existing(root, raw)?;
    let meta = fs::metadata(&path).map_err(|error| PathError::Io {
        path: path.clone(),
        message: error.to_string(),
    })?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(PathError::NotDirectory { path });
    }
    Ok(path)
}

/// Canonical workspace root.
pub fn canonical_root(root: &Path) -> Result<PathBuf, PathError> {
    let absolute = absolute(root)?;
    let lexical = normalize_lexically(&absolute);
    let canonical = lexical.canonicalize().map_err(|error| PathError::Io {
        path: lexical.clone(),
        message: error.to_string(),
    })?;
    if !canonical.is_dir() {
        return Err(PathError::NotDirectory { path: canonical });
    }
    Ok(canonical)
}

/// Display path relative to the workspace root using `/` separators.
pub fn relative_display(root: &Path, path: &Path) -> String {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let relative = path
        .strip_prefix(&canonical)
        .or_else(|_| path.strip_prefix(root))
        .unwrap_or(path);
    let text = relative.to_string_lossy().replace('\\', "/");
    if text.is_empty() {
        ".".to_owned()
    } else {
        text
    }
}

/// True for directory names excluded from glob/grep walks by default.
pub fn is_default_excluded(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules" | "dist" | "tmp")
}

/// Makes a filesystem-safe artifact name.
pub fn sanitize_file_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(64));
    for ch in name.chars().take(64) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "artifact".to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn absolute(path: &Path) -> Result<PathBuf, PathError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|error| PathError::Io {
                path: path.to_path_buf(),
                message: error.to_string(),
            })
    }
}

/// Lexically removes `.` and resolves `..` without following symlinks.
pub fn normalize_lexically(path: &Path) -> PathBuf {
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
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_normalization_blocks_parent_escape() {
        let normalized = normalize_lexically(Path::new("/ws/a/../../../etc/passwd"));
        assert_eq!(normalized, PathBuf::from("/etc/passwd"));
    }

    #[test]
    fn sanitize_keeps_safe_characters() {
        assert_eq!(sanitize_file_name("a b/c.rs"), "a_b_c.rs");
        assert_eq!(sanitize_file_name("..."), "artifact");
    }
}

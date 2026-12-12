//! Path validation: canonical roots, no reparse-point roots, cwd containment.
//!
//! Windows junctions make lexical containment meaningless. The provider
//! rejects reparse-point roots and requires the canonical cwd to stay inside
//! one of the canonical allowed roots. A junction nested below the workspace
//! root that points outside is therefore rejected by canonical containment.

use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

use super::sid::normalize_path;
use crate::error::SandboxError;

fn is_reparse(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn policy_violation(reason: impl Into<String>) -> SandboxError {
    SandboxError::PolicyViolation {
        reason: reason.into(),
    }
}

/// Canonicalizes an allowed root and rejects reparse points.
pub(crate) fn validate_allowed_root(path: &Path, label: &str) -> Result<PathBuf, SandboxError> {
    if path.as_os_str().is_empty() {
        return Err(policy_violation(format!("{label} must not be empty")));
    }
    if !path.is_absolute() {
        return Err(policy_violation(format!(
            "{label} must be an absolute path: {}",
            path.display()
        )));
    }
    let meta = std::fs::symlink_metadata(path).map_err(|error| {
        policy_violation(format!(
            "{label} {} is not accessible: {error}",
            path.display()
        ))
    })?;
    if is_reparse(&meta) {
        return Err(policy_violation(format!(
            "{label} {} is a reparse point/junction; refusing to sandbox it",
            path.display()
        )));
    }
    if !meta.is_dir() {
        return Err(policy_violation(format!(
            "{label} {} is not a directory",
            path.display()
        )));
    }
    let canonical = std::fs::canonicalize(path).map_err(|error| {
        policy_violation(format!(
            "{label} {} cannot be canonicalized: {error}",
            path.display()
        ))
    })?;
    let canonical_meta = std::fs::metadata(&canonical).map_err(|error| {
        policy_violation(format!(
            "{label} target {} is not accessible: {error}",
            canonical.display()
        ))
    })?;
    if is_reparse(&canonical_meta) {
        return Err(policy_violation(format!(
            "{label} target {} is a reparse point/junction",
            canonical.display()
        )));
    }
    Ok(canonical)
}

/// Validates that `cwd` is an existing directory inside one of `roots`.
pub(crate) fn validate_cwd(cwd: &Path, roots: &[PathBuf]) -> Result<PathBuf, SandboxError> {
    if cwd.as_os_str().is_empty() {
        return Err(policy_violation("cwd must not be empty"));
    }
    let meta = std::fs::symlink_metadata(cwd).map_err(|error| {
        policy_violation(format!("cwd {} is not accessible: {error}", cwd.display()))
    })?;
    if !meta.is_dir() {
        return Err(policy_violation(format!(
            "cwd {} is not a directory",
            cwd.display()
        )));
    }
    if is_reparse(&meta) {
        return Err(policy_violation(format!(
            "cwd {} is a reparse point/junction",
            cwd.display()
        )));
    }
    let canonical = std::fs::canonicalize(cwd).map_err(|error| {
        policy_violation(format!(
            "cwd {} cannot be canonicalized: {error}",
            cwd.display()
        ))
    })?;
    if !roots
        .iter()
        .any(|root| normalized_contains(root, &canonical))
    {
        return Err(policy_violation(format!(
            "cwd {} escapes the allowed roots",
            cwd.display()
        )));
    }
    Ok(canonical)
}

/// Case-insensitive Windows path containment.
pub(crate) fn normalized_contains(root: &Path, child: &Path) -> bool {
    let root = normalize_path(root);
    let child = normalize_path(child);
    if child == root {
        return true;
    }
    let prefix = if root.ends_with('\\') {
        root
    } else {
        format!("{root}\\")
    };
    child.starts_with(&prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn canonical_root_is_accepted() {
        let dir = temp_root();
        let root = validate_allowed_root(dir.path(), "workspace_root").unwrap();
        assert_eq!(root, std::fs::canonicalize(dir.path()).unwrap());
    }

    #[test]
    fn relative_and_missing_roots_are_rejected() {
        assert!(matches!(
            validate_allowed_root(Path::new("relative"), "workspace_root"),
            Err(SandboxError::PolicyViolation { .. })
        ));
        let dir = temp_root();
        assert!(matches!(
            validate_allowed_root(&dir.path().join("missing"), "workspace_root"),
            Err(SandboxError::PolicyViolation { .. })
        ));
    }

    #[test]
    fn cwd_outside_roots_is_rejected() {
        let roots = temp_root();
        let outside = temp_root();
        let root = validate_allowed_root(roots.path(), "workspace_root").unwrap();
        assert!(matches!(
            validate_cwd(outside.path(), std::slice::from_ref(&root)),
            Err(SandboxError::PolicyViolation { .. })
        ));
        assert!(validate_cwd(roots.path(), std::slice::from_ref(&root)).is_ok());
    }

    #[test]
    fn junction_root_is_rejected() {
        let dir = temp_root();
        let target = dir.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        let link = dir.path().join("link");
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match status {
            Ok(status) if status.success() && link.exists() => {}
            _ => {
                eprintln!("skipped: this host cannot create junctions with mklink /J");
                return;
            }
        }
        let error = validate_allowed_root(&link, "workspace_root").unwrap_err();
        match error {
            SandboxError::PolicyViolation { reason } => {
                assert!(reason.contains("reparse"), "{reason}");
            }
            other => panic!("expected PolicyViolation, got {other:?}"),
        }
    }
}

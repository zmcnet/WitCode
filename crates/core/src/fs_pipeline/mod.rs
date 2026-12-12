//! Workspace file pipeline: versioned reads, locked atomic writes and diffs.
//!
//! Contract: `data/decisions/0007-p7-tools-contract.md` §3/§4.
//!
//! P7 keeps this layer independent of approvals and sandboxes: it enforces the
//! minimum write gate (workspace containment, symlink rejection, read-before-
//! write via [`WriteRequest::expected`], exclusive per-file locking). P9 will
//! read write intents before this layer is entered; P10 owns sandboxing.

mod atomic;
mod diagnostics;
mod diff;
mod error;
mod intent;
mod path;
mod types;

#[cfg(test)]
mod tests;

pub use diagnostics::{Diagnostics, NoopDiagnostics};
pub use error::FsError;
pub use intent::{
    protected_path_component, ApprovalExternalWriteGate, ExternalWriteGate, RecordingIntentHook,
    WriteIntent, WriteIntentHook,
};
pub use types::{Eol, FileSnapshot, FileVersion, WriteOutcome, WriteRequest, WriteTarget};

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs2::FileExt;

use path::PathScope;
use types::{apply_eol, normalize_eol, parse_bytes, version_from_meta, UTF8_BOM};

/// The single write path for workspace files.
///
/// All reads and writes validate that the target stays inside the canonical
/// workspace root and does not traverse a symlink or junction. Writes take an
/// exclusive `fs2` lock on the target, re-read it under the lock, verify the
/// caller's expected version, and replace it atomically.
#[derive(Clone)]
pub struct FilePipeline {
    paths: PathScope,
    diagnostics: Arc<dyn Diagnostics>,
    intent_hook: Option<Arc<dyn WriteIntentHook>>,
    external_write_gate: Option<Arc<dyn ExternalWriteGate>>,
}

impl FilePipeline {
    /// Creates a pipeline rooted at `workspace_root`.
    ///
    /// The root must exist and be a directory; it is canonicalised once.
    pub fn new(workspace_root: impl Into<PathBuf>) -> Result<Self, FsError> {
        Self::with_diagnostics(workspace_root, Arc::new(NoopDiagnostics))
    }

    /// Creates a pipeline with a custom post-write diagnostics hook.
    pub fn with_diagnostics(
        workspace_root: impl Into<PathBuf>,
        diagnostics: Arc<dyn Diagnostics>,
    ) -> Result<Self, FsError> {
        Ok(Self {
            paths: PathScope::new(workspace_root.into())?,
            diagnostics,
            intent_hook: None,
            external_write_gate: None,
        })
    }

    /// Installs a pre-write intent callback (recording/audit hook).
    pub fn with_intent_hook(mut self, hook: Arc<dyn WriteIntentHook>) -> Self {
        self.intent_hook = Some(hook);
        self
    }

    /// Installs the default gate for writes outside the workspace.
    ///
    /// Per-call gates passed to [`Self::write_with_intent`] take precedence.
    pub fn with_external_write_gate(mut self, gate: Arc<dyn ExternalWriteGate>) -> Self {
        self.external_write_gate = Some(gate);
        self
    }

    /// True when a pipeline-level external write gate is installed.
    pub fn has_external_write_gate(&self) -> bool {
        self.external_write_gate.is_some()
    }

    /// Canonical workspace root.
    pub fn workspace_root(&self) -> &Path {
        self.paths.root()
    }

    /// Reads a file as a UTF-8 snapshot with its version and encoding details.
    ///
    /// `text` is BOM-free and LF-normalised; the raw-byte version still covers
    /// the BOM and original line endings.
    pub fn read(&self, path: impl AsRef<Path>) -> Result<FileSnapshot, FsError> {
        let requested = path.as_ref();
        let resolved = self.paths.resolve(requested)?;
        self.read_resolved(requested, &resolved.path, resolved.existed)
    }

    /// Reads a resolved write target, including one outside the workspace.
    ///
    /// External reads are not gated: the approval gate protects writes, and
    /// callers only reach this method through write/edit/patch validation.
    pub fn read_for_write(&self, target: &WriteTarget) -> Result<FileSnapshot, FsError> {
        let resolved = self.paths.resolve_write(&target.path)?;
        self.read_resolved(&target.path, &resolved.path, resolved.existed)
    }

    fn read_resolved(
        &self,
        requested: &Path,
        resolved_path: &Path,
        existed: bool,
    ) -> Result<FileSnapshot, FsError> {
        if !existed {
            return Err(FsError::NotFound {
                path: requested.to_path_buf(),
            });
        }

        let meta = fs::metadata(resolved_path).map_err(|source| FsError::Io {
            path: resolved_path.to_path_buf(),
            source,
        })?;
        if !meta.is_file() {
            return Err(FsError::NotAFile {
                path: requested.to_path_buf(),
            });
        }

        let file = File::open(resolved_path).map_err(|source| FsError::Io {
            path: resolved_path.to_path_buf(),
            source,
        })?;
        let meta = file.metadata().map_err(|source| FsError::Io {
            path: resolved_path.to_path_buf(),
            source,
        })?;

        let mut bytes = Vec::new();
        (&file)
            .read_to_end(&mut bytes)
            .map_err(|source| FsError::Io {
                path: resolved_path.to_path_buf(),
                source,
            })?;

        let version = version_from_meta(&meta, &bytes);
        let parsed = parse_bytes(&bytes, resolved_path)?;
        Ok(FileSnapshot {
            text: parsed.text,
            version,
            bom: parsed.bom,
            eol: parsed.eol,
        })
    }

    /// Computes the current version of a file without decoding it.
    pub fn version(&self, path: impl AsRef<Path>) -> Result<FileVersion, FsError> {
        let requested = path.as_ref();
        let resolved = self.paths.resolve(requested)?;
        if !resolved.existed {
            return Err(FsError::NotFound {
                path: requested.to_path_buf(),
            });
        }

        let meta = fs::metadata(&resolved.path).map_err(|source| FsError::Io {
            path: resolved.path.clone(),
            source,
        })?;
        if !meta.is_file() {
            return Err(FsError::NotAFile {
                path: requested.to_path_buf(),
            });
        }

        let file = File::open(&resolved.path).map_err(|source| FsError::Io {
            path: resolved.path.clone(),
            source,
        })?;
        let meta = file.metadata().map_err(|source| FsError::Io {
            path: resolved.path.clone(),
            source,
        })?;

        let mut bytes = Vec::new();
        (&file)
            .read_to_end(&mut bytes)
            .map_err(|source| FsError::Io {
                path: resolved.path.clone(),
                source,
            })?;
        Ok(version_from_meta(&meta, &bytes))
    }

    /// Resolves a write target without authorizing it.
    ///
    /// A returned `external = true` target still needs a gate before
    /// [`Self::write_with_intent`] will write it.
    pub fn resolve_write_target(&self, path: impl AsRef<Path>) -> Result<WriteTarget, FsError> {
        let resolved = self.paths.resolve_write(path.as_ref())?;
        Ok(WriteTarget {
            path: resolved.path,
            existed: resolved.existed,
            external: resolved.external,
        })
    }

    /// Rejects protected paths before any hook, gate, lock or write.
    ///
    /// Internal targets are matched relative to the workspace root so a
    /// workspace that happens to live below a directory named `.git` is not
    /// rejected wholesale; external targets are matched by their absolute
    /// canonical path. Approval can never override this check.
    fn check_protected(&self, requested: &Path, target: &Path) -> Result<(), FsError> {
        let relative = target.strip_prefix(self.paths.root()).unwrap_or(target);
        if let Some(component) = protected_path_component(relative) {
            return Err(FsError::ProtectedPath {
                path: requested.to_path_buf(),
                component,
            });
        }
        Ok(())
    }

    /// Writes `request` through the locked read-modify-write path.
    ///
    /// An existing file requires `expected = Some(version)`; a missing file
    /// requires `create = true` and `expected = None`. Errors leave the original
    /// file untouched and clean up the temporary file.
    ///
    /// This legacy entry point only accepts workspace paths. External writes
    /// must use [`Self::write_with_intent`] so a gate is consulted.
    pub fn write(&self, request: WriteRequest) -> Result<WriteOutcome, FsError> {
        let resolved = self.paths.resolve(&request.path)?;
        self.check_protected(&request.path, &resolved.path)?;
        self.write_at(request, resolved.path)
    }

    /// Writes `request` after recording a [`WriteIntent`] and, for targets
    /// outside the workspace, consulting an [`ExternalWriteGate`].
    ///
    /// `call_id` correlates the intent with the provider tool call and approval
    /// audit. `external_gate` overrides the pipeline-level gate for this call.
    /// No gate means the external write is rejected before locking, creating
    /// parent directories or writing a temporary file.
    pub fn write_with_intent(
        &self,
        request: WriteRequest,
        call_id: &str,
        external_gate: Option<&dyn ExternalWriteGate>,
    ) -> Result<WriteOutcome, FsError> {
        let target = self.paths.resolve_write(&request.path)?;
        self.check_protected(&request.path, &target.path)?;
        let intent = WriteIntent::new(call_id, target.path.clone(), request.new_text.len() as u64)
            .with_external(target.external);

        if let Some(hook) = self.intent_hook.as_deref() {
            hook.before_write(&intent)?;
        }

        if target.external {
            let gate = external_gate
                .or(self.external_write_gate.as_deref())
                .ok_or_else(|| FsError::ExternalWriteDenied {
                    path: request.path.clone(),
                })?;
            gate.authorize(&intent)?;

            // The approval is bound to the canonical target. If a junction or
            // rename changed it while the human was deciding, fail closed
            // instead of writing to a target that was never approved.
            let recheck = self.paths.resolve_write(&request.path)?;
            if recheck.path != target.path || recheck.external != target.external {
                return Err(FsError::ExternalWriteRejected {
                    path: request.path.clone(),
                    reason: "target changed while approval was pending".to_owned(),
                });
            }

            // Directory creation is a side effect: only do it after approval.
            if request.create && !target.existed {
                if let Some(parent) = target.path.parent() {
                    fs::create_dir_all(parent).map_err(|source| FsError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
            }
        }

        self.write_at(request, target.path)
    }

    fn write_at(&self, request: WriteRequest, path: PathBuf) -> Result<WriteOutcome, FsError> {
        let requested = request.path.clone();

        if let Ok(meta) = fs::metadata(&path) {
            if meta.is_dir() {
                return Err(FsError::NotAFile { path: requested });
            }
        }

        let (file, existed, created) = open_target(&path, request.create, &requested)?;
        let mut created_guard = CreatedTargetGuard::new(path.clone(), created);
        lock_exclusive(&file, &path)?;

        let mut bytes = Vec::new();
        (&file)
            .read_to_end(&mut bytes)
            .map_err(|source| FsError::Io {
                path: path.clone(),
                source,
            })?;
        let meta = file.metadata().map_err(|source| FsError::Io {
            path: path.clone(),
            source,
        })?;
        let actual = version_from_meta(&meta, &bytes);

        if let Some(expected) = request.expected.as_ref() {
            if !existed || *expected != actual {
                return Err(FsError::StaleRead {
                    path: requested,
                    expected: Some(expected.clone()),
                    actual: if existed { Some(actual) } else { None },
                });
            }
        } else if existed {
            return Err(FsError::StaleRead {
                path: requested,
                expected: None,
                actual: Some(actual),
            });
        }

        let parsed = if existed {
            Some(parse_bytes(&bytes, &path)?)
        } else {
            None
        };

        let eol = if request.preserve_eol {
            parsed
                .as_ref()
                .map(|content| content.eol)
                .unwrap_or(Eol::Lf)
        } else {
            Eol::Lf
        };
        let bom =
            request.preserve_bom && parsed.as_ref().map(|content| content.bom).unwrap_or(false);
        let normalized_new = normalize_eol(&request.new_text);
        let body = apply_eol(&normalized_new, eol);

        let mut final_bytes = Vec::with_capacity(body.len() + UTF8_BOM.len());
        if bom {
            final_bytes.extend_from_slice(UTF8_BOM);
        }
        final_bytes.extend_from_slice(body.as_bytes());

        let old_text = parsed
            .as_ref()
            .map(|content| content.text.as_str())
            .unwrap_or("");
        let diff = diff::unified_diff(
            &self.paths.relative_display(&path),
            old_text,
            &normalized_new,
            existed,
        );

        let mut warnings = Vec::new();
        if parsed.as_ref().is_some_and(|content| content.mixed_eol) {
            warnings.push(format!("mixed line endings normalised to {}", eol.as_str()));
        }

        atomic::atomic_write(&path, &final_bytes)?;
        created_guard.disarm();
        drop(file);

        let meta = fs::metadata(&path).map_err(|source| FsError::Io {
            path: path.clone(),
            source,
        })?;
        let version = version_from_meta(&meta, &final_bytes);
        warnings.extend(self.diagnostics.diagnose(&path, &body, &version));

        Ok(WriteOutcome {
            diff,
            version,
            warnings,
        })
    }
}

fn open_target(path: &Path, create: bool, requested: &Path) -> Result<(File, bool, bool), FsError> {
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => Ok((file, true, false)),
        Err(err) if err.kind() == io::ErrorKind::NotFound && create => {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(file) => Ok((file, false, true)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    // Lost a creation race; fall back to treating it as
                    // existing so the expected-version check still applies.
                    let file = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(path)
                        .map_err(|source| FsError::Io {
                            path: requested.to_path_buf(),
                            source,
                        })?;
                    Ok((file, true, false))
                }
                Err(source) => Err(FsError::Io {
                    path: requested.to_path_buf(),
                    source,
                }),
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Err(FsError::NotFound {
            path: requested.to_path_buf(),
        }),
        Err(source) => Err(FsError::Io {
            path: requested.to_path_buf(),
            source,
        }),
    }
}

fn lock_exclusive(file: &File, path: &Path) -> Result<(), FsError> {
    file.try_lock_exclusive().map_err(|_| FsError::Locked {
        path: path.to_path_buf(),
    })
}

/// Removes an empty file that this write created if the write fails before
/// commit. Non-empty files are left alone in case another writer raced in.
struct CreatedTargetGuard {
    path: PathBuf,
    armed: bool,
}

impl CreatedTargetGuard {
    fn new(path: PathBuf, created: bool) -> Self {
        Self {
            path,
            armed: created,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CreatedTargetGuard {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(meta) = fs::metadata(&self.path) {
                if meta.is_file() && meta.len() == 0 {
                    let _ = fs::remove_file(&self.path);
                }
            }
        }
    }
}

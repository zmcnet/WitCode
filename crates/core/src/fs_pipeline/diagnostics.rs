//! Post-write diagnostics hook.
//!
//! P7 installs [`NoopDiagnostics`]; P10/P12 can plug formatters or syntax
//! checks in without changing the pipeline.

use std::path::Path;

use super::types::FileVersion;

/// Hook invoked after a successful atomic write and before the outcome is
/// returned. Returning messages must not fail the write; they are surfaced as
/// [`super::WriteOutcome::warnings`].
pub trait Diagnostics: Send + Sync {
    /// Inspect the freshly written file.
    ///
    /// `path` is the canonical on-disk path, `text` is the written logical
    /// content with LF endings and BOM removed, and `version` describes the
    /// bytes that were committed.
    fn diagnose(&self, path: &Path, text: &str, version: &FileVersion) -> Vec<String>;
}

/// Diagnostic hook that never reports anything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopDiagnostics;

impl Diagnostics for NoopDiagnostics {
    fn diagnose(&self, _path: &Path, _text: &str, _version: &FileVersion) -> Vec<String> {
        Vec::new()
    }
}

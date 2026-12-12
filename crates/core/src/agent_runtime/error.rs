//! Validation diagnostics shared by descriptor and screen-manifest checks.
//!
//! Validation is fail-closed and collects every problem before returning, so
//! callers can surface a complete list to the user instead of one error at a
//! time.

use std::fmt;

use serde::{Deserialize, Serialize};

/// One validation failure: a dotted field path plus a human-readable reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeDiagnostic {
    /// Field path such as `launch.argv` or `screen_manifest.rules[0].pattern`.
    pub field: String,
    /// Reason; never contains secrets or absolute host paths.
    pub reason: String,
}

/// Collected validation failures (fail-closed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeValidationError {
    /// Diagnostics in validation order.
    pub diagnostics: Vec<RuntimeDiagnostic>,
}

impl RuntimeValidationError {
    /// Builds an error from an already collected diagnostic list.
    pub fn new(diagnostics: Vec<RuntimeDiagnostic>) -> Self {
        Self { diagnostics }
    }

    /// Builds an error with exactly one diagnostic.
    pub fn single(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            diagnostics: vec![RuntimeDiagnostic {
                field: field.into(),
                reason: reason.into(),
            }],
        }
    }

    /// Returns `true` when no diagnostics were collected.
    ///
    /// A `RuntimeValidationError` is normally only constructed when at least
    /// one diagnostic exists; this helper exists for callers that build one
    /// incrementally.
    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }
}

impl fmt::Display for RuntimeValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("runtime descriptor validation failed")?;
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index == 0 {
                formatter.write_str(": ")?;
            } else {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{}: {}", diagnostic.field, diagnostic.reason)?;
        }
        Ok(())
    }
}

impl std::error::Error for RuntimeValidationError {}

/// Internal collector used by validators.
#[derive(Debug, Default)]
pub(crate) struct DiagnosticSink {
    diagnostics: Vec<RuntimeDiagnostic>,
}

impl DiagnosticSink {
    /// Appends one diagnostic.
    pub(crate) fn push(&mut self, field: impl Into<String>, reason: impl Into<String>) {
        self.diagnostics.push(RuntimeDiagnostic {
            field: field.into(),
            reason: reason.into(),
        });
    }

    /// Returns `Ok(())` when clean, otherwise every collected diagnostic.
    pub(crate) fn finish(self) -> Result<(), RuntimeValidationError> {
        if self.diagnostics.is_empty() {
            Ok(())
        } else {
            Err(RuntimeValidationError::new(self.diagnostics))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_lists_every_diagnostic() {
        let error = RuntimeValidationError::new(vec![
            RuntimeDiagnostic {
                field: "id".to_owned(),
                reason: "must not be empty".to_owned(),
            },
            RuntimeDiagnostic {
                field: "launch.argv".to_owned(),
                reason: "must not be empty".to_owned(),
            },
        ]);
        let rendered = error.to_string();
        assert!(rendered.contains("id: must not be empty"));
        assert!(rendered.contains("launch.argv: must not be empty"));
        assert!(!error.is_empty());
    }

    #[test]
    fn single_builds_one_diagnostic() {
        let error = RuntimeValidationError::single("screen_manifest.rules[0].pattern", "bad");
        assert_eq!(error.diagnostics.len(), 1);
        assert_eq!(
            error.diagnostics[0].field,
            "screen_manifest.rules[0].pattern"
        );
    }
}

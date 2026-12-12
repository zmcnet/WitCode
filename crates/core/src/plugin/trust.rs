//! Workspace trust state for installed plugins.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1.
//!
//! Trust is **bound to the declaration digest**: an installed plugin starts
//! `pending`, and any declaration change resets it to `pending` until the user
//! explicitly trusts the new content. Pending plugins are never activated and
//! their contributions are never parsed into the registry.

use serde::{Deserialize, Serialize};

/// Workspace-level trust for one installed plugin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceTrust {
    /// Installed but not trusted; contributions must not be activated.
    #[default]
    Pending,
    /// The user trusted the current declaration digest.
    Trusted,
}

impl WorkspaceTrust {
    /// Whether the plugin may be activated.
    #[must_use]
    pub fn is_trusted(self) -> bool {
        matches!(self, Self::Trusted)
    }

    /// Stable wire/audit name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Trusted => "trusted",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_pending() {
        assert_eq!(WorkspaceTrust::default(), WorkspaceTrust::Pending);
        assert!(!WorkspaceTrust::Pending.is_trusted());
        assert!(WorkspaceTrust::Trusted.is_trusted());
        assert_eq!(WorkspaceTrust::Pending.as_str(), "pending");
        assert_eq!(WorkspaceTrust::Trusted.as_str(), "trusted");
    }

    #[test]
    fn serializes_as_snake_case() {
        let pending = serde_json::to_value(WorkspaceTrust::Pending).expect("serialize");
        assert_eq!(pending, serde_json::json!("pending"));
        let trusted = serde_json::to_value(WorkspaceTrust::Trusted).expect("serialize");
        assert_eq!(trusted, serde_json::json!("trusted"));
    }
}

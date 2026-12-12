//! Plugin capability grants.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §2.
//!
//! Session access is a containment chain: `sessions.read ⊂ sessions.write ⊂
//! sessions.fullAccess`. Granting a higher level implies every lower level.
//! `notifications`, `ui_slots` and `mcp` are independent switches.
//!
//! Manifests declare grants through `extension.grants` (P3 kept the raw
//! `Vec<Value>` shape). Accepted spellings are the canonical names
//! (`sessions.read`, `sessions.write`, `sessions.fullAccess`, `notifications`,
//! `ui_slots`, `mcp`) plus the snake/kebab aliases documented on
//! [`PluginGrants::from_manifest_grants`]. Unknown grants are rejected rather
//! than ignored.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One grant requirement or grant level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum GrantLevel {
    /// Read session metadata and messages.
    #[serde(rename = "sessions.read")]
    SessionsRead,
    /// Write into the current session (intents, messages).
    #[serde(rename = "sessions.write")]
    SessionsWrite,
    /// Full session control including destructive operations.
    #[serde(rename = "sessions.fullAccess")]
    SessionsFullAccess,
    /// Read notifications.
    #[serde(rename = "notifications")]
    Notifications,
    /// Contribute UI slots.
    #[serde(rename = "ui_slots")]
    UiSlots,
    /// Use MCP servers.
    #[serde(rename = "mcp")]
    Mcp,
}

impl GrantLevel {
    /// Canonical wire/audit name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionsRead => "sessions.read",
            Self::SessionsWrite => "sessions.write",
            Self::SessionsFullAccess => "sessions.fullAccess",
            Self::Notifications => "notifications",
            Self::UiSlots => "ui_slots",
            Self::Mcp => "mcp",
        }
    }

    /// Parse a canonical or alias grant name.
    ///
    /// Aliases: `sessions_read`, `sessionsRead`, `read`, `sessions_write`,
    /// `sessionsWrite`, `write`, `sessions.full_access`,
    /// `sessions.full-access`, `full_access`, `fullAccess`, `full`,
    /// `uiSlots`, `ui-slots`, `ui`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "sessions.read" | "sessions_read" | "sessionsRead" | "read" => Some(Self::SessionsRead),
            "sessions.write" | "sessions_write" | "sessionsWrite" | "write" => {
                Some(Self::SessionsWrite)
            }
            "sessions.fullAccess"
            | "sessions.full_access"
            | "sessions.full-access"
            | "full_access"
            | "fullAccess"
            | "full" => Some(Self::SessionsFullAccess),
            "notifications" | "notification" => Some(Self::Notifications),
            "ui_slots" | "uiSlots" | "ui-slots" | "ui" => Some(Self::UiSlots),
            "mcp" => Some(Self::Mcp),
            _ => None,
        }
    }
}

impl fmt::Display for GrantLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Contract alias for a capability grant requirement (decision 0017 §3).
pub type GrantRequirement = GrantLevel;

/// Granted capabilities for one installed plugin.
///
/// The constructor normalizes the containment chain, so `sessions.write`
/// always implies `sessions.read` and `sessions.fullAccess` implies both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginGrants {
    /// Allowed to read sessions.
    pub sessions_read: bool,
    /// Allowed to write into sessions.
    pub sessions_write: bool,
    /// Allowed full session access.
    pub sessions_full_access: bool,
    /// Allowed notifications.
    pub notifications: bool,
    /// Allowed UI slots.
    pub ui_slots: bool,
    /// Allowed MCP.
    pub mcp: bool,
}

impl PluginGrants {
    /// Empty grant set.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Builds a normalized grant set from explicit levels.
    #[must_use]
    pub fn from_levels(levels: impl IntoIterator<Item = GrantLevel>) -> Self {
        let mut grants = Self::default();
        for level in levels {
            match level {
                GrantLevel::SessionsRead => grants.sessions_read = true,
                GrantLevel::SessionsWrite => grants.sessions_write = true,
                GrantLevel::SessionsFullAccess => grants.sessions_full_access = true,
                GrantLevel::Notifications => grants.notifications = true,
                GrantLevel::UiSlots => grants.ui_slots = true,
                GrantLevel::Mcp => grants.mcp = true,
            }
        }
        grants.normalized()
    }

    /// Applies the containment chain in place and returns the result.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if self.sessions_full_access {
            self.sessions_write = true;
        }
        if self.sessions_write {
            self.sessions_read = true;
        }
        self
    }

    /// Whether the granted set covers `required`.
    #[must_use]
    pub fn allows(self, required: GrantLevel) -> bool {
        match required {
            GrantLevel::SessionsRead => {
                self.sessions_read || self.sessions_write || self.sessions_full_access
            }
            GrantLevel::SessionsWrite => self.sessions_write || self.sessions_full_access,
            GrantLevel::SessionsFullAccess => self.sessions_full_access,
            GrantLevel::Notifications => self.notifications,
            GrantLevel::UiSlots => self.ui_slots,
            GrantLevel::Mcp => self.mcp,
        }
    }

    /// Whether no grant is enabled.
    #[must_use]
    pub fn is_empty(self) -> bool {
        !self.sessions_read
            && !self.sessions_write
            && !self.sessions_full_access
            && !self.notifications
            && !self.ui_slots
            && !self.mcp
    }

    /// Enabled levels, sorted, with containment applied.
    #[must_use]
    pub fn levels(self) -> Vec<GrantLevel> {
        let normalized = self.normalized();
        let mut levels = Vec::new();
        if normalized.sessions_read {
            levels.push(GrantLevel::SessionsRead);
        }
        if normalized.sessions_write {
            levels.push(GrantLevel::SessionsWrite);
        }
        if normalized.sessions_full_access {
            levels.push(GrantLevel::SessionsFullAccess);
        }
        if normalized.notifications {
            levels.push(GrantLevel::Notifications);
        }
        if normalized.ui_slots {
            levels.push(GrantLevel::UiSlots);
        }
        if normalized.mcp {
            levels.push(GrantLevel::Mcp);
        }
        levels
    }

    /// Parses `extension.grants` from a plugin manifest.
    ///
    /// Each item may be a plain grant string or an object carrying the grant
    /// in `id`, `capability` or `name`. All unknown entries are reported so a
    /// manifest cannot silently rely on a capability it never declared.
    ///
    /// # Errors
    ///
    /// Returns every diagnostic when an entry is malformed or unknown.
    pub fn from_manifest_grants(grants: &[Value]) -> Result<Self, Vec<String>> {
        let mut levels = BTreeSet::new();
        let mut diagnostics = Vec::new();

        for (index, grant) in grants.iter().enumerate() {
            let raw = grant.as_str().or_else(|| {
                grant
                    .get("id")
                    .or_else(|| grant.get("capability"))
                    .or_else(|| grant.get("name"))
                    .and_then(Value::as_str)
            });
            match raw.and_then(GrantLevel::parse) {
                Some(level) => {
                    levels.insert(level);
                }
                None => diagnostics.push(format!(
                    "grant #{index} is not a known plugin grant: {grant}"
                )),
            }
        }

        if diagnostics.is_empty() {
            Ok(Self::from_levels(levels))
        } else {
            Err(diagnostics)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn containment_chain_is_normalized() {
        let write = PluginGrants::from_levels([GrantLevel::SessionsWrite]);
        assert!(write.sessions_read);
        assert!(write.sessions_write);
        assert!(!write.sessions_full_access);
        assert!(write.allows(GrantLevel::SessionsRead));
        assert!(write.allows(GrantLevel::SessionsWrite));
        assert!(!write.allows(GrantLevel::SessionsFullAccess));

        let full = PluginGrants::from_levels([GrantLevel::SessionsFullAccess]);
        assert!(full.sessions_read);
        assert!(full.sessions_write);
        assert!(full.sessions_full_access);
        assert!(full.allows(GrantLevel::SessionsRead));
        assert!(full.allows(GrantLevel::SessionsWrite));
        assert!(full.allows(GrantLevel::SessionsFullAccess));

        let read = PluginGrants::from_levels([GrantLevel::SessionsRead]);
        assert!(read.sessions_read);
        assert!(!read.sessions_write);
        assert!(!read.allows(GrantLevel::SessionsWrite));
    }

    #[test]
    fn independent_grants_stay_independent() {
        let grants = PluginGrants::from_levels([
            GrantLevel::Notifications,
            GrantLevel::UiSlots,
            GrantLevel::Mcp,
        ]);
        assert!(!grants.sessions_read);
        assert!(grants.allows(GrantLevel::Notifications));
        assert!(grants.allows(GrantLevel::UiSlots));
        assert!(grants.allows(GrantLevel::Mcp));
        assert_eq!(
            grants.levels(),
            vec![
                GrantLevel::Notifications,
                GrantLevel::UiSlots,
                GrantLevel::Mcp
            ]
        );
    }

    #[test]
    fn parses_manifest_grant_strings_and_objects() {
        let grants = PluginGrants::from_manifest_grants(&[
            json!("sessions.write"),
            json!({ "capability": "ui_slots" }),
            json!({ "id": "mcp" }),
        ])
        .expect("known grants");
        assert!(grants.sessions_read);
        assert!(grants.sessions_write);
        assert!(grants.ui_slots);
        assert!(grants.mcp);

        let diagnostics =
            PluginGrants::from_manifest_grants(&[json!("sessions.rw")]).expect_err("unknown");
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].contains("sessions.rw"));
    }

    #[test]
    fn empty_grants_are_empty() {
        assert!(PluginGrants::none().is_empty());
        assert_eq!(
            PluginGrants::from_manifest_grants(&[]).expect("empty"),
            PluginGrants::default()
        );
        assert_eq!(
            GrantLevel::SessionsFullAccess.to_string(),
            "sessions.fullAccess"
        );
    }
}

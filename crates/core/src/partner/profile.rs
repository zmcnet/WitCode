//! Partner profiles and selection (decision 0016 §1).
//!
//! Profiles are host-owned configuration, not plugins. Registration de-dupes by
//! id (last write wins), preserves insertion order for [`PartnerRegistry::list`]
//! and never mutates a profile after it has been handed to a caller.

use serde::{Deserialize, Serialize};

use super::ProjectionVerbosity;

/// One partner profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartnerProfile {
    /// Stable id.
    pub id: String,
    /// Display name shown in the UI.
    pub display_name: String,
    /// Description used for relevance selection.
    pub description: String,
    /// Model identifier passed to the caller.
    pub model: String,
    /// Free-form capability tags (e.g. `security`, `review`).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Projection verbosity this partner prefers.
    #[serde(default)]
    pub projection: ProjectionVerbosity,
    /// Per-consult deadline in milliseconds.
    pub deadline_ms: u64,
    /// Maximum tokens this partner may spend per consult.
    pub max_tokens: u64,
    /// Maximum USD this partner may spend per consult.
    pub max_usd: f64,
    /// Disabled profiles are never selected or called.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

impl Default for PartnerProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            display_name: String::new(),
            description: String::new(),
            model: String::new(),
            tags: Vec::new(),
            projection: ProjectionVerbosity::Std,
            deadline_ms: 60_000,
            max_tokens: 8_000,
            max_usd: 0.10,
            enabled: true,
        }
    }
}

impl PartnerProfile {
    /// Profile with sane defaults.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        display_name: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            display_name: display_name.into(),
            model: model.into(),
            ..Self::default()
        }
    }

    /// Sets the description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Sets tags.
    #[must_use]
    pub fn with_tags(mut self, tags: Vec<String>) -> Self {
        self.tags = tags;
        self
    }

    /// Sets projection verbosity.
    #[must_use]
    pub fn with_projection(mut self, projection: ProjectionVerbosity) -> Self {
        self.projection = projection;
        self
    }

    /// Sets the deadline.
    #[must_use]
    pub fn with_deadline_ms(mut self, deadline_ms: u64) -> Self {
        self.deadline_ms = deadline_ms;
        self
    }

    /// Sets the per-consult token cap.
    #[must_use]
    pub fn with_max_tokens(mut self, max_tokens: u64) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// Sets the per-consult USD cap.
    #[must_use]
    pub fn with_max_usd(mut self, max_usd: f64) -> Self {
        self.max_usd = max_usd;
        self
    }

    /// Enables/disables the profile.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// In-memory profile registry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartnerRegistry {
    profiles: Vec<PartnerProfile>,
}

impl PartnerRegistry {
    /// Empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a registry from profiles; later duplicate ids replace earlier
    /// entries.
    #[must_use]
    pub fn from_profiles(profiles: impl IntoIterator<Item = PartnerProfile>) -> Self {
        let mut registry = Self::new();
        for profile in profiles {
            registry.register(profile);
        }
        registry
    }

    /// Registers a profile. A duplicate id is replaced in place and the old
    /// profile is returned; otherwise `None`.
    pub fn register(&mut self, profile: PartnerProfile) -> Option<PartnerProfile> {
        if let Some(existing) = self
            .profiles
            .iter_mut()
            .find(|existing| existing.id == profile.id)
        {
            return Some(std::mem::replace(existing, profile));
        }
        self.profiles.push(profile);
        None
    }

    /// Removes a profile by id.
    pub fn remove(&mut self, id: &str) -> Option<PartnerProfile> {
        let index = self.profiles.iter().position(|profile| profile.id == id)?;
        Some(self.profiles.remove(index))
    }

    /// All profiles in registration order, including disabled ones.
    #[must_use]
    pub fn list(&self) -> &[PartnerProfile] {
        &self.profiles
    }

    /// Number of registered profiles (enabled and disabled).
    #[must_use]
    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    /// True when no profile is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Looks up a profile by id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&PartnerProfile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// Selects enabled partners by tags then description relevance.
    ///
    /// - A non-empty `tags` list keeps only profiles sharing at least one tag.
    /// - A non-empty `description` filters to profiles whose display name,
    ///   description or tags contain at least one query keyword (when tags are
    ///   empty) and ranks all survivors by keyword hits.
    /// - Results are sorted by score descending, then id ascending.
    #[must_use]
    pub fn select(&self, tags: &[String], description: &str) -> Vec<PartnerProfile> {
        let wanted_tags: Vec<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
        let query_keywords = keywords(description);

        let mut scored: Vec<(usize, &PartnerProfile)> = self
            .profiles
            .iter()
            .filter(|profile| profile.enabled)
            .filter_map(|profile| {
                let profile_tags: Vec<String> =
                    profile.tags.iter().map(|tag| tag.to_lowercase()).collect();
                let tag_hits = wanted_tags
                    .iter()
                    .filter(|wanted| profile_tags.iter().any(|tag| tag == *wanted))
                    .count();
                if !wanted_tags.is_empty() && tag_hits == 0 {
                    return None;
                }

                let haystack = format!(
                    "{} {} {}",
                    profile.display_name.to_lowercase(),
                    profile.description.to_lowercase(),
                    profile.tags.join(" ").to_lowercase()
                );
                let text_hits = query_keywords
                    .iter()
                    .filter(|keyword| haystack.contains(keyword.as_str()))
                    .count();
                if wanted_tags.is_empty() && !query_keywords.is_empty() && text_hits == 0 {
                    return None;
                }
                Some((tag_hits * 10 + text_hits, profile))
            })
            .collect();

        scored.sort_by(|(left_score, left), (right_score, right)| {
            right_score
                .cmp(left_score)
                .then_with(|| left.id.cmp(&right.id))
        });
        scored
            .into_iter()
            .map(|(_, profile)| profile.clone())
            .collect()
    }
}

fn keywords(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn profile(id: &str, tags: &[&str], description: &str) -> PartnerProfile {
        PartnerProfile::new(id, id, "model")
            .with_tags(tags.iter().map(|tag| (*tag).to_owned()).collect())
            .with_description(description)
    }

    #[test]
    fn duplicate_registration_replaces_in_place() {
        let mut registry = PartnerRegistry::new();
        assert!(registry
            .register(profile("a", &["review"], "first"))
            .is_none());
        let old = registry.register(profile("a", &["security"], "second"));
        assert_eq!(old.expect("replaced").description, "first");
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.get("a").expect("profile").description, "second");
    }

    #[test]
    fn select_filters_tags_and_ranks_by_hits() {
        let registry = PartnerRegistry::from_profiles([
            profile("a", &["review", "security"], "security review"),
            profile("b", &["review"], "plain review"),
            profile("c", &["ui"], "ui design"),
            profile("d", &["review"], "disabled review").with_enabled(false),
        ]);

        let selected = registry.select(&["review".to_owned()], "");
        let ids: Vec<&str> = selected.iter().map(|profile| profile.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"]);

        let by_description = registry.select(&[], "security");
        let ids: Vec<&str> = by_description
            .iter()
            .map(|profile| profile.id.as_str())
            .collect();
        assert_eq!(ids, vec!["a"]);

        let short_keyword = registry.select(&[], "ui");
        let ids: Vec<&str> = short_keyword
            .iter()
            .map(|profile| profile.id.as_str())
            .collect();
        assert_eq!(ids, vec!["c"]);

        let all = registry.select(&[], "");
        assert_eq!(all.len(), 3);
    }
}

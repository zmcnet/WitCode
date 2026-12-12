//! Unified diff generation for write outcomes.

use similar::TextDiff;

/// Builds a unified diff from normalised (LF) old/new text.
///
/// Returns an empty string when the content is unchanged.
pub(crate) fn unified_diff(relative_path: &str, old: &str, new: &str, existed: bool) -> String {
    if old == new {
        return String::new();
    }

    let diff = TextDiff::from_lines(old, new);
    let old_label = if existed {
        format!("a/{relative_path}")
    } else {
        "/dev/null".to_string()
    };
    let new_label = format!("b/{relative_path}");

    let mut unified = diff.unified_diff();
    unified.context_radius(3).header(&old_label, &new_label);
    unified.to_string()
}

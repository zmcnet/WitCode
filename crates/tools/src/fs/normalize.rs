//! Layered edit matching: exact → typography/whitespace normalisation →
//! line-tail whitespace normalisation.
//!
//! Normalisation never rewrites the file: it only builds a searchable view with
//! a mapping back to original byte ranges. The caller replaces the original
//! range with the requested `new_string` verbatim.

use similar::TextDiff;

/// Which matching layer produced a hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchLayer {
    /// Byte-for-byte match.
    Exact,
    /// Match after unifying smart quotes, dashes and whitespace runs.
    Typography,
    /// Match after trimming trailing spaces/tabs per line.
    LineTails,
}

impl MatchLayer {
    /// Stable lowercase name used in summaries and tests.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Typography => "typography",
            Self::LineTails => "line_tails",
        }
    }

    /// True when the match required normalisation (model should re-check).
    pub fn is_corrected(self) -> bool {
        !matches!(self, Self::Exact)
    }
}

/// A byte range in the original content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchSpan {
    /// Start byte offset (inclusive).
    pub start: usize,
    /// End byte offset (exclusive).
    pub end: usize,
}

/// Result of a layered search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchSet {
    /// Layer that produced the hits.
    pub layer: MatchLayer,
    /// Non-overlapping source spans in ascending order.
    pub spans: Vec<MatchSpan>,
}

/// Finds all occurrences of `needle` in `haystack`, trying each layer in order.
///
/// Returns `None` when no layer matches. An empty needle never matches.
pub fn find_matches(haystack: &str, needle: &str) -> Option<MatchSet> {
    if needle.is_empty() {
        return None;
    }

    let exact = find_exact_spans(haystack, needle);
    if !exact.is_empty() {
        return Some(MatchSet {
            layer: MatchLayer::Exact,
            spans: exact,
        });
    }

    let normalized_content = normalize_typography(haystack);
    let normalized_needle = normalize_typography(needle);
    let spans = normalized_content.matches(&normalized_needle.text);
    if !spans.is_empty() {
        return Some(MatchSet {
            layer: MatchLayer::Typography,
            spans,
        });
    }

    let line_content = normalize_line_tails(haystack);
    let line_needle = normalize_line_tails(needle);
    let spans = line_content.matches(&line_needle.text);
    if !spans.is_empty() {
        return Some(MatchSet {
            layer: MatchLayer::LineTails,
            spans,
        });
    }

    None
}

/// Non-overlapping exact occurrences of `needle`.
pub fn find_exact_spans(haystack: &str, needle: &str) -> Vec<MatchSpan> {
    if needle.is_empty() {
        return Vec::new();
    }
    haystack
        .match_indices(needle)
        .map(|(start, matched)| MatchSpan {
            start,
            end: start + matched.len(),
        })
        .collect()
}

/// Most similar line for a failed edit, used to build a helpful hint.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosestLine {
    /// 1-based line number in the current file.
    pub line_number: usize,
    /// Line content (trimmed for display by the caller).
    pub text: String,
    /// Similarity ratio in `0.0..=1.0`.
    pub ratio: f32,
}

/// Finds the line most similar to the first line of `needle`.
///
/// Returns `None` when even the best line is below a useful threshold.
pub fn closest_line(content: &str, needle: &str) -> Option<ClosestLine> {
    let target = needle.lines().next().unwrap_or(needle).trim();
    if target.is_empty() {
        return None;
    }

    let mut best: Option<ClosestLine> = None;
    for (index, line) in content.lines().enumerate() {
        let candidate = line.trim();
        if candidate.is_empty() {
            continue;
        }
        let ratio = TextDiff::from_chars(target, candidate).ratio();
        if best.as_ref().is_none_or(|current| ratio > current.ratio) {
            best = Some(ClosestLine {
                line_number: index + 1,
                text: candidate.to_owned(),
                ratio,
            });
        }
    }

    best.filter(|line| line.ratio >= 0.45)
}

/// Builds the normalized search view for layer 2.
fn normalize_typography(text: &str) -> NormalizedDoc {
    let mut doc = NormalizedDoc::default();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut index = 0;
    while index < chars.len() {
        let (start, ch) = chars[index];
        if ch.is_whitespace() {
            let mut end = start + ch.len_utf8();
            index += 1;
            while index < chars.len() && chars[index].1.is_whitespace() {
                end = chars[index].0 + chars[index].1.len_utf8();
                index += 1;
            }
            doc.push(' ', start, end);
        } else {
            doc.push(typographic(ch), start, start + ch.len_utf8());
            index += 1;
        }
    }
    doc
}

/// Builds the normalized search view for layer 3: typography plus stripping
/// spaces/tabs immediately before a newline or EOF.
fn normalize_line_tails(text: &str) -> NormalizedDoc {
    let mut doc = NormalizedDoc::default();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut index = 0;
    while index < chars.len() {
        let (start, ch) = chars[index];
        match ch {
            ' ' | '\t' => {
                let mut end = start + ch.len_utf8();
                index += 1;
                while index < chars.len() && matches!(chars[index].1, ' ' | '\t') {
                    end = chars[index].0 + chars[index].1.len_utf8();
                    index += 1;
                }
                let at_line_end = index >= chars.len() || matches!(chars[index].1, '\n' | '\r');
                if !at_line_end {
                    doc.push(' ', start, end);
                }
            }
            '\r' => {
                if index + 1 < chars.len() && chars[index + 1].1 == '\n' {
                    let end = chars[index + 1].0 + 1;
                    doc.push('\n', start, end);
                    index += 2;
                } else {
                    doc.push('\n', start, start + 1);
                    index += 1;
                }
            }
            '\n' => {
                doc.push('\n', start, start + 1);
                index += 1;
            }
            other => {
                doc.push(typographic(other), start, start + other.len_utf8());
                index += 1;
            }
        }
    }
    doc
}

/// Maps smart quotes / dashes / exotic spaces to ASCII equivalents.
fn typographic(ch: char) -> char {
    match ch {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2039}' | '\u{203A}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{00AB}' | '\u{00BB}' => '"',
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
        | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => ' ',
        other => other,
    }
}

#[derive(Debug, Default)]
struct NormalizedDoc {
    text: String,
    /// For each normalized char, the source byte range it came from.
    map: Vec<(usize, usize)>,
}

impl NormalizedDoc {
    fn push(&mut self, ch: char, start: usize, end: usize) {
        self.text.push(ch);
        self.map.push((start, end));
    }

    fn matches(&self, needle: &str) -> Vec<MatchSpan> {
        if needle.is_empty() {
            return Vec::new();
        }
        let needle_chars = needle.chars().count();
        let mut spans = Vec::new();
        for (byte_pos, _) in self.text.match_indices(needle) {
            let start_char = self.text[..byte_pos].chars().count();
            let end_char = start_char + needle_chars;
            if end_char == 0 || end_char > self.map.len() {
                continue;
            }
            spans.push(MatchSpan {
                start: self.map[start_char].0,
                end: self.map[end_char - 1].1,
            });
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_layer_wins() {
        let set = find_matches("alpha\nbeta\n", "beta").unwrap();
        assert_eq!(set.layer, MatchLayer::Exact);
        assert_eq!(set.spans.len(), 1);
        assert_eq!(
            &"alpha\nbeta\n"[set.spans[0].start..set.spans[0].end],
            "beta"
        );
    }

    #[test]
    fn smart_quotes_are_normalized() {
        let content = "He said \u{201C}hello\u{201D}.";
        let set = find_matches(content, "He said \"hello\".").unwrap();
        assert_eq!(set.layer, MatchLayer::Typography);
        assert_eq!(set.spans.len(), 1);
        assert_eq!(set.spans[0].start, 0);
        assert_eq!(set.spans[0].end, content.len());
    }

    #[test]
    fn dashes_are_normalized() {
        let set = find_matches("a \u{2014} b", "a - b").unwrap();
        assert_eq!(set.layer, MatchLayer::Typography);
    }

    #[test]
    fn trailing_whitespace_is_matched() {
        let content = "line one   \nline two\n";
        let set = find_matches(content, "line one\nline two\n").unwrap();
        assert!(set.layer.is_corrected());
        assert_eq!(set.spans.len(), 1);
        assert_eq!(set.spans[0].start, 0);
        assert_eq!(set.spans[0].end, content.len());
    }

    #[test]
    fn exact_ambiguity_is_reported_as_multiple_spans() {
        let set = find_matches("alpha\nbeta\nalpha\n", "alpha").unwrap();
        assert_eq!(set.layer, MatchLayer::Exact);
        assert_eq!(set.spans.len(), 2);
    }

    #[test]
    fn missing_edit_finds_closest_line() {
        let closest = closest_line(
            "fn load() {\n    let total = compute_total(cfg);\n}\n",
            "    let total = compute_totals(cfg);",
        )
        .unwrap();
        assert_eq!(closest.line_number, 2);
        assert!(closest.text.contains("compute_total"));
    }

    #[test]
    fn empty_needle_never_matches() {
        assert!(find_matches("abc", "").is_none());
    }
}

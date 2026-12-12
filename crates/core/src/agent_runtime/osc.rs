//! Custom OSC 1337 `witcode` state signals (decision 0020 §4).
//!
//! External agents can report their state over the PTY without a hook
//! integration:
//!
//! ```text
//! ESC ] 1337 ; witcode ; <status> ; <rule_id> BEL
//! ESC ] 1337 ; witcode ; <status> ; <rule_id> ESC \
//! ```
//!
//! Parser guarantees:
//!
//! - `status` is the frozen [`RuntimeStatus`] token set; anything else makes
//!   the sequence invalid and is ignored (no signal);
//! - `rule_id` is optional (empty field) and must be a valid rule token;
//! - both `BEL` and `ST` (`ESC \`) terminate a sequence;
//! - an unterminated sequence is ignored and never consumed past its end;
//! - the last valid sequence on a line wins, matching "newest report wins";
//! - [`strip_osc_sequences`] removes every recognized `witcode` envelope
//!   (valid or not) so control bytes never reach the transcript.

use super::state::{is_valid_rule_id, RuntimeStatus, StateSignal, StateSource};

/// OSC introducer (`ESC ]`).
pub const OSC_INTRODUCER: &str = "\x1b]";
/// Numeric OSC command used by this project.
pub const WITCODE_OSC_CODE: &str = "1337";
/// Full prefix of a witcode state report.
pub const WITCODE_OSC_PREFIX: &str = "\x1b]1337;witcode;";
/// `BEL` terminator.
pub const OSC_BEL: char = '\x07';
/// `ST` (`ESC \`) terminator.
pub const OSC_ST: &str = "\x1b\\";

/// Parses the last valid witcode OSC signal in `text`.
///
/// Returns `None` when the text contains no valid sequence. Invalid status
/// tokens, invalid rule ids and unterminated sequences are ignored.
pub fn parse_osc_signal(text: &str, observed_at_ms: u64) -> Option<StateSignal> {
    let mut cursor = 0;
    let mut found: Option<StateSignal> = None;

    while let Some(relative) = text[cursor..].find(WITCODE_OSC_PREFIX) {
        let start = cursor + relative;
        let body_start = start + WITCODE_OSC_PREFIX.len();
        let Some((body_end, terminator_len)) = find_terminator(&text[body_start..]) else {
            // Unterminated/corrupt sequence: nothing more can be parsed.
            break;
        };
        let body = &text[body_start..body_start + body_end];
        if let Some(signal) = parse_body(body, observed_at_ms) {
            found = Some(signal);
        }
        cursor = body_start + body_end + terminator_len;
    }

    found
}

/// Removes every recognized `witcode` OSC envelope from `text`.
///
/// Envelopes with invalid bodies are removed too: they are still control
/// bytes produced by the runtime protocol, never transcript content. An
/// unterminated envelope is left untouched so a split read cannot silently
/// swallow real output.
pub fn strip_osc_sequences(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;

    while let Some(relative) = text[cursor..].find(WITCODE_OSC_PREFIX) {
        let start = cursor + relative;
        output.push_str(&text[cursor..start]);
        let body_start = start + WITCODE_OSC_PREFIX.len();
        match find_terminator(&text[body_start..]) {
            Some((body_end, terminator_len)) => {
                cursor = body_start + body_end + terminator_len;
            }
            None => {
                output.push_str(&text[start..]);
                return output;
            }
        }
    }
    output.push_str(&text[cursor..]);
    output
}

/// Parses `status[;rule_id]` (the part after `1337;witcode;`).
fn parse_body(body: &str, observed_at_ms: u64) -> Option<StateSignal> {
    let (status_text, rule_text) = body.split_once(';').unwrap_or((body, ""));
    let status = RuntimeStatus::from_token(status_text.trim())?;
    let rule_id = match rule_text.trim() {
        "" => None,
        value if is_valid_rule_id(value) => Some(value.to_owned()),
        _ => return None,
    };
    Some(StateSignal {
        source: StateSource::Osc,
        status,
        rule_id,
        evidence: Some("osc 1337".to_owned()),
        observed_at_ms,
    })
}

/// Finds the earliest `BEL` or `ST` terminator at or after `body`'s start.
///
/// Returns `(body_end, terminator_len)` relative to `body`.
fn find_terminator(body: &str) -> Option<(usize, usize)> {
    let bel = body.find(OSC_BEL);
    let st = body.find(OSC_ST);
    match (bel, st) {
        (Some(bel), Some(st)) if bel <= st => Some((bel, OSC_BEL.len_utf8())),
        (Some(_), Some(st)) => Some((st, OSC_ST.len())),
        (Some(bel), None) => Some((bel, OSC_BEL.len_utf8())),
        (None, Some(st)) => Some((st, OSC_ST.len())),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn report(status: &str, rule: &str) -> String {
        format!("{WITCODE_OSC_PREFIX}{status};{rule}\x07")
    }

    #[test]
    fn parses_bel_terminated_signal() {
        let signal = parse_osc_signal(&report("working", "osc-working"), 42).expect("signal");
        assert_eq!(signal.source, StateSource::Osc);
        assert_eq!(signal.status, RuntimeStatus::Working);
        assert_eq!(signal.rule_id.as_deref(), Some("osc-working"));
        assert_eq!(signal.observed_at_ms, 42);
    }

    #[test]
    fn parses_st_terminated_signal_and_optional_rule() {
        let text = format!("{WITCODE_OSC_PREFIX}idle\x1b\\");
        let signal = parse_osc_signal(&text, 1).expect("signal");
        assert_eq!(signal.status, RuntimeStatus::Idle);
        assert!(signal.rule_id.is_none());
    }

    #[test]
    fn ignores_invalid_status_rule_and_foreign_osc() {
        assert!(parse_osc_signal(&report("sleeping", "x"), 1).is_none());
        assert!(parse_osc_signal(&report("idle", "bad rule"), 1).is_none());
        assert!(parse_osc_signal("\x1b]0;window-title\x07", 1).is_none());
        assert!(parse_osc_signal("plain output", 1).is_none());
    }

    #[test]
    fn ignores_unterminated_sequence() {
        assert!(parse_osc_signal(&format!("{WITCODE_OSC_PREFIX}working;x"), 1).is_none());
    }

    #[test]
    fn last_valid_sequence_wins() {
        let text = format!(
            "{}text{}",
            report("working", "first"),
            report("blocked", "second")
        );
        let signal = parse_osc_signal(&text, 1).expect("signal");
        assert_eq!(signal.status, RuntimeStatus::Blocked);
        assert_eq!(signal.rule_id.as_deref(), Some("second"));
    }

    #[test]
    fn strip_removes_envelopes_and_keeps_text() {
        let invalid = format!("{WITCODE_OSC_PREFIX}invalid;bad rule\x07");
        let text = format!(
            "before {} middle {invalid} after",
            report("working", "osc-working")
        );
        assert_eq!(strip_osc_sequences(&text), "before  middle  after");
        assert_eq!(strip_osc_sequences("\x1b]0;title\x07"), "\x1b]0;title\x07");
    }

    #[test]
    fn strip_leaves_unterminated_sequence_untouched() {
        let text = format!("prefix {WITCODE_OSC_PREFIX}working");
        assert_eq!(strip_osc_sequences(&text), text);
    }
}

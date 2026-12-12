//! P18-B: custom OSC 1337 `witcode` signals (decision 0020 §4).
//!
//! Only public core APIs are used; no process is spawned.

use witcode_core::agent_runtime::{
    arbitrate, parse_osc_signal, strip_osc_sequences, RuntimeStatus, StateSignal, StateSource,
    WITCODE_OSC_PREFIX,
};

fn report(status: &str, rule_id: &str) -> String {
    format!("{WITCODE_OSC_PREFIX}{status};{rule_id}\x07")
}

#[test]
fn osc_bel_sequence_parses_into_an_osc_signal() {
    let signal = parse_osc_signal(&report("working", "osc-working"), 7).expect("valid signal");
    assert_eq!(signal.source, StateSource::Osc);
    assert_eq!(signal.status, RuntimeStatus::Working);
    assert_eq!(signal.rule_id.as_deref(), Some("osc-working"));
    assert_eq!(signal.observed_at_ms, 7);
}

#[test]
fn osc_st_sequence_terminates_with_esc_backslash() {
    let text = format!("{WITCODE_OSC_PREFIX}blocked;approval\x1b\\");
    let signal = parse_osc_signal(&text, 1).expect("valid signal");
    assert_eq!(signal.status, RuntimeStatus::Blocked);
    assert_eq!(signal.rule_id.as_deref(), Some("approval"));
}

#[test]
fn osc_rule_id_may_be_empty() {
    for text in [
        format!("{WITCODE_OSC_PREFIX}idle;\x07"),
        format!("{WITCODE_OSC_PREFIX}idle\x07"),
    ] {
        let signal = parse_osc_signal(&text, 1).expect("valid signal");
        assert_eq!(signal.status, RuntimeStatus::Idle);
        assert!(signal.rule_id.is_none());
    }
}

#[test]
fn osc_invalid_sequences_are_ignored() {
    let invalid = [
        report("sleeping", "rule"),
        report("WORKING", "rule"),
        report("idle", "bad rule"),
        format!("{WITCODE_OSC_PREFIX}idle;rule"), // unterminated
        "\x1b]0;window title\x07".to_owned(),
        "plain transcript line".to_owned(),
    ];
    for text in invalid {
        assert!(parse_osc_signal(&text, 1).is_none(), "must ignore {text:?}");
    }
}

#[test]
fn osc_control_envelopes_are_stripped_from_transcript_text() {
    let text = format!(
        "before {} middle {WITCODE_OSC_PREFIX}not-a-status;rule\x07 after",
        report("working", "osc-working")
    );
    assert_eq!(strip_osc_sequences(&text), "before  middle  after");

    // Foreign OSC sequences are not ours to remove.
    assert_eq!(strip_osc_sequences("\x1b]0;title\x07"), "\x1b]0;title\x07");
}

#[test]
fn osc_outranks_screen_even_when_the_screen_signal_is_newer() {
    let signals = [
        StateSignal::new(StateSource::Screen, RuntimeStatus::Working, 9_999)
            .with_rule_id("working"),
        StateSignal::new(StateSource::Osc, RuntimeStatus::Idle, 1).with_rule_id("osc-idle"),
    ];
    let decision = arbitrate(&signals, true, false);
    assert_eq!(decision.status, RuntimeStatus::Idle);
    assert_eq!(decision.source, StateSource::Osc);
    assert_eq!(decision.rule_id.as_deref(), Some("osc-idle"));

    let signals = [
        StateSignal::new(StateSource::Hook, RuntimeStatus::Blocked, 2).with_rule_id("hook-blocked"),
        StateSignal::new(StateSource::Osc, RuntimeStatus::Working, 1).with_rule_id("osc-working"),
    ];
    let decision = arbitrate(&signals, true, false);
    // Same priority: newest wins.
    assert_eq!(decision.status, RuntimeStatus::Blocked);
    assert_eq!(decision.source, StateSource::Hook);
}

#[test]
fn osc_never_authorizes_auto_send() {
    let signal = parse_osc_signal(&report("idle", "osc-idle"), 1).expect("signal");
    let decision = arbitrate(&[signal], true, false);
    assert!(!decision.permits_auto_send());
    assert_eq!(decision.status, RuntimeStatus::Idle);
}

//! Read-only projection of a session log into "what is still open" sets.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::events::Event;

/// A `step/started` without a matching `step/completed`/`step/interrupted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenStep {
    pub turn_id: Option<String>,
    pub step_id: String,
}

/// A `tool/intent`/`tool/call` without a matching `tool/result`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenTool {
    pub turn_id: Option<String>,
    pub step_id: Option<String>,
    pub call_id: String,
}

/// Open work and recovery markers found in an ordered event slice.
#[derive(Debug, Clone, Default)]
pub(super) struct LogScan {
    pub open_steps: BTreeMap<String, OpenStep>,
    pub open_tools: BTreeMap<String, OpenTool>,
    pub open_turns: BTreeSet<String>,
    pub pending_approvals: BTreeSet<String>,
    pub resumed_epochs: BTreeSet<u64>,
}

/// Replays the recovery-relevant subset of session events.
///
/// A `message/tool` observation also closes a call: it is the model-visible
/// result of the same call, so recovery must not synthesise a second error
/// result for it.
pub(super) fn scan_events(events: &[Event]) -> LogScan {
    let mut scan = LogScan::default();

    for event in events {
        match event.kind.as_str() {
            "session/resumed" => {
                if let Some(epoch) = event.payload.get("epoch").and_then(Value::as_u64) {
                    scan.resumed_epochs.insert(epoch);
                }
            }
            "turn/started" => {
                if let Some(turn_id) = &event.turn_id {
                    scan.open_turns.insert(turn_id.clone());
                }
            }
            "turn/completed" | "turn/aborted" => {
                if let Some(turn_id) = &event.turn_id {
                    scan.open_turns.remove(turn_id);
                }
            }
            "step/started" => {
                if let Some(step_id) = &event.step_id {
                    scan.open_steps.insert(
                        step_id.clone(),
                        OpenStep {
                            turn_id: event.turn_id.clone(),
                            step_id: step_id.clone(),
                        },
                    );
                }
            }
            "step/completed" | "step/interrupted" => {
                if let Some(step_id) = &event.step_id {
                    scan.open_steps.remove(step_id);
                }
            }
            "tool/intent" | "tool/call" => {
                if let Some(call_id) = payload_str(event, "call_id") {
                    let entry = scan
                        .open_tools
                        .entry(call_id.to_owned())
                        .or_insert_with(|| OpenTool {
                            turn_id: event.turn_id.clone(),
                            step_id: event.step_id.clone(),
                            call_id: call_id.to_owned(),
                        });
                    if entry.turn_id.is_none() {
                        entry.turn_id = event.turn_id.clone();
                    }
                    if entry.step_id.is_none() {
                        entry.step_id = event.step_id.clone();
                    }
                }
            }
            "tool/result" | "message/tool" => {
                if let Some(call_id) = payload_str(event, "call_id") {
                    scan.open_tools.remove(call_id);
                }
            }
            "approval/asked" => {
                if let Some(correlation_id) = payload_str(event, "correlation_id") {
                    scan.pending_approvals.insert(correlation_id.to_owned());
                }
            }
            "approval/decided" => {
                if let Some(correlation_id) = payload_str(event, "correlation_id") {
                    scan.pending_approvals.remove(correlation_id);
                }
            }
            _ => {}
        }
    }

    scan
}

fn payload_str<'a>(event: &'a Event, key: &str) -> Option<&'a str> {
    event.payload.get(key).and_then(Value::as_str)
}

//! P4-D static ACL assertions.
//!
//! The desktop shell has three places that must agree for a command to be
//! callable from the UI:
//!
//! 1. `src-tauri/build.rs` — `AppManifest::new().commands(&[...])` (build-time
//!    command permission generation),
//! 2. `src-tauri/src/lib.rs` — `tauri::generate_handler![...]` (runtime
//!    dispatch table),
//! 3. `src-tauri/capabilities/default.json` — `permissions[]` (Tauri ACL).
//!
//! A command registered in one place but missing from another is either
//! unreachable (missing handler), rejected by ACL (missing permission), or an
//! unnecessary grant (allow without command). All three are failures here.
//!
//! This test intentionally uses plain string scanning instead of `syn` to
//! avoid adding dependencies; the files follow a narrow, documented shape.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Commands that must exist for P4 (decision 0004 §4).
const REQUIRED_COMMANDS: &[&str] = &[
    "app_info",
    "projection_open",
    "projection_snapshot",
    "projection_subscribe",
    "submit_intent",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn read_repo_file(relative: &str) -> String {
    let path = repo_root().join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

/// Returns the substring between `open_marker` and the first `close` after it.
fn section<'a>(text: &'a str, open_marker: &str, close: char) -> &'a str {
    let start = text
        .find(open_marker)
        .unwrap_or_else(|| panic!("marker {open_marker:?} not found"))
        + open_marker.len();
    let rest = &text[start..];
    let end = rest
        .find(close)
        .unwrap_or_else(|| panic!("closing {close:?} after {open_marker:?} not found"));
    &rest[..end]
}

/// Extracts bare string literals from a Rust source fragment.
fn string_literals(fragment: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = fragment.char_indices();
    while let Some((index, ch)) = chars.next() {
        if ch != '"' {
            continue;
        }
        let start = index + ch.len_utf8();
        let mut end = None;
        for (next_index, next) in chars.by_ref() {
            if next == '"' {
                end = Some(next_index);
                break;
            }
        }
        let end = end.unwrap_or_else(|| panic!("unterminated string literal in {fragment:?}"));
        out.push(fragment[start..end].to_owned());
    }
    out
}

/// Extracts `tauri::generate_handler![...]` command identifiers.
///
/// Entries may be plain paths (`app_info`) or qualified paths
/// (`commands::app_info`); only the final segment is the command name.
fn handler_commands(source: &str) -> BTreeSet<String> {
    let body = section(source, "generate_handler![", ']');
    body.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .rsplit("::")
                .next()
                .expect("rsplit always yields one item")
                .trim()
                .to_owned()
        })
        .collect()
}

/// Extracts command names declared with `#[tauri::command]`.
fn annotated_commands(source: &str) -> BTreeSet<String> {
    let marker = "#[tauri::command]";
    let mut out = BTreeSet::new();
    let mut cursor = 0usize;
    while let Some(offset) = source[cursor..].find(marker) {
        let after = cursor + offset + marker.len();
        let rest = &source[after..];
        // Skip whitespace and attributes, then take the first `fn` name.
        if let Some(fn_offset) = rest.find("fn ") {
            let name_start = fn_offset + "fn ".len();
            let name: String = rest[name_start..]
                .chars()
                .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                .collect();
            if !name.is_empty() {
                out.insert(name);
            }
        }
        cursor = after;
    }
    out
}

/// Reads capability permission identifiers from `default.json`.
fn capability_permissions() -> BTreeSet<String> {
    let raw = read_repo_file("src-tauri/capabilities/default.json");
    let parsed: Value = serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("default.json is not valid JSON: {err}"));
    let permissions = parsed
        .get("permissions")
        .and_then(Value::as_array)
        .expect("capabilities/default.json must contain a permissions array");
    permissions
        .iter()
        .map(|entry| match entry {
            Value::String(value) => value.clone(),
            Value::Object(map) => map
                .get("identifier")
                .and_then(Value::as_str)
                .expect("permission object must contain an identifier")
                .to_owned(),
            other => panic!("unexpected permission entry: {other}"),
        })
        .collect()
}

/// Maps a command name to its Tauri ACL permission identifier.
fn allow_permission(command: &str) -> String {
    format!("allow-{}", command.replace('_', "-"))
}

#[test]
fn manifest_handler_and_capability_agree() {
    let build_rs = read_repo_file("src-tauri/build.rs");
    let lib_rs = read_repo_file("src-tauri/src/lib.rs");

    let manifest: BTreeSet<String> = string_literals(section(&build_rs, "commands(&[", ']'))
        .into_iter()
        .collect();
    let handler = handler_commands(&lib_rs);
    let annotated = annotated_commands(&lib_rs);
    let permissions = capability_permissions();

    assert_eq!(
        manifest,
        handler,
        "AppManifest::commands and generate_handler! disagree: \
         manifest-only={:?}, handler-only={:?}",
        manifest.difference(&handler).collect::<Vec<_>>(),
        handler.difference(&manifest).collect::<Vec<_>>()
    );

    assert_eq!(
        annotated,
        handler,
        "#[tauri::command] functions and generate_handler! disagree: \
         annotated-only={:?}, handler-only={:?}",
        annotated.difference(&handler).collect::<Vec<_>>(),
        handler.difference(&annotated).collect::<Vec<_>>()
    );

    let required: BTreeSet<String> = REQUIRED_COMMANDS.iter().map(|c| (*c).to_owned()).collect();
    assert!(
        required.is_subset(&manifest),
        "P4 commands missing from AppManifest::commands: {:?}",
        required.difference(&manifest).collect::<Vec<_>>()
    );

    // Exactly `core:default` plus one `allow-*` permission per command.
    let non_core: BTreeSet<&String> = permissions
        .iter()
        .filter(|permission| permission.as_str() != "core:default")
        .collect();

    for command in &manifest {
        let expected = allow_permission(command);
        assert!(
            permissions.contains(&expected),
            "capability default.json is missing {expected:?} for command {command:?}"
        );
    }

    for permission in &non_core {
        let command = permission
            .strip_prefix("allow-")
            .map(|name| name.replace('-', "_"));
        match command {
            Some(command) if manifest.contains(&command) => {}
            Some(command) => panic!(
                "capability default.json grants {permission:?} but {command:?} is not a \
                 registered command"
            ),
            None => panic!(
                "capability default.json contains unexpected permission {permission:?}; \
                 only core:default and allow-<command> entries are permitted"
            ),
        }
    }

    // No duplicate registrations (a BTreeSet hides them, so check the raw list).
    let raw_manifest = string_literals(section(&build_rs, "commands(&[", ']'));
    assert_eq!(
        raw_manifest.len(),
        manifest.len(),
        "AppManifest::commands contains duplicate entries: {raw_manifest:?}"
    );
}

#[test]
fn required_commands_and_permissions_are_present() {
    let permissions = capability_permissions();
    for command in REQUIRED_COMMANDS {
        assert!(
            permissions.contains(&allow_permission(command)),
            "missing capability permission {:?}",
            allow_permission(command)
        );
    }
    assert!(
        permissions.contains("core:default"),
        "capability default.json must keep core:default"
    );
}

#[test]
fn capability_does_not_grant_wildcard_command_access() {
    let permissions = capability_permissions();
    for permission in &permissions {
        assert!(
            !permission.contains('*'),
            "wildcard permission {permission:?} is not allowed; grant commands explicitly"
        );
        assert!(
            permission != "core:all" && permission != "core:allow-all",
            "blanket permission {permission:?} is not allowed"
        );
    }
}

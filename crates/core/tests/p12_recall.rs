//! P12-C: artifact store and recall tests.
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §6 and §8;
//! `data/SPEC-v2.md` §10.3.
//!
//! The store is content-addressed: identical bytes deduplicate, byte ranges and
//! 1-based line ranges are exact, malformed references and out-of-range reads
//! are explicit errors, and `exact` tool output is recallable byte-for-byte.

use tempfile::TempDir;
use witcode_core::context::output_safety::{
    prepare_tool_output_with_limits, OutputSafetyLimits, OutputSafetyMode, ToolKind,
    ToolOutputContent,
};
use witcode_core::context::{ContextError, ToolResultStatus};
use witcode_core::recall::{parse_ref, sha256_hex, ArtifactRef, ArtifactStore, LineRange};

const SESSION: &str = "0199c0f0-0000-7000-8000-00000000e12b";
const OTHER_SESSION: &str = "0199c0f0-0000-7000-8000-00000000e12c";

fn store() -> (TempDir, ArtifactStore) {
    let temp = tempfile::tempdir().expect("tempdir");
    let store = ArtifactStore::new(temp.path());
    (temp, store)
}

fn put(store: &ArtifactStore, content: &[u8]) -> ArtifactRef {
    store
        .put(SESSION, content, "text/plain; charset=utf-8")
        .expect("put artifact")
}

// ---------------------------------------------------------------------------
// content addressing and dedupe
// ---------------------------------------------------------------------------

#[test]
fn id_is_lowercase_sha256_and_identical_content_deduplicates() {
    let (_temp, store) = store();
    let content = b"alpha\nbeta\ngamma\n";
    let first = put(&store, content);
    let second = put(&store, content);

    assert_eq!(first, second, "identical content must dedupe");
    assert_eq!(first.id, sha256_hex(content));
    assert_eq!(first.id.len(), 64);
    assert!(
        first
            .id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
        "id must be lowercase hex: {}",
        first.id
    );
    assert_eq!(first.session, SESSION);
    assert!(first.line_range.is_none());
    assert_eq!(first.uri(), format!("artifact://{SESSION}/{}", first.id));
    assert_eq!(store.len(&first).unwrap(), content.len());
}

#[test]
fn different_content_gets_a_different_id() {
    let (_temp, store) = store();
    let first = put(&store, b"one");
    let second = put(&store, b"two");
    assert_ne!(first.id, second.id);
    assert_ne!(first, second);
}

#[test]
fn same_content_in_two_sessions_is_stored_per_session() {
    let (_temp, store) = store();
    let content = b"shared bytes\n";
    let first = store.put(SESSION, content, "text/plain").unwrap();
    let second = store.put(OTHER_SESSION, content, "text/plain").unwrap();

    assert_eq!(first.id, second.id, "content addressing is global");
    assert_ne!(first, second, "references are scoped to a session");
    assert_eq!(store.get_all(&first).unwrap(), content);
    assert_eq!(store.get_all(&second).unwrap(), content);
    assert_ne!(
        store.session_dir(SESSION).unwrap(),
        store.session_dir(OTHER_SESSION).unwrap()
    );
}

#[test]
fn media_type_is_recorded_and_first_write_wins() {
    let (_temp, store) = store();
    let content = b"{}";
    let reference = store.put(SESSION, content, "application/json").unwrap();
    assert_eq!(
        store.media_type(&reference).unwrap().as_deref(),
        Some("application/json")
    );

    // Dedupe does not rewrite metadata for existing content.
    let again = store.put(SESSION, content, "text/plain").unwrap();
    assert_eq!(reference, again);
    assert_eq!(
        store.media_type(&again).unwrap().as_deref(),
        Some("application/json")
    );
}

#[test]
fn media_type_rejects_empty_values_and_missing_metadata_is_none() {
    let (_temp, store) = store();
    assert!(store.put(SESSION, b"x", "").is_err());
    assert!(store.put(SESSION, b"x", "   ").is_err());

    let reference = put(&store, b"no metadata");
    let meta_path = store
        .session_dir(SESSION)
        .unwrap()
        .join(format!("{}.meta.json", reference.id));
    std::fs::remove_file(meta_path).unwrap();
    assert_eq!(store.media_type(&reference).unwrap(), None);
    // Content is still readable without metadata.
    assert_eq!(store.get_all(&reference).unwrap(), b"no metadata");
}

// ---------------------------------------------------------------------------
// byte ranges
// ---------------------------------------------------------------------------

#[test]
fn byte_ranges_are_exact_and_binary_safe() {
    let (_temp, store) = store();
    let content: Vec<u8> = (0_u16..=255).map(|value| value as u8).collect();
    let reference = store
        .put(SESSION, &content, "application/octet-stream")
        .unwrap();

    assert_eq!(store.get_range(&reference, 0, 0).unwrap(), b"");
    assert_eq!(store.get_range(&reference, 0, 4).unwrap(), &[0, 1, 2, 3]);
    assert_eq!(
        store.get_range(&reference, 100, 10).unwrap(),
        &content[100..110]
    );
    assert_eq!(
        store.get_range(&reference, content.len() - 3, 3).unwrap(),
        &content[content.len() - 3..]
    );
    assert_eq!(store.get_all(&reference).unwrap(), content);
    assert_eq!(store.len(&reference).unwrap(), content.len());
}

#[test]
fn byte_range_at_end_and_out_of_bounds_are_explicit() {
    let (_temp, store) = store();
    let content = b"0123456789";
    let reference = put(&store, content);

    // A zero-length read exactly at EOF is valid.
    assert_eq!(store.get_range(&reference, content.len(), 0).unwrap(), b"");

    for (start, len) in [
        (content.len(), 1),
        (content.len() + 1, 0),
        (0, content.len() + 1),
        (5, content.len()),
    ] {
        let error = store
            .get_range(&reference, start, len)
            .expect_err("must reject out-of-range read");
        assert!(
            matches!(error, ContextError::RangeOutOfBounds { .. }),
            "start={start} len={len}: {error:?}"
        );
    }

    let overflow = store
        .get_range(&reference, usize::MAX, 1)
        .expect_err("must reject overflowing range");
    assert!(matches!(overflow, ContextError::RangeOutOfBounds { .. }));
}

#[test]
fn zero_length_artifact_roundtrips() {
    let (_temp, store) = store();
    let reference = put(&store, b"");
    assert_eq!(store.len(&reference).unwrap(), 0);
    assert_eq!(store.get_all(&reference).unwrap(), b"");
    assert_eq!(store.get_range(&reference, 0, 0).unwrap(), b"");
    assert!(matches!(
        store.get_range(&reference, 0, 1),
        Err(ContextError::RangeOutOfBounds { .. })
    ));
}

// ---------------------------------------------------------------------------
// line ranges
// ---------------------------------------------------------------------------

#[test]
fn line_ranges_are_one_based_inclusive_and_preserve_line_endings() {
    let (_temp, store) = store();
    let content = b"one\r\ntwo\nthree";
    let reference = put(&store, content);

    assert_eq!(store.get_lines(&reference, 1, 1).unwrap(), b"one\r\n");
    assert_eq!(store.get_lines(&reference, 2, 2).unwrap(), b"two\n");
    assert_eq!(store.get_lines(&reference, 3, 3).unwrap(), b"three");
    assert_eq!(
        store.get_lines(&reference, 1, 3).unwrap(),
        b"one\r\ntwo\nthree"
    );
    assert_eq!(store.get_lines(&reference, 2, 3).unwrap(), b"two\nthree");
}

#[test]
fn trailing_newline_does_not_create_an_extra_line() {
    let (_temp, store) = store();
    let reference = put(&store, b"a\nb\n");
    assert_eq!(store.get_lines(&reference, 1, 1).unwrap(), b"a\n");
    assert_eq!(store.get_lines(&reference, 2, 2).unwrap(), b"b\n");
    assert!(matches!(
        store.get_lines(&reference, 3, 3),
        Err(ContextError::RangeOutOfBounds { .. })
    ));
}

#[test]
fn invalid_and_out_of_range_line_reads_error() {
    let (_temp, store) = store();
    let reference = put(&store, b"alpha\nbeta\ngamma\n");

    for (start, end) in [(0, 1), (2, 1), (1, 4), (4, 4), (0, 0)] {
        let result = store.get_lines(&reference, start, end);
        assert!(
            matches!(
                result,
                Err(ContextError::InvalidLineRange { .. })
                    | Err(ContextError::RangeOutOfBounds { .. })
            ),
            "start={start} end={end}: {result:?}"
        );
    }
}

#[test]
fn recall_uses_the_pointer_range_and_full_refs_read_everything() {
    let (_temp, store) = store();
    let content = b"l1\nl2\nl3\nl4\n";
    let reference = put(&store, content);
    let ranged = reference.with_line_range(2, 3).unwrap();

    assert_eq!(
        ranged.uri(),
        format!("artifact://{SESSION}/{}#L2-L3", reference.id)
    );
    assert_eq!(store.recall(&ranged).unwrap(), b"l2\nl3\n");
    assert_eq!(store.recall(&reference).unwrap(), content);

    // A line range changes only `recall`/`get_lines`; byte offsets still refer
    // to the full artifact.
    assert_eq!(store.get_range(&ranged, 0, 2).unwrap(), b"l1");
    assert_eq!(store.len(&ranged).unwrap(), content.len());

    assert!(reference.with_line_range(0, 1).is_err());
    assert!(reference.with_line_range(3, 2).is_err());
    assert_eq!(reference.full().line_range, None);
}

// ---------------------------------------------------------------------------
// reference parsing
// ---------------------------------------------------------------------------

#[test]
fn parse_ref_roundtrips_canonical_uris() {
    let id = "a1".repeat(32);
    let full = parse_ref(&format!("artifact://{SESSION}/{id}")).expect("full");
    assert_eq!(full, ArtifactRef::new(SESSION, id.clone()));
    assert!(full.line_range.is_none());
    assert_eq!(full.uri(), format!("artifact://{SESSION}/{id}"));

    let ranged = parse_ref(&format!("artifact://{SESSION}/{id}#L7-L9")).expect("ranged");
    assert_eq!(ranged.line_range, Some(LineRange::new(7, 9).unwrap()));
    assert_eq!(ranged.uri(), format!("artifact://{SESSION}/{id}#L7-L9"));

    // Lowercase `l` is accepted and canonicalised.
    let lower = parse_ref(&format!("artifact://{SESSION}/{id}#l1-l2")).expect("lowercase");
    assert_eq!(lower.uri(), format!("artifact://{SESSION}/{id}#L1-L2"));

    for reference in [full, ranged, lower] {
        let reparsed = parse_ref(&reference.uri()).expect("reparse");
        assert_eq!(reparsed, reference);
    }
}

#[test]
fn parse_ref_rejects_malformed_references() {
    let id = "b".repeat(64);
    let raw = [
        String::new(),
        "artifact://".to_owned(),
        format!("file://{SESSION}/{id}"),
        format!("artifact://{SESSION}"),
        format!("artifact://{SESSION}/{id}/extra"),
        format!("artifact://{SESSION}/{}", "B".repeat(64)),
        format!("artifact://{SESSION}/{}", "b".repeat(63)),
        format!("artifact://{SESSION}/{}", "g".repeat(64)),
        format!("artifact://../{id}"),
        format!("artifact://{SESSION}/../{id}"),
        "artifact://con/".to_owned() + &id,
        format!("artifact://{SESSION}/{id}#L0-L2"),
        format!("artifact://{SESSION}/{id}#L3-L2"),
        format!("artifact://{SESSION}/{id}#L1"),
        format!("artifact://{SESSION}/{id}#X1-L2"),
        format!("artifact://{SESSION}/{id}#L1-L2-L3"),
        format!("artifact://{SESSION}/{id}#L1-L2#L3-L4"),
    ];
    for candidate in raw {
        assert!(parse_ref(&candidate).is_err(), "must reject {candidate:?}");
    }
}

// ---------------------------------------------------------------------------
// explicit failures
// ---------------------------------------------------------------------------

#[test]
fn missing_artifact_reads_are_explicit_errors() {
    let (_temp, store) = store();
    let missing = ArtifactRef::new(SESSION, "f".repeat(64));

    assert!(matches!(
        store.get_all(&missing),
        Err(ContextError::ArtifactNotFound(_))
    ));
    assert!(matches!(
        store.get_range(&missing, 0, 1),
        Err(ContextError::ArtifactNotFound(_))
    ));
    assert!(matches!(
        store.len(&missing),
        Err(ContextError::ArtifactNotFound(_))
    ));
    assert!(matches!(
        store.get_lines(&missing, 1, 1),
        Err(ContextError::ArtifactNotFound(_))
    ));
}

#[test]
fn unsafe_session_ids_and_ids_are_rejected_on_read_and_write() {
    let (_temp, store) = store();
    for session in ["", "..", "../escape", "a/b", "C:", "con", "lpt1", "a b"] {
        assert!(
            store.put(session, b"x", "text/plain").is_err(),
            "write must reject {session:?}"
        );
        let reference = ArtifactRef::new(session, "a".repeat(64));
        assert!(
            store.len(&reference).is_err(),
            "read must reject {session:?}"
        );
    }

    for id in ["", "abc", &"A".repeat(64), &"z".repeat(64)] {
        let reference = ArtifactRef::new(SESSION, id);
        assert!(store.len(&reference).is_err(), "read must reject id {id:?}");
    }
}

// ---------------------------------------------------------------------------
// exact output recall
// ---------------------------------------------------------------------------

#[test]
fn exact_tool_output_is_recallable_byte_for_byte() {
    let (temp, store) = store();
    let _ = temp;
    let text: String = (1..=300)
        .map(|index| format!("错误行 {index}\r\npath C:\\work\\file_{index}.rs\n"))
        .collect();
    let content = ToolOutputContent::ok(SESSION, "shell", text.clone());
    let limits = OutputSafetyLimits {
        inline_chars: 512,
        ..OutputSafetyLimits::default()
    };

    let prepared = prepare_tool_output_with_limits(
        OutputSafetyMode::Exact,
        ToolKind::Shell,
        &content,
        &store,
        limits,
    )
    .expect("exact prepare");

    assert!(prepared.truncated);
    assert_eq!(prepared.artifact_refs.len(), 1);
    assert_ne!(prepared.text, text);
    assert!(prepared.text.contains("错误行 1"));
    assert!(prepared.text.contains("错误行 300"));
    assert!(prepared.text.contains("lines omitted"));
    assert!(prepared.text.contains("artifact://"));

    let recalled = store.recall(&prepared.artifact_refs[0]).expect("recall");
    assert_eq!(recalled, text.as_bytes(), "exact output must round-trip");

    // The pointer printed in the preview is itself parseable.
    let pointer = prepared
        .text
        .split_once("artifact://")
        .map(|(_, rest)| format!("artifact://{rest}"))
        .expect("pointer present");
    let pointer = pointer
        .split_whitespace()
        .next()
        .expect("pointer token")
        .trim_end_matches(')');
    let parsed = parse_ref(pointer).expect("pointer parses");
    assert_eq!(parsed, prepared.artifact_refs[0]);
}

#[test]
fn truncated_exact_output_still_recalls_full_bytes() {
    let (_temp, store) = store();
    let text = "a".repeat(10_000);
    let mut content = ToolOutputContent::ok(SESSION, "read_file", text.clone());
    content.status = ToolResultStatus::Truncated;
    let limits = OutputSafetyLimits {
        inline_chars: 100,
        ..OutputSafetyLimits::default()
    };

    let prepared = prepare_tool_output_with_limits(
        OutputSafetyMode::Exact,
        ToolKind::ReadFile,
        &content,
        &store,
        limits,
    )
    .expect("prepare");
    assert!(prepared.truncated);
    let recalled = store.recall(&prepared.artifact_refs[0]).unwrap();
    assert_eq!(recalled, text.as_bytes());
}

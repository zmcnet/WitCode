//! P14-B integration tests: long-term memory core.
//!
//! Contract: `data/decisions/0016-p14-partner-memory-contract.md` §2/§5-B,
//! `data/SPEC-v2.md` §10.7.
//!
//! The tests use a temporary data root, the deterministic `HashedEmbedder`, and
//! no network/provider. Event registry assertions cover the P14 kinds added to
//! the v1 closed set.

use std::fs;

use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::tempdir;

use witcode_core::events::{Event, EventDomain, EventRegistry};
use witcode_core::memory::{
    build_injection, estimate_tokens, Embedder, HashedEmbedder, Injection, MemoryAutoExtract,
    MemoryCandidate, MemoryDurability, MemoryError, MemoryFilter, MemoryKind, MemoryMessage,
    MemoryPolicy, MemoryRecord, MemoryScope, MemoryStatus, MemoryStore, RecallContext,
    RecalledMemory,
};

fn record(scope: MemoryScope, key: Option<&str>, kind: MemoryKind, content: &str) -> MemoryRecord {
    let mut record = MemoryRecord::new(scope, kind, content, 0.5, MemoryDurability::Long);
    record.scope_key = key.map(str::to_owned);
    record
}

fn workspace_ctx(key: &str) -> RecallContext {
    RecallContext {
        scope_key: Some(key.to_owned()),
        ..RecallContext::default()
    }
}

#[test]
fn put_get_list_and_scope_filters() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");

    let user = store
        .put(record(
            MemoryScope::User,
            None,
            MemoryKind::Preference,
            "I prefer tabs over spaces",
        ))
        .expect("put user");
    let workspace = store
        .put(record(
            MemoryScope::Workspace,
            Some("ws-a"),
            MemoryKind::Convention,
            "Use rustfmt on save",
        ))
        .expect("put workspace");
    let project = store
        .put(record(
            MemoryScope::Project,
            Some("ws-a"),
            MemoryKind::Fact,
            "The repository uses Rust 2021",
        ))
        .expect("put project");

    assert_eq!(user.status(), MemoryStatus::Active);
    assert!(!user.memory_id.is_empty());
    assert!(!user.created_at.is_empty());
    assert_eq!(
        store.get(&user.memory_id).expect("get").content,
        "I prefer tabs over spaces"
    );
    assert!(store.get("missing").is_none());
    assert_eq!(store.len(), 3);
    assert!(!store.is_empty());
    assert_eq!(store.list(MemoryFilter::default()).len(), 3);

    let by_scope = store.list(MemoryFilter {
        scope: Some(MemoryScope::Workspace),
        ..MemoryFilter::default()
    });
    assert_eq!(by_scope.len(), 1);
    assert_eq!(by_scope[0].memory_id, workspace.memory_id);

    let by_key = store.list(MemoryFilter {
        scope_key: Some("ws-a".to_owned()),
        ..MemoryFilter::default()
    });
    assert_eq!(by_key.len(), 2);
    assert!(by_key
        .iter()
        .any(|item| item.memory_id == project.memory_id));

    let by_kind = store.list(MemoryFilter {
        kind: Some(MemoryKind::Fact),
        ..MemoryFilter::default()
    });
    assert_eq!(by_kind.len(), 1);

    let mut tagged = record(
        MemoryScope::User,
        None,
        MemoryKind::Preference,
        "Use dark mode",
    );
    tagged.tags = vec!["ui".to_owned(), "style".to_owned()];
    let tagged = store.put(tagged).expect("put tagged");
    let by_tag = store.list(MemoryFilter {
        tags: vec!["UI".to_owned()],
        ..MemoryFilter::default()
    });
    assert_eq!(by_tag.len(), 1);
    assert_eq!(by_tag[0].memory_id, tagged.memory_id);

    let by_query = store.list(MemoryFilter {
        query: Some("dark".to_owned()),
        ..MemoryFilter::default()
    });
    assert_eq!(by_query.len(), 1);
    assert_eq!(by_query[0].memory_id, tagged.memory_id);
}

#[test]
fn store_persists_records_policy_and_vectors() {
    let dir = tempdir().expect("tempdir");
    let memory_id;
    {
        let mut store = MemoryStore::open(dir.path()).expect("open");
        let policy = MemoryPolicy {
            auto_extract: MemoryAutoExtract::Auto,
            require_review: true,
            inject_top_k: 3,
            min_score: 0.42,
            scopes_enabled: vec![MemoryScope::User, MemoryScope::Workspace],
            ..MemoryPolicy::default()
        };
        store.set_policy(policy).expect("set policy");

        let saved = store
            .put(record(
                MemoryScope::User,
                None,
                MemoryKind::Fact,
                "The build uses cargo",
            ))
            .expect("put");
        memory_id = saved.memory_id.clone();
        assert!(dir.path().join("memory.json").exists());
        assert!(dir
            .path()
            .join("vectors")
            .join(format!("{memory_id}.json"))
            .exists());
    }

    let store = MemoryStore::open(dir.path()).expect("reopen");
    assert_eq!(store.policy().auto_extract, MemoryAutoExtract::Auto);
    assert!(store.policy().require_review);
    assert_eq!(store.policy().inject_top_k, 3);
    assert_eq!(store.policy().min_score, 0.42);
    assert_eq!(
        store.policy().scopes_enabled,
        vec![MemoryScope::User, MemoryScope::Workspace]
    );
    assert!(store.get(&memory_id).expect("record").embedding.is_some());

    let recalled = store.recall("cargo build", RecallContext::default(), 10, 0.0);
    assert_eq!(recalled.len(), 1);
    assert_eq!(recalled[0].record.memory_id, memory_id);
    assert!(!recalled[0].vector_ref.is_empty());
}

#[test]
fn validation_rejects_bad_records_and_duplicate_ids() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");

    assert!(matches!(
        store.put(record(MemoryScope::User, None, MemoryKind::Fact, "   ")),
        Err(MemoryError::EmptyContent)
    ));

    let long = "x".repeat(8 * 1024 + 1);
    assert!(matches!(
        store.put(record(
            MemoryScope::User,
            None,
            MemoryKind::Fact,
            long.as_str()
        )),
        Err(MemoryError::ContentTooLong { .. })
    ));

    let mut high = record(MemoryScope::User, None, MemoryKind::Fact, "valid content");
    high.importance = 1.5;
    assert!(matches!(
        store.put(high),
        Err(MemoryError::InvalidImportance(_))
    ));

    let mut not_a_number = record(MemoryScope::User, None, MemoryKind::Fact, "valid content");
    not_a_number.importance = f64::NAN;
    assert!(matches!(
        store.put(not_a_number),
        Err(MemoryError::InvalidImportance(_))
    ));

    assert!(matches!(
        store.put(record(
            MemoryScope::Project,
            None,
            MemoryKind::Fact,
            "project memory needs a key"
        )),
        Err(MemoryError::MissingScopeKey(MemoryScope::Project))
    ));

    let mut missing = record(
        MemoryScope::User,
        None,
        MemoryKind::Decision,
        "supersedes a missing record",
    );
    missing.supersedes = vec!["does-not-exist".to_owned()];
    assert!(matches!(
        store.put(missing),
        Err(MemoryError::SupersededMissing(_))
    ));

    let mut unsafe_id = record(MemoryScope::User, None, MemoryKind::Fact, "unsafe id");
    unsafe_id.memory_id = "../escape".to_owned();
    assert!(matches!(
        store.put(unsafe_id),
        Err(MemoryError::InvalidRecord(_))
    ));

    let mut explicit = record(MemoryScope::User, None, MemoryKind::Fact, "duplicate id");
    explicit.memory_id = "dup-id".to_owned();
    store.put(explicit.clone()).expect("first put");
    assert!(matches!(
        store.put(explicit),
        Err(MemoryError::DuplicateId(_))
    ));

    assert_eq!(store.len(), 1);
}

#[test]
fn secret_scan_rejects_content_and_tags_without_writing() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");

    for content in [
        "my key sk-abc123",
        "Authorization: Bearer abc",
        "api_key=abc",
        "password=hunter2",
    ] {
        let error = store
            .put(record(MemoryScope::User, None, MemoryKind::Fact, content))
            .expect_err("secret must be rejected");
        assert!(matches!(
            error,
            MemoryError::SecretDetected {
                field: "content",
                ..
            }
        ));
    }

    let mut tagged = record(
        MemoryScope::User,
        None,
        MemoryKind::Fact,
        "harmless content",
    );
    tagged.tags = vec!["sk-tagged".to_owned()];
    let error = store.put(tagged).expect_err("secret tag must be rejected");
    assert!(matches!(
        error,
        MemoryError::SecretDetected { field: "tags", .. }
    ));

    assert!(store.is_empty());
    assert!(!dir.path().join("memory.json").exists());

    let candidate = MemoryCandidate::new(
        record(MemoryScope::User, None, MemoryKind::Fact, "api_key=abc"),
        0.5,
        "test",
    );
    assert!(matches!(
        store.add_candidate(candidate),
        Err(MemoryError::SecretDetected { .. })
    ));
    assert!(store.list_candidates().is_empty());
}

#[test]
fn supersede_chain_excludes_old_records_from_recall() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");

    let v1 = store
        .put(record(
            MemoryScope::User,
            None,
            MemoryKind::Decision,
            "We decided to use Rust async for the runtime",
        ))
        .expect("v1");
    let v2 = store
        .supersede(
            std::slice::from_ref(&v1.memory_id),
            record(
                MemoryScope::User,
                None,
                MemoryKind::Decision,
                "We decided to use Rust async with tokio for the runtime",
            ),
        )
        .expect("v2");

    let old = store.get(&v1.memory_id).expect("v1 exists");
    assert_eq!(old.superseded_by.as_deref(), Some(v2.memory_id.as_str()));
    assert!(old.forgotten_at.is_none());
    assert_eq!(v2.supersedes, vec![v1.memory_id.clone()]);

    let hits = store.recall("rust async runtime", RecallContext::default(), 10, 0.0);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.memory_id, v2.memory_id);

    let active = store.list(MemoryFilter {
        status: Some(MemoryStatus::Active),
        ..MemoryFilter::default()
    });
    assert!(active.iter().all(|item| item.superseded_by.is_none()));
    assert_eq!(
        store
            .list(MemoryFilter {
                include_superseded: true,
                ..MemoryFilter::default()
            })
            .len(),
        2
    );

    let v3 = store
        .supersede(
            std::slice::from_ref(&v2.memory_id),
            record(
                MemoryScope::User,
                None,
                MemoryKind::Decision,
                "Final: Rust async with tokio for the runtime",
            ),
        )
        .expect("v3");
    assert_eq!(
        store
            .get(&v2.memory_id)
            .expect("v2 exists")
            .superseded_by
            .as_deref(),
        Some(v3.memory_id.as_str())
    );
    // The chain is not flattened: v1 still points at v2.
    assert_eq!(
        store
            .get(&v1.memory_id)
            .expect("v1 exists")
            .superseded_by
            .as_deref(),
        Some(v2.memory_id.as_str())
    );

    store.forget(&v3.memory_id).expect("forget v3");
    assert!(matches!(
        store.supersede(
            std::slice::from_ref(&v3.memory_id),
            record(
                MemoryScope::User,
                None,
                MemoryKind::Decision,
                "Cannot revive a forgotten record"
            )
        ),
        Err(MemoryError::SupersededForgotten(_))
    ));
}

#[test]
fn forget_is_soft_and_scope_cascade_removes_candidates() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");

    let a = store
        .put(record(
            MemoryScope::Workspace,
            Some("ws-a"),
            MemoryKind::Fact,
            "workspace a note about alpha",
        ))
        .expect("a");
    let b = store
        .put(record(
            MemoryScope::Workspace,
            Some("ws-a"),
            MemoryKind::Fact,
            "workspace a note about beta",
        ))
        .expect("b");
    let c = store
        .put(record(
            MemoryScope::Workspace,
            Some("ws-b"),
            MemoryKind::Fact,
            "workspace b note about gamma",
        ))
        .expect("c");
    let user = store
        .put(record(
            MemoryScope::User,
            None,
            MemoryKind::Preference,
            "I prefer tabs",
        ))
        .expect("user");

    store.forget(&a.memory_id).expect("forget a");
    assert!(store
        .get(&a.memory_id)
        .expect("a exists")
        .forgotten_at
        .is_some());
    assert!(store
        .get(&a.memory_id)
        .expect("a exists")
        .superseded_by
        .is_none());

    let ctx = workspace_ctx("ws-a");
    assert!(store.recall("alpha", ctx.clone(), 10, 0.3).is_empty());
    assert_eq!(store.recall("beta", ctx.clone(), 10, 0.3).len(), 1);

    let candidate = MemoryCandidate::new(
        record(
            MemoryScope::Workspace,
            Some("ws-a"),
            MemoryKind::Fact,
            "pending workspace fact",
        ),
        0.7,
        "test",
    );
    store.add_candidate(candidate.clone()).expect("candidate");
    assert_eq!(store.list_candidates().len(), 1);

    let forgotten = store
        .forget_scope(MemoryScope::Workspace, "ws-a")
        .expect("scope");
    assert_eq!(forgotten, 1, "only b is newly forgotten");
    assert!(store
        .get(&b.memory_id)
        .expect("b exists")
        .forgotten_at
        .is_some());
    assert!(store
        .get(&c.memory_id)
        .expect("c exists")
        .forgotten_at
        .is_none());
    assert!(store
        .get(&user.memory_id)
        .expect("user exists")
        .forgotten_at
        .is_none());
    assert!(store.list_candidates().is_empty());
    assert!(matches!(
        store.confirm(&candidate.candidate_id),
        Err(MemoryError::CandidateNotFound(_))
    ));

    assert_eq!(
        store
            .list(MemoryFilter {
                scope: Some(MemoryScope::Workspace),
                status: Some(MemoryStatus::Forgotten),
                ..MemoryFilter::default()
            })
            .len(),
        2
    );
    assert_eq!(
        store.forget_scope(MemoryScope::Workspace, "").expect("all"),
        1,
        "only c remains active in workspace scope"
    );
}

#[test]
fn recall_scores_topk_threshold_and_keywords() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");

    let rust = store
        .put(record(
            MemoryScope::User,
            None,
            MemoryKind::Preference,
            "I prefer Rust async runtimes with tokio",
        ))
        .expect("rust");
    store
        .put(record(
            MemoryScope::User,
            None,
            MemoryKind::Preference,
            "I prefer Python for quick scripts",
        ))
        .expect("python");
    let workspace = store
        .put(record(
            MemoryScope::Workspace,
            Some("ws-a"),
            MemoryKind::Fact,
            "The workspace uses Rust for zebra tooling",
        ))
        .expect("workspace");

    let hits = store.recall("rust async", RecallContext::default(), 10, 0.0);
    assert!(!hits.is_empty());
    assert_eq!(hits[0].record.memory_id, rust.memory_id);
    assert!(hits[0].score >= hits.last().expect("non-empty").score);
    assert!(hits[0].matched_terms.iter().any(|term| term == "rust"));
    assert!(!hits[0].vector_ref.is_empty());
    assert!(hits
        .iter()
        .all(|hit| hit.record.memory_id != workspace.memory_id));

    let top_one = store.recall("rust async", RecallContext::default(), 1, 0.0);
    assert_eq!(top_one.len(), 1);
    assert!(store
        .recall("rust async", RecallContext::default(), 10, 1.1)
        .is_empty());
    assert!(store
        .recall("quantum chromodynamics", RecallContext::default(), 10, 0.5)
        .is_empty());

    let workspace_hits = store.recall("zebra", workspace_ctx("ws-a"), 10, 0.3);
    assert_eq!(workspace_hits.len(), 1);
    assert_eq!(workspace_hits[0].record.memory_id, workspace.memory_id);

    let fact_hits = store.recall(
        "rust",
        RecallContext {
            scope_key: Some("ws-a".to_owned()),
            kinds: vec![MemoryKind::Fact],
            ..RecallContext::default()
        },
        10,
        0.0,
    );
    assert_eq!(fact_hits.len(), 1);
    assert_eq!(fact_hits[0].record.memory_id, workspace.memory_id);
}

#[test]
fn hashed_embedder_is_deterministic_and_normalized() {
    let embedder = HashedEmbedder::new();
    let first = embedder.embed("Rust async runtime");
    let second = embedder.embed("rust async runtime");
    assert_eq!(first, second);
    assert_eq!(first.len(), 256);
    assert_eq!(embedder.model(), "hashed-char3");
    assert_eq!(embedder.version(), "1");
    assert_eq!(embedder.dimensions(), 256);

    let norm = first
        .iter()
        .map(|value| f64::from(*value) * f64::from(*value))
        .sum::<f64>()
        .sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "norm was {norm}");
    assert_ne!(first, embedder.embed("Python sync scripts"));
}

struct TinyEmbedder;

impl Embedder for TinyEmbedder {
    fn model(&self) -> &str {
        "tiny"
    }

    fn version(&self) -> &str {
        "2"
    }

    fn dimensions(&self) -> usize {
        8
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        let mut vector = vec![0.0_f32; 8];
        let first = text.bytes().next().unwrap_or(0);
        vector[usize::from(first) % 8] = 1.0;
        vector
    }
}

#[test]
fn rebuild_vectors_after_embedder_change() {
    let dir = tempdir().expect("tempdir");
    let memory_id;
    {
        let mut store = MemoryStore::open(dir.path()).expect("open");
        let saved = store
            .put(record(
                MemoryScope::User,
                None,
                MemoryKind::Fact,
                "rust async runtime",
            ))
            .expect("put");
        memory_id = saved.memory_id.clone();
        let vector_path = dir.path().join("vectors").join(format!("{memory_id}.json"));
        assert!(vector_path.exists());

        fs::remove_file(&vector_path).expect("remove vector");
        assert_eq!(store.rebuild_vectors().expect("rebuild"), 1);
        assert!(vector_path.exists());
    }

    let mut store =
        MemoryStore::open_with_embedder(dir.path(), Box::new(TinyEmbedder)).expect("open tiny");
    assert_eq!(store.rebuild_vectors().expect("rebuild tiny"), 1);
    let embedding = store
        .get(&memory_id)
        .expect("record")
        .embedding
        .as_ref()
        .expect("embedding");
    assert_eq!(embedding.model, "tiny");
    assert_eq!(embedding.version, "2");

    let hits = store.recall("anything", RecallContext::default(), 10, 0.0);
    assert_eq!(hits.len(), 1);
    assert!(!hits[0].vector_ref.is_empty());

    drop(store);
    let reopened = MemoryStore::open(dir.path()).expect("reopen hashed");
    assert_eq!(
        reopened
            .get(&memory_id)
            .expect("record")
            .embedding
            .as_ref()
            .expect("embedding")
            .model,
        "tiny"
    );
}

#[test]
fn extraction_off_ask_auto_and_incognito() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");
    let ask = MemoryPolicy::default();

    let outcome = store
        .extract_from_messages(&[MemoryMessage::user("I prefer tabs over spaces")], &ask)
        .expect("ask");
    assert_eq!(outcome.candidates.len(), 1);
    assert!(outcome.records.is_empty());
    assert_eq!(outcome.candidates[0].record.kind, MemoryKind::Preference);
    assert_eq!(store.list_candidates().len(), 1);
    assert!(store.is_empty());

    let confirmed = store
        .confirm(&outcome.candidates[0].candidate_id)
        .expect("confirm");
    assert_eq!(confirmed.status(), MemoryStatus::Active);
    assert!(store.list_candidates().is_empty());
    assert_eq!(store.len(), 1);

    let off = MemoryPolicy {
        auto_extract: MemoryAutoExtract::Off,
        ..MemoryPolicy::default()
    };
    let outcome = store
        .extract_from_messages(
            &[MemoryMessage::user(
                "We decided to use SQLite for persistence",
            )],
            &off,
        )
        .expect("off");
    assert!(outcome.candidates.is_empty());
    assert!(outcome.records.is_empty());

    let auto = MemoryPolicy {
        auto_extract: MemoryAutoExtract::Auto,
        ..MemoryPolicy::default()
    };
    let outcome = store
        .extract_from_messages(
            &[MemoryMessage::user(
                "We decided to use SQLite for persistence",
            )],
            &auto,
        )
        .expect("auto");
    assert_eq!(outcome.records.len(), 1);
    assert!(outcome.candidates.is_empty());
    assert_eq!(outcome.records[0].kind, MemoryKind::Decision);
    assert_eq!(store.len(), 2);

    let incognito = MemoryPolicy {
        auto_extract: MemoryAutoExtract::Auto,
        incognito_default: true,
        ..MemoryPolicy::default()
    };
    let outcome = store
        .extract_from_messages(&[MemoryMessage::user("I like dark mode")], &incognito)
        .expect("incognito default");
    assert!(outcome.records.is_empty());
    assert!(outcome.candidates.is_empty());

    let outcome = store
        .extract_into_store(&[MemoryMessage::user("I like dark mode")], &auto, true)
        .expect("incognito flag");
    assert!(outcome.records.is_empty());
    assert!(outcome.candidates.is_empty());

    let review = MemoryPolicy {
        auto_extract: MemoryAutoExtract::Auto,
        require_review: true,
        ..MemoryPolicy::default()
    };
    let outcome = store
        .extract_from_messages(
            &[MemoryMessage::user(
                "Always run cargo fmt before committing",
            )],
            &review,
        )
        .expect("require review");
    assert_eq!(outcome.candidates.len(), 1);
    assert!(outcome.records.is_empty());

    let outcome = store
        .extract_from_messages(
            &[MemoryMessage::user("Remember that api_key=abc123")],
            &auto,
        )
        .expect("secret");
    assert!(outcome.candidates.is_empty());
    assert!(outcome.records.is_empty());
}

#[test]
fn injection_truncates_and_keeps_refs_one_to_one() {
    let mut first = record(
        MemoryScope::User,
        None,
        MemoryKind::Fact,
        "first memory content",
    );
    first.memory_id = "m1".to_owned();
    first.created_at = "2026-12-07T00:00:00.000Z".to_owned();
    let mut second = record(
        MemoryScope::User,
        None,
        MemoryKind::Fact,
        "second memory content",
    );
    second.memory_id = "m2".to_owned();
    second.created_at = "2026-12-07T00:00:01.000Z".to_owned();

    let recalled = vec![
        RecalledMemory {
            record: first,
            score: 0.9,
            matched_terms: vec!["first".to_owned()],
            vector_ref: "vectors/m1.json".to_owned(),
        },
        RecalledMemory {
            record: second,
            score: 0.8,
            matched_terms: vec!["second".to_owned()],
            vector_ref: "vectors/m2.json".to_owned(),
        },
    ];

    let full = build_injection(&recalled, 1_000);
    assert_eq!(full.refs, vec!["m1".to_owned(), "m2".to_owned()]);
    assert!(full.text.contains("[memory:m1] first memory content"));
    assert!(full.text.contains("[memory:m2] second memory content"));
    assert_eq!(full.text.matches("[memory:").count(), full.refs.len());
    assert_eq!(full.tokens_estimated, estimate_tokens(&full.text));
    assert!(full.tokens_estimated <= 1_000);

    let tight = build_injection(&recalled, 10);
    assert!(tight.tokens_estimated <= 10);
    assert_eq!(tight.text.matches("[memory:").count(), tight.refs.len());
    assert!(tight
        .refs
        .iter()
        .all(|id| tight.text.contains(&format!("[memory:{id}]"))));

    assert_eq!(build_injection(&[], 100), Injection::default());
}

#[test]
fn registry_registers_partner_and_memory_kinds() {
    let registry = EventRegistry::v1();
    // P16 added 7 runtime lifecycle/state session-emit kinds (decision 0018 §6);
    // P17 added 5 executable-host kinds (decision 0019 §5).
    assert_eq!(registry.len(), 77);
    assert_eq!(EventRegistry::MEMORY_KINDS.len(), 7);
    assert_eq!(EventRegistry::PARTNER_KINDS.len(), 1);

    for kind in EventRegistry::PARTNER_KINDS
        .iter()
        .chain(EventRegistry::MEMORY_KINDS)
    {
        let spec = registry.spec(kind).expect("registered");
        assert_eq!(spec.domain, EventDomain::Session, "kind {kind}");
        let event = Event::new_session("session-1", *kind, json!({})).expect("event");
        event.validate(&registry).expect("valid event");
    }
}

#[test]
fn policy_validation_is_fail_closed_and_profile_converts() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("open");

    let policy = MemoryPolicy {
        min_score: 0.5,
        ..MemoryPolicy::default()
    };
    store.set_policy(policy.clone()).expect("set policy");
    assert_eq!(store.policy(), &policy);

    let invalid = MemoryPolicy {
        min_score: 1.5,
        ..MemoryPolicy::default()
    };
    assert!(matches!(
        store.set_policy(invalid),
        Err(MemoryError::InvalidPolicy(_))
    ));
    assert_eq!(store.policy().min_score, 0.5);

    let profile_policy = witcode_core::profile::MemoryPolicy {
        auto_extract: MemoryAutoExtract::Auto,
        require_review: true,
        inject_top_k: 4,
        min_score: 0.6,
        incognito_default: true,
        scopes_enabled: vec![MemoryScope::User],
        extra: Default::default(),
    };
    let converted = MemoryPolicy::from(&profile_policy);
    assert_eq!(converted.auto_extract, MemoryAutoExtract::Auto);
    assert!(converted.require_review);
    assert_eq!(converted.inject_top_k, 4);
    assert_eq!(converted.min_score, 0.6);
    assert!(converted.incognito_default);
    assert_eq!(converted.scopes_enabled, vec![MemoryScope::User]);
}

//! P18-C integration tests: real embedding recall wiring (decision 0020 §6).
//!
//! The HTTP side is a local `tiny_http` mock; nothing reaches the network.
//! These tests cover:
//!
//! - `ProviderConfig.embedding_model` settings round-trip / normalization;
//! - an OpenAI-compatible embedder used by `MemoryStore::put` / `recall`;
//! - semantic recall with mock vectors (no lexical overlap required);
//! - the one-shot fallback hook that the engine turns into `memory/policy`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::tempdir;
use tiny_http::{Header, Response, Server, StatusCode};

use witcode_core::memory::{
    Embedder, HashedEmbedder, MemoryDurability, MemoryKind, MemoryRecord, MemoryScope, MemoryStore,
    RecallContext, HASHED_DIMENSIONS, HASHED_MODEL, HASHED_VERSION,
};
use witcode_core::settings::{
    PricingConfig, ProviderConfig, ProviderProtocol, Settings, SettingsStore,
};
use witcode_llm::{EmbeddingsConfig, OpenAiEmbeddings, RecordingSleeper, StaticToken};

// ---------------------------------------------------------------------------
// Mock embeddings server
// ---------------------------------------------------------------------------

type Handler = Arc<dyn Fn(usize, Value) -> (u16, String) + Send + Sync>;

struct MockServer {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start(handler: Handler) -> Self {
        let server = Server::http(("127.0.0.1", 0)).expect("bind mock server");
        let addr = server
            .server_addr()
            .to_ip()
            .expect("mock server must bind an ip address");
        let hits = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let join = {
            let hits = Arc::clone(&hits);
            let requests = Arc::clone(&requests);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match server.recv_timeout(Duration::from_millis(10)) {
                        Ok(Some(mut request)) => {
                            let hit = hits.fetch_add(1, Ordering::SeqCst);
                            let mut raw = String::new();
                            let _ = request.as_reader().read_to_string(&mut raw);
                            let body = serde_json::from_str(&raw).unwrap_or(Value::Null);
                            requests.lock().expect("lock").push(body.clone());
                            let (status, payload) = handler(hit, body);
                            let response = Response::from_string(payload)
                                .with_status_code(StatusCode(status))
                                .with_header(
                                    Header::from_bytes("Content-Type", "application/json")
                                        .expect("valid content type"),
                                );
                            let _ = request.respond(response);
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                }
            })
        };

        Self {
            addr,
            hits,
            requests,
            stop,
            join: Some(join),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("lock").clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Tiny deterministic "semantic" embedding: the three concepts live on
/// orthogonal axes, so a query without lexical overlap can still rank the
/// related record first.
fn concept_vector(text: &str) -> Vec<f32> {
    let lower = text.to_lowercase();
    if lower.contains("rust") || lower.contains("async") || lower.contains("tokio") {
        vec![1.0, 0.0, 0.0]
    } else if lower.contains("python") || lower.contains("sync") || lower.contains("django") {
        vec![0.0, 1.0, 0.0]
    } else {
        vec![0.0, 0.0, 1.0]
    }
}

fn embedding_response(vectors: &[Vec<f32>]) -> String {
    let data: Vec<Value> = vectors
        .iter()
        .enumerate()
        .map(|(index, vector)| json!({ "index": index, "embedding": vector }))
        .collect();
    json!({ "object": "list", "data": data }).to_string()
}

/// Server that embeds each input string with [`concept_vector`].
fn concept_server() -> MockServer {
    MockServer::start(Arc::new(|_hit, body| {
        let inputs: Vec<String> = body["input"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let vectors: Vec<Vec<f32>> = inputs.iter().map(|text| concept_vector(text)).collect();
        (200, embedding_response(&vectors))
    }))
}

// ---------------------------------------------------------------------------
// Embedder adapter under test
// ---------------------------------------------------------------------------

struct RemoteEmbedder {
    client: OpenAiEmbeddings,
}

impl RemoteEmbedder {
    fn new(base_url: &str) -> Self {
        let client = OpenAiEmbeddings::new(
            EmbeddingsConfig {
                base_url: base_url.to_owned(),
                model: "mock-embedding-v1".to_owned(),
                retry_policy: Default::default(),
                timeout: Duration::from_secs(5),
            },
            Arc::new(StaticToken::new("sk-p18-test")),
            Arc::new(RecordingSleeper::new()),
        )
        .expect("build embeddings client");
        Self { client }
    }
}

impl Embedder for RemoteEmbedder {
    fn model(&self) -> &str {
        "mock-embedding-v1"
    }

    fn version(&self) -> &str {
        "test"
    }

    fn dimensions(&self) -> usize {
        3
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        self.client.embed_one(text).expect("mock embedding request")
    }
}

fn memory_record(content: &str) -> MemoryRecord {
    MemoryRecord::new(
        MemoryScope::User,
        MemoryKind::Fact,
        content,
        0.5,
        MemoryDurability::Long,
    )
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

fn provider(embedding_model: Option<&str>) -> ProviderConfig {
    ProviderConfig {
        id: "local".to_owned(),
        display_name: "Local".to_owned(),
        protocol: ProviderProtocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:8080".to_owned(),
        model: "mock-model".to_owned(),
        context_window: 8_192,
        max_input_tokens: 8_192,
        max_output_tokens: 1_024,
        cost_class: "economy".to_owned(),
        request_timeout_secs: 30,
        stream_idle_timeout_secs: 30,
        pricing: PricingConfig::default(),
        embedding_model: embedding_model.map(str::to_owned),
    }
}

#[test]
fn embedding_model_round_trips_through_settings() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());
    let settings = Settings {
        providers: vec![provider(Some("text-embedding-3-small"))],
        active_provider: Some("local".to_owned()),
        ..Settings::default()
    };

    store.save(&settings).expect("save");
    let loaded = store.load().expect("load");

    assert_eq!(loaded, settings);
    assert_eq!(
        loaded.providers[0].embedding_model.as_deref(),
        Some("text-embedding-3-small")
    );
}

#[test]
fn embedding_model_defaults_to_none_and_empty_normalizes_to_none() {
    let dir = tempdir().expect("tempdir");
    let store = SettingsStore::new(dir.path());

    // Omitted field -> serde default None.
    std::fs::write(
        store.path(),
        r#"{
            "version": 1,
            "providers": [{
                "id": "p",
                "protocol": "openai_compatible",
                "base_url": "http://127.0.0.1:9000",
                "model": "m"
            }]
        }"#,
    )
    .expect("write settings");
    let loaded = store.load().expect("load");
    assert_eq!(loaded.providers[0].embedding_model, None);

    // Whitespace/empty is accepted but treated as "not configured".
    let settings = Settings {
        providers: vec![provider(Some("   "))],
        active_provider: Some("local".to_owned()),
        ..Settings::default()
    };
    store.save(&settings).expect("save");
    assert_eq!(
        store.load().expect("load").providers[0].embedding_model,
        None
    );
}

// ---------------------------------------------------------------------------
// Recall
// ---------------------------------------------------------------------------

#[test]
fn recall_uses_provider_vectors_and_ranks_semantically_near_text() {
    let server = concept_server();
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open_with_embedder(
        dir.path(),
        Box::new(RemoteEmbedder::new(&format!("{}/v1", server.base_url()))),
    )
    .expect("open with remote embedder");

    let rust = store
        .put(memory_record("tokio runtime notes"))
        .expect("put rust");
    let python = store
        .put(memory_record("django sync handlers"))
        .expect("put python");

    let embedding = rust.embedding.as_ref().expect("remote embedding");
    assert_eq!(embedding.model, "mock-embedding-v1");
    assert_eq!(embedding.version, "test");

    // No lexical overlap with "tokio runtime notes" (query says "async rust").
    let hits = store.recall("async rust", RecallContext::default(), 10, 0.0);
    assert_eq!(hits.len(), 2, "both records are recallable");
    assert_eq!(hits[0].record.memory_id, rust.memory_id);
    assert!(hits[0].score > hits[1].score);
    assert_eq!(hits[1].record.memory_id, python.memory_id);

    // 2 puts + 1 query embedding; stored vectors are reused during recall.
    assert_eq!(server.hits(), 3);
    let requests = server.requests();
    assert_eq!(requests[0]["model"], json!("mock-embedding-v1"));
    assert_eq!(requests[2]["input"], json!(["async rust"]));
}

#[test]
fn reopen_reuses_persisted_remote_vectors() {
    let server = concept_server();
    let dir = tempdir().expect("tempdir");
    let memory_id;
    {
        let mut store = MemoryStore::open_with_embedder(
            dir.path(),
            Box::new(RemoteEmbedder::new(&server.base_url())),
        )
        .expect("open");
        memory_id = store
            .put(memory_record("tokio runtime notes"))
            .expect("put")
            .memory_id;
    }
    let hits_before = server.hits();

    let store = MemoryStore::open_with_embedder(
        dir.path(),
        Box::new(RemoteEmbedder::new(&server.base_url())),
    )
    .expect("reopen");
    let hits = store.recall("async rust", RecallContext::default(), 10, 0.0);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.memory_id, memory_id);
    // Query embedding only; the record vector came from disk.
    assert_eq!(server.hits(), hits_before + 1);
}

#[test]
fn set_embedder_reloads_matching_vectors_and_skips_foreign_models() {
    let server = concept_server();
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open(dir.path()).expect("hashed store");
    let memory_id = store
        .put(memory_record("tokio runtime notes"))
        .expect("put hashed")
        .memory_id;
    assert_eq!(
        store
            .get(&memory_id)
            .expect("record")
            .embedding
            .as_ref()
            .expect("embedding")
            .model,
        "hashed-char3"
    );

    store.set_embedder(Box::new(RemoteEmbedder::new(&server.base_url())));
    // Foreign hashed vector is not loaded; recall re-embeds the record with
    // the new model, then the query vector is compared against it.
    let hits = store.recall("async rust", RecallContext::default(), 10, 0.0);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.memory_id, memory_id);
    // Query + on-demand record re-embedding; the hashed vector was skipped
    // because its model does not match the remote embedder.
    assert_eq!(server.hits(), 2);
}

// ---------------------------------------------------------------------------
// Fallback hook
// ---------------------------------------------------------------------------

struct FailingEmbedder {
    hashed: HashedEmbedder,
    pending: AtomicBool,
}

impl FailingEmbedder {
    fn new() -> Self {
        Self {
            hashed: HashedEmbedder::new(),
            pending: AtomicBool::new(false),
        }
    }
}

impl Embedder for FailingEmbedder {
    fn model(&self) -> &str {
        HASHED_MODEL
    }

    fn version(&self) -> &str {
        HASHED_VERSION
    }

    fn dimensions(&self) -> usize {
        HASHED_DIMENSIONS
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        self.pending.store(true, Ordering::SeqCst);
        self.hashed.embed(text)
    }

    fn take_fallback_event(&self) -> Option<String> {
        self.pending
            .swap(false, Ordering::SeqCst)
            .then(|| "embedding_unavailable".to_owned())
    }
}

#[test]
fn degraded_embedder_still_recalls_and_reports_once() {
    let dir = tempdir().expect("tempdir");
    let mut store = MemoryStore::open_with_embedder(dir.path(), Box::new(FailingEmbedder::new()))
        .expect("open degraded");
    let memory_id = store
        .put(memory_record("always run cargo fmt before committing"))
        .expect("degraded put")
        .memory_id;

    assert_eq!(
        store.take_embedder_fallback().as_deref(),
        Some("embedding_unavailable")
    );
    assert_eq!(store.take_embedder_fallback(), None, "reason is one-shot");

    let hits = store.recall("cargo fmt", RecallContext::default(), 10, 0.0);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.memory_id, memory_id);
    assert_eq!(
        store.take_embedder_fallback().as_deref(),
        Some("embedding_unavailable"),
        "the recall query also reports the degraded backend"
    );
}

#[test]
fn mock_server_direct_embedding_is_reachable() {
    let server = MockServer::start(Arc::new(|_hit, _body| {
        (200, embedding_response(&[vec![0.0, 0.0, 1.0]]))
    }));
    assert_eq!(server.hits(), 0);
    let client = OpenAiEmbeddings::new(
        EmbeddingsConfig {
            base_url: server.base_url(),
            model: "mock-embedding-v1".to_owned(),
            retry_policy: Default::default(),
            timeout: Duration::from_secs(5),
        },
        Arc::new(StaticToken::new("sk-p18-test")),
        Arc::new(RecordingSleeper::new()),
    )
    .expect("client");
    assert_eq!(
        client.embed_one("anything").expect("vector"),
        vec![0.0, 0.0, 1.0]
    );
    assert_eq!(server.hits(), 1);
}

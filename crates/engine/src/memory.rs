//! Long-term memory runtime for the engine (decision 0016 §3).
//!
//! [`MemoryRuntime`] owns the process-wide [`MemoryStore`], the review policy
//! and the per-session incognito flags. `Engine` calls it at two boundaries:
//!
//! - before a turn: recall the top-k memories for the latest user message and
//!   build a system snippet injected after the stable system prompt;
//! - after a turn: run deterministic extraction and either persist review
//!   candidates (`ask`) or active records (`auto`).
//!
//! Incognito sessions perform zero recall, zero extraction and zero writes;
//! the engine writes a `memory/policy` audit event instead. Memory failures are
//! auxiliary: they never abort a turn.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use witcode_core::memory::{
    build_injection, extract_candidates, Embedder, HashedEmbedder, MemoryAutoExtract,
    MemoryCandidate, MemoryError, MemoryMessage, MemoryPolicy, MemoryRecord, MemoryScope,
    MemoryStore, RecallContext, RecalledMemory, HASHED_DIMENSIONS, HASHED_MODEL, HASHED_VERSION,
};
use witcode_llm::embeddings::{EmbeddingsConfig, OpenAiEmbeddings};
use witcode_llm::{LlmError, Sleeper, TokenSource};
use witcode_tools::memory::workspace_key as tool_workspace_key;
use witcode_tools::{
    MemorySink, MemorySinkError, MemoryWriteInput, MemoryWriteKind, MemoryWriteReceipt,
    MemoryWriteScope,
};

/// Estimated token budget for the injected memory snippet.
///
/// Small on purpose: memory is a hint, not a second system prompt. The
/// serializer hard-truncates to this budget.
pub const MEMORY_INJECTION_TOKENS: u64 = 1_000;

/// Result of one pre-turn recall.
#[derive(Debug)]
pub struct RecallOutcome {
    /// Recalled records (already filtered by score/top-k).
    pub recalled: Vec<RecalledMemory>,
    /// System snippet; `None` when nothing was recalled.
    pub injection: Option<InjectionSnippet>,
}

/// Engine-owned copy of the core injection block.
///
/// `witcode_core::memory::Injection` is constructed by `build_injection` but is
/// not re-exported at the module root; the engine only needs its three fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectionSnippet {
    /// Rendered text with one `[memory:<id>]` marker per entry.
    pub text: String,
    /// Memory ids in text order.
    pub refs: Vec<String>,
    /// Estimated tokens.
    pub tokens_estimated: u64,
}

/// Persistence mode used for one post-turn extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractMode {
    /// Extraction disabled.
    Off,
    /// Candidates persisted for review.
    Ask,
    /// Records persisted immediately.
    Auto,
}

impl ExtractMode {
    /// Stable lowercase name used in events.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }
}

/// Result of one post-turn extraction.
#[derive(Debug)]
pub struct ExtractOutcome {
    /// Effective mode (an `auto` policy with `require_review` degrades to
    /// `ask`, never silently auto-writes).
    pub mode: ExtractMode,
    /// Candidates persisted for review (`ask`).
    pub candidates: Vec<MemoryCandidate>,
    /// Records written directly (`auto`).
    pub confirmed: Vec<MemoryRecord>,
}

/// `memory/policy` 中记录的 embedding 回退原因（decision 0020 §6）。
pub const EMBEDDING_FALLBACK_REASON: &str = "embedding_unavailable";

/// 远程 embedding 的模型版本标识。
pub const PROVIDER_EMBEDDER_VERSION: &str = "openai-embeddings-v1";

/// [`ProviderEmbedder`] 使用的传输抽象。
///
/// 生产实现是 [`OpenAiEmbeddings`]；单元测试注入脚本化后端，避免真实网络。
trait EmbeddingBackend: Send + Sync {
    fn embed(&self, input: &[String]) -> Result<Vec<Vec<f32>>, LlmError>;
}

impl EmbeddingBackend for OpenAiEmbeddings {
    fn embed(&self, input: &[String]) -> Result<Vec<Vec<f32>>, LlmError> {
        OpenAiEmbeddings::embed(self, input)
    }
}

/// OpenAI 兼容 embedding 的 [`Embedder`] 适配器。
///
/// 远程调用失败（网络、鉴权、限流耗尽、响应无有效向量）时降级为
/// [`HashedEmbedder`]，不阻断对话；降级原因由
/// [`Embedder::take_fallback_event`] 一次性上报，引擎写入 `memory/policy`。
///
/// 维度与模型在首次成功响应后确定；降级期间 `model`/`version`/`dimensions`
/// 会切换为哈希 embedder 的值，恢复后切回远程值。存储层按 `embed` 后的
/// 快照写入记录，因此两种模式都能保持一致。
pub struct ProviderEmbedder {
    backend: Option<Arc<dyn EmbeddingBackend>>,
    remote_model: String,
    remote_version: String,
    remote_active: AtomicBool,
    dimensions: AtomicUsize,
    fallback_pending: AtomicBool,
    warned: AtomicBool,
    hashed: HashedEmbedder,
}

impl ProviderEmbedder {
    /// 构造远程 embedder；HTTP 客户端构建失败时返回 [`LlmError`]。
    ///
    /// # Errors
    ///
    /// 客户端构建失败（配置/证书等）。
    pub fn new(
        config: EmbeddingsConfig,
        tokens: Arc<dyn TokenSource>,
        sleeper: Arc<dyn Sleeper>,
    ) -> Result<Self, LlmError> {
        let remote_model = config.model.clone();
        let client = OpenAiEmbeddings::new(config, tokens, sleeper)?;
        Ok(Self {
            backend: Some(Arc::new(client)),
            remote_model,
            remote_version: PROVIDER_EMBEDDER_VERSION.to_owned(),
            remote_active: AtomicBool::new(true),
            dimensions: AtomicUsize::new(0),
            fallback_pending: AtomicBool::new(false),
            warned: AtomicBool::new(false),
            hashed: HashedEmbedder::new(),
        })
    }

    /// 纯哈希 embedder，用于 provider 不支持 embeddings（如 Anthropic）。
    ///
    /// 第一次读取回退原因时返回 `embedding_unavailable`，使宿主仍能写一条
    /// 审计事件；向量本身与 [`HashedEmbedder`] 完全一致。
    #[must_use]
    pub fn hashed_only() -> Self {
        Self {
            backend: None,
            remote_model: String::new(),
            remote_version: String::new(),
            remote_active: AtomicBool::new(false),
            dimensions: AtomicUsize::new(HASHED_DIMENSIONS),
            fallback_pending: AtomicBool::new(true),
            warned: AtomicBool::new(true),
            hashed: HashedEmbedder::new(),
        }
    }

    fn record_fallback(&self, reason: &str) {
        if !self.warned.swap(true, Ordering::Relaxed) {
            eprintln!("witcode: {reason}; falling back to hashed embeddings");
        }
        self.fallback_pending.store(true, Ordering::Relaxed);
        self.remote_active.store(false, Ordering::Relaxed);
        self.dimensions.store(HASHED_DIMENSIONS, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn with_backend(backend: Arc<dyn EmbeddingBackend>, model: &str) -> Self {
        Self {
            backend: Some(backend),
            remote_model: model.to_owned(),
            remote_version: PROVIDER_EMBEDDER_VERSION.to_owned(),
            remote_active: AtomicBool::new(true),
            dimensions: AtomicUsize::new(0),
            fallback_pending: AtomicBool::new(false),
            warned: AtomicBool::new(false),
            hashed: HashedEmbedder::new(),
        }
    }
}

impl Embedder for ProviderEmbedder {
    fn model(&self) -> &str {
        if self.remote_active.load(Ordering::Relaxed) {
            &self.remote_model
        } else {
            HASHED_MODEL
        }
    }

    fn version(&self) -> &str {
        if self.remote_active.load(Ordering::Relaxed) {
            &self.remote_version
        } else {
            HASHED_VERSION
        }
    }

    fn dimensions(&self) -> usize {
        self.dimensions.load(Ordering::Relaxed)
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        if let Some(backend) = &self.backend {
            let input = [text.to_owned()];
            match backend.embed(&input) {
                Ok(mut vectors)
                    if vectors.len() == 1
                        && !vectors[0].is_empty()
                        && vectors[0].iter().all(|value| value.is_finite()) =>
                {
                    let vector = vectors.remove(0);
                    self.remote_active.store(true, Ordering::Relaxed);
                    self.dimensions.store(vector.len(), Ordering::Relaxed);
                    self.warned.store(false, Ordering::Relaxed);
                    return vector;
                }
                Ok(_) => self.record_fallback("embedding response contained no usable vector"),
                Err(error) => self.record_fallback(&format!("embedding request failed: {error}")),
            }
        }
        self.hashed.embed(text)
    }

    fn take_fallback_event(&self) -> Option<String> {
        self.fallback_pending
            .swap(false, Ordering::Relaxed)
            .then(|| EMBEDDING_FALLBACK_REASON.to_owned())
    }
}

/// Process-wide memory runtime shared by the engine and Tauri commands.
pub struct MemoryRuntime {
    store: Arc<Mutex<MemoryStore>>,
    policy: Mutex<MemoryPolicy>,
    incognito: Mutex<HashMap<String, bool>>,
}

impl MemoryRuntime {
    /// Opens the store below `root` (`<root>/memory/memory.json`).
    ///
    /// A store that cannot be opened is a hard error: silently continuing with
    /// an in-memory fallback would lose records the user believes are durable.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, MemoryError> {
        let store = MemoryStore::open(root.as_ref())?;
        let policy = store.policy().clone();
        Ok(Self::from_parts(store, policy))
    }

    /// Wraps an already-open store (tests and hosts with custom roots).
    pub fn from_store(store: MemoryStore) -> Self {
        let policy = store.policy().clone();
        Self::from_parts(store, policy)
    }

    fn from_parts(store: MemoryStore, policy: MemoryPolicy) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            policy: Mutex::new(policy),
            incognito: Mutex::new(HashMap::new()),
        }
    }

    /// Shared store handle for host commands.
    pub fn store(&self) -> Arc<Mutex<MemoryStore>> {
        Arc::clone(&self.store)
    }

    /// Runs `f` under the store lock.
    ///
    /// Preferred by the host: it avoids holding a guard derived from a
    /// temporary `Arc` and keeps lock scope explicit.
    pub fn with_store<T>(&self, f: impl FnOnce(&mut MemoryStore) -> T) -> T {
        let mut store = lock(&self.store);
        f(&mut store)
    }

    /// Current policy snapshot.
    pub fn policy(&self) -> MemoryPolicy {
        lock(&self.policy).clone()
    }

    /// Replaces the store embedder (remote provider, hashed fallback, ...).
    ///
    /// Matching persisted vectors are reloaded; records written with another
    /// model/version are re-embedded lazily by the next recall/put.
    pub fn set_embedder(&self, embedder: Box<dyn Embedder>) {
        lock(&self.store).set_embedder(embedder);
    }

    /// Takes the embedder's one-shot degraded-mode reason, if any.
    ///
    /// The engine turns this into a `memory/policy` audit event; it never
    /// aborts a turn.
    pub fn take_embedding_fallback(&self) -> Option<String> {
        lock(&self.store).take_embedder_fallback()
    }

    /// Persists a new policy and mirrors it in memory.
    pub fn set_policy(&self, policy: MemoryPolicy) -> Result<(), MemoryError> {
        {
            let mut store = lock(&self.store);
            store.set_policy(policy.clone())?;
        }
        *lock(&self.policy) = policy;
        Ok(())
    }

    /// Whether `session_id` runs incognito.
    ///
    /// An explicit per-session choice wins; otherwise the policy default
    /// applies, so `incognito_default` protects every new session until the
    /// user opts out.
    pub fn is_incognito(&self, session_id: &str) -> bool {
        let explicit = lock(&self.incognito).get(session_id).copied();
        explicit.unwrap_or_else(|| self.policy().incognito_default)
    }

    /// Enables/disables incognito for one session.
    ///
    /// The explicit value is retained even when it equals the policy default,
    /// so turning incognito off under `incognito_default = true` sticks.
    pub fn set_incognito(&self, session_id: &str, enabled: bool) {
        lock(&self.incognito).insert(session_id.to_owned(), enabled);
    }

    /// Effective extraction mode after applying `require_review`.
    pub fn extract_mode(&self) -> ExtractMode {
        let policy = self.policy();
        match policy.auto_extract {
            MemoryAutoExtract::Off => ExtractMode::Off,
            MemoryAutoExtract::Auto if !policy.require_review => ExtractMode::Auto,
            _ => ExtractMode::Ask,
        }
    }

    /// Recalls memories for the latest user message.
    ///
    /// Returns an empty outcome for incognito sessions and for disabled
    /// policies; the caller still decides whether to log a `retrieved` event.
    pub fn recall_for_turn(
        &self,
        session_id: &str,
        workspace_key: Option<&str>,
        query: &str,
    ) -> RecallOutcome {
        if self.is_incognito(session_id) || query.trim().is_empty() {
            return RecallOutcome {
                recalled: Vec::new(),
                injection: None,
            };
        }
        let policy = self.policy();
        if policy.inject_top_k == 0 {
            return RecallOutcome {
                recalled: Vec::new(),
                injection: None,
            };
        }
        let context = recall_context(session_id, workspace_key, &policy);
        let store = lock(&self.store);
        let recalled = store.recall(
            query,
            context,
            usize::try_from(policy.inject_top_k).unwrap_or(usize::MAX),
            policy.min_score,
        );
        drop(store);
        if recalled.is_empty() {
            return RecallOutcome {
                recalled,
                injection: None,
            };
        }
        let injection = build_injection(&recalled, MEMORY_INJECTION_TOKENS);
        if injection.refs.is_empty() {
            return RecallOutcome {
                recalled,
                injection: None,
            };
        }
        RecallOutcome {
            recalled,
            injection: Some(InjectionSnippet {
                text: injection.text,
                refs: injection.refs,
                tokens_estimated: injection.tokens_estimated,
            }),
        }
    }

    /// Extracts candidates/records from the turn's messages.
    ///
    /// `messages` are `(role, content)` pairs in chronological order. Nothing
    /// is written for incognito sessions or with an `off` policy.
    pub fn extract_after_turn(
        &self,
        session_id: &str,
        workspace_key: Option<&str>,
        messages: &[(String, String)],
    ) -> ExtractOutcome {
        let mode = self.extract_mode();
        if mode == ExtractMode::Off || self.is_incognito(session_id) || messages.is_empty() {
            return ExtractOutcome {
                mode: if self.is_incognito(session_id) {
                    ExtractMode::Off
                } else {
                    mode
                },
                candidates: Vec::new(),
                confirmed: Vec::new(),
            };
        }
        let policy = self.policy();
        let context = MemoryContext {
            session_id,
            scope_key: workspace_key,
        };
        let prepared: Vec<MemoryMessage> = messages
            .iter()
            .map(|(role, content)| memory_message(role, content, &context))
            .collect();
        let mut extracted = extract_candidates(&prepared, &policy);
        // A disabled scope must not be written even if the heuristic emits it.
        extracted.retain(|candidate| policy.scope_enabled(candidate.record.scope));
        if extracted.is_empty() {
            return ExtractOutcome {
                mode,
                candidates: Vec::new(),
                confirmed: Vec::new(),
            };
        }
        if mode == ExtractMode::Auto {
            let mut store = lock(&self.store);
            let mut confirmed = Vec::new();
            for candidate in extracted.drain(..) {
                match store.put(candidate.record) {
                    Ok(record) => confirmed.push(record),
                    Err(error) => {
                        eprintln!("witcode: memory auto-write rejected: {error}");
                    }
                }
            }
            return ExtractOutcome {
                mode,
                candidates: Vec::new(),
                confirmed,
            };
        }
        let mut store = lock(&self.store);
        let mut candidates = Vec::new();
        for candidate in extracted.drain(..) {
            match store.add_candidate(candidate.clone()) {
                Ok(()) => candidates.push(candidate),
                Err(error) => {
                    eprintln!("witcode: memory candidate rejected: {error}");
                }
            }
        }
        ExtractOutcome {
            mode,
            candidates,
            confirmed: Vec::new(),
        }
    }

    /// Two-way conversion used by the `memory_write` tool sink.
    pub fn write_from_tool(
        &self,
        input: MemoryWriteInput,
    ) -> Result<MemoryRecord, MemorySinkError> {
        if self.is_incognito(&input.session_id) {
            return Err(MemorySinkError::Unavailable(
                "the session is incognito; memory writes are disabled".to_owned(),
            ));
        }
        let policy = self.policy();
        let scope = to_scope(input.scope);
        if !policy.scope_enabled(scope) {
            return Err(MemorySinkError::Invalid(format!(
                "scope `{}` is disabled by the memory policy",
                input.scope.as_str()
            )));
        }
        let record = record_from_tool(input)?;
        let mut store = lock(&self.store);
        store.put(record).map_err(map_memory_error)
    }
}

/// [`MemorySink`] adapter for the engine's runtime.
pub struct RuntimeMemorySink {
    runtime: Arc<MemoryRuntime>,
}

impl RuntimeMemorySink {
    /// Creates a sink over `runtime`.
    pub fn new(runtime: Arc<MemoryRuntime>) -> Self {
        Self { runtime }
    }
}

impl MemorySink for RuntimeMemorySink {
    fn remember(&self, input: MemoryWriteInput) -> Result<MemoryWriteReceipt, MemorySinkError> {
        let record = self.runtime.write_from_tool(input)?;
        Ok(MemoryWriteReceipt {
            memory_id: record.memory_id.clone(),
            scope: scope_name(record.scope).to_owned(),
            kind: kind_name(record.kind).to_owned(),
            status: "active".to_owned(),
        })
    }
}

// ---------------------------------------------------------------------------
// Core adapters
// ---------------------------------------------------------------------------

/// Context needed to build core memory messages/records for one session.
struct MemoryContext<'a> {
    session_id: &'a str,
    scope_key: Option<&'a str>,
}

fn recall_context(
    session_id: &str,
    workspace_key: Option<&str>,
    policy: &MemoryPolicy,
) -> RecallContext {
    RecallContext {
        scopes: policy.enabled_scopes(),
        scope_key: workspace_key.map(str::to_owned),
        session_id: Some(session_id.to_owned()),
        kinds: Vec::new(),
    }
}

fn memory_message(role: &str, content: &str, context: &MemoryContext<'_>) -> MemoryMessage {
    MemoryMessage {
        role: role.to_owned(),
        text: content.to_owned(),
        message_id: None,
        session_id: Some(context.session_id.to_owned()),
        scope: None,
        scope_key: context.scope_key.map(str::to_owned),
    }
}

fn to_scope(scope: MemoryWriteScope) -> MemoryScope {
    match scope {
        MemoryWriteScope::User => MemoryScope::User,
        MemoryWriteScope::Project => MemoryScope::Project,
        MemoryWriteScope::Workspace => MemoryScope::Workspace,
        MemoryWriteScope::Local => MemoryScope::Local,
    }
}

fn to_kind(kind: MemoryWriteKind) -> witcode_core::memory::MemoryKind {
    use witcode_core::memory::MemoryKind;
    match kind {
        MemoryWriteKind::Preference => MemoryKind::Preference,
        MemoryWriteKind::Fact => MemoryKind::Fact,
        MemoryWriteKind::Decision => MemoryKind::Decision,
        MemoryWriteKind::Convention => MemoryKind::Convention,
        MemoryWriteKind::Episode => MemoryKind::Episode,
    }
}

fn record_from_tool(input: MemoryWriteInput) -> Result<MemoryRecord, MemorySinkError> {
    use witcode_core::memory::MemorySource;

    let scope = to_scope(input.scope);
    let kind = to_kind(input.kind);
    let scope_key_required = matches!(scope, MemoryScope::Project | MemoryScope::Workspace);
    if scope_key_required && input.scope_key.as_deref().unwrap_or("").trim().is_empty() {
        return Err(MemorySinkError::Invalid(format!(
            "scope `{}` requires a workspace key",
            input.scope.as_str()
        )));
    }
    let mut record = MemoryRecord::new(
        scope,
        kind,
        input.content,
        f64::from(input.importance),
        durability_for(input.kind),
    );
    record.scope_key = input.scope_key;
    record.tags = input.tags;
    record.source = MemorySource {
        session_id: Some(input.session_id),
        message_ids: Vec::new(),
        artifact_ref: None,
    };
    Ok(record)
}

fn durability_for(kind: MemoryWriteKind) -> witcode_core::memory::MemoryDurability {
    use witcode_core::memory::MemoryDurability;
    match kind {
        MemoryWriteKind::Preference => MemoryDurability::Permanent,
        MemoryWriteKind::Convention | MemoryWriteKind::Decision | MemoryWriteKind::Fact => {
            MemoryDurability::Long
        }
        MemoryWriteKind::Episode => MemoryDurability::Session,
    }
}

fn map_memory_error(error: MemoryError) -> MemorySinkError {
    match error {
        MemoryError::SecretDetected { .. } => MemorySinkError::SecretDetected(error.to_string()),
        other => MemorySinkError::Invalid(other.to_string()),
    }
}

fn scope_name(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::User => "user",
        MemoryScope::Project => "project",
        MemoryScope::Workspace => "workspace",
        MemoryScope::Local => "local",
    }
}

fn kind_name(kind: witcode_core::memory::MemoryKind) -> &'static str {
    use witcode_core::memory::MemoryKind;
    match kind {
        MemoryKind::Preference => "preference",
        MemoryKind::Fact => "fact",
        MemoryKind::Decision => "decision",
        MemoryKind::Convention => "convention",
        MemoryKind::Episode => "episode",
    }
}

/// Workspace key shared with the desktop host and the memory tool.
pub fn workspace_key(root: &Path) -> String {
    tool_workspace_key(root)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use witcode_core::memory::{MemoryAutoExtract, MemoryPolicy, MemoryScope, MemoryStatus};

    fn runtime() -> (tempfile::TempDir, MemoryRuntime) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = MemoryRuntime::open(dir.path().join("memory")).expect("runtime");
        (dir, runtime)
    }

    #[test]
    fn incognito_default_applies_until_explicitly_disabled() {
        let (_dir, runtime) = runtime();
        let policy = MemoryPolicy {
            incognito_default: true,
            ..MemoryPolicy::default()
        };
        runtime.set_policy(policy).expect("policy");
        assert!(runtime.is_incognito("s1"));
        runtime.set_incognito("s1", false);
        assert!(!runtime.is_incognito("s1"));
        assert!(
            runtime.is_incognito("s2"),
            "default still applies to others"
        );
        runtime.set_incognito("s2", true);
        assert!(runtime.is_incognito("s2"));
    }

    #[test]
    fn tool_writes_fail_closed_for_incognito_and_disabled_scopes() {
        let (_dir, runtime) = runtime();
        let input = |session: &str, scope: MemoryWriteScope| MemoryWriteInput {
            content: "prefer small commits".to_owned(),
            scope,
            kind: MemoryWriteKind::Preference,
            tags: Vec::new(),
            importance: 0.5,
            session_id: session.to_owned(),
            scope_key: Some("key".to_owned()),
        };

        runtime.set_incognito("incognito", true);
        assert!(matches!(
            runtime.write_from_tool(input("incognito", MemoryWriteScope::User)),
            Err(MemorySinkError::Unavailable(_))
        ));

        let policy = MemoryPolicy {
            scopes_enabled: vec![MemoryScope::User],
            ..MemoryPolicy::default()
        };
        runtime.set_policy(policy).expect("policy");
        assert!(matches!(
            runtime.write_from_tool(input("visible", MemoryWriteScope::Project)),
            Err(MemorySinkError::Invalid(_))
        ));
        let stored = runtime
            .write_from_tool(input("visible", MemoryWriteScope::User))
            .expect("user write");
        assert_eq!(stored.scope, MemoryScope::User);
        assert_eq!(stored.status(), MemoryStatus::Active);
    }

    #[test]
    fn ask_and_auto_modes_are_derived_from_policy() {
        let (_dir, runtime) = runtime();
        let policy = MemoryPolicy {
            auto_extract: MemoryAutoExtract::Off,
            ..MemoryPolicy::default()
        };
        runtime.set_policy(policy).expect("off");
        assert_eq!(runtime.extract_mode(), ExtractMode::Off);

        let policy = MemoryPolicy {
            auto_extract: MemoryAutoExtract::Auto,
            ..MemoryPolicy::default()
        };
        runtime.set_policy(policy).expect("auto");
        assert_eq!(runtime.extract_mode(), ExtractMode::Auto);

        let policy = MemoryPolicy {
            auto_extract: MemoryAutoExtract::Auto,
            require_review: true,
            ..MemoryPolicy::default()
        };
        runtime.set_policy(policy).expect("auto+review");
        assert_eq!(runtime.extract_mode(), ExtractMode::Ask);
    }

    #[test]
    fn extraction_persists_candidates_in_ask_mode() {
        let (_dir, runtime) = runtime();
        let outcome = runtime.extract_after_turn(
            "s1",
            Some("key"),
            &[(
                "user".to_owned(),
                "always run cargo fmt before committing".to_owned(),
            )],
        );
        assert_eq!(outcome.mode, ExtractMode::Ask);
        assert_eq!(outcome.candidates.len(), 1);
        assert_eq!(runtime.with_store(|store| store.list_candidates().len()), 1);
    }

    #[test]
    fn incognito_extraction_is_zero_write() {
        let (_dir, runtime) = runtime();
        runtime.set_incognito("s1", true);
        let outcome = runtime.extract_after_turn(
            "s1",
            Some("key"),
            &[(
                "user".to_owned(),
                "always run cargo fmt before committing".to_owned(),
            )],
        );
        assert_eq!(outcome.mode, ExtractMode::Off);
        assert!(outcome.candidates.is_empty());
        assert!(outcome.confirmed.is_empty());
        assert_eq!(runtime.with_store(|store| store.list_candidates().len()), 0);
    }

    // -----------------------------------------------------------------------
    // P18: provider embedder
    // -----------------------------------------------------------------------

    struct ScriptedBackend {
        responses: Mutex<Vec<Result<Vec<f32>, LlmError>>>,
    }

    impl ScriptedBackend {
        fn new(responses: Vec<Result<Vec<f32>, LlmError>>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(responses),
            })
        }
    }

    impl EmbeddingBackend for ScriptedBackend {
        fn embed(&self, _input: &[String]) -> Result<Vec<Vec<f32>>, LlmError> {
            let mut responses = self.responses.lock().expect("responses");
            let next = responses.remove(0);
            next.map(|vector| vec![vector])
        }
    }

    #[test]
    fn provider_embedder_learns_dimensions_from_the_first_response() {
        let backend = ScriptedBackend::new(vec![Ok(vec![0.1, 0.2, 0.3])]);
        let embedder = ProviderEmbedder::with_backend(backend, "mock-embedding");

        assert_eq!(embedder.model(), "mock-embedding");
        assert_eq!(embedder.version(), PROVIDER_EMBEDDER_VERSION);
        assert_eq!(embedder.dimensions(), 0, "unknown before the first call");

        let vector = embedder.embed("hello");
        assert_eq!(vector, vec![0.1, 0.2, 0.3]);
        assert_eq!(embedder.dimensions(), 3);
        assert_eq!(embedder.take_fallback_event(), None);
    }

    #[test]
    fn provider_embedder_falls_back_to_hashes_and_reports_once() {
        let backend = ScriptedBackend::new(vec![
            Err(LlmError::transport("offline")),
            Err(LlmError::transport("still offline")),
        ]);
        let embedder = ProviderEmbedder::with_backend(backend, "mock-embedding");

        let vector = embedder.embed("hello");
        assert_eq!(vector.len(), HASHED_DIMENSIONS);
        assert_eq!(embedder.model(), HASHED_MODEL);
        assert_eq!(embedder.version(), HASHED_VERSION);
        assert_eq!(embedder.dimensions(), HASHED_DIMENSIONS);
        assert_eq!(
            embedder.take_fallback_event().as_deref(),
            Some(EMBEDDING_FALLBACK_REASON)
        );
        assert_eq!(embedder.take_fallback_event(), None);

        // A later query still degrades without another one-shot event.
        assert_eq!(embedder.embed("again").len(), HASHED_DIMENSIONS);
        assert_eq!(
            embedder.take_fallback_event().as_deref(),
            Some("embedding_unavailable")
        );
    }

    #[test]
    fn provider_embedder_recovers_after_a_failure() {
        let backend = ScriptedBackend::new(vec![
            Err(LlmError::transport("offline")),
            Ok(vec![1.0, 0.0, 0.0, 0.0]),
        ]);
        let embedder = ProviderEmbedder::with_backend(backend, "mock-embedding");

        assert_eq!(embedder.embed("first").len(), HASHED_DIMENSIONS);
        assert!(embedder.take_fallback_event().is_some());

        assert_eq!(embedder.embed("second"), vec![1.0, 0.0, 0.0, 0.0]);
        assert_eq!(embedder.model(), "mock-embedding");
        assert_eq!(embedder.dimensions(), 4);
        assert_eq!(embedder.take_fallback_event(), None);
    }

    #[test]
    fn hashed_only_embedder_is_stable_and_reports_once() {
        let embedder = ProviderEmbedder::hashed_only();
        assert_eq!(embedder.model(), HASHED_MODEL);
        assert_eq!(embedder.version(), HASHED_VERSION);
        assert_eq!(embedder.dimensions(), HASHED_DIMENSIONS);
        assert_eq!(
            embedder.embed("hello"),
            HashedEmbedder::new().embed("hello")
        );
        assert_eq!(
            embedder.take_fallback_event().as_deref(),
            Some(EMBEDDING_FALLBACK_REASON)
        );
        assert_eq!(embedder.take_fallback_event(), None);
    }

    #[test]
    fn runtime_set_embedder_and_fallback_are_exposed() {
        let (_dir, runtime) = runtime();
        runtime.set_embedder(Box::new(ProviderEmbedder::hashed_only()));
        assert_eq!(
            runtime.take_embedding_fallback().as_deref(),
            Some(EMBEDDING_FALLBACK_REASON)
        );
        assert_eq!(runtime.take_embedding_fallback(), None);
    }
}

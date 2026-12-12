//! 长期记忆存储（JSON 持久化 + 向量文件 + 召回）。
//!
//! 存储布局（decision 0016 §2）：
//!
//! - `<root>/memory.json`：策略、记录、候选；同目录临时文件 + rename 原子写；
//! - `<root>/vectors/<memory_id>.json`：每个记录一份 embedding 向量。
//!
//! 记忆库只是索引；`memory/*` 事件由宿主写入会话日志。本模块不依赖
//! async，也不执行工具或网络调用。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::embed::{cosine_similarity, is_valid_vector, Embedder, HashedEmbedder, StoredVector};
use super::types::{
    normalize_record, now_rfc3339, scan_record_secrets, validate_record_shape, MemoryCandidate,
    MemoryEmbedding, MemoryError, MemoryFilter, MemoryPolicy, MemoryRecord, MemoryScope,
    MemoryStatus, RecallContext, RecalledMemory,
};

const STORE_FILE: &str = "memory.json";
const VECTOR_DIR: &str = "vectors";
const STORE_VERSION: u32 = 1;
const COSINE_WEIGHT: f64 = 0.7;
const KEYWORD_WEIGHT: f64 = 0.3;

#[derive(Debug, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default = "default_store_version")]
    version: u32,
    #[serde(default)]
    policy: MemoryPolicy,
    #[serde(default)]
    records: Vec<MemoryRecord>,
    #[serde(default)]
    candidates: Vec<MemoryCandidate>,
}

fn default_store_version() -> u32 {
    STORE_VERSION
}

/// 长期记忆库。
///
/// 所有变更方法在返回 `Ok` 前已完成原子持久化；返回 `Err` 时内存与磁盘
/// 保持一致（向量文件是派生数据，失败时可能留下可重建的孤儿文件）。
pub struct MemoryStore {
    root: PathBuf,
    policy: MemoryPolicy,
    records: BTreeMap<String, MemoryRecord>,
    candidates: Vec<MemoryCandidate>,
    embedder: Box<dyn Embedder>,
    vectors: HashMap<String, Vec<f32>>,
}

impl MemoryStore {
    /// 打开（或初始化）记忆库；默认使用 [`HashedEmbedder`]。
    pub fn open(root: impl AsRef<Path>) -> Result<Self, MemoryError> {
        Self::open_with_embedder(root, Box::new(HashedEmbedder::new()))
    }

    /// 使用指定 embedder 打开记忆库；已存向量若模型/版本/维度不符会被忽略，
    /// 调用方随后应调用 [`MemoryStore::rebuild_vectors`]。
    pub fn open_with_embedder(
        root: impl AsRef<Path>,
        embedder: Box<dyn Embedder>,
    ) -> Result<Self, MemoryError> {
        let root = root.as_ref().to_path_buf();
        let vectors_dir = root.join(VECTOR_DIR);
        fs::create_dir_all(&vectors_dir).map_err(|source| MemoryError::Io {
            path: vectors_dir,
            source,
        })?;

        let store_path = root.join(STORE_FILE);
        let file = match fs::read(&store_path) {
            Ok(bytes) => {
                let file: StoreFile = serde_json::from_slice(&bytes).map_err(|error| {
                    MemoryError::Corrupt(format!("{}: {error}", store_path.display()))
                })?;
                if file.version != STORE_VERSION {
                    return Err(MemoryError::UnsupportedVersion(file.version));
                }
                file
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoreFile {
                version: STORE_VERSION,
                policy: MemoryPolicy::default(),
                records: Vec::new(),
                candidates: Vec::new(),
            },
            Err(source) => {
                return Err(MemoryError::Io {
                    path: store_path,
                    source,
                })
            }
        };

        file.policy.validate()?;

        let mut store = Self {
            root,
            policy: file.policy,
            records: BTreeMap::new(),
            candidates: Vec::new(),
            embedder,
            vectors: HashMap::new(),
        };

        for record in file.records {
            if let Err(error) = validate_record_shape(&record) {
                return Err(MemoryError::Corrupt(format!(
                    "record `{}` is invalid: {error}",
                    record.memory_id
                )));
            }
            if store
                .records
                .insert(record.memory_id.clone(), record)
                .is_some()
            {
                return Err(MemoryError::Corrupt(
                    "duplicate memory_id in store".to_owned(),
                ));
            }
        }

        for candidate in file.candidates {
            if candidate.candidate_id.trim().is_empty() {
                return Err(MemoryError::Corrupt(
                    "memory candidate has an empty candidate_id".to_owned(),
                ));
            }
            if let Err(error) = validate_record_shape(&candidate.record) {
                return Err(MemoryError::Corrupt(format!(
                    "candidate `{}` is invalid: {error}",
                    candidate.candidate_id
                )));
            }
            if !candidate.confidence.is_finite() || !(0.0..=1.0).contains(&candidate.confidence) {
                return Err(MemoryError::Corrupt(format!(
                    "candidate `{}` has invalid confidence {}",
                    candidate.candidate_id, candidate.confidence
                )));
            }
            if store
                .candidates
                .iter()
                .any(|existing| existing.candidate_id == candidate.candidate_id)
            {
                return Err(MemoryError::Corrupt(format!(
                    "duplicate candidate id `{}`",
                    candidate.candidate_id
                )));
            }
            if store.records.contains_key(&candidate.record.memory_id) {
                return Err(MemoryError::Corrupt(format!(
                    "candidate `{}` duplicates record `{}`",
                    candidate.candidate_id, candidate.record.memory_id
                )));
            }
            store.candidates.push(candidate);
        }

        store.load_vectors();
        Ok(store)
    }

    /// 记忆根目录。
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 当前策略。
    #[must_use]
    pub fn policy(&self) -> &MemoryPolicy {
        &self.policy
    }

    /// 替换策略并持久化；非法策略不会改变当前状态。
    pub fn set_policy(&mut self, policy: MemoryPolicy) -> Result<(), MemoryError> {
        policy.validate()?;
        let previous = std::mem::replace(&mut self.policy, policy);
        if let Err(error) = self.persist_state() {
            self.policy = previous;
            return Err(error);
        }
        Ok(())
    }

    /// 记录数量（包含已遗忘/被取代的记录）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// 是否没有任何记录。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// 按 id 读取记录（包含已遗忘/被取代的记录）。
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&MemoryRecord> {
        self.records.get(id)
    }

    /// 列出满足过滤条件的记录；按 `created_at`、`memory_id` 升序。
    #[must_use]
    pub fn list(&self, filter: MemoryFilter) -> Vec<&MemoryRecord> {
        let mut records: Vec<&MemoryRecord> = self
            .records
            .values()
            .filter(|record| record_matches_filter(record, &filter))
            .collect();
        records.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.memory_id.cmp(&right.memory_id))
        });
        records
    }

    /// 写入一条 Active 记录；`memory_id`/`created_at` 为空时自动补齐。
    ///
    /// 若记录的 `supersedes` 非空，存储层同时把旧记录的 `superseded_by`
    /// 指向新记录（等价于 [`MemoryStore::supersede`] 的版本链维护）。
    pub fn put(&mut self, record: MemoryRecord) -> Result<MemoryRecord, MemoryError> {
        self.insert_record(record)
    }

    /// 取代一组旧记录：旧记录保留、写入 `superseded_by`，不参与召回。
    pub fn supersede(
        &mut self,
        old_ids: &[String],
        mut new: MemoryRecord,
    ) -> Result<MemoryRecord, MemoryError> {
        new.supersedes.extend(old_ids.iter().cloned());
        self.insert_record(new)
    }

    /// 软删除：写入 `forgotten_at`，记录与日志保留。
    pub fn forget(&mut self, id: &str) -> Result<(), MemoryError> {
        let Some(record) = self.get(id) else {
            return Err(MemoryError::NotFound(id.to_owned()));
        };
        if record.forgotten_at.is_some() {
            return Ok(());
        }

        if let Some(record) = self.records.get_mut(id) {
            record.forgotten_at = Some(now_rfc3339());
        }
        if let Err(error) = self.persist_state() {
            if let Some(record) = self.records.get_mut(id) {
                record.forgotten_at = None;
            }
            return Err(error);
        }
        Ok(())
    }

    /// 级联遗忘某个作用域；`scope_key` 为空表示该作用域全部记录。
    ///
    /// 返回新遗忘的记录数。同作用域的待审核候选一并移除，避免确认后复活。
    pub fn forget_scope(
        &mut self,
        scope: MemoryScope,
        scope_key: &str,
    ) -> Result<usize, MemoryError> {
        let key = scope_key.trim();
        let now = now_rfc3339();
        let ids: Vec<String> = self
            .records
            .values()
            .filter(|record| {
                record.scope == scope
                    && record.forgotten_at.is_none()
                    && scope_key_matches(record, key)
            })
            .map(|record| record.memory_id.clone())
            .collect();

        let candidates_changed = self.candidates.iter().any(|candidate| {
            candidate.record.scope == scope && scope_key_matches(&candidate.record, key)
        });
        let candidates_before = candidates_changed.then(|| self.candidates.clone());

        for id in &ids {
            if let Some(record) = self.records.get_mut(id) {
                record.forgotten_at = Some(now.clone());
            }
        }
        if candidates_changed {
            self.candidates.retain(|candidate| {
                !(candidate.record.scope == scope && scope_key_matches(&candidate.record, key))
            });
        }

        if ids.is_empty() && !candidates_changed {
            return Ok(0);
        }

        if let Err(error) = self.persist_state() {
            for id in &ids {
                if let Some(record) = self.records.get_mut(id) {
                    record.forgotten_at = None;
                }
            }
            if let Some(candidates) = candidates_before {
                self.candidates = candidates;
            }
            return Err(error);
        }
        Ok(ids.len())
    }

    /// 记录一次访问（access_count / last_accessed_at）。
    pub fn mark_accessed(&mut self, ids: &[String]) -> Result<usize, MemoryError> {
        let now = now_rfc3339();
        let mut previous = Vec::new();
        for id in ids {
            if let Some(record) = self.records.get_mut(id) {
                previous.push((
                    id.clone(),
                    record.access_count,
                    record.last_accessed_at.clone(),
                ));
                record.access_count = record.access_count.saturating_add(1);
                record.last_accessed_at = Some(now.clone());
            }
        }
        let touched = previous.len();
        if touched == 0 {
            return Ok(0);
        }
        if let Err(error) = self.persist_state() {
            for (id, access_count, last_accessed_at) in previous {
                if let Some(record) = self.records.get_mut(&id) {
                    record.access_count = access_count;
                    record.last_accessed_at = last_accessed_at;
                }
            }
            return Err(error);
        }
        Ok(touched)
    }

    /// 增加待审核候选。
    pub fn add_candidate(&mut self, mut candidate: MemoryCandidate) -> Result<(), MemoryError> {
        candidate.record = normalize_record(candidate.record);
        validate_record_shape(&candidate.record)?;
        scan_record_secrets(&candidate.record)?;
        if candidate.candidate_id.trim().is_empty() {
            candidate.candidate_id = Uuid::now_v7().to_string();
        }
        if !candidate.confidence.is_finite() || !(0.0..=1.0).contains(&candidate.confidence) {
            return Err(MemoryError::InvalidRecord(format!(
                "candidate confidence must be within 0..=1, got {}",
                candidate.confidence
            )));
        }
        if self
            .candidates
            .iter()
            .any(|existing| existing.candidate_id == candidate.candidate_id)
        {
            return Err(MemoryError::DuplicateCandidate(candidate.candidate_id));
        }
        if self.records.contains_key(&candidate.record.memory_id) {
            return Err(MemoryError::DuplicateId(candidate.record.memory_id));
        }
        self.validate_supersedes(&candidate.record)?;

        self.candidates.push(candidate);
        if let Err(error) = self.persist_state() {
            self.candidates.pop();
            return Err(error);
        }
        Ok(())
    }

    /// 待审核候选（插入顺序）。
    #[must_use]
    pub fn list_candidates(&self) -> &[MemoryCandidate] {
        &self.candidates
    }

    /// 确认候选：原样入库为 Active 记录并移除候选。
    pub fn confirm(&mut self, candidate_id: &str) -> Result<MemoryRecord, MemoryError> {
        let position = self
            .candidates
            .iter()
            .position(|candidate| candidate.candidate_id == candidate_id)
            .ok_or_else(|| MemoryError::CandidateNotFound(candidate_id.to_owned()))?;
        let candidate = self.candidates.remove(position);
        match self.insert_record(candidate.record.clone()) {
            Ok(record) => Ok(record),
            Err(error) => {
                self.candidates.insert(position, candidate);
                Err(error)
            }
        }
    }

    /// 拒绝候选并移除。
    pub fn reject(&mut self, candidate_id: &str) -> Result<(), MemoryError> {
        let position = self
            .candidates
            .iter()
            .position(|candidate| candidate.candidate_id == candidate_id)
            .ok_or_else(|| MemoryError::CandidateNotFound(candidate_id.to_owned()))?;
        let candidate = self.candidates.remove(position);
        if let Err(error) = self.persist_state() {
            self.candidates.insert(position, candidate);
            return Err(error);
        }
        Ok(())
    }

    /// 召回：余弦 * 0.7 + 关键词命中 * 0.3，过滤遗忘/被取代记录。
    ///
    /// `ctx.scopes` 为空表示全部作用域；`ctx.scope_key` 绑定 project/workspace，
    /// `ctx.session_id` 绑定 local。空查询直接返回空结果。
    #[must_use]
    pub fn recall(
        &self,
        query: &str,
        ctx: RecallContext,
        top_k: usize,
        min_score: f64,
    ) -> Vec<RecalledMemory> {
        if top_k == 0 || query.trim().is_empty() {
            return Vec::new();
        }

        let query_vector = self.embedder.embed(query);
        let terms = query_terms(query);
        let threshold = if min_score.is_finite() {
            min_score
        } else {
            0.0
        };
        let mut hits = Vec::new();

        for record in self.records.values() {
            if !record.is_recallable() || !recall_scope_matches(record, &ctx) {
                continue;
            }
            if !ctx.kinds.is_empty() && !ctx.kinds.contains(&record.kind) {
                continue;
            }

            let vector = self
                .vectors
                .get(&record.memory_id)
                .filter(|vector| vector.len() == query_vector.len())
                .cloned()
                .unwrap_or_else(|| self.embedder.embed(&record.content));
            let cosine = cosine_similarity(&query_vector, &vector);
            let (matched_terms, keyword_score) = keyword_score(record, &terms);
            let score = (cosine * COSINE_WEIGHT + keyword_score * KEYWORD_WEIGHT).clamp(0.0, 1.0);
            if score < threshold {
                continue;
            }

            hits.push(RecalledMemory {
                vector_ref: record
                    .embedding
                    .as_ref()
                    .map(|embedding| embedding.vector_ref.clone())
                    .unwrap_or_default(),
                record: record.clone(),
                score,
                matched_terms,
            });
        }

        hits.sort_by(|left, right| {
            right
                .score
                .total_cmp(&left.score)
                .then_with(|| left.record.memory_id.cmp(&right.record.memory_id))
        });
        hits.truncate(top_k);
        hits
    }

    /// 用当前 embedder 重建所有可召回记录的向量；返回重建条数。
    pub fn rebuild_vectors(&mut self) -> Result<usize, MemoryError> {
        let ids: Vec<String> = self
            .records
            .values()
            .filter(|record| record.is_recallable())
            .map(|record| record.memory_id.clone())
            .collect();

        let mut previous = Vec::with_capacity(ids.len());
        let mut rebuilt = 0;
        for id in ids {
            let Some(record) = self.records.get(&id) else {
                continue;
            };
            let content = record.content.clone();
            previous.push((id.clone(), record.embedding.clone()));

            // 远程 embedder 的维度可能在首次调用后才已知，先 embed 再读。
            let vector = self.embedder.embed(&content);
            let dimensions = self.embedder.dimensions();
            if !is_valid_vector(&vector, dimensions) {
                return Err(MemoryError::InvalidVector(format!(
                    "embedder returned {} values, expected {dimensions}",
                    vector.len()
                )));
            }
            let stored = StoredVector {
                model: self.embedder.model().to_owned(),
                version: self.embedder.version().to_owned(),
                dimensions,
                vector: vector.clone(),
            };
            let bytes = serde_json::to_vec(&stored)?;
            write_atomic(&self.vector_path(&id), &bytes)?;

            if let Some(record) = self.records.get_mut(&id) {
                record.embedding = Some(MemoryEmbedding {
                    model: self.embedder.model().to_owned(),
                    version: self.embedder.version().to_owned(),
                    vector_ref: vector_ref(&id),
                });
            }
            self.vectors.insert(id, vector);
            rebuilt += 1;
        }

        if rebuilt > 0 {
            if let Err(error) = self.persist_state() {
                for (id, embedding) in previous {
                    if let Some(record) = self.records.get_mut(&id) {
                        record.embedding = embedding;
                    }
                }
                return Err(error);
            }
        }
        Ok(rebuilt)
    }

    /// 替换 embedder，并重新加载 model/version 匹配的已存向量。
    ///
    /// 不匹配的记录在下次召回时按需重新 embedding；需要一次性重建全部向量
    /// 时调用 [`MemoryStore::rebuild_vectors`]。
    pub fn set_embedder(&mut self, embedder: Box<dyn Embedder>) {
        self.embedder = embedder;
        self.vectors.clear();
        self.load_vectors();
    }

    /// 取出并清除 embedder 的一次性回退原因。
    ///
    /// 宿主用它写 `memory/policy {fallback:"embedding_unavailable"}`；读取本
    /// 方法不会触发 embedding，也不改变召回结果。
    #[must_use]
    pub fn take_embedder_fallback(&self) -> Option<String> {
        self.embedder.take_fallback_event()
    }

    fn insert_record(&mut self, record: MemoryRecord) -> Result<MemoryRecord, MemoryError> {
        let mut record = normalize_record(record);
        validate_record_shape(&record)?;
        scan_record_secrets(&record)?;
        if self.records.contains_key(&record.memory_id) {
            return Err(MemoryError::DuplicateId(record.memory_id));
        }
        self.validate_supersedes(&record)?;

        let vector = self.embed_record(&mut record)?;

        let mut changed = Vec::new();
        for old_id in &record.supersedes {
            if let Some(old) = self.records.get_mut(old_id) {
                if old.superseded_by.as_deref() != Some(record.memory_id.as_str()) {
                    changed.push((old_id.clone(), old.superseded_by.clone()));
                    old.superseded_by = Some(record.memory_id.clone());
                }
            }
        }

        let id = record.memory_id.clone();
        self.records.insert(id.clone(), record.clone());
        self.vectors.insert(id.clone(), vector);
        if let Err(error) = self.persist_state() {
            self.records.remove(&id);
            self.vectors.remove(&id);
            let _ = fs::remove_file(self.vector_path(&id));
            for (old_id, previous) in changed {
                if let Some(old) = self.records.get_mut(&old_id) {
                    old.superseded_by = previous;
                }
            }
            return Err(error);
        }
        Ok(record)
    }

    fn validate_supersedes(&self, record: &MemoryRecord) -> Result<(), MemoryError> {
        for id in &record.supersedes {
            if id == &record.memory_id {
                return Err(MemoryError::InvalidRecord(
                    "a memory record cannot supersede itself".to_owned(),
                ));
            }
            let Some(old) = self.records.get(id) else {
                return Err(MemoryError::SupersededMissing(id.clone()));
            };
            if old.forgotten_at.is_some() {
                return Err(MemoryError::SupersededForgotten(id.clone()));
            }
            if let Some(target) = &old.superseded_by {
                if target != &record.memory_id {
                    return Err(MemoryError::InvalidRecord(format!(
                        "memory `{id}` is already superseded by `{target}`"
                    )));
                }
            }
        }
        Ok(())
    }

    fn embed_record(&mut self, record: &mut MemoryRecord) -> Result<Vec<f32>, MemoryError> {
        // 先 embed 再读维度：远程 embedder 可能在首次调用后才得知维度，
        // 或在降级到哈希向量时切换维度/模型。
        let vector = self.embedder.embed(&record.content);
        let dimensions = self.embedder.dimensions();
        if !is_valid_vector(&vector, dimensions) {
            return Err(MemoryError::InvalidVector(format!(
                "embedder returned {} values, expected {dimensions}",
                vector.len()
            )));
        }
        let stored = StoredVector {
            model: self.embedder.model().to_owned(),
            version: self.embedder.version().to_owned(),
            dimensions,
            vector: vector.clone(),
        };
        let bytes = serde_json::to_vec(&stored)?;
        write_atomic(&self.vector_path(&record.memory_id), &bytes)?;
        record.embedding = Some(MemoryEmbedding {
            model: self.embedder.model().to_owned(),
            version: self.embedder.version().to_owned(),
            vector_ref: vector_ref(&record.memory_id),
        });
        Ok(vector)
    }

    fn load_vectors(&mut self) {
        let ids: Vec<String> = self.records.keys().cloned().collect();
        for id in ids {
            if let Some(vector) = self.read_vector(&id) {
                self.vectors.insert(id, vector);
            }
        }
    }

    fn read_vector(&self, id: &str) -> Option<Vec<f32>> {
        let record = self.records.get(id)?;
        let embedding = record.embedding.as_ref()?;
        if embedding.model != self.embedder.model() || embedding.version != self.embedder.version()
        {
            return None;
        }
        let bytes = fs::read(self.vector_path(id)).ok()?;
        let stored: StoredVector = serde_json::from_slice(&bytes).ok()?;
        stored
            .matches(
                self.embedder.model(),
                self.embedder.version(),
                self.embedder.dimensions(),
            )
            .then_some(stored.vector)
    }

    fn vector_path(&self, id: &str) -> PathBuf {
        self.root.join(VECTOR_DIR).join(format!("{id}.json"))
    }

    fn persist_state(&self) -> Result<(), MemoryError> {
        let file = StoreFile {
            version: STORE_VERSION,
            policy: self.policy.clone(),
            records: self.records.values().cloned().collect(),
            candidates: self.candidates.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&file)?;
        bytes.push(b'\n');
        write_atomic(&self.root.join(STORE_FILE), &bytes)
    }
}

fn vector_ref(id: &str) -> String {
    format!("{VECTOR_DIR}/{id}.json")
}

fn scope_key_matches(record: &MemoryRecord, key: &str) -> bool {
    if key.is_empty() {
        true
    } else {
        record.scope_key.as_deref() == Some(key)
    }
}

fn record_matches_filter(record: &MemoryRecord, filter: &MemoryFilter) -> bool {
    if filter.scope.is_some_and(|scope| record.scope != scope) {
        return false;
    }
    if let Some(key) = &filter.scope_key {
        let key = key.trim();
        if key.is_empty() {
            if record.scope_key.is_some() {
                return false;
            }
        } else if record.scope_key.as_deref() != Some(key) {
            return false;
        }
    }
    if filter.kind.is_some_and(|kind| record.kind != kind) {
        return false;
    }
    if filter
        .durability
        .is_some_and(|durability| record.durability != durability)
    {
        return false;
    }
    if !filter.tags.is_empty()
        && !filter.tags.iter().all(|wanted| {
            record
                .tags
                .iter()
                .any(|tag| tag.eq_ignore_ascii_case(wanted))
        })
    {
        return false;
    }
    match filter.status {
        Some(MemoryStatus::Pending) => return false,
        Some(MemoryStatus::Active) if record.forgotten_at.is_some() => return false,
        Some(MemoryStatus::Forgotten) if record.forgotten_at.is_none() => return false,
        _ => {}
    }
    if !filter.include_superseded && record.superseded_by.is_some() && record.forgotten_at.is_none()
    {
        return false;
    }
    if let Some(query) = &filter.query {
        let query = query.trim().to_lowercase();
        if !query.is_empty() {
            let content = record.content.to_lowercase();
            let tags_match = record
                .tags
                .iter()
                .any(|tag| tag.to_lowercase().contains(&query));
            if !content.contains(&query) && !tags_match {
                return false;
            }
        }
    }
    true
}

fn recall_scope_matches(record: &MemoryRecord, ctx: &RecallContext) -> bool {
    if !ctx.scopes.is_empty() && !ctx.scopes.contains(&record.scope) {
        return false;
    }
    let workspace_key = ctx
        .scope_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let session_key = ctx
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    match record.scope {
        MemoryScope::User => true,
        MemoryScope::Project | MemoryScope::Workspace => {
            workspace_key.is_some_and(|key| record.scope_key.as_deref() == Some(key))
        }
        MemoryScope::Local => record
            .scope_key
            .as_deref()
            .is_none_or(|key| session_key == Some(key)),
    }
}

fn keyword_score(record: &MemoryRecord, terms: &[String]) -> (Vec<String>, f64) {
    if terms.is_empty() {
        return (Vec::new(), 0.0);
    }
    let content = record.content.to_lowercase();
    let tags = record.tags.join(" ").to_lowercase();
    let mut matched = Vec::new();
    for term in terms {
        if content.contains(term.as_str()) || tags.contains(term.as_str()) {
            matched.push(term.clone());
        }
    }
    let score = matched.len() as f64 / terms.len() as f64;
    (matched, score)
}

fn query_terms(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    let mut terms = Vec::new();
    let mut ascii = String::new();
    let mut cjk = Vec::new();

    for ch in lower.chars() {
        if is_cjk(ch) {
            push_ascii_term(&mut terms, &mut ascii);
            cjk.push(ch);
        } else if ch.is_alphanumeric() {
            push_cjk_terms(&mut terms, &mut cjk);
            ascii.push(ch);
        } else {
            push_ascii_term(&mut terms, &mut ascii);
            push_cjk_terms(&mut terms, &mut cjk);
        }
    }
    push_ascii_term(&mut terms, &mut ascii);
    push_cjk_terms(&mut terms, &mut cjk);

    let mut seen = std::collections::BTreeSet::new();
    terms.retain(|term| seen.insert(term.clone()));
    if terms.is_empty() {
        let trimmed = lower.trim();
        if !trimmed.is_empty() {
            terms.push(trimmed.to_owned());
        }
    }
    terms
}

fn push_ascii_term(terms: &mut Vec<String>, ascii: &mut String) {
    if ascii.chars().count() >= 2 {
        terms.push(std::mem::take(ascii));
    } else {
        ascii.clear();
    }
}

fn push_cjk_terms(terms: &mut Vec<String>, cjk: &mut Vec<char>) {
    match cjk.len() {
        0 => {}
        1 => terms.push(cjk[0].to_string()),
        _ => {
            for window in cjk.windows(2) {
                terms.push(window.iter().collect());
            }
        }
    }
    cjk.clear();
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30ff       // Hiragana / Katakana
        | 0x3400..=0x4dbf     // CJK Extension A
        | 0x4e00..=0x9fff     // CJK Unified Ideographs
        | 0xac00..=0xd7af     // Hangul Syllables
        | 0xf900..=0xfaff     // CJK Compatibility Ideographs
    )
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), MemoryError> {
    let parent = path.parent().ok_or_else(|| {
        MemoryError::InvalidRecord(format!(
            "atomic write target has no parent: {}",
            path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| MemoryError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("memory.json");
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", Uuid::now_v7()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|source| MemoryError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use tempfile::tempdir;

    use super::*;
    use crate::memory::types::{MemoryDurability, MemoryKind};

    fn record(scope: MemoryScope, key: Option<&str>, content: &str) -> MemoryRecord {
        let mut record = MemoryRecord::new(
            scope,
            MemoryKind::Fact,
            content,
            0.5,
            MemoryDurability::Long,
        );
        record.scope_key = key.map(str::to_owned);
        record
    }

    #[test]
    fn keyword_terms_split_ascii_and_cjk() {
        assert_eq!(
            query_terms("Rust async runtime"),
            vec!["rust", "async", "runtime"]
        );
        assert_eq!(query_terms("长期记忆"), vec!["长期", "期记", "记忆"]);
        assert_eq!(
            query_terms("用中文回答"),
            vec!["用中", "中文", "文回", "回答"]
        );
        assert_eq!(query_terms("C++"), vec!["c++"]);
    }

    #[test]
    fn scope_matching_isolates_workspace_and_session() {
        let workspace = record(MemoryScope::Workspace, Some("ws-a"), "workspace fact");
        let local = record(MemoryScope::Local, Some("session-1"), "session fact");
        let user = record(MemoryScope::User, None, "user fact");

        let ctx = RecallContext {
            scopes: Vec::new(),
            scope_key: Some("ws-a".to_owned()),
            session_id: None,
            kinds: Vec::new(),
        };
        assert!(recall_scope_matches(&workspace, &ctx));
        assert!(!recall_scope_matches(&local, &ctx));
        assert!(recall_scope_matches(&user, &ctx));

        let ctx = RecallContext {
            session_id: Some("session-1".to_owned()),
            ..ctx
        };
        assert!(recall_scope_matches(&local, &ctx));
    }

    #[test]
    fn atomic_store_round_trip() {
        let dir = tempdir().expect("tempdir");
        {
            let mut store = MemoryStore::open(dir.path()).expect("open");
            let record = store
                .put(record(MemoryScope::User, None, "I prefer tabs"))
                .expect("put");
            assert!(dir.path().join(STORE_FILE).exists());
            assert!(dir
                .path()
                .join(VECTOR_DIR)
                .join(format!("{}.json", record.memory_id))
                .exists());
        }
        let store = MemoryStore::open(dir.path()).expect("reopen");
        assert_eq!(store.len(), 1);
        assert_eq!(store.list(MemoryFilter::default()).len(), 1);
        let recalled = store.recall("tabs", RecallContext::default(), 10, 0.0);
        assert_eq!(recalled.len(), 1);
    }
}

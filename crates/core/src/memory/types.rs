//! 长期记忆数据契约（SPEC §10.7、decision 0016 §2）。
//!
//! 字段名与 SPEC 逐字一致；`scope_key` 与 `superseded_by` 是 decision 0016
//! 追加的宿主/版本链字段。作用域与抽取模式复用 `profile` 中已解析的枚举，
//! 避免同一 SPEC 值出现两套序列化标签。

use std::fmt;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use crate::profile::{MemoryAutoExtract, MemoryScope};

/// 单条记忆内容的最大字符数（SPEC §10.7 "≤ 8k"）。
pub const MAX_CONTENT_CHARS: usize = 8 * 1024;

/// `memory_id` 的最大长度；同时限制为可安全用作文件名。
pub const MAX_MEMORY_ID_CHARS: usize = 128;

/// `scope_key` 的最大字符数。
pub const MAX_SCOPE_KEY_CHARS: usize = 512;

/// 命中即拒绝入库的 secret 模式（小写匹配）。
///
/// `sk-` 使用单独的边界判断（见 [`detect_secret`]），避免把
/// `risk-free` 之类的普通文本误判为密钥。
pub const SECRET_PATTERNS: &[&str] = &[
    "bearer ",
    "api_key",
    "api-key",
    "apikey",
    "password=",
    "password:",
    "secret=",
    "token=",
    "private_key",
    "access_token",
];

/// 当前 RFC3339 时间（毫秒精度，UTC）。
#[must_use]
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 记忆生命周期状态（decision 0016 §2）。
///
/// `Pending` 只用于候选；持久化记录只会是 `Active` 或 `Forgotten`。
/// 被取代的记录仍是 `Active`，由 `superseded_by` 标记且不参与召回。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    /// 候选，等待人工确认。
    Pending,
    /// 已生效。
    Active,
    /// 软删除，日志保留。
    Forgotten,
}

/// 记忆类型（SPEC §10.7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    /// 用户偏好。
    Preference,
    /// 事实。
    Fact,
    /// 决策。
    Decision,
    /// 约定/规范。
    Convention,
    /// 一次经历。
    Episode,
}

impl MemoryKind {
    /// 稳定的 snake_case 名称（事件/日志/展示用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preference => "preference",
            Self::Fact => "fact",
            Self::Decision => "decision",
            Self::Convention => "convention",
            Self::Episode => "episode",
        }
    }
}

impl fmt::Display for MemoryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 记忆持久性（SPEC §10.7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryDurability {
    /// 永久。
    Permanent,
    /// 长期。
    Long,
    /// 仅当前会话。
    Session,
}

impl MemoryDurability {
    /// 稳定的 snake_case 名称（事件/日志/展示用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Permanent => "permanent",
            Self::Long => "long",
            Self::Session => "session",
        }
    }
}

impl fmt::Display for MemoryDurability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 记忆来源（SPEC §10.7）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySource {
    /// 来源会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 来源消息。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message_ids: Vec<String>,
    /// 来源 artifact 引用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_ref: Option<String>,
}

/// 记录使用的 embedding 元数据（SPEC §10.7）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEmbedding {
    /// embedding 模型标识。
    pub model: String,
    /// 模型版本。
    pub version: String,
    /// 向量文件引用（相对记忆根目录）。
    pub vector_ref: String,
}

/// 一条长期记忆（SPEC §10.7 全字段 + decision 0016 追加字段）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecord {
    /// 稳定 id；`put` 时为空则由存储层生成 UUID v7。
    pub memory_id: String,
    /// 作用域。
    pub scope: MemoryScope,
    /// 作用域键：project/workspace 必填；user/local 可空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_key: Option<String>,
    /// 记忆类型。
    pub kind: MemoryKind,
    /// 单条自包含文本，≤ [`MAX_CONTENT_CHARS`] 字符。
    pub content: String,
    /// 标签。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 重要度 0–1。
    pub importance: f64,
    /// 持久性。
    pub durability: MemoryDurability,
    /// 来源。
    #[serde(default)]
    pub source: MemorySource,
    /// embedding 元数据；未写入或重建前为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<MemoryEmbedding>,
    /// 被本记录取代的旧记录（版本链）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    /// 召回/访问次数。
    #[serde(default)]
    pub access_count: u64,
    /// 最近访问时间（RFC3339）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_accessed_at: Option<String>,
    /// 创建时间（RFC3339）。
    #[serde(default)]
    pub created_at: String,
    /// 软删除时间；有值表示已遗忘。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgotten_at: Option<String>,
    /// 取代本记录的新记录 id；由存储层维护。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
}

impl MemoryRecord {
    /// 构造一条尚未入库的记录（id/created_at 由 `put` 补齐）。
    #[must_use]
    pub fn new(
        scope: MemoryScope,
        kind: MemoryKind,
        content: impl Into<String>,
        importance: f64,
        durability: MemoryDurability,
    ) -> Self {
        Self {
            memory_id: String::new(),
            scope,
            scope_key: None,
            kind,
            content: content.into(),
            tags: Vec::new(),
            importance,
            durability,
            source: MemorySource::default(),
            embedding: None,
            supersedes: Vec::new(),
            access_count: 0,
            last_accessed_at: None,
            created_at: String::new(),
            forgotten_at: None,
            superseded_by: None,
        }
    }

    /// 派生状态：`forgotten_at` 优先；被取代的记录仍为 `Active`。
    #[must_use]
    pub fn status(&self) -> MemoryStatus {
        if self.forgotten_at.is_some() {
            MemoryStatus::Forgotten
        } else {
            MemoryStatus::Active
        }
    }

    /// 是否可参与召回：未遗忘且未被取代。
    #[must_use]
    pub fn is_recallable(&self) -> bool {
        self.forgotten_at.is_none() && self.superseded_by.is_none()
    }
}

/// 待审核的记忆候选（decision 0016 §2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryCandidate {
    /// 候选 id；为空时由存储层生成。
    #[serde(default)]
    pub candidate_id: String,
    /// 候选记录；确认后原样入库。
    pub record: MemoryRecord,
    /// 抽取置信度 0–1。
    #[serde(default)]
    pub confidence: f32,
    /// 抽取原因（审计/UI 展示）。
    #[serde(default)]
    pub reason: String,
}

impl MemoryCandidate {
    /// 构造候选并生成候选 id。
    #[must_use]
    pub fn new(record: MemoryRecord, confidence: f32, reason: impl Into<String>) -> Self {
        Self {
            candidate_id: Uuid::now_v7().to_string(),
            record,
            confidence,
            reason: reason.into(),
        }
    }
}

/// 长期记忆策略（SPEC §10.7；字段逐字）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryPolicy {
    /// 自动抽取模式，默认 `ask`。
    pub auto_extract: MemoryAutoExtract,
    /// 写入前人工确认；为真时 `auto` 也降级为候选。
    pub require_review: bool,
    /// 注入 top-k，默认 10。
    pub inject_top_k: u64,
    /// 最小召回分数，默认 0.7。
    pub min_score: f64,
    /// 默认 Incognito。
    pub incognito_default: bool,
    /// 启用的作用域；空列表表示全部启用。
    pub scopes_enabled: Vec<MemoryScope>,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            auto_extract: MemoryAutoExtract::Ask,
            require_review: false,
            inject_top_k: 10,
            min_score: 0.7,
            incognito_default: false,
            scopes_enabled: all_scopes(),
        }
    }
}

fn all_scopes() -> Vec<MemoryScope> {
    vec![
        MemoryScope::User,
        MemoryScope::Project,
        MemoryScope::Workspace,
        MemoryScope::Local,
    ]
}

impl MemoryPolicy {
    /// 校验策略取值；`min_score` 必须有限且位于 0–1。
    pub fn validate(&self) -> Result<(), MemoryError> {
        if !self.min_score.is_finite() || !(0.0..=1.0).contains(&self.min_score) {
            return Err(MemoryError::InvalidPolicy(format!(
                "min_score must be within 0..=1, got {}",
                self.min_score
            )));
        }
        Ok(())
    }

    /// 作用域是否启用（空 `scopes_enabled` 表示全部启用）。
    #[must_use]
    pub fn scope_enabled(&self, scope: MemoryScope) -> bool {
        self.scopes_enabled.is_empty() || self.scopes_enabled.contains(&scope)
    }

    /// 生效的作用域列表。
    #[must_use]
    pub fn enabled_scopes(&self) -> Vec<MemoryScope> {
        if self.scopes_enabled.is_empty() {
            all_scopes()
        } else {
            self.scopes_enabled.clone()
        }
    }
}

impl From<&crate::profile::MemoryPolicy> for MemoryPolicy {
    fn from(policy: &crate::profile::MemoryPolicy) -> Self {
        Self {
            auto_extract: policy.auto_extract,
            require_review: policy.require_review,
            inject_top_k: policy.inject_top_k,
            min_score: policy.min_score,
            incognito_default: policy.incognito_default,
            scopes_enabled: if policy.scopes_enabled.is_empty() {
                all_scopes()
            } else {
                policy.scopes_enabled.clone()
            },
        }
    }
}

impl From<crate::profile::MemoryPolicy> for MemoryPolicy {
    fn from(policy: crate::profile::MemoryPolicy) -> Self {
        Self::from(&policy)
    }
}

/// 召回上下文：限制可见作用域并绑定 workspace/session 键。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecallContext {
    /// 允许的作用域；空列表表示全部。
    pub scopes: Vec<MemoryScope>,
    /// project/workspace 作用域键（宿主传入 workspace_key）。
    pub scope_key: Option<String>,
    /// local 作用域键（宿主传入 session_id）。
    pub session_id: Option<String>,
    /// 允许的记忆类型；空列表表示全部。
    pub kinds: Vec<MemoryKind>,
}

impl RecallContext {
    /// 只允许指定作用域与键。
    #[must_use]
    pub fn for_scope(scope: MemoryScope, scope_key: impl Into<String>) -> Self {
        Self {
            scopes: vec![scope],
            scope_key: Some(scope_key.into()),
            session_id: None,
            kinds: Vec::new(),
        }
    }
}

/// 记忆列表过滤条件。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryFilter {
    /// 作用域。
    pub scope: Option<MemoryScope>,
    /// 作用域键（空字符串只匹配无键记录）。
    pub scope_key: Option<String>,
    /// 记忆类型。
    pub kind: Option<MemoryKind>,
    /// 持久性。
    pub durability: Option<MemoryDurability>,
    /// 必须全部命中的标签（ASCII 大小写不敏感）。
    pub tags: Vec<String>,
    /// 生命周期状态。
    pub status: Option<MemoryStatus>,
    /// 是否包含已被取代的记录（默认不包含）；已遗忘记录不受影响。
    pub include_superseded: bool,
    /// 内容/标签子串搜索（大小写不敏感）。
    pub query: Option<String>,
}

/// 一条召回结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecalledMemory {
    /// 命中的记录。
    pub record: MemoryRecord,
    /// 综合分数 0–1（余弦 * 0.7 + 关键词命中 * 0.3）。
    pub score: f64,
    /// 命中的查询关键词。
    pub matched_terms: Vec<String>,
    /// 向量文件引用；记录尚无 embedding 时为空串。
    pub vector_ref: String,
}

/// 注入块（`memory/injected` 审计与消息组装使用）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Injection {
    /// 注入文本；每个条目以 `[memory:<id>]` 开头。
    pub text: String,
    /// 文本中实际出现的 memory id，顺序与文本一致。
    pub refs: Vec<String>,
    /// 估算 token 数（`ceil(chars / 4)`）。
    pub tokens_estimated: u64,
}

/// 记忆子系统错误。
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    /// 文件读写失败。
    #[error("memory i/o error at {path:?}: {source}")]
    Io {
        /// 出错路径。
        path: std::path::PathBuf,
        /// 底层错误。
        #[source]
        source: std::io::Error,
    },
    /// 存储文件损坏或不一致。
    #[error("memory store is corrupt: {0}")]
    Corrupt(String),
    /// JSON 序列化失败。
    #[error("failed to serialize memory data: {0}")]
    Serialize(#[from] serde_json::Error),
    /// 记录字段非法。
    #[error("invalid memory record: {0}")]
    InvalidRecord(String),
    /// 内容为空。
    #[error("memory content is empty")]
    EmptyContent,
    /// 内容超长。
    #[error("memory content is too long: {len} chars (max {max})")]
    ContentTooLong {
        /// 实际字符数。
        len: usize,
        /// 上限。
        max: usize,
    },
    /// 重要度越界。
    #[error("memory importance must be within 0..=1, got {0}")]
    InvalidImportance(f64),
    /// project/workspace 作用域缺少 `scope_key`。
    #[error("scope key is required for {0:?} scope")]
    MissingScopeKey(MemoryScope),
    /// 记录不存在。
    #[error("memory record not found: {0}")]
    NotFound(String),
    /// 记录 id 重复。
    #[error("duplicate memory id: {0}")]
    DuplicateId(String),
    /// 候选不存在。
    #[error("memory candidate not found: {0}")]
    CandidateNotFound(String),
    /// 候选 id 重复。
    #[error("duplicate memory candidate id: {0}")]
    DuplicateCandidate(String),
    /// `supersedes` 指向不存在的记录。
    #[error("superseded memory not found: {0}")]
    SupersededMissing(String),
    /// `supersedes` 指向已遗忘的记录。
    #[error("superseded memory is forgotten: {0}")]
    SupersededForgotten(String),
    /// secret 命中，拒绝入库。
    #[error("secret detected in memory {field}: pattern `{pattern}`")]
    SecretDetected {
        /// 命中字段（`content` / `tags`）。
        field: &'static str,
        /// 命中的模式。
        pattern: &'static str,
    },
    /// 策略非法。
    #[error("invalid memory policy: {0}")]
    InvalidPolicy(String),
    /// 存储版本不支持。
    #[error("unsupported memory store version: {0}")]
    UnsupportedVersion(u32),
    /// embedding 维度/取值非法。
    #[error("invalid memory vector: {0}")]
    InvalidVector(String),
}

/// `memory_id` 是否可安全用作文件名。
#[must_use]
pub(crate) fn is_valid_memory_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_MEMORY_ID_CHARS
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

/// 检测 secret；返回命中的模式。
///
/// `sk-` 只在前面不是字母数字、后面跟字母数字/下划线时命中，以免把
/// `risk-free` 之类普通文本误判为密钥。
#[must_use]
pub fn detect_secret(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if contains_sk_prefix(&lower) {
        return Some("sk-");
    }
    SECRET_PATTERNS
        .iter()
        .copied()
        .find(|pattern| lower.contains(pattern))
}

fn contains_sk_prefix(lower: &str) -> bool {
    let mut start = 0;
    while let Some(offset) = lower[start..].find("sk-") {
        let position = start + offset;
        let boundary_before = lower[..position]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphanumeric());
        let boundary_after = lower[position + 3..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_');
        if boundary_before && boundary_after {
            return true;
        }
        start = position + 3;
    }
    false
}

/// 规范化记录：trim 文本/标签、补齐 id 与时间、清空存储管理的字段。
pub(crate) fn normalize_record(mut record: MemoryRecord) -> MemoryRecord {
    record.content = record.content.trim().to_owned();
    record.tags = record
        .tags
        .into_iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect();
    record.scope_key = record
        .scope_key
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    record.supersedes = dedupe_ids(record.supersedes);
    if record.memory_id.trim().is_empty() {
        record.memory_id = Uuid::now_v7().to_string();
    } else {
        record.memory_id = record.memory_id.trim().to_owned();
    }
    if record.created_at.trim().is_empty() {
        record.created_at = now_rfc3339();
    } else {
        record.created_at = record.created_at.trim().to_owned();
    }
    // put() 的契约是写入一条 Active 记录；历史字段由存储层维护。
    record.forgotten_at = None;
    record.superseded_by = None;
    record
}

fn dedupe_ids(ids: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    ids.into_iter()
        .filter_map(|id| {
            let id = id.trim().to_owned();
            if id.is_empty() || !seen.insert(id.clone()) {
                None
            } else {
                Some(id)
            }
        })
        .collect()
}

/// 校验记录形状（不含跨记录引用与 secret 检查）。
pub(crate) fn validate_record_shape(record: &MemoryRecord) -> Result<(), MemoryError> {
    if !is_valid_memory_id(&record.memory_id) {
        return Err(MemoryError::InvalidRecord(format!(
            "memory_id `{}` is not a safe file id",
            record.memory_id
        )));
    }
    if record.content.is_empty() {
        return Err(MemoryError::EmptyContent);
    }
    let len = record.content.chars().count();
    if len > MAX_CONTENT_CHARS {
        return Err(MemoryError::ContentTooLong {
            len,
            max: MAX_CONTENT_CHARS,
        });
    }
    if !record.importance.is_finite() || !(0.0..=1.0).contains(&record.importance) {
        return Err(MemoryError::InvalidImportance(record.importance));
    }
    if matches!(record.scope, MemoryScope::Project | MemoryScope::Workspace)
        && record
            .scope_key
            .as_deref()
            .is_none_or(|key| key.trim().is_empty())
    {
        return Err(MemoryError::MissingScopeKey(record.scope));
    }
    if let Some(key) = &record.scope_key {
        if key.chars().count() > MAX_SCOPE_KEY_CHARS {
            return Err(MemoryError::InvalidRecord(format!(
                "scope_key is too long: {} chars (max {MAX_SCOPE_KEY_CHARS})",
                key.chars().count()
            )));
        }
    }
    if record
        .supersedes
        .iter()
        .any(|superseded| superseded == &record.memory_id)
    {
        return Err(MemoryError::InvalidRecord(
            "a memory record cannot supersede itself".to_owned(),
        ));
    }
    Ok(())
}

/// secret 扫描 content 与 tags；命中即返回 [`MemoryError::SecretDetected`]。
pub(crate) fn scan_record_secrets(record: &MemoryRecord) -> Result<(), MemoryError> {
    if let Some(pattern) = detect_secret(&record.content) {
        return Err(MemoryError::SecretDetected {
            field: "content",
            pattern,
        });
    }
    for tag in &record.tags {
        if let Some(pattern) = detect_secret(tag) {
            return Err(MemoryError::SecretDetected {
                field: "tags",
                pattern,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn policy_defaults_match_spec() {
        let policy = MemoryPolicy::default();
        assert_eq!(policy.auto_extract, MemoryAutoExtract::Ask);
        assert!(!policy.require_review);
        assert_eq!(policy.inject_top_k, 10);
        assert_eq!(policy.min_score, 0.7);
        assert!(!policy.incognito_default);
        assert_eq!(
            policy.scopes_enabled,
            vec![
                MemoryScope::User,
                MemoryScope::Project,
                MemoryScope::Workspace,
                MemoryScope::Local,
            ]
        );
        assert!(policy.scope_enabled(MemoryScope::Workspace));
        assert!(policy.validate().is_ok());
    }

    #[test]
    fn policy_validation_rejects_out_of_range_score() {
        for score in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
            let policy = MemoryPolicy {
                min_score: score,
                ..MemoryPolicy::default()
            };
            assert!(matches!(
                policy.validate(),
                Err(MemoryError::InvalidPolicy(_))
            ));
        }
    }

    #[test]
    fn closed_sets_reject_unknown_json_values() {
        assert!(serde_json::from_str::<MemoryKind>("\"unknown\"").is_err());
        assert!(serde_json::from_str::<MemoryDurability>("\"unknown\"").is_err());
        assert!(serde_json::from_str::<MemoryScope>("\"unknown\"").is_err());
        assert!(serde_json::from_str::<MemoryStatus>("\"unknown\"").is_err());
    }

    #[test]
    fn profile_conversion_expands_empty_scope_list() {
        let profile_policy = crate::profile::MemoryPolicy {
            scopes_enabled: Vec::new(),
            ..crate::profile::MemoryPolicy::default()
        };
        let converted = MemoryPolicy::from(&profile_policy);
        assert_eq!(
            converted.scopes_enabled,
            MemoryPolicy::default().scopes_enabled
        );
    }

    #[test]
    fn secret_detection_covers_contract_patterns() {
        for text in [
            "token sk-abcdef",
            "Authorization: Bearer abc",
            "api_key=abc",
            "api-key: abc",
            "password=hunter2",
            "secret=abc",
            "token=abc",
            "private_key: abc",
            "access_token=abc",
        ] {
            assert!(detect_secret(text).is_some(), "must reject `{text}`");
        }
        assert!(detect_secret("the risk-free rate").is_none());
        assert!(detect_secret("ask-me later").is_none());
        assert!(detect_secret("plain memory").is_none());
    }

    #[test]
    fn record_status_and_recallability() {
        let mut record = MemoryRecord::new(
            MemoryScope::User,
            MemoryKind::Preference,
            "I prefer tabs",
            0.5,
            MemoryDurability::Long,
        );
        assert_eq!(record.status(), MemoryStatus::Active);
        assert!(record.is_recallable());
        record.superseded_by = Some("new".to_owned());
        assert_eq!(record.status(), MemoryStatus::Active);
        assert!(!record.is_recallable());
        record.forgotten_at = Some(now_rfc3339());
        assert_eq!(record.status(), MemoryStatus::Forgotten);
        assert!(!record.is_recallable());
    }

    #[test]
    fn spec_enums_serialize_with_contract_labels() {
        let record = MemoryRecord::new(
            MemoryScope::Workspace,
            MemoryKind::Convention,
            "use rustfmt",
            0.8,
            MemoryDurability::Permanent,
        );
        let value = serde_json::to_value(&record).expect("serialize");
        assert_eq!(value["scope"], serde_json::json!("workspace"));
        assert_eq!(value["kind"], serde_json::json!("convention"));
        assert_eq!(value["durability"], serde_json::json!("permanent"));
        assert_eq!(
            serde_json::to_value(MemoryStatus::Forgotten).expect("serialize"),
            serde_json::json!("forgotten")
        );
    }
}

//! 长期记忆子系统（SPEC §10.7、decision 0016 §2）。
//!
//! 模块划分：
//!
//! - [`types`]：`MemoryRecord`/`MemoryPolicy`/候选/过滤/召回结果/错误；
//! - [`embed`]：可替换 [`Embedder`] 与 P14 [`HashedEmbedder`]；
//! - [`store`]：JSON 原子持久化、版本链、遗忘、召回；
//! - [`extract`]：确定性抽取启发式；
//! - [`inject`]：注入块构造与硬截断。
//!
//! 记忆事件（`memory/*`）由宿主写入会话日志；本模块只提供数据与存储，
//! 不直接 append 事件、不访问网络。

mod store;
mod types;

pub mod embed;
pub mod extract;
pub mod inject;

pub use embed::{
    cosine_similarity, hashed_embedding, Embedder, HashedEmbedder, HASHED_DIMENSIONS, HASHED_MODEL,
    HASHED_VERSION,
};
pub use extract::{
    extract_candidates, extract_candidates_with_incognito, ExtractionOutcome, MemoryMessage,
};
pub use inject::{build_injection, estimate_tokens};
pub use store::MemoryStore;
pub use types::{
    detect_secret, now_rfc3339, Injection, MemoryAutoExtract, MemoryCandidate, MemoryDurability,
    MemoryEmbedding, MemoryError, MemoryFilter, MemoryKind, MemoryPolicy, MemoryRecord,
    MemoryScope, MemorySource, MemoryStatus, RecallContext, RecalledMemory, MAX_CONTENT_CHARS,
    MAX_MEMORY_ID_CHARS, MAX_SCOPE_KEY_CHARS, SECRET_PATTERNS,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn re_exports_are_usable() {
        let policy = MemoryPolicy::default();
        assert!(policy.scope_enabled(MemoryScope::User));
        let record = MemoryRecord::new(
            MemoryScope::User,
            MemoryKind::Fact,
            "hello",
            0.5,
            MemoryDurability::Long,
        );
        assert_eq!(record.status(), MemoryStatus::Active);
        assert_eq!(estimate_tokens("1234"), 1);
        assert_eq!(MAX_CONTENT_CHARS, 8 * 1024);
    }
}

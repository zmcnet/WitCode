//! 可替换 embedding（P14 提供确定性 [`HashedEmbedder`]）。
//!
//! 真实模型后续可替换本 trait；向量文件带 model/version，模型变更后由
//! [`super::MemoryStore::rebuild_vectors`] 重建。

use serde::{Deserialize, Serialize};

/// P14 hashed embedding 的维度。
pub const HASHED_DIMENSIONS: usize = 256;

/// P14 hashed embedding 的模型标识。
pub const HASHED_MODEL: &str = "hashed-char3";

/// P14 hashed embedding 的模型版本。
pub const HASHED_VERSION: &str = "1";

/// embedding 提供者；实现必须确定性且线程安全。
pub trait Embedder: Send + Sync {
    /// 模型标识。
    fn model(&self) -> &str;
    /// 模型版本。
    fn version(&self) -> &str;
    /// 向量维度。
    fn dimensions(&self) -> usize;
    /// 生成一条文本的向量；返回长度必须等于 [`Embedder::dimensions`]。
    ///
    /// 远程 embedder 的维度可能在首次调用后才已知；存储层在 `embed` 之后
    /// 读取 `dimensions`，因此实现可以在首次成功调用时更新维度。
    fn embed(&self, text: &str) -> Vec<f32>;

    /// 取出一次性的回退原因（如 `embedding_unavailable`）。
    ///
    /// 远程 embedder 降级到哈希向量时置位；宿主取走后写入 `memory/policy`
    /// 审计事件。默认 embedder 不会回退，返回 `None`。
    fn take_fallback_event(&self) -> Option<String> {
        None
    }
}

/// 字符 3-gram 哈希 embedding：256 维、L2 归一化、确定性。
///
/// 文本先转小写；长度不足 3 个字符时整串作为单个特征。每个 3-gram 用
/// FNV-1a 哈希到 256 维中的一维并累加，最后做 L2 归一化。
#[derive(Debug, Clone, Copy, Default)]
pub struct HashedEmbedder;

impl HashedEmbedder {
    /// 构造 hashed embedder。
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Embedder for HashedEmbedder {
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
        hashed_embedding(text)
    }
}

/// 计算 hashed embedding（供测试与重建复用）。
#[must_use]
pub fn hashed_embedding(text: &str) -> Vec<f32> {
    let normalized = text.to_lowercase();
    let chars: Vec<char> = normalized.chars().collect();
    let mut vector = vec![0.0_f32; HASHED_DIMENSIONS];

    if chars.len() < 3 {
        if !chars.is_empty() {
            let index = (fnv1a(&chars) % HASHED_DIMENSIONS as u64) as usize;
            vector[index] += 1.0;
        }
    } else {
        for window in chars.windows(3) {
            let index = (fnv1a(window) % HASHED_DIMENSIONS as u64) as usize;
            vector[index] += 1.0;
        }
    }

    l2_normalize(&mut vector);
    vector
}

fn fnv1a(chars: &[char]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = OFFSET_BASIS;
    let mut buffer = [0_u8; 4];
    for ch in chars {
        for byte in ch.encode_utf8(&mut buffer).as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    hash
}

fn l2_normalize(vector: &mut [f32]) {
    let norm = vector
        .iter()
        .map(|value| f64::from(*value) * f64::from(*value))
        .sum::<f64>()
        .sqrt();
    if norm > 0.0 {
        for value in vector {
            *value = (f64::from(*value) / norm) as f32;
        }
    }
}

/// 余弦相似度；维度不一致或零向量返回 0。
#[must_use]
pub fn cosine_similarity(left: &[f32], right: &[f32]) -> f64 {
    if left.len() != right.len() || left.is_empty() {
        return 0.0;
    }

    let mut dot = 0.0_f64;
    let mut left_norm = 0.0_f64;
    let mut right_norm = 0.0_f64;
    for (a, b) in left.iter().zip(right) {
        let a = f64::from(*a);
        let b = f64::from(*b);
        dot += a * b;
        left_norm += a * a;
        right_norm += b * b;
    }
    if left_norm == 0.0 || right_norm == 0.0 {
        return 0.0;
    }
    (dot / (left_norm.sqrt() * right_norm.sqrt())).clamp(0.0, 1.0)
}

/// 向量文件内容（`<root>/vectors/<id>.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredVector {
    pub model: String,
    pub version: String,
    pub dimensions: usize,
    pub vector: Vec<f32>,
}

impl StoredVector {
    /// `dimensions == 0` 表示当前 embedder 尚未得知维度（远程 embedder 的
    /// 首调用之前）；此时只校验文件内部一致性与 model/version。
    pub(crate) fn matches(&self, model: &str, version: &str, dimensions: usize) -> bool {
        self.model == model
            && self.version == version
            && (dimensions == 0 || self.dimensions == dimensions)
            && is_valid_vector(&self.vector, self.dimensions)
    }
}

/// 向量长度正确且全部有限。
#[must_use]
pub(crate) fn is_valid_vector(vector: &[f32], dimensions: usize) -> bool {
    dimensions > 0 && vector.len() == dimensions && vector.iter().all(|value| value.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_embedding_is_deterministic_and_normalized() {
        let embedder = HashedEmbedder::new();
        let first = embedder.embed("Rust async runtime");
        let second = embedder.embed("rust async runtime");
        assert_eq!(first, second);
        assert_eq!(first.len(), HASHED_DIMENSIONS);
        let norm = first
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "norm was {norm}");
        assert_ne!(first, embedder.embed("Python sync scripts"));
    }

    #[test]
    fn short_text_and_empty_text_are_stable() {
        let embedder = HashedEmbedder::new();
        assert_eq!(embedder.embed(""), vec![0.0; HASHED_DIMENSIONS]);
        let short = embedder.embed("ab");
        assert_eq!(short.len(), HASHED_DIMENSIONS);
        assert!(short.iter().any(|value| *value > 0.0));
        assert_eq!(short, embedder.embed("AB"));
    }

    #[test]
    fn cosine_similarity_handles_mismatch_and_zero() {
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]), 1.0);
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[0.0, 0.0]), 0.0);
    }
}

//! 记忆注入块构造。
//!
//! 每个条目以 `[memory:<id>]` 开头，引用与文本一一对应；超出
//! token 预算时硬截断，保证 `refs` 中每个 id 都能在文本中找到。

use super::types::{Injection, RecalledMemory};

/// 粗估 token：`ceil(chars / 4)`。
#[must_use]
pub fn estimate_tokens(text: &str) -> u64 {
    let chars = text.chars().count() as u64;
    chars.div_ceil(4)
}

/// 把召回结果渲染成注入块，硬截断到 `token_budget`。
///
/// 预算按“字符数 / 4”估算；每个完整或截断的条目都会把 memory id 写入
/// `refs`，因此 `refs` 与文本中的 `[memory:...]` 标记严格一一对应。
#[must_use]
pub fn build_injection(recalled: &[RecalledMemory], token_budget: u64) -> Injection {
    if token_budget == 0 || recalled.is_empty() {
        return Injection::default();
    }

    let max_chars = token_budget.saturating_mul(4);
    let mut text = String::new();
    let mut refs = Vec::new();
    let mut used_chars = 0_u64;

    for recalled in recalled {
        let id = &recalled.record.memory_id;
        let marker = format!("[memory:{id}] ");
        let separator = if text.is_empty() { "" } else { "\n" };
        let separator_chars = separator.chars().count() as u64;
        let marker_chars = marker.chars().count() as u64;
        let content = recalled.record.content.trim();
        let content_chars = content.chars().count() as u64;

        let remaining = max_chars.saturating_sub(used_chars);
        let heading_chars = separator_chars.saturating_add(marker_chars);
        if remaining <= heading_chars {
            break;
        }

        let full_chars = heading_chars.saturating_add(content_chars);
        if full_chars <= remaining {
            text.push_str(separator);
            text.push_str(&marker);
            text.push_str(content);
            used_chars = used_chars.saturating_add(full_chars);
            refs.push(id.clone());
        } else {
            let available = remaining - heading_chars;
            text.push_str(separator);
            text.push_str(&marker);
            let take = usize::try_from(available).unwrap_or(usize::MAX);
            text.extend(content.chars().take(take));
            refs.push(id.clone());
            break;
        }
    }

    let tokens_estimated = estimate_tokens(&text);
    Injection {
        text,
        refs,
        tokens_estimated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::types::{MemoryDurability, MemoryKind, MemoryRecord, MemoryScope};

    fn recalled(id: &str, content: &str) -> RecalledMemory {
        let mut record = MemoryRecord::new(
            MemoryScope::User,
            MemoryKind::Fact,
            content,
            0.5,
            MemoryDurability::Long,
        );
        record.memory_id = id.to_owned();
        record.created_at = "2026-12-07T00:00:00.000Z".to_owned();
        RecalledMemory {
            record,
            score: 0.9,
            matched_terms: Vec::new(),
            vector_ref: format!("vectors/{id}.json"),
        }
    }

    #[test]
    fn full_injection_has_one_ref_per_marker() {
        let items = [recalled("m1", "first fact"), recalled("m2", "second fact")];
        let injection = build_injection(&items, 1_000);
        assert_eq!(injection.refs, vec!["m1".to_owned(), "m2".to_owned()]);
        assert!(injection.text.contains("[memory:m1] first fact"));
        assert!(injection.text.contains("[memory:m2] second fact"));
        assert_eq!(
            injection.text.matches("[memory:").count(),
            injection.refs.len()
        );
        assert_eq!(injection.tokens_estimated, estimate_tokens(&injection.text));
        assert!(injection.tokens_estimated <= 1_000);
    }

    #[test]
    fn injection_hard_truncates_and_keeps_refs_consistent() {
        let items = [
            recalled("m1", "a long first memory that will be cut"),
            recalled("m2", "never included"),
        ];
        let budget = 10;
        let injection = build_injection(&items, budget);
        assert!(injection.tokens_estimated <= budget);
        assert_eq!(injection.refs.len(), 1);
        assert_eq!(injection.refs[0], "m1");
        assert!(injection.text.starts_with("[memory:m1] "));
        assert_eq!(injection.text.matches("[memory:").count(), 1);
        assert!(!injection.text.contains("m2"));
    }

    #[test]
    fn zero_budget_produces_empty_injection() {
        let injection = build_injection(&[recalled("m1", "fact")], 0);
        assert_eq!(injection, Injection::default());
    }
}

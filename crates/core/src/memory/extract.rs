//! 确定性记忆抽取（P14 启发式；后续可替换为模型抽取）。
//!
//! 只识别明确的偏好/约定/决策/事实/经历句式；不做推理。抽取结果的质量
//! 由 `confidence` 与 `reason` 审计。默认策略 `ask` 只产生候选；`off` 完全
//! 不抽取；Incognito 零抽取。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::store::MemoryStore;
use super::types::{
    detect_secret, now_rfc3339, validate_record_shape, MemoryAutoExtract, MemoryCandidate,
    MemoryDurability, MemoryError, MemoryFilter, MemoryKind, MemoryPolicy, MemoryRecord,
    MemoryScope, MemorySource, MemoryStatus, MAX_CONTENT_CHARS,
};

/// 抽取输入消息（由宿主从会话事件/`ModelMessage` 映射）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryMessage {
    /// `user` / `assistant`；其他角色不抽取。
    pub role: String,
    /// 消息正文。
    pub text: String,
    /// 来源消息 id。
    pub message_id: Option<String>,
    /// 来源会话 id。
    pub session_id: Option<String>,
    /// 宿主指定作用域；为空时按类型推断。
    pub scope: Option<MemoryScope>,
    /// 宿主指定作用域键（workspace_key / 仓库标识）。
    pub scope_key: Option<String>,
}

impl MemoryMessage {
    /// 用户消息。
    #[must_use]
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: "user".to_owned(),
            text: text.into(),
            ..Self::default()
        }
    }

    /// 助手消息。
    #[must_use]
    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_owned(),
            text: text.into(),
            ..Self::default()
        }
    }
}

/// 抽取结果。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtractionOutcome {
    /// 新增的待审核候选（`ask` 或 `require_review`）。
    pub candidates: Vec<MemoryCandidate>,
    /// 直接入库的记录（`auto` 且无需审核）。
    pub records: Vec<MemoryRecord>,
}

struct Cue {
    kind: MemoryKind,
    importance: f64,
    durability: MemoryDurability,
    markers: &'static [&'static str],
}

const CUES: &[Cue] = &[
    Cue {
        kind: MemoryKind::Decision,
        importance: 0.85,
        durability: MemoryDurability::Long,
        markers: &[
            "we decided",
            "i decided",
            "decision:",
            "we will use",
            "let's use",
            "let us use",
            "决定采用",
            "已决定",
            "我们决定",
            "最终选择",
        ],
    },
    Cue {
        kind: MemoryKind::Convention,
        importance: 0.75,
        durability: MemoryDurability::Long,
        markers: &[
            "always ",
            "never ",
            "convention",
            "must ",
            "should always",
            "约定",
            "规范",
            "统一使用",
            "一律",
            "禁止",
        ],
    },
    Cue {
        kind: MemoryKind::Preference,
        importance: 0.7,
        durability: MemoryDurability::Long,
        markers: &[
            "i prefer",
            "i like",
            "i don't like",
            "i hate",
            "prefer ",
            "我喜欢",
            "我偏好",
            "我不喜欢",
            "请使用",
            "不要使用",
        ],
    },
    Cue {
        kind: MemoryKind::Fact,
        importance: 0.65,
        durability: MemoryDurability::Long,
        markers: &[
            "remember that",
            "remember:",
            "note that",
            "keep in mind",
            "记住",
            "注意：",
            "注意:",
            "事实是",
            "重要：",
        ],
    },
    Cue {
        kind: MemoryKind::Episode,
        importance: 0.4,
        durability: MemoryDurability::Session,
        markers: &[
            "today ",
            "yesterday ",
            "this session",
            "今天",
            "昨天",
            "本次会话",
        ],
    },
];

struct Classification {
    kind: MemoryKind,
    importance: f64,
    durability: MemoryDurability,
    matched_markers: usize,
    first_marker: &'static str,
}

fn classify(lower: &str) -> Option<Classification> {
    for cue in CUES {
        let mut matched_markers = 0;
        let mut first_marker = None;
        for marker in cue.markers {
            if lower.contains(*marker) {
                matched_markers += 1;
                if first_marker.is_none() {
                    first_marker = Some(*marker);
                }
            }
        }
        if let Some(first_marker) = first_marker {
            return Some(Classification {
                kind: cue.kind,
                importance: cue.importance,
                durability: cue.durability,
                matched_markers,
                first_marker,
            });
        }
    }
    None
}

/// 从消息中抽取候选（纯函数；`off`/Incognito 默认返回空）。
///
/// `ask` 与 `auto` 都返回同样的候选；是否直接入库由
/// [`MemoryStore::extract_from_messages`] 按策略决定。
#[must_use]
pub fn extract_candidates(
    messages: &[MemoryMessage],
    policy: &MemoryPolicy,
) -> Vec<MemoryCandidate> {
    extract_candidates_with_incognito(messages, policy, false)
}

/// 同 [`extract_candidates`]，显式传入当前会话 Incognito 标记。
#[must_use]
pub fn extract_candidates_with_incognito(
    messages: &[MemoryMessage],
    policy: &MemoryPolicy,
    incognito: bool,
) -> Vec<MemoryCandidate> {
    if incognito || policy.incognito_default || policy.auto_extract == MemoryAutoExtract::Off {
        return Vec::new();
    }

    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    for message in messages {
        let Some(candidate) = candidate_for_message(message, policy) else {
            continue;
        };
        if !seen.insert(candidate.record.content.clone()) {
            continue;
        }
        candidates.push(candidate);
    }
    candidates
}

fn candidate_for_message(
    message: &MemoryMessage,
    policy: &MemoryPolicy,
) -> Option<MemoryCandidate> {
    let role = message.role.to_ascii_lowercase();
    if role != "user" && role != "assistant" {
        return None;
    }

    let text = message.text.trim();
    if text.chars().count() < 4
        || text.ends_with('?')
        || text.ends_with('？')
        || text.ends_with('吗')
    {
        return None;
    }
    // secret 消息连候选都不产生，避免敏感内容进入候选列表/日志。
    if detect_secret(text).is_some() {
        return None;
    }

    let lower = text.to_lowercase();
    let classification = classify(&lower)?;
    let (scope, scope_key) = choose_scope(message, classification.kind, policy)?;

    let content = if text.chars().count() > MAX_CONTENT_CHARS {
        text.chars().take(MAX_CONTENT_CHARS).collect()
    } else {
        text.to_owned()
    };

    let mut record = MemoryRecord::new(
        scope,
        classification.kind,
        content,
        classification.importance,
        classification.durability,
    );
    record.memory_id = Uuid::now_v7().to_string();
    record.created_at = now_rfc3339();
    record.scope_key = scope_key;
    record.tags = vec![
        "auto_extracted".to_owned(),
        classification.kind.as_str().to_owned(),
    ];
    record.source = MemorySource {
        session_id: message.session_id.clone(),
        message_ids: message.message_id.iter().cloned().collect(),
        artifact_ref: None,
    };

    if validate_record_shape(&record).is_err() {
        return None;
    }

    let confidence = (0.6 + 0.1 * classification.matched_markers as f32).min(0.95);
    let reason = format!(
        "{}: matched `{}`",
        classification.kind, classification.first_marker
    );
    Some(MemoryCandidate::new(record, confidence, reason))
}

fn choose_scope(
    message: &MemoryMessage,
    kind: MemoryKind,
    policy: &MemoryPolicy,
) -> Option<(MemoryScope, Option<String>)> {
    let preferred = message.scope.unwrap_or(match kind {
        MemoryKind::Preference => MemoryScope::User,
        MemoryKind::Decision | MemoryKind::Convention => {
            if message.scope_key.is_some() {
                MemoryScope::Workspace
            } else {
                MemoryScope::Local
            }
        }
        MemoryKind::Fact | MemoryKind::Episode => MemoryScope::Local,
    });

    for scope in [
        preferred,
        MemoryScope::User,
        MemoryScope::Local,
        MemoryScope::Workspace,
        MemoryScope::Project,
    ] {
        if !policy.scope_enabled(scope) {
            continue;
        }
        let key = match scope {
            MemoryScope::User => None,
            MemoryScope::Local => message
                .session_id
                .clone()
                .or_else(|| message.scope_key.clone()),
            MemoryScope::Project | MemoryScope::Workspace => message.scope_key.clone(),
        };
        if matches!(scope, MemoryScope::Project | MemoryScope::Workspace) && key.is_none() {
            continue;
        }
        return Some((scope, key));
    }
    None
}

impl MemoryStore {
    /// 按策略抽取并入库：`ask`/`require_review` 只加候选，`auto` 直接 `put`。
    pub fn extract_from_messages(
        &mut self,
        messages: &[MemoryMessage],
        policy: &MemoryPolicy,
    ) -> Result<ExtractionOutcome, MemoryError> {
        ingest_messages(self, messages, policy, false)
    }

    /// 同 [`MemoryStore::extract_from_messages`]，显式传入 Incognito 标记。
    pub fn extract_into_store(
        &mut self,
        messages: &[MemoryMessage],
        policy: &MemoryPolicy,
        incognito: bool,
    ) -> Result<ExtractionOutcome, MemoryError> {
        ingest_messages(self, messages, policy, incognito)
    }
}

fn ingest_messages(
    store: &mut MemoryStore,
    messages: &[MemoryMessage],
    policy: &MemoryPolicy,
    incognito: bool,
) -> Result<ExtractionOutcome, MemoryError> {
    let candidates = extract_candidates_with_incognito(messages, policy, incognito);
    let mut outcome = ExtractionOutcome::default();
    if candidates.is_empty() {
        return Ok(outcome);
    }

    for candidate in candidates {
        if store_contains_content(store, &candidate.record.content) {
            continue;
        }
        let review = policy.require_review || policy.auto_extract == MemoryAutoExtract::Ask;
        if review {
            store.add_candidate(candidate.clone())?;
            outcome.candidates.push(candidate);
        } else {
            let record = store.put(candidate.record.clone())?;
            outcome.records.push(record);
        }
    }
    Ok(outcome)
}

fn store_contains_content(store: &MemoryStore, content: &str) -> bool {
    if store
        .list_candidates()
        .iter()
        .any(|candidate| candidate.record.content == content)
    {
        return true;
    }
    store
        .list(MemoryFilter {
            status: Some(MemoryStatus::Active),
            include_superseded: true,
            ..MemoryFilter::default()
        })
        .iter()
        .any(|record| record.content == content)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn ask_policy() -> MemoryPolicy {
        MemoryPolicy::default()
    }

    #[test]
    fn classifies_preference_and_convention() {
        let candidates = extract_candidates(
            &[
                MemoryMessage::user("I prefer tabs over spaces"),
                MemoryMessage::user("Always run cargo fmt before committing"),
            ],
            &ask_policy(),
        );
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].record.kind, MemoryKind::Preference);
        assert_eq!(candidates[0].record.scope, MemoryScope::User);
        assert_eq!(candidates[1].record.kind, MemoryKind::Convention);
        assert!(candidates[0].confidence >= 0.6);
    }

    #[test]
    fn off_and_incognito_extract_nothing() {
        let message = MemoryMessage::user("I prefer tabs over spaces");
        let off = MemoryPolicy {
            auto_extract: MemoryAutoExtract::Off,
            ..MemoryPolicy::default()
        };
        assert!(extract_candidates(std::slice::from_ref(&message), &off).is_empty());

        let incognito = MemoryPolicy {
            incognito_default: true,
            ..MemoryPolicy::default()
        };
        assert!(extract_candidates(std::slice::from_ref(&message), &incognito).is_empty());
        assert!(extract_candidates_with_incognito(
            std::slice::from_ref(&message),
            &ask_policy(),
            true
        )
        .is_empty());
    }

    #[test]
    fn secret_and_question_messages_are_skipped() {
        let messages = [
            MemoryMessage::user("I prefer sk-abc123 tokens"),
            MemoryMessage::user("Do I prefer tabs?"),
            MemoryMessage::user("I prefer tabs over spaces"),
        ];
        let candidates = extract_candidates(&messages, &ask_policy());
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].record.content, "I prefer tabs over spaces");
    }
}

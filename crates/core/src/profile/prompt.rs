//! Prompt 组装与 `rules-selected` 审计（P8-B）。
//!
//! 契约来源：`data/decisions/0008-p8-profile-contract.md` §4，
//! `data/SPEC-v2.md` §5.1 / §10.6。
//!
//! 组装是纯函数：不读时钟、不读文件系统，环境事实全部由调用方通过
//! [`PromptContext`] 提供，保证可重放与可审计。每次组装都会返回完整的
//! [`RulesSelected`]，宿主负责把它写入 `context/rules-selected` 日志。
//!
//! 三段式布局（符合 KV-cache 约束）：
//!
//! 1. system + stable 段：按 `precedence` 降序、`priority` 降序、`id` 字典序；
//! 2. system + dynamic 段：同样排序，但永远位于全部 stable 段之后；
//! 3. 环境事实（cwd/workspace/time/budget/active files）：位于 system 末尾。
//!
//! `injection_target=meta_user` 的段与 `PromptContext::project_instructions`
//! 合并为第一条 user 消息的附件，绝不写入 system。工具声明只通过
//! [`AssembledPrompt::tool_schemas`] 返回，绝不拼进 system prompt。

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use super::schema::{
    Activation, CacheHint, EngineProfile, InjectionTarget, PromptSegment, ToolDeclaration,
};
use super::validate::ProfileError;

/// 单次组装所需的宿主上下文。
///
/// 所有易变事实（时间、cwd、预算、活动文件）都由宿主显式传入，组装本身
/// 保持纯函数，便于重放与审计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptContext {
    /// 工作区绝对路径（或宿主展示用路径），写入动态环境段。
    pub workspace_path: String,
    /// 工作区稳定标识；同一工作区跨会话不变。
    pub workspace_key: String,
    /// 当前时间的 RFC 3339 文本；由宿主提供，组装不读时钟。
    pub now_rfc3339: String,
    /// 剩余预算的展示文本（例如 `42%` / `$1.20`）；`None` 表示不展示。
    pub budget_remaining: Option<String>,
    /// 本回合已知的活动文件，按宿主给定顺序展示。
    pub active_files: Vec<String>,
    /// AGENTS.md 等项目指令正文；注入首条 user 消息，不进入 system。
    pub project_instructions: Vec<String>,
}

/// 一次组装的完整产物。
#[derive(Debug, Clone, PartialEq)]
pub struct AssembledPrompt {
    /// 稳定前缀 + 动态段 + 环境事实。工具声明不会出现在这里。
    pub system: String,
    /// 第一条 user 消息的附件：meta_user 段 + 项目指令；为空时 `None`。
    pub meta_user: Option<String>,
    /// 工具 schema；由模型请求的 `tools` 字段重新公告，不镜像进 system。
    pub tool_schemas: Vec<ToolDeclaration>,
    /// 本次组装的规则选择审计，宿主必须写入日志。
    pub rules_selected: RulesSelected,
}

/// `context/rules-selected` 事件 payload。
///
/// 字段顺序与 decision 0008 §4 一致；每次组装都必须产生。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RulesSelected {
    /// 组装所用 Profile id。
    pub profile_id: String,
    /// 被选中的段，按实际组装顺序（stable → dynamic → meta_user）。
    pub selected: Vec<SelectedSegment>,
    /// 未选中的段，按 id 字典序；`reason` 说明未求值的激活方式。
    pub skipped: Vec<SkippedSegment>,
    /// 被覆盖的段（仅在绕过校验的重复 id 手写 Profile 中非空）。
    pub overridden: Vec<OverriddenSegment>,
}

/// 被选中的段。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectedSegment {
    /// 段 id。
    pub id: String,
    /// 选中原因；P8 只有 `activation=always`，enforced 段附加标记。
    pub reason: String,
    /// 规则层级。
    pub precedence: i64,
    /// 段优先级。
    pub priority: f64,
}

/// 未被选中的段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedSegment {
    /// 段 id。
    pub id: String,
    /// 跳过原因（激活方式在 P8 未求值）。
    pub reason: String,
}

/// 被覆盖的段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverriddenSegment {
    /// 被覆盖的段 id。
    pub id: String,
    /// 覆盖它的段 id。
    pub by: String,
}

/// 按 decision 0008 §4 组装 Profile。
///
/// 只选中 `activation=always` 且无 `when` 条件的段；`file_glob` /
/// `description` / `manual` 记录为 skipped。`when` 条件在 P8 没有求值器，
/// 为 fail-closed 起见同样跳过。组装本身不做校验，也不会 panic：
/// 重复 id（校验本应拒绝）由组装确定性去重并记入 `overridden`。
///
/// # Errors
///
/// 当前 P8 组装没有失败路径，保留 `Result` 以匹配 0008 契约，并为后续
/// 条件求值/预算裁剪留下扩展点。
pub fn assemble(
    profile: &EngineProfile,
    ctx: &PromptContext,
) -> Result<AssembledPrompt, ProfileError> {
    let (unique, overridden) = deduplicate(profile);

    let mut selected_segments: Vec<&PromptSegment> = Vec::new();
    let mut skipped: Vec<SkippedSegment> = Vec::new();
    for segment in unique {
        match segment.activation {
            Activation::Always => {
                if segment.when.is_some() {
                    skipped.push(SkippedSegment {
                        id: segment.id.clone(),
                        reason: "when: condition not evaluated in P8".to_owned(),
                    });
                } else {
                    selected_segments.push(segment);
                }
            }
            Activation::FileGlob => skipped.push(SkippedSegment {
                id: segment.id.clone(),
                reason: "activation=file_glob: not evaluated in P8".to_owned(),
            }),
            Activation::Description => skipped.push(SkippedSegment {
                id: segment.id.clone(),
                reason: "activation=description: not evaluated in P8".to_owned(),
            }),
            Activation::Manual => skipped.push(SkippedSegment {
                id: segment.id.clone(),
                reason: "activation=manual: not activated by host".to_owned(),
            }),
        }
    }

    let mut stable: Vec<&PromptSegment> = Vec::new();
    let mut dynamic: Vec<&PromptSegment> = Vec::new();
    let mut meta: Vec<&PromptSegment> = Vec::new();
    for segment in selected_segments {
        match (segment.injection_target, segment.cache_hint) {
            (InjectionTarget::System, CacheHint::Stable) => stable.push(segment),
            (InjectionTarget::System, CacheHint::Dynamic) => dynamic.push(segment),
            (InjectionTarget::MetaUser, _) => meta.push(segment),
        }
    }
    stable.sort_by(rule_order);
    dynamic.sort_by(rule_order);
    meta.sort_by(rule_order);

    let mut audit_selected: Vec<SelectedSegment> =
        Vec::with_capacity(stable.len() + dynamic.len() + meta.len());
    for segment in stable.iter().chain(&dynamic).chain(&meta) {
        audit_selected.push(SelectedSegment {
            id: segment.id.clone(),
            reason: selected_reason(segment),
            precedence: segment.precedence,
            priority: segment.priority,
        });
    }

    skipped.sort_by(|left, right| left.id.cmp(&right.id));

    // 稳定前缀 → 动态段 → 环境事实。环境事实永远在最后，避免时间/cwd
    // 漂移破坏 cache 前缀（SPEC §10.6）。
    let mut system_blocks: Vec<String> = Vec::with_capacity(stable.len() + dynamic.len() + 1);
    for segment in &stable {
        system_blocks.push(segment.content.clone());
    }
    for segment in &dynamic {
        system_blocks.push(segment.content.clone());
    }
    system_blocks.push(environment_block(ctx));

    // meta_user 与项目指令只走 user 侧附件，绝不写入 system。
    let mut meta_blocks: Vec<String> = meta.iter().map(|segment| segment.content.clone()).collect();
    meta_blocks.extend(ctx.project_instructions.iter().cloned());
    let meta_user = if meta_blocks.is_empty() {
        None
    } else {
        Some(meta_blocks.join("\n\n"))
    };

    Ok(AssembledPrompt {
        system: system_blocks.join("\n\n"),
        meta_user,
        tool_schemas: profile.tool_declarations.clone(),
        rules_selected: RulesSelected {
            profile_id: profile.id.clone(),
            selected: audit_selected,
            skipped,
            overridden,
        },
    })
}

/// 规则排序：`precedence` 降序 → `priority` 降序 → `id` 字典序。
fn rule_order(left: &&PromptSegment, right: &&PromptSegment) -> Ordering {
    right
        .precedence
        .cmp(&left.precedence)
        .then_with(|| right.priority.total_cmp(&left.priority))
        .then_with(|| left.id.cmp(&right.id))
}

/// 选中原因；enforced 段在审计中显式标记。
fn selected_reason(segment: &PromptSegment) -> String {
    if segment.enforced {
        "activation=always; enforced=true".to_owned()
    } else {
        "activation=always".to_owned()
    }
}

/// 去重：同 id 的手写 Profile（校验被绕过）只保留最强声明，其余记入
/// `overridden`。强度顺序为 enforced → precedence → priority，确保
/// enforced 段不会被同 id 的低层级段覆盖。
fn deduplicate(profile: &EngineProfile) -> (Vec<&PromptSegment>, Vec<OverriddenSegment>) {
    let mut unique: Vec<&PromptSegment> = Vec::new();
    let mut overridden: Vec<OverriddenSegment> = Vec::new();

    for segment in &profile.system_prompt_segments {
        match unique.iter().position(|existing| existing.id == segment.id) {
            Some(index) => {
                let existing = unique[index];
                if is_stronger(segment, existing) {
                    overridden.push(OverriddenSegment {
                        id: existing.id.clone(),
                        by: segment.id.clone(),
                    });
                    unique[index] = segment;
                } else {
                    overridden.push(OverriddenSegment {
                        id: segment.id.clone(),
                        by: existing.id.clone(),
                    });
                }
            }
            None => unique.push(segment),
        }
    }

    overridden.sort_by(|left, right| left.id.cmp(&right.id).then_with(|| left.by.cmp(&right.by)));
    (unique, overridden)
}

/// 比较同 id 声明的强度：enforced → precedence → priority。
fn is_stronger(candidate: &PromptSegment, current: &PromptSegment) -> bool {
    match candidate.enforced.cmp(&current.enforced) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match candidate.precedence.cmp(&current.precedence) {
            Ordering::Greater => true,
            Ordering::Less => false,
            Ordering::Equal => candidate.priority.total_cmp(&current.priority) == Ordering::Greater,
        },
    }
}

/// 动态环境事实；放在 system 末尾，不参与稳定前缀。
fn environment_block(ctx: &PromptContext) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(8);
    lines.push("## Environment".to_owned());
    lines.push(format!("- cwd: {}", ctx.workspace_path));
    lines.push(format!("- workspace: {}", ctx.workspace_key));
    lines.push(format!("- time: {}", ctx.now_rfc3339));
    if let Some(budget) = &ctx.budget_remaining {
        lines.push(format!("- budget_remaining: {budget}"));
    }
    if !ctx.active_files.is_empty() {
        lines.push("- active_files:".to_owned());
        for file in &ctx.active_files {
            lines.push(format!("  - {file}"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    /// 组装所需的最小合法 Profile JSON；各测试只覆盖自己关心的字段。
    fn profile_with(segments: Vec<Value>, tools: Vec<Value>) -> EngineProfile {
        serde_json::from_value(json!({
            "id": "test-profile",
            "display_name": "Test Profile",
            "source": "built-in",
            "system_prompt_segments": segments,
            "tool_declarations": tools,
            "loop_policy": {
                "max_rounds": 8,
                "termination": {
                    "root": { "kind": "no_tool_calls" },
                    "evaluate_on": "after_round",
                    "reset_on": "run_start",
                    "hard_guards": {
                        "max_rounds": 8,
                        "max_tokens": 100_000,
                        "max_cost_usd": 1.0,
                        "max_wall_clock_ms": 60_000
                    }
                }
            },
            "approval_policy": {},
            "persona": {}
        }))
        .expect("test profile should deserialize")
    }

    // 测试构造器显式列出全部段字段，便于每个用例一眼看清规则形状。
    #[allow(clippy::too_many_arguments)]
    fn segment(
        id: &str,
        content: &str,
        activation: &str,
        target: &str,
        cache: &str,
        precedence: i64,
        priority: f64,
        enforced: bool,
    ) -> Value {
        json!({
            "id": id,
            "priority": priority,
            "content": content,
            "source": "test",
            "source_digest": "sha256:test",
            "activation": activation,
            "precedence": precedence,
            "enforced": enforced,
            "injection_target": target,
            "cache_hint": cache
        })
    }

    fn stable(id: &str, content: &str, precedence: i64, priority: f64) -> Value {
        segment(
            id, content, "always", "system", "stable", precedence, priority, false,
        )
    }

    fn context() -> PromptContext {
        PromptContext {
            workspace_path: "C:/work/witcode".to_owned(),
            workspace_key: "workspace-key".to_owned(),
            now_rfc3339: "2026-12-07T00:00:00Z".to_owned(),
            budget_remaining: Some("42%".to_owned()),
            active_files: vec!["src/lib.rs".to_owned()],
            project_instructions: vec!["Follow AGENTS.md".to_owned()],
        }
    }

    #[test]
    fn orders_stable_segments_by_precedence_priority_and_id() {
        let profile = profile_with(
            vec![
                stable("low", "LOW", 10, 100.0),
                segment(
                    "beta", "BETA", "always", "system", "stable", 100, 9.0, false,
                ),
                segment(
                    "alpha", "ALPHA", "always", "system", "stable", 100, 9.0, false,
                ),
                segment(
                    "zulu", "ZULU", "always", "system", "stable", 100, 10.0, false,
                ),
            ],
            Vec::new(),
        );

        let assembled = assemble(&profile, &context()).expect("assembly");

        let zulu = assembled.system.find("ZULU").expect("zulu present");
        let alpha = assembled.system.find("ALPHA").expect("alpha present");
        let beta = assembled.system.find("BETA").expect("beta present");
        let low = assembled.system.find("LOW").expect("low present");
        assert!(
            zulu < alpha && alpha < beta && beta < low,
            "unexpected stable order: {zulu}, {alpha}, {beta}, {low}"
        );

        let ids: Vec<&str> = assembled
            .rules_selected
            .selected
            .iter()
            .map(|segment| segment.id.as_str())
            .collect();
        assert_eq!(ids, vec!["zulu", "alpha", "beta", "low"]);
    }

    #[test]
    fn stable_prefix_precedes_dynamic_segments_and_environment() {
        let profile = profile_with(
            vec![
                segment(
                    "environment-note",
                    "DYNAMIC_MARKER",
                    "always",
                    "system",
                    "dynamic",
                    200,
                    100.0,
                    false,
                ),
                stable("identity", "STABLE_MARKER", 1, 1.0),
            ],
            Vec::new(),
        );

        let assembled = assemble(&profile, &context()).expect("assembly");

        let stable_index = assembled.system.find("STABLE_MARKER").expect("stable");
        let dynamic_index = assembled.system.find("DYNAMIC_MARKER").expect("dynamic");
        let environment_index = assembled
            .system
            .find("## Environment")
            .expect("environment block");
        assert!(
            stable_index < dynamic_index && dynamic_index < environment_index,
            "stable/dynamic/environment order violated"
        );
        assert!(assembled.system.contains("C:/work/witcode"));
        assert!(assembled.system.contains("2026-12-07T00:00:00Z"));
        assert!(assembled.system.contains("42%"));
        assert!(assembled.system.contains("src/lib.rs"));
    }

    #[test]
    fn meta_user_content_never_reaches_system() {
        let profile = profile_with(
            vec![
                stable("identity", "SYSTEM_MARKER", 10, 10.0),
                segment(
                    "conventions",
                    "META_MARKER",
                    "always",
                    "meta_user",
                    "stable",
                    20,
                    20.0,
                    false,
                ),
            ],
            Vec::new(),
        );

        let assembled = assemble(&profile, &context()).expect("assembly");

        assert!(assembled.system.contains("SYSTEM_MARKER"));
        assert!(!assembled.system.contains("META_MARKER"));
        assert!(!assembled.system.contains("Follow AGENTS.md"));

        let meta = assembled.meta_user.expect("meta_user attachment");
        assert!(meta.contains("META_MARKER"));
        assert!(meta.contains("Follow AGENTS.md"));
    }

    #[test]
    fn meta_user_is_none_without_meta_segments_or_project_instructions() {
        let profile = profile_with(vec![stable("identity", "SYSTEM", 10, 10.0)], Vec::new());
        let mut ctx = context();
        ctx.project_instructions.clear();

        let assembled = assemble(&profile, &ctx).expect("assembly");

        assert!(assembled.meta_user.is_none());
    }

    #[test]
    fn tool_schemas_are_returned_separately_and_never_embedded_in_system() {
        let tools = vec![json!({
            "name": "exec_command",
            "description": "TOOL_DESCRIPTION_MARKER",
            "channel": "command",
            "signature": "exec_command({cmd})",
            "parser_ref": "witcode/parser/exec-command@1",
            "normalizer_ref": "witcode/normalizer/exec-command@1",
            "input_schema": { "type": "object" },
            "side_effect_scope": "workspace",
            "risk_level": "medium"
        })];
        let profile = profile_with(vec![stable("identity", "SYSTEM_MARKER", 10, 10.0)], tools);

        let assembled = assemble(&profile, &context()).expect("assembly");

        assert!(!assembled.system.contains("TOOL_DESCRIPTION_MARKER"));
        assert!(!assembled.system.contains("exec_command({cmd})"));
        assert_eq!(assembled.tool_schemas.len(), 1);
        assert_eq!(assembled.tool_schemas[0].name, "exec_command");
    }

    #[test]
    fn records_skip_reasons_for_unevaluated_activations() {
        let mut conditional = segment(
            "conditional",
            "COND",
            "always",
            "system",
            "stable",
            100,
            1.0,
            false,
        );
        conditional.as_object_mut().expect("segment object").insert(
            "when".to_owned(),
            json!({ "op": "eq", "field": "mode", "value": "x" }),
        );

        let profile = profile_with(
            vec![
                stable("keep", "KEEP", 100, 50.0),
                segment(
                    "glob",
                    "GLOB",
                    "file_glob",
                    "system",
                    "dynamic",
                    100,
                    40.0,
                    false,
                ),
                segment(
                    "described",
                    "DESC",
                    "description",
                    "system",
                    "dynamic",
                    100,
                    30.0,
                    false,
                ),
                segment(
                    "manual", "MANUAL", "manual", "system", "dynamic", 100, 20.0, false,
                ),
                conditional,
            ],
            Vec::new(),
        );

        let assembled = assemble(&profile, &context()).expect("assembly");

        let selected: Vec<&str> = assembled
            .rules_selected
            .selected
            .iter()
            .map(|segment| segment.id.as_str())
            .collect();
        assert_eq!(selected, vec!["keep"]);

        let skipped: Vec<(&str, &str)> = assembled
            .rules_selected
            .skipped
            .iter()
            .map(|segment| (segment.id.as_str(), segment.reason.as_str()))
            .collect();
        assert_eq!(
            skipped.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec!["conditional", "described", "glob", "manual"]
        );
        assert!(skipped[0].1.contains("when"));
        assert!(skipped[1].1.contains("description"));
        assert!(skipped[2].1.contains("file_glob"));
        assert!(skipped[3].1.contains("manual"));

        assert!(!assembled.system.contains("COND"));
        assert!(!assembled.system.contains("GLOB"));
        assert!(!assembled.system.contains("DESC"));
        assert!(!assembled.system.contains("MANUAL"));
    }

    #[test]
    fn rules_selected_is_stable_across_input_order() {
        let forward = profile_with(
            vec![
                stable("a", "A", 100, 2.0),
                stable("b", "B", 100, 1.0),
                stable("c", "C", 50, 3.0),
            ],
            Vec::new(),
        );
        let reversed = profile_with(
            vec![
                stable("c", "C", 50, 3.0),
                stable("b", "B", 100, 1.0),
                stable("a", "A", 100, 2.0),
            ],
            Vec::new(),
        );

        let first = assemble(&forward, &context()).expect("assembly");
        let second = assemble(&reversed, &context()).expect("assembly");

        assert_eq!(first.system, second.system);
        assert_eq!(first.rules_selected, second.rules_selected);
    }

    #[test]
    fn works_without_stable_segments() {
        let profile = profile_with(
            vec![
                segment(
                    "dynamic", "DYN", "always", "system", "dynamic", 10, 10.0, false,
                ),
                segment(
                    "meta",
                    "META",
                    "always",
                    "meta_user",
                    "dynamic",
                    10,
                    10.0,
                    false,
                ),
            ],
            Vec::new(),
        );

        let assembled = assemble(&profile, &context()).expect("assembly");

        assert!(assembled.system.starts_with("DYN\n\n## Environment"));
        assert!(assembled.system.find("DYN") < assembled.system.find("## Environment"));
        assert!(!assembled.system.contains("META"));
        assert!(assembled.meta_user.expect("meta user").contains("META"));
    }

    #[test]
    fn assembles_duplicate_ids_without_panicking_and_records_overrides() {
        let profile = profile_with(
            vec![
                segment("dup", "WEAK", "always", "system", "stable", 1, 1.0, false),
                segment("dup", "STRONG", "always", "system", "stable", 1, 1.0, true),
            ],
            Vec::new(),
        );

        let assembled = assemble(&profile, &context()).expect("assembly");

        assert!(assembled.system.contains("STRONG"));
        assert!(!assembled.system.contains("WEAK"));
        assert_eq!(assembled.rules_selected.overridden.len(), 1);
        assert_eq!(assembled.rules_selected.overridden[0].id, "dup");
    }

    #[test]
    fn enforced_segments_are_flagged_in_the_audit() {
        let profile = profile_with(
            vec![
                segment(
                    "identity", "IDENTITY", "always", "system", "stable", 100, 100.0, true,
                ),
                stable("plain", "PLAIN", 90, 90.0),
            ],
            Vec::new(),
        );

        let assembled = assemble(&profile, &context()).expect("assembly");

        let identity = assembled
            .rules_selected
            .selected
            .iter()
            .find(|segment| segment.id == "identity")
            .expect("identity selected");
        assert!(identity.reason.contains("enforced"));
        let plain = assembled
            .rules_selected
            .selected
            .iter()
            .find(|segment| segment.id == "plain")
            .expect("plain selected");
        assert_eq!(plain.reason, "activation=always");
    }

    #[test]
    fn empty_optional_environment_fields_are_omitted() {
        let profile = profile_with(vec![stable("identity", "SYSTEM", 10, 10.0)], Vec::new());
        let ctx = PromptContext {
            workspace_path: "C:/w".to_owned(),
            workspace_key: "key".to_owned(),
            now_rfc3339: "2026-12-07T01:00:00Z".to_owned(),
            budget_remaining: None,
            active_files: Vec::new(),
            project_instructions: Vec::new(),
        };

        let assembled = assemble(&profile, &ctx).expect("assembly");

        assert!(!assembled.system.contains("budget_remaining"));
        assert!(!assembled.system.contains("active_files"));
        assert!(assembled.system.contains("- cwd: C:/w"));
        assert!(assembled.system.contains("- workspace: key"));
    }

    #[test]
    fn rules_selected_serializes_with_contract_field_names() {
        let profile = profile_with(vec![stable("identity", "SYSTEM", 10, 10.0)], Vec::new());
        let assembled = assemble(&profile, &context()).expect("assembly");

        let value = serde_json::to_value(&assembled.rules_selected).expect("serialize");
        assert_eq!(value["profile_id"], "test-profile");
        assert!(value["selected"].is_array());
        assert!(value["skipped"].is_array());
        assert!(value["overridden"].is_array());
        assert_eq!(value["selected"][0]["id"], "identity");
        assert_eq!(value["selected"][0]["reason"], "activation=always");
        assert_eq!(value["selected"][0]["precedence"], 10);
        assert_eq!(value["selected"][0]["priority"], 10.0);
    }
}

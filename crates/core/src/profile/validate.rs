//! Engine Profile 挂载期静态校验（P8-A）。
//!
//! 契约来源：`data/decisions/0008-p8-profile-contract.md` §3。
//!
//! 校验是纯函数、fail-closed：收集全部诊断后一次性返回，任一失败即拒绝
//! 挂载。P8 不执行审批求值，只校验数据形状与安全边界。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::agent_loop::termination::{TerminationLeaf, TerminationNode};

use super::schema::{
    EngineProfile, ExecDecision, InjectionTarget, MaxRounds, PermissionMode, RuleEffect,
    SideEffectScope, Source, ToolDeclaration, HOST_PARSE_CONTRACT_VERSION,
};

/// 单条校验诊断：字段路径 + 原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileDiagnostic {
    /// 字段路径，例如 `tool_declarations[0].signature`。
    pub field: String,
    /// 人类可读原因，不含绝对路径或密钥。
    pub reason: String,
}

/// Profile 校验失败。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileError {
    /// 全部诊断，按校验顺序排列。
    pub diagnostics: Vec<ProfileDiagnostic>,
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("profile validation failed")?;
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index == 0 {
                formatter.write_str(": ")?;
            } else {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{}: {}", diagnostic.field, diagnostic.reason)?;
        }
        Ok(())
    }
}

impl std::error::Error for ProfileError {}

/// 校验 `profile`；成功返回 `Ok(())`，失败返回全部诊断。
///
/// 校验项（decision 0008 §3）：
/// 1. 身份/唯一性/有限 priority；
/// 2. `max_rounds` 仅显式无限且 hard guard 有限；
/// 3. 终止工具存在、`terminating=true`、无副作用；
/// 4. channel/parser 版本；
/// 5. signature 占位符与 args 完全一致；
/// 6. tools/disallowed_tools 只引用已声明工具且交集为空；
/// 7. `meta_user` 段不得内嵌工具 schema/声明；
/// 8. 项目来源不得提权到 `yolo`/`bypass`；
/// 9. `restrict_only` 不得贡献 allow 规则或提权模式（P15）。
pub fn validate_profile(profile: &EngineProfile) -> Result<(), ProfileError> {
    let mut diagnostics = DiagnosticSink::default();
    collect_diagnostics(profile, &mut diagnostics);
    diagnostics.finish()
}

/// 在 [`validate_profile`] 基础上追加 restrict-only 相对约束。
///
/// 仅当 `profile.restrict_only == true` 时检查；父 Profile 由宿主提供：
/// - 子 `permission_mode` 不得比父更宽松（缺失表示继承父）；
/// - 子 `tool_declarations` 不得新增父未声明的工具；
/// - 子 `tools`/`skills`/`mcp_servers` 白名单不得超出父的有效集合；
/// - 父的 deny/ask 规则仍由求值器取交集，本函数只检查数据形状。
pub fn validate_profile_against_parent(
    profile: &EngineProfile,
    parent: &EngineProfile,
) -> Result<(), ProfileError> {
    let mut diagnostics = DiagnosticSink::default();
    collect_diagnostics(profile, &mut diagnostics);
    validate_parent_constraints(profile, parent, &mut diagnostics);
    diagnostics.finish()
}

fn collect_diagnostics(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    validate_identity(profile, diagnostics);
    validate_segments(profile, diagnostics);
    validate_tool_declarations(profile, diagnostics);
    validate_loop_policy(profile, diagnostics);
    validate_tool_lists(profile, diagnostics);
    validate_permission_mode(profile, diagnostics);
    validate_restrict_only(profile, diagnostics);
}

fn validate_identity(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    if profile.id.trim().is_empty() {
        diagnostics.push("id", "must not be empty");
    }
    if profile.display_name.trim().is_empty() {
        diagnostics.push("display_name", "must not be empty");
    }
}

fn validate_segments(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();

    for (index, segment) in profile.system_prompt_segments.iter().enumerate() {
        if segment.id.trim().is_empty() {
            diagnostics.push(
                format!("system_prompt_segments[{index}].id"),
                "must not be empty",
            );
        } else if let Some(first) = seen.insert(segment.id.as_str(), index) {
            diagnostics.push(
                format!("system_prompt_segments[{index}].id"),
                format!(
                    "duplicate segment id {:?} (first declared at index {first})",
                    segment.id
                ),
            );
        }

        if !segment.priority.is_finite() {
            diagnostics.push(
                format!("system_prompt_segments[{index}].priority"),
                "must be a finite number",
            );
        }

        // meta_user 段可以稳定（decision §6 的 project-conventions），但不得
        // 内嵌工具 schema/声明：工具 schema 只走请求的 tools 字段。
        if segment.injection_target == InjectionTarget::MetaUser
            && contains_tool_schema_content(&segment.content)
        {
            diagnostics.push(
                format!("system_prompt_segments[{index}].content"),
                "meta_user segments must not embed tool schema or tool declarations; \
                 tool schemas are announced through the request tools field",
            );
        }
    }
}

fn validate_tool_declarations(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    let mut seen_names: BTreeMap<&str, usize> = BTreeMap::new();

    for (tool_index, tool) in profile.tool_declarations.iter().enumerate() {
        let path = format!("tool_declarations[{tool_index}]");

        if tool.name.trim().is_empty() {
            diagnostics.push(format!("{path}.name"), "must not be empty");
        } else if let Some(first) = seen_names.insert(tool.name.as_str(), tool_index) {
            diagnostics.push(
                format!("{path}.name"),
                format!(
                    "duplicate tool name {:?} (first declared at index {first})",
                    tool.name
                ),
            );
        }

        if tool.parser_ref.trim().is_empty() {
            diagnostics.push(format!("{path}.parser_ref"), "must not be empty");
        }
        if tool.normalizer_ref.trim().is_empty() {
            diagnostics.push(format!("{path}.normalizer_ref"), "must not be empty");
        }
        if tool.parse_contract_version != HOST_PARSE_CONTRACT_VERSION {
            diagnostics.push(
                format!("{path}.parse_contract_version"),
                format!(
                    "parser contract version {} is not supported by this host (expected {})",
                    tool.parse_contract_version, HOST_PARSE_CONTRACT_VERSION
                ),
            );
        }

        if tool.terminating && tool.side_effect_scope != SideEffectScope::None {
            diagnostics.push(
                format!("{path}.side_effect_scope"),
                "terminating tools must have side_effect_scope=\"none\"",
            );
        }

        validate_tool_arguments(tool, &path, diagnostics);
    }
}

fn validate_tool_arguments(
    tool: &ToolDeclaration,
    tool_path: &str,
    diagnostics: &mut DiagnosticSink,
) {
    let mut argument_names: BTreeSet<&str> = BTreeSet::new();

    for (arg_index, argument) in tool.args.iter().enumerate() {
        if argument.name.trim().is_empty() {
            diagnostics.push(
                format!("{tool_path}.args[{arg_index}].name"),
                "argument name must not be empty",
            );
        }
        if !argument_names.insert(argument.name.as_str()) {
            diagnostics.push(
                format!("{tool_path}.args[{arg_index}].name"),
                format!("duplicate argument name {:?}", argument.name),
            );
        }
    }

    match parse_signature_placeholders(&tool.signature) {
        Ok(placeholders) => {
            let expected: BTreeSet<String> = argument_names
                .iter()
                .map(|name| (*name).to_string())
                .collect();

            if placeholders != expected {
                let missing: Vec<&String> = expected.difference(&placeholders).collect();
                let undeclared: Vec<&String> = placeholders.difference(&expected).collect();
                let mut reason =
                    String::from("signature placeholders must exactly match args[].name");
                if !missing.is_empty() {
                    reason.push_str(&format!("; no placeholder for args {missing:?}"));
                }
                if !undeclared.is_empty() {
                    reason.push_str(&format!(
                        "; placeholders without argument declarations {undeclared:?}"
                    ));
                }
                diagnostics.push(format!("{tool_path}.signature"), reason);
            }

            for argument in &tool.args {
                if argument.required && !placeholders.contains(&argument.name) {
                    diagnostics.push(
                        format!("{tool_path}.signature"),
                        format!(
                            "required argument {:?} must appear in signature",
                            argument.name
                        ),
                    );
                }
            }
        }
        Err(reason) => diagnostics.push(format!("{tool_path}.signature"), reason),
    }
}

fn validate_loop_policy(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    if profile.loop_policy.max_rounds == MaxRounds::Infinite {
        let guard = profile.loop_policy.termination.hard_guards.max_rounds;
        if guard == 0 || guard == u64::MAX {
            diagnostics.push(
                "loop_policy.termination.hard_guards.max_rounds",
                format!(
                    "must be a finite, non-zero ceiling when loop_policy.max_rounds is \
                     \"infinite\" (got {guard}; u64::MAX means unbounded)"
                ),
            );
        }
    }

    if has_empty_all(&profile.loop_policy.termination.root) {
        diagnostics.push(
            "loop_policy.termination.root",
            "empty \"all\" nodes terminate immediately and are not allowed in a profile",
        );
    }

    let mut submit_signals = BTreeSet::new();
    collect_submit_signals(&profile.loop_policy.termination.root, &mut submit_signals);

    let tool_indexes: BTreeMap<&str, usize> = profile
        .tool_declarations
        .iter()
        .enumerate()
        .map(|(index, tool)| (tool.name.as_str(), index))
        .collect();

    for signal in submit_signals {
        let Some(tool_index) = tool_indexes.get(signal.as_str()).copied() else {
            diagnostics.push(
                "loop_policy.termination",
                format!("submit_signal {signal:?} has no matching tool declaration"),
            );
            continue;
        };

        let tool = &profile.tool_declarations[tool_index];
        if !tool.terminating {
            diagnostics.push(
                format!("tool_declarations[{tool_index}].terminating"),
                format!(
                    "tool {:?} is referenced by termination.submit_signal and must declare \
                     terminating=true",
                    tool.name
                ),
            );
        }
        if tool.side_effect_scope != SideEffectScope::None {
            // 终止工具整体约束已在工具循环中检查；这里补充指向终止信号的定位。
            diagnostics.push(
                format!("tool_declarations[{tool_index}].side_effect_scope"),
                format!(
                    "tool {:?} is referenced by termination.submit_signal and must have \
                     side_effect_scope=\"none\"",
                    tool.name
                ),
            );
        }
    }
}

fn validate_tool_lists(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    let declared: BTreeSet<&str> = profile
        .tool_declarations
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();

    if let Some(tools) = &profile.tools {
        for (index, name) in tools.iter().enumerate() {
            if !declared.contains(name.as_str()) {
                diagnostics.push(
                    format!("tools[{index}]"),
                    format!("tool {name:?} is not declared in tool_declarations"),
                );
            }
        }
    }

    if let Some(disallowed) = &profile.disallowed_tools {
        for (index, name) in disallowed.iter().enumerate() {
            if !declared.contains(name.as_str()) {
                diagnostics.push(
                    format!("disallowed_tools[{index}]"),
                    format!("tool {name:?} is not declared in tool_declarations"),
                );
            }
        }
    }

    if let (Some(tools), Some(disallowed)) = (&profile.tools, &profile.disallowed_tools) {
        let denied: BTreeSet<&str> = disallowed.iter().map(String::as_str).collect();
        for name in tools {
            if denied.contains(name.as_str()) {
                diagnostics.push(
                    "disallowed_tools",
                    format!("tool {name:?} appears in both tools and disallowed_tools"),
                );
            }
        }
    }
}

fn validate_permission_mode(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    if profile.source != Source::Project {
        return;
    }

    if let Some(mode) = profile.permission_mode {
        if matches!(mode, PermissionMode::Yolo | PermissionMode::Bypass) {
            diagnostics.push(
                "permission_mode",
                format!(
                    "project profiles must not use the escalating mode {mode:?}; \
                     remove permission_mode or choose a restricted mode"
                ),
            );
        }
    }
}

/// restrict-only 的内在约束（不依赖父 Profile）。
///
/// 插件来源必须显式标记 `restrict_only=true`；受限 Profile 不得贡献
/// `allow` 规则，也不得选择自动放行的模式。相对父会话的收紧由
/// [`validate_profile_against_parent`] 检查。
fn validate_restrict_only(profile: &EngineProfile, diagnostics: &mut DiagnosticSink) {
    if profile.source == Source::Plugin && !profile.restrict_only {
        diagnostics.push(
            "restrict_only",
            "plugin profiles must set restrict_only=true; effective permissions are \
             min(parent session, declaration)",
        );
    }

    if !profile.restrict_only {
        return;
    }

    if let Some(mode) = profile.permission_mode {
        if matches!(
            mode,
            PermissionMode::Auto | PermissionMode::Yolo | PermissionMode::Bypass
        ) {
            diagnostics.push(
                "permission_mode",
                format!(
                    "restrict_only profiles must not use the escalating mode {mode:?}; \
                     inherit the parent mode or choose a stricter one"
                ),
            );
        }
    }

    for (index, rule) in profile.approval_policy.exec_rules.iter().enumerate() {
        if rule.decision == ExecDecision::Allow {
            diagnostics.push(
                format!("approval_policy.exec_rules[{index}].decision"),
                "restrict_only profiles must not contribute allow rules; use prompt or prompt_user",
            );
        }
    }

    for (index, rule) in profile.approval_policy.capability_rules.iter().enumerate() {
        if rule.effect == RuleEffect::Allow {
            diagnostics.push(
                format!("approval_policy.capability_rules[{index}].effect"),
                "restrict_only profiles must not contribute allow rules; use ask or deny",
            );
        }
    }
}

/// 权限模式宽松度排序；数值越大越宽松。
pub const fn permission_mode_rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Plan => 0,
        PermissionMode::Guarded => 1,
        PermissionMode::Default => 2,
        PermissionMode::AcceptEdits => 3,
        PermissionMode::Auto => 4,
        PermissionMode::Yolo => 5,
        PermissionMode::Bypass => 6,
    }
}

fn validate_parent_constraints(
    profile: &EngineProfile,
    parent: &EngineProfile,
    diagnostics: &mut DiagnosticSink,
) {
    if !profile.restrict_only {
        diagnostics.push(
            "restrict_only",
            "validate_profile_against_parent requires restrict_only=true",
        );
        return;
    }

    let parent_mode = parent.permission_mode.unwrap_or(PermissionMode::Default);
    if let Some(child_mode) = profile.permission_mode {
        if permission_mode_rank(child_mode) > permission_mode_rank(parent_mode) {
            diagnostics.push(
                "permission_mode",
                format!(
                    "restrict_only profile mode {child_mode:?} is less restrictive than the \
                     parent mode {parent_mode:?}"
                ),
            );
        }
    }

    let parent_tools: BTreeSet<&str> = parent
        .tool_declarations
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();

    for (index, tool) in profile.tool_declarations.iter().enumerate() {
        if !parent_tools.contains(tool.name.as_str()) {
            diagnostics.push(
                format!("tool_declarations[{index}].name"),
                format!(
                    "restrict_only profile must not add tool {:?}; the parent does not declare it",
                    tool.name
                ),
            );
        }
    }

    if let Some(child_tools) = &profile.tools {
        for (index, name) in child_tools.iter().enumerate() {
            let available = match &parent.tools {
                Some(parent_tools) => parent_tools.iter().any(|tool| tool == name),
                None => parent_tools.contains(name.as_str()),
            };
            if !available {
                diagnostics.push(
                    format!("tools[{index}]"),
                    format!(
                        "restrict_only profile tool {name:?} is not available in the parent profile"
                    ),
                );
            }
        }
    }

    validate_allowlist_subset(
        "skills",
        profile.skills.as_deref(),
        parent.skills.as_deref(),
        diagnostics,
    );
    validate_allowlist_subset(
        "mcp_servers",
        profile.mcp_servers.as_deref(),
        parent.mcp_servers.as_deref(),
        diagnostics,
    );
}

fn validate_allowlist_subset(
    field: &str,
    child: Option<&[String]>,
    parent: Option<&[String]>,
    diagnostics: &mut DiagnosticSink,
) {
    let (Some(child), Some(parent)) = (child, parent) else {
        return;
    };
    for (index, name) in child.iter().enumerate() {
        if !parent.iter().any(|candidate| candidate == name) {
            diagnostics.push(
                format!("{field}[{index}]"),
                format!(
                    "restrict_only profile must not add {field} entry {name:?}; \
                     the parent does not declare it"
                ),
            );
        }
    }
}

fn collect_submit_signals(node: &TerminationNode, signals: &mut BTreeSet<String>) {
    match node {
        TerminationNode::Leaf(TerminationLeaf::SubmitSignal { signal }) => {
            signals.insert(signal.clone());
        }
        TerminationNode::Leaf(_) => {}
        TerminationNode::Any { children } | TerminationNode::All { children } => {
            for child in children {
                collect_submit_signals(child, signals);
            }
        }
        TerminationNode::Not { child } => collect_submit_signals(child, signals),
    }
}

fn has_empty_all(node: &TerminationNode) -> bool {
    match node {
        TerminationNode::Leaf(_) => false,
        TerminationNode::Any { children } => children.iter().any(has_empty_all),
        TerminationNode::All { children } => {
            children.is_empty() || children.iter().any(has_empty_all)
        }
        TerminationNode::Not { child } => has_empty_all(child),
    }
}

/// 工具声明/schema 的特征键；出现在 meta_user 段正文中即视为内嵌工具 schema。
const TOOL_SCHEMA_MARKERS: &[&str] = &[
    "tool_declarations",
    "input_schema",
    "parser_ref",
    "normalizer_ref",
    "parse_contract_version",
    "side_effect_scope",
    "output_safety",
    "always_ask",
    "allowed_in_plan_mode",
];

fn contains_tool_schema_content(content: &str) -> bool {
    TOOL_SCHEMA_MARKERS
        .iter()
        .any(|marker| content.contains(marker))
}

/// 解析 signature 占位符，支持 `{name}` 与 `{{name}}` 两种形式。
///
/// 占位符名只允许 ASCII 字母、数字、`_`、`-`、`.`；未闭合或多余的括号
/// 视为 malformed，fail-closed。
fn parse_signature_placeholders(signature: &str) -> Result<BTreeSet<String>, String> {
    let mut placeholders = BTreeSet::new();
    let bytes = signature.as_bytes();
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                if bytes.get(index + 1) == Some(&b'{') {
                    let start = index + 2;
                    let Some(relative_end) = signature[start..].find("}}") else {
                        return Err("unclosed \"{{\" placeholder in signature".to_string());
                    };
                    let end = start + relative_end;
                    add_placeholder(&signature[start..end], &mut placeholders)?;
                    index = end + 2;
                } else {
                    let start = index + 1;
                    let Some(relative_end) = signature[start..].find('}') else {
                        return Err("unclosed \"{\" placeholder in signature".to_string());
                    };
                    let end = start + relative_end;
                    add_placeholder(&signature[start..end], &mut placeholders)?;
                    index = end + 1;
                }
            }
            b'}' => return Err("unmatched \"}\" in signature".to_string()),
            _ => index += 1,
        }
    }

    Ok(placeholders)
}

fn add_placeholder(name: &str, placeholders: &mut BTreeSet<String>) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty placeholder name in signature".to_string());
    }
    if name.contains('{') || name.contains('}') {
        return Err(format!("placeholder {name:?} contains a brace"));
    }
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.'))
    {
        return Err(format!(
            "placeholder {name:?} must contain only ASCII letters, digits, '_', '-', or '.'"
        ));
    }

    placeholders.insert(name.to_string());
    Ok(())
}

#[derive(Default)]
struct DiagnosticSink {
    items: Vec<ProfileDiagnostic>,
}

impl DiagnosticSink {
    fn push(&mut self, field: impl Into<String>, reason: impl Into<String>) {
        self.items.push(ProfileDiagnostic {
            field: field.into(),
            reason: reason.into(),
        });
    }

    fn finish(self) -> Result<(), ProfileError> {
        if self.items.is_empty() {
            Ok(())
        } else {
            Err(ProfileError {
                diagnostics: self.items,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::agent_loop::termination::{
        EvaluatePoint, HardGuards, ResetPoint, TerminationPolicy,
    };
    use crate::profile::schema::{
        Activation, ApprovalMode, ApprovalPolicy, CacheHint, Channel, InjectionTarget, LoopPolicy,
        OutputSafety, Persona, PromptSegment, RiskLevel, ToolArgument,
    };

    fn submit_tool() -> ToolDeclaration {
        ToolDeclaration {
            name: "submit".to_string(),
            description: "Finish the task".to_string(),
            channel: Channel::FunctionCall,
            signature: "{summary}".to_string(),
            args: vec![ToolArgument {
                name: "summary".to_string(),
                format: None,
                required: true,
                extra: BTreeMap::new(),
            }],
            parser_ref: "function_call@1".to_string(),
            normalizer_ref: "identity@1".to_string(),
            error_codes: Vec::new(),
            terminating: true,
            requires: None,
            input_schema: json!({"type": "object"}),
            side_effect_scope: SideEffectScope::None,
            risk_level: RiskLevel::Low,
            read_only: true,
            destructive: false,
            always_ask: false,
            allowed_in_plan_mode: false,
            deferred: false,
            output_safety: OutputSafety::Exact,
            parse_contract_version: HOST_PARSE_CONTRACT_VERSION,
            extra: BTreeMap::new(),
        }
    }

    fn submit_termination() -> TerminationPolicy {
        TerminationPolicy {
            root: TerminationNode::Leaf(TerminationLeaf::SubmitSignal {
                signal: "submit".to_string(),
            }),
            evaluate_on: EvaluatePoint::AfterRound,
            reset_on: ResetPoint::RunStart,
            hard_guards: HardGuards {
                max_rounds: 200,
                max_tokens: 1_000_000,
                max_cost_usd: 10.0,
                max_wall_clock_ms: 600_000,
            },
        }
    }

    fn minimal_profile() -> EngineProfile {
        EngineProfile {
            id: "test".to_string(),
            display_name: "Test".to_string(),
            tags: vec!["test".to_string()],
            description: "minimal profile".to_string(),
            source: Source::BuiltIn,
            restrict_only: false,
            system_prompt_segments: vec![PromptSegment {
                id: "identity".to_string(),
                priority: 10.0,
                content: "You are a test agent.".to_string(),
                source: "built-in".to_string(),
                source_digest: "sha256:test".to_string(),
                activation: Activation::Always,
                precedence: 1,
                enforced: false,
                injection_target: InjectionTarget::System,
                cache_hint: CacheHint::Stable,
                when: None,
                extra: BTreeMap::new(),
            }],
            tool_declarations: vec![submit_tool()],
            tools: None,
            disallowed_tools: None,
            skills: None,
            mcp_servers: None,
            loop_policy: LoopPolicy {
                max_rounds: MaxRounds::Finite(20),
                termination: submit_termination(),
                retry_policy: Default::default(),
                pending_input_delivery: Default::default(),
                loop_guard: None,
                extra: BTreeMap::new(),
            },
            approval_policy: ApprovalPolicy::default(),
            permission_mode: None,
            max_turns: None,
            memory_policy: None,
            model_selection: None,
            persona: Persona::default(),
            extra: BTreeMap::new(),
        }
    }

    fn assert_diagnostic(error: &ProfileError, field_prefix: &str, needle: &str) {
        assert!(
            error.diagnostics.iter().any(|diagnostic| {
                diagnostic.field.starts_with(field_prefix) && diagnostic.reason.contains(needle)
            }),
            "expected diagnostic at {field_prefix:?} containing {needle:?}, got {:#?}",
            error.diagnostics
        );
    }

    #[test]
    fn minimal_profile_is_valid() {
        validate_profile(&minimal_profile()).expect("minimal profile should validate");
    }

    #[test]
    fn identity_and_display_name_must_be_non_empty() {
        let mut profile = minimal_profile();
        profile.id = "  ".to_string();
        profile.display_name = String::new();

        let error = validate_profile(&profile).expect_err("empty identity must fail");
        assert_diagnostic(&error, "id", "empty");
        assert_diagnostic(&error, "display_name", "empty");
    }

    #[test]
    fn duplicate_segment_ids_are_rejected() {
        let mut profile = minimal_profile();
        let mut duplicate = profile.system_prompt_segments[0].clone();
        duplicate.content = "second".to_string();
        profile.system_prompt_segments.push(duplicate);

        let error = validate_profile(&profile).expect_err("duplicate segment id must fail");
        assert_diagnostic(&error, "system_prompt_segments[1].id", "duplicate");
    }

    #[test]
    fn segment_priority_must_be_finite() {
        let mut profile = minimal_profile();
        profile.system_prompt_segments[0].priority = f64::NAN;

        let error = validate_profile(&profile).expect_err("NaN priority must fail");
        assert_diagnostic(&error, "system_prompt_segments[0].priority", "finite");
    }

    #[test]
    fn meta_user_segments_may_use_stable_cache_hint() {
        let mut profile = minimal_profile();
        profile.system_prompt_segments[0].injection_target = InjectionTarget::MetaUser;
        // cache_hint 保持 Stable：decision §6 的 project-conventions 即此组合。
        validate_profile(&profile).expect("meta_user + stable is allowed");
    }

    #[test]
    fn meta_user_segments_must_not_embed_tool_schema() {
        let mut profile = minimal_profile();
        profile.system_prompt_segments[0].injection_target = InjectionTarget::MetaUser;
        profile.system_prompt_segments[0].content =
            r#"{"input_schema": {"type": "object"}}"#.to_string();

        let error = validate_profile(&profile).expect_err("embedded tool schema must fail");
        assert_diagnostic(&error, "system_prompt_segments[0].content", "tool schema");
    }

    #[test]
    fn submit_signal_requires_a_declared_terminating_tool() {
        let mut profile = minimal_profile();
        profile.tool_declarations.clear();

        let error = validate_profile(&profile).expect_err("missing submit tool must fail");
        assert_diagnostic(&error, "loop_policy.termination", "no matching tool");
    }

    #[test]
    fn submit_signal_tool_must_declare_terminating() {
        let mut profile = minimal_profile();
        profile.tool_declarations[0].terminating = false;

        let error = validate_profile(&profile).expect_err("non-terminating submit must fail");
        assert_diagnostic(
            &error,
            "tool_declarations[0].terminating",
            "terminating=true",
        );
    }

    #[test]
    fn terminating_tools_are_side_effect_free() {
        let mut profile = minimal_profile();
        profile.tool_declarations[0].side_effect_scope = SideEffectScope::Workspace;

        let error = validate_profile(&profile).expect_err("side effects must fail");
        assert_diagnostic(
            &error,
            "tool_declarations[0].side_effect_scope",
            "side_effect_scope=\"none\"",
        );
    }

    #[test]
    fn signature_placeholders_must_match_args() {
        let mut profile = minimal_profile();
        profile.tool_declarations[0].signature = "submit({other})".to_string();

        let error = validate_profile(&profile).expect_err("placeholder mismatch must fail");
        assert_diagnostic(&error, "tool_declarations[0].signature", "exactly match");
    }

    #[test]
    fn signature_supports_single_and_double_brace_placeholders() {
        let mut profile = minimal_profile();
        profile.tool_declarations[0].signature = "run {{cmd}} with {arg}".to_string();
        profile.tool_declarations[0].args = vec![
            ToolArgument {
                name: "cmd".to_string(),
                format: None,
                required: true,
                extra: BTreeMap::new(),
            },
            ToolArgument {
                name: "arg".to_string(),
                format: None,
                required: false,
                extra: BTreeMap::new(),
            },
        ];

        validate_profile(&profile).expect("both placeholder forms should parse");
    }

    #[test]
    fn malformed_signature_is_rejected() {
        let mut profile = minimal_profile();
        profile.tool_declarations[0].signature = "submit({summary".to_string();

        let error = validate_profile(&profile).expect_err("unclosed placeholder must fail");
        assert_diagnostic(&error, "tool_declarations[0].signature", "unclosed");
    }

    #[test]
    fn unknown_channel_is_rejected_at_parse() {
        let mut value = serde_json::to_value(minimal_profile()).expect("serialize profile");
        value["tool_declarations"][0]["channel"] = json!("telepathy");

        let error = serde_json::from_value::<EngineProfile>(value)
            .expect_err("unknown channel must fail deserialization");
        assert!(
            error.to_string().contains("unknown variant"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn infinite_max_rounds_requires_a_finite_hard_guard() {
        let mut profile = minimal_profile();
        profile.loop_policy.max_rounds = MaxRounds::Infinite;
        profile.loop_policy.termination.hard_guards.max_rounds = u64::MAX;

        let error = validate_profile(&profile).expect_err("unbounded infinite loop must fail");
        assert_diagnostic(
            &error,
            "loop_policy.termination.hard_guards.max_rounds",
            "finite",
        );

        profile.loop_policy.termination.hard_guards.max_rounds = 200;
        validate_profile(&profile).expect("explicit infinite with finite guard is valid");
    }

    #[test]
    fn max_rounds_must_be_explicit() {
        let mut value = serde_json::to_value(minimal_profile()).expect("serialize profile");
        value["loop_policy"]
            .as_object_mut()
            .expect("loop_policy object")
            .remove("max_rounds");

        let error = serde_json::from_value::<EngineProfile>(value)
            .expect_err("missing max_rounds must fail");
        assert!(
            error.to_string().contains("max_rounds"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn no_tool_calls_termination_needs_no_terminating_tool() {
        let mut profile = minimal_profile();
        profile.tool_declarations.clear();
        profile.loop_policy.max_rounds = MaxRounds::Infinite;
        profile.loop_policy.termination.root = TerminationNode::Leaf(TerminationLeaf::NoToolCalls);
        profile.loop_policy.termination.hard_guards.max_rounds = 200;

        validate_profile(&profile).expect("codex-style no_tool_calls termination is valid");
    }

    #[test]
    fn project_profiles_must_not_escalate_permission_mode() {
        let mut profile = minimal_profile();
        profile.source = Source::Project;
        profile.permission_mode = Some(PermissionMode::Yolo);

        let error = validate_profile(&profile).expect_err("project yolo must fail");
        assert_diagnostic(&error, "permission_mode", "must not use");

        profile.permission_mode = Some(PermissionMode::Bypass);
        let error = validate_profile(&profile).expect_err("project bypass must fail");
        assert_diagnostic(&error, "permission_mode", "must not use");

        profile.source = Source::User;
        profile.permission_mode = Some(PermissionMode::Yolo);
        validate_profile(&profile).expect("user profiles may opt into yolo");
    }

    #[test]
    fn tool_lists_must_reference_declared_tools_and_not_overlap() {
        let mut profile = minimal_profile();
        profile.tools = Some(vec!["submit".to_string(), "ghost".to_string()]);
        profile.disallowed_tools = Some(vec!["submit".to_string(), "phantom".to_string()]);

        let error = validate_profile(&profile).expect_err("invalid tool lists must fail");
        assert_diagnostic(&error, "tools[1]", "not declared");
        assert_diagnostic(&error, "disallowed_tools[1]", "not declared");
        assert_diagnostic(
            &error,
            "disallowed_tools",
            "both tools and disallowed_tools",
        );
    }

    #[test]
    fn unsupported_parse_contract_version_is_rejected() {
        let mut profile = minimal_profile();
        profile.tool_declarations[0].parse_contract_version = HOST_PARSE_CONTRACT_VERSION + 1;

        let error = validate_profile(&profile).expect_err("unsupported parser version must fail");
        assert_diagnostic(
            &error,
            "tool_declarations[0].parse_contract_version",
            "not supported",
        );
    }

    #[test]
    fn empty_all_termination_node_is_rejected() {
        let mut profile = minimal_profile();
        profile.loop_policy.termination.root = TerminationNode::All {
            children: Vec::new(),
        };

        let error = validate_profile(&profile).expect_err("empty all must fail");
        assert_diagnostic(&error, "loop_policy.termination.root", "empty");
    }

    #[test]
    fn tool_declaration_defaults_are_fail_closed() {
        let tool: ToolDeclaration = serde_json::from_value(json!({
            "name": "exec_command",
            "description": "run a command",
            "channel": "command",
            "signature": "{cmd}",
            "parser_ref": "command@1",
            "normalizer_ref": "identity@1",
            "input_schema": {"type": "object"},
            "side_effect_scope": "workspace",
            "risk_level": "medium"
        }))
        .expect("optional tool fields should default");

        assert_eq!(tool.output_safety, OutputSafety::Exact);
        assert_eq!(tool.parse_contract_version, HOST_PARSE_CONTRACT_VERSION);
        assert!(!tool.terminating);
        assert!(tool.args.is_empty());
    }

    #[test]
    fn max_rounds_serde_shape_is_number_or_infinite() {
        assert_eq!(
            serde_json::to_value(MaxRounds::Finite(20)).expect("serialize finite"),
            json!(20)
        );
        assert_eq!(
            serde_json::to_value(MaxRounds::Infinite).expect("serialize infinite"),
            json!("infinite")
        );
        assert_eq!(
            serde_json::from_value::<MaxRounds>(json!("infinite")).expect("parse infinite"),
            MaxRounds::Infinite
        );
        assert!(serde_json::from_value::<MaxRounds>(json!("unbounded")).is_err());
    }

    #[test]
    fn approval_mode_accepts_ask_alias() {
        let mode: ApprovalMode = serde_json::from_value(json!("ask")).expect("ask alias");
        assert_eq!(mode, ApprovalMode::OnRequest);
    }
}

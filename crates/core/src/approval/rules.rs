//! Rule matching for the approval evaluator (decision 0009 §2/§3).
//!
//! Effect precedence is global and independent of tier: any matching deny wins
//! over every ask/allow rule, and any matching ask wins over allow. Inside one
//! effect class, [`super::policy::RuleSet`] supplies tier/priority order so the
//! reported `RuleRef` is the first hit.

use super::grants::{
    protected_config_in_args_summary, protected_config_in_text, protected_path_in_args_summary,
    protected_path_in_command,
};
use super::policy::{glob_matches, granular_category, granular_category_enabled, RuleSet};
use super::types::{
    ApprovalContext, ApprovalPolicy, ApprovalRequest, ApprovalSubject, Capability, CapabilityRule,
    ExecDecision, PermissionMode, RuleEffect, RuleRef,
};

/// A matching rule and the model-facing reason it produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMatch {
    /// Audit-safe rule reference.
    pub reference: RuleRef,
    /// Short reason fed back to the model/logs.
    pub reason: String,
}

/// Shell pattern match: exact, glob (`*`/`?`), or base-command prefix.
///
/// `"git status"` matches `"git status --short"`; `"git"` matches every git
/// subcommand; `"cargo *"` uses the glob path. Empty patterns never match.
pub fn exec_pattern_matches(pattern: &str, target: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    if pattern == target {
        return true;
    }
    if pattern.contains('*') || pattern.contains('?') {
        return glob_matches(pattern, target);
    }
    target
        .strip_prefix(pattern)
        .is_some_and(|rest| rest.starts_with(' '))
}

/// Capability rule match: capability equality, `match` glob, `exclude` glob.
///
/// `exclude` always wins, so `match="src/**", exclude="src/generated/**"`
/// never matches generated files.
pub fn capability_rule_matches(
    rule: &CapabilityRule,
    capability: Option<Capability>,
    target: &str,
) -> bool {
    if Some(rule.capability) != capability {
        return false;
    }
    let matched = rule
        .match_pattern
        .as_deref()
        .is_none_or(|pattern| glob_matches(pattern, target));
    if !matched {
        return false;
    }
    !rule
        .exclude
        .as_deref()
        .is_some_and(|pattern| glob_matches(pattern, target))
}

/// First deny rule, if any. Only capability rules can deny in P9.
pub fn find_deny(rule_set: &RuleSet<'_>, request: &ApprovalRequest) -> Option<RuleMatch> {
    let capability = request.capability();
    let target = request.rule_target();
    rule_set
        .capability()
        .iter()
        .filter(|ranked| ranked.rule.effect == RuleEffect::Deny)
        .find(|ranked| capability_rule_matches(ranked.rule, capability, &target))
        .map(|ranked| RuleMatch {
            reason: format!("denied by {}", ranked.rule_ref().describe()),
            reference: ranked.rule_ref(),
        })
}

/// First ask rule, if any (`prompt`/`prompt_user` exec rules or ask capability
/// rules). Only commands consume exec rules; tool calls use capability rules.
pub fn find_ask(rule_set: &RuleSet<'_>, request: &ApprovalRequest) -> Option<RuleMatch> {
    let mut best: Option<RuleMatch> = None;

    if matches!(request.subject, ApprovalSubject::Command { .. }) {
        let target = request.rule_target();
        for ranked in rule_set.exec() {
            if !matches!(
                ranked.rule.decision,
                ExecDecision::Prompt | ExecDecision::PromptUser
            ) {
                continue;
            }
            if exec_pattern_matches(&ranked.rule.pattern, &target) {
                let reference = ranked.rule_ref();
                consider(
                    &mut best,
                    RuleMatch {
                        reason: format!("exec rule {} requires approval", reference.describe()),
                        reference,
                    },
                );
            }
        }
    }

    let capability = request.capability();
    let target = request.rule_target();
    for ranked in rule_set.capability() {
        if ranked.rule.effect != RuleEffect::Ask {
            continue;
        }
        if capability_rule_matches(ranked.rule, capability, &target) {
            let reference = ranked.rule_ref();
            consider(
                &mut best,
                RuleMatch {
                    reason: format!("capability rule {} requires approval", reference.describe()),
                    reference,
                },
            );
        }
    }

    best
}

/// Highest-precedence allow rule, if any.
pub fn find_allow(rule_set: &RuleSet<'_>, request: &ApprovalRequest) -> Option<RuleRef> {
    let mut best: Option<RuleRef> = None;

    if matches!(request.subject, ApprovalSubject::Command { .. }) {
        let target = request.rule_target();
        for ranked in rule_set.exec() {
            if ranked.rule.decision != ExecDecision::Allow {
                continue;
            }
            if exec_pattern_matches(&ranked.rule.pattern, &target) {
                consider_ref(&mut best, ranked.rule_ref());
            }
        }
    }

    let capability = request.capability();
    let target = request.rule_target();
    for ranked in rule_set.capability() {
        if ranked.rule.effect != RuleEffect::Allow {
            continue;
        }
        if capability_rule_matches(ranked.rule, capability, &target) {
            consider_ref(&mut best, ranked.rule_ref());
        }
    }

    best
}

/// Whether granular mode rejects this request without asking.
pub fn granular_rejection(policy: &ApprovalPolicy, request: &ApprovalRequest) -> Option<String> {
    let category = granular_category(request);
    let active = policy.mode == super::types::ApprovalMode::Granular
        || (policy.mode == super::types::ApprovalMode::Untrusted && policy.granular.is_some());
    if !active {
        return None;
    }
    if granular_category_enabled(policy, category) {
        None
    } else {
        Some(format!(
            "审批类别 {category:?} 在 granular 模式下关闭，直接拒绝"
        ))
    }
}

/// Whether plan mode blocks the request (unknown read-only is writable).
pub fn plan_blocks(ctx: &ApprovalContext, request: &ApprovalRequest) -> bool {
    (ctx.plan_mode || ctx.permission_mode == PermissionMode::Plan) && !request.is_read_only()
}

/// Protected path touched by a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedTarget {
    /// Matched path component (for the reason text; not a full path).
    pub component: String,
    /// Whether this is a write to approval/rule/plugin configuration.
    pub config_write: bool,
}

impl ProtectedTarget {
    /// Model-facing reason for the protected-path downgrade.
    pub fn reason(&self) -> String {
        if self.config_write {
            format!("受保护配置禁止写入：{}", self.component)
        } else {
            format!("受保护路径需要审批：{}", self.component)
        }
    }
}

/// Detects `.git`/`.vscode`/`AGENTS.md`/rule-config targets.
///
/// Any allow rule or session grant is ignored for these requests. Writes to
/// approval/rule/plugin configuration are denied outright; other protected
/// paths fall back to the approval channel.
pub fn protected_target(request: &ApprovalRequest) -> Option<ProtectedTarget> {
    match &request.subject {
        ApprovalSubject::Command { argv, cwd, .. } => {
            let component = protected_path_in_command(argv, cwd)?;
            let config_write = is_write_command(argv) && protected_config_in_command(argv, cwd);
            Some(ProtectedTarget {
                component,
                config_write,
            })
        }
        ApprovalSubject::ToolCall {
            tool_name,
            args_summary,
            ..
        } => {
            let component = protected_path_in_args_summary(args_summary)?;
            let config_write = is_write_tool(request, tool_name)
                && protected_config_in_args_summary(args_summary).is_some();
            Some(ProtectedTarget {
                component,
                config_write,
            })
        }
    }
}

fn protected_config_in_command(argv: &[String], cwd: &str) -> bool {
    argv.iter()
        .any(|arg| protected_config_in_text(arg).is_some())
        || protected_config_in_text(cwd).is_some()
}

fn is_write_tool(request: &ApprovalRequest, tool_name: &str) -> bool {
    if request.capability == Some(Capability::FsWrite) {
        return true;
    }
    let name = tool_name.to_ascii_lowercase();
    [
        "edit",
        "write",
        "patch",
        "apply",
        "create",
        "delete",
        "remove",
        "rename",
        "move",
        "str_replace",
    ]
    .iter()
    .any(|needle| name.contains(needle))
}

fn is_write_command(argv: &[String]) -> bool {
    let Some(program) = argv.first() else {
        return false;
    };
    if argv
        .iter()
        .any(|arg| arg == ">" || arg == ">>" || arg.starts_with('>'))
    {
        return true;
    }
    let program = basename(program);
    if program == "sed" && argv.iter().any(|arg| arg.starts_with("-i")) {
        return true;
    }
    if is_write_program(&program) {
        return true;
    }
    // Shell wrappers: look at nested command tokens (`cmd /c del …`,
    // `powershell -Command "Set-Content …"`), erring on the side of denial.
    if matches!(
        program.as_str(),
        "cmd" | "cmd.exe" | "powershell" | "pwsh" | "bash" | "sh" | "zsh"
    ) {
        return argv.iter().skip(1).any(|arg| {
            arg.split_whitespace()
                .any(|token| is_write_program(&basename(token)))
        });
    }
    false
}

fn is_write_program(program: &str) -> bool {
    matches!(
        program,
        "rm" | "del"
            | "erase"
            | "rmdir"
            | "rd"
            | "mv"
            | "move"
            | "cp"
            | "copy"
            | "tee"
            | "touch"
            | "chmod"
            | "chown"
            | "icacls"
            | "set-content"
            | "out-file"
            | "remove-item"
            | "new-item"
            | "copy-item"
            | "move-item"
            | "add-content"
    )
}

fn basename(program: &str) -> String {
    program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .trim_matches('"')
        .to_ascii_lowercase()
}

fn consider(best: &mut Option<RuleMatch>, candidate: RuleMatch) {
    let replace = match best {
        None => true,
        Some(current) => higher_precedence(&candidate.reference, &current.reference),
    };
    if replace {
        *best = Some(candidate);
    }
}

fn consider_ref(best: &mut Option<RuleRef>, candidate: RuleRef) {
    let replace = best
        .as_ref()
        .is_none_or(|current| higher_precedence(&candidate, current));
    if replace {
        *best = Some(candidate);
    }
}

fn higher_precedence(candidate: &RuleRef, current: &RuleRef) -> bool {
    (candidate.tier, candidate.priority) > (current.tier, current.priority)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::policy::{RuleSet, TIER_ADMIN, TIER_SESSION, TIER_USER};
    use super::*;
    use crate::approval::types::{
        ApprovalContext, ApprovalMode, ApprovalPolicy, CapabilityRule, ExecRule,
        GranularPermissions,
    };

    fn exec(pattern: &str, decision: ExecDecision, tier: u8) -> ExecRule {
        ExecRule {
            pattern: pattern.to_owned(),
            decision,
            tier: Some(tier),
            priority: Some(0),
            extra: BTreeMap::new(),
        }
    }

    fn capability(capability: Capability, effect: RuleEffect, tier: u8) -> CapabilityRule {
        CapabilityRule {
            capability,
            match_pattern: None,
            exclude: None,
            effect,
            tier: Some(tier),
            priority: Some(0),
            extra: BTreeMap::new(),
        }
    }

    fn command(argv: &[&str]) -> ApprovalRequest {
        ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::Command {
                argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: "/ws".to_owned(),
                call_id: None,
            },
            "test",
        )
    }

    fn tool(capability: Capability, target: &str) -> ApprovalRequest {
        ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::ToolCall {
                call_id: "call".to_owned(),
                tool_name: "tool".to_owned(),
                args_summary: target.to_owned(),
            },
            "test",
        )
        .with_capability(capability)
    }

    #[test]
    fn exec_patterns_support_prefix_and_glob() {
        assert!(exec_pattern_matches("git status", "git status --short"));
        assert!(exec_pattern_matches("git", "git status"));
        assert!(!exec_pattern_matches("git", "gitu"));
        assert!(exec_pattern_matches("cargo *", "cargo test --all"));
        assert!(!exec_pattern_matches("cargo *", "cargo"));
        assert!(!exec_pattern_matches("   ", "anything"));
    }

    #[test]
    fn deny_wins_over_a_higher_tier_allow() {
        let policy = ApprovalPolicy {
            capability_rules: vec![
                capability(Capability::FsWrite, RuleEffect::Allow, TIER_ADMIN),
                capability(Capability::FsWrite, RuleEffect::Deny, TIER_SESSION),
            ],
            ..ApprovalPolicy::default()
        };
        let set = RuleSet::new(&policy);
        let request = tool(Capability::FsWrite, "src/lib.rs");
        assert!(find_deny(&set, &request).is_some());
        assert!(find_allow(&set, &request).is_some());
    }

    #[test]
    fn ask_wins_over_allow_and_reports_first_hit() {
        let policy = ApprovalPolicy {
            capability_rules: vec![
                capability(Capability::FsRead, RuleEffect::Allow, TIER_ADMIN),
                capability(Capability::FsRead, RuleEffect::Ask, TIER_SESSION),
            ],
            ..ApprovalPolicy::default()
        };
        let set = RuleSet::new(&policy);
        let request = tool(Capability::FsRead, "src/lib.rs");
        let ask = find_ask(&set, &request).expect("ask rule");
        assert_eq!(ask.reference.tier, TIER_SESSION);
        assert!(find_allow(&set, &request).is_some());
    }

    #[test]
    fn allow_reports_highest_tier_first_hit() {
        let policy = ApprovalPolicy {
            exec_rules: vec![
                exec("cargo", ExecDecision::Allow, TIER_SESSION),
                exec("cargo test", ExecDecision::Allow, TIER_ADMIN),
            ],
            ..ApprovalPolicy::default()
        };
        let set = RuleSet::new(&policy);
        let request = command(&["cargo", "test"]);
        let allow = find_allow(&set, &request).expect("allow");
        assert_eq!(allow.pattern.as_deref(), Some("cargo test"));
        assert_eq!(allow.tier, TIER_ADMIN);
    }

    #[test]
    fn capability_exclude_always_wins() {
        let mut rule = capability(Capability::FsWrite, RuleEffect::Allow, TIER_USER);
        rule.match_pattern = Some("src/**".to_owned());
        rule.exclude = Some("src/generated/**".to_owned());
        assert!(capability_rule_matches(
            &rule,
            Some(Capability::FsWrite),
            "src/lib.rs"
        ));
        assert!(!capability_rule_matches(
            &rule,
            Some(Capability::FsWrite),
            "src/generated/x.rs"
        ));
        assert!(!capability_rule_matches(
            &rule,
            Some(Capability::FsRead),
            "src/lib.rs"
        ));
    }

    #[test]
    fn exec_rules_do_not_apply_to_tool_calls() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("*", ExecDecision::Allow, TIER_ADMIN)],
            ..ApprovalPolicy::default()
        };
        let set = RuleSet::new(&policy);
        let request = tool(Capability::FsWrite, "cargo test");
        assert!(find_allow(&set, &request).is_none());
    }

    #[test]
    fn granular_disabled_category_rejects_and_missing_block_rejects() {
        let mut policy = ApprovalPolicy {
            mode: ApprovalMode::Granular,
            ..ApprovalPolicy::default()
        };
        assert!(granular_rejection(&policy, &command(&["ls"])).is_some());

        policy.granular = Some(GranularPermissions {
            sandbox_approval: true,
            ..GranularPermissions::default()
        });
        assert!(granular_rejection(&policy, &command(&["ls"])).is_none());
        assert!(granular_rejection(&policy, &tool(Capability::Mcp, "{}")).is_some());

        policy.mode = ApprovalMode::OnRequest;
        assert!(granular_rejection(&policy, &tool(Capability::Mcp, "{}")).is_none());
    }

    #[test]
    fn plan_mode_uses_read_only_flag_fail_closed() {
        let ctx = ApprovalContext::plan();
        assert!(plan_blocks(&ctx, &command(&["ls"])));
        let read_only = command(&["ls"]).with_read_only(true);
        assert!(!plan_blocks(&ctx, &read_only));
    }
}

//! Pre-answer policy evaluation (decision 0009 §3).
//!
//! Fixed host order:
//!
//! 1. hooks (`Deny`/`Ask` may tighten; `Allow` is ignored),
//! 2. deny rules (global priority, bypass cannot disable),
//! 3. ask rules,
//! 4. permission mode (`never`/`untrusted`/`granular`/plan/headless),
//! 5. allow rules,
//! 6. session grants,
//! 7. otherwise ask (the service owns the answerer waterfall).
//!
//! The evaluator never consults an answerer and never grants execution:
//! `AllowedOnce` is the only permissive answer and `Unavailable` fails closed.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;

use serde::{Deserialize, Serialize};

use super::policy::{validate_policy, RuleSet};
use super::rules::{
    find_allow, find_ask, find_deny, granular_rejection, plan_blocks, protected_target,
};
use super::types::{
    ApprovalContext, ApprovalMode, ApprovalPolicy, ApprovalRequest, HookRef, HookVerdict, RuleRef,
};

/// Result of host policy evaluation before any answerer is consulted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum PreAnswer {
    /// An allow rule or session grant permits exactly this request.
    AllowedOnce {
        /// Rule that allowed the request; `None` for a session grant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matched: Option<RuleRef>,
    },
    /// A hook, deny rule or permission mode rejects deterministically.
    Denied {
        /// Model-facing reason (the service prefixes the fixed rejection copy).
        reason: String,
        /// Rule responsible, when one was matched.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matched: Option<RuleRef>,
    },
    /// The request must go through the answerer waterfall.
    Ask {
        /// Why approval is required.
        reason: String,
        /// Ask rule responsible, when one was matched.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matched: Option<RuleRef>,
    },
    /// The policy is malformed or no safe pre-answer exists.
    Unavailable,
}

impl PreAnswer {
    /// Whether the service should consult answerers.
    pub fn is_ask(&self) -> bool {
        matches!(self, Self::Ask { .. })
    }

    /// Whether the request may run once.
    pub fn is_allowed_once(&self) -> bool {
        matches!(self, Self::AllowedOnce { .. })
    }
}

/// Evaluates hooks and policy up to (but excluding) the answerer waterfall.
///
/// `session_grant` is the grant the service matched for this request (if any).
/// It participates at the allow step, so deny/ask rules and `always_ask` still
/// win over it.
pub fn evaluate_pre_answer(
    policy: &ApprovalPolicy,
    ctx: &ApprovalContext,
    hooks: &[HookRef],
    request: &ApprovalRequest,
    session_grant: Option<&super::grants::SessionGrant>,
) -> PreAnswer {
    // A malformed policy must never be evaluated permissively.
    if validate_policy(policy).is_err() {
        return PreAnswer::Unavailable;
    }

    // 1. Hooks: deny wins immediately; ask forces the approval channel.
    let mut hook_ask: Option<String> = None;
    for hook in hooks {
        match run_hook(hook, request, ctx) {
            HookVerdict::Deny { reason } => {
                return PreAnswer::Denied {
                    reason,
                    matched: None,
                };
            }
            HookVerdict::Ask { reason } => {
                if hook_ask.is_none() {
                    hook_ask = Some(reason);
                }
            }
            HookVerdict::None | HookVerdict::Allow => {}
        }
    }

    let rule_set = RuleSet::new(policy);

    // 2. Deny rules (global priority: no allow or bypass can override).
    if let Some(deny) = find_deny(&rule_set, request) {
        return denied(deny.reason, Some(deny.reference));
    }

    // 3. Ask rules.
    let ask_rule = find_ask(&rule_set, request);
    let mut ask_reason = ask_rule.as_ref().map(|rule| rule.reason.clone());
    let mut ask_matched = ask_rule.as_ref().map(|rule| rule.reference.clone());
    if let Some(reason) = hook_ask {
        ask_reason = Some(reason);
        // A hook is not a policy rule; keep the rule ref only when an ask rule
        // independently matched.
    }

    // 3b. Protected paths: no allow rule, grant or bypass may cover them.
    //    Writes to approval/rule/plugin configuration are denied outright;
    //    other protected paths downgrade to the approval channel.
    let protected = protected_target(request);
    if let Some(hit) = &protected {
        if hit.config_write {
            return PreAnswer::Denied {
                reason: hit.reason(),
                matched: None,
            };
        }
        ask_reason = Some(hit.reason());
    }

    if request.always_ask {
        ask_reason.get_or_insert_with(|| "always_ask 标记要求每次确认".to_owned());
        // always_ask is not a rule either.
        if ask_rule.is_none() {
            ask_matched = None;
        }
    }
    let ask_required = ask_reason.is_some();

    // 4. Permission mode. `never` is deterministic and cannot be bypassed.
    if policy.mode == ApprovalMode::Never {
        return PreAnswer::Denied {
            reason: "审批模式为 never，确定性拒绝".to_owned(),
            matched: None,
        };
    }
    if plan_blocks(ctx, request) {
        return PreAnswer::Denied {
            reason: "plan 模式下禁止非只读操作".to_owned(),
            matched: None,
        };
    }
    if let Some(reason) = granular_rejection(policy, request) {
        return PreAnswer::Denied {
            reason,
            matched: None,
        };
    }

    // An ask rule or always_ask floor cannot be loosened by allow rules.
    let untrusted = policy.mode == ApprovalMode::Untrusted;
    if !ask_required && !untrusted {
        // 5. Allow rules.
        if let Some(reference) = find_allow(&rule_set, request) {
            return PreAnswer::AllowedOnce {
                matched: Some(reference),
            };
        }

        // 6. Session grant (already resource-bound and protected-path checked
        // by the grant store).
        if let Some(grant) = session_grant {
            if grant.matches(request) {
                return PreAnswer::AllowedOnce { matched: None };
            }
        }
    }

    // 7. Ask, unless there is no interactive channel.
    if ctx.headless {
        return denied("headless 无交互审批通道", ask_matched);
    }

    PreAnswer::Ask {
        reason: ask_reason.unwrap_or_else(|| default_ask_reason(policy.mode)),
        matched: ask_matched,
    }
}

fn denied(reason: impl Into<String>, matched: Option<RuleRef>) -> PreAnswer {
    PreAnswer::Denied {
        reason: reason.into(),
        matched,
    }
}

fn default_ask_reason(mode: ApprovalMode) -> String {
    match mode {
        ApprovalMode::Untrusted => "untrusted 模式需要审批".to_owned(),
        ApprovalMode::Granular => "granular 模式需要审批".to_owned(),
        ApprovalMode::OnRequest => "on-request 模式需要审批".to_owned(),
        ApprovalMode::Never => "never 模式".to_owned(),
    }
}

/// Runs one hook on a worker thread and enforces its timeout.
///
/// Panics, timeouts and spawn failures all map to [`HookVerdict::Deny`]
/// (fail-closed). A timed-out worker is detached; hooks are required to be
/// side-effect free for non-deny verdicts.
fn run_hook(hook: &HookRef, request: &ApprovalRequest, ctx: &ApprovalContext) -> HookVerdict {
    let hook = std::sync::Arc::clone(hook);
    let id = hook.id().to_owned();
    let timeout = hook.timeout();
    let request = request.clone();
    let ctx = *ctx;
    let (sender, receiver) = mpsc::channel();

    let spawned = std::thread::Builder::new()
        .name(format!("approval-hook-{id}"))
        .spawn(move || {
            let verdict = catch_unwind(AssertUnwindSafe(|| hook.before(&request, &ctx)));
            let _ = sender.send(verdict);
        });
    if spawned.is_err() {
        return HookVerdict::Deny {
            reason: format!("hook {id} could not start"),
        };
    }

    match receiver.recv_timeout(timeout) {
        Ok(Ok(verdict)) => verdict,
        Ok(Err(_)) => HookVerdict::Deny {
            reason: format!("hook {id} panicked"),
        },
        Err(_) => HookVerdict::Deny {
            reason: format!("hook {id} timed out"),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::super::grants::{GrantScope, SessionGrant};
    use super::*;
    use crate::approval::types::{
        ApprovalSubject, Capability, CapabilityRule, ExecDecision, ExecRule, GranularPermissions,
        RuleEffect,
    };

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

    fn tool_request(
        tool_name: &str,
        capability: Capability,
        args_summary: &str,
    ) -> ApprovalRequest {
        ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::ToolCall {
                call_id: "call".to_owned(),
                tool_name: tool_name.to_owned(),
                args_summary: args_summary.to_owned(),
            },
            "test",
        )
        .with_capability(capability)
    }

    fn exec(pattern: &str, decision: ExecDecision) -> ExecRule {
        ExecRule {
            pattern: pattern.to_owned(),
            decision,
            tier: Some(1),
            priority: Some(0),
            extra: BTreeMap::new(),
        }
    }

    fn capability_rule(capability: Capability, effect: RuleEffect) -> CapabilityRule {
        CapabilityRule {
            capability,
            match_pattern: Some("**".to_owned()),
            exclude: None,
            effect,
            tier: Some(1),
            priority: Some(0),
            extra: BTreeMap::new(),
        }
    }

    struct AskHook {
        verdict: HookVerdict,
        calls: AtomicUsize,
    }

    impl super::super::types::ApprovalHook for AskHook {
        fn id(&self) -> &str {
            "ask-hook"
        }

        fn before(&self, _request: &ApprovalRequest, _ctx: &ApprovalContext) -> HookVerdict {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.verdict.clone()
        }
    }

    struct PanicHook;

    impl super::super::types::ApprovalHook for PanicHook {
        fn id(&self) -> &str {
            "panic-hook"
        }

        fn before(&self, _request: &ApprovalRequest, _ctx: &ApprovalContext) -> HookVerdict {
            panic!("hook exploded");
        }
    }

    struct SlowHook;

    impl super::super::types::ApprovalHook for SlowHook {
        fn id(&self) -> &str {
            "slow-hook"
        }

        fn timeout(&self) -> Duration {
            Duration::from_millis(10)
        }

        fn before(&self, _request: &ApprovalRequest, _ctx: &ApprovalContext) -> HookVerdict {
            std::thread::sleep(Duration::from_millis(200));
            HookVerdict::Allow
        }
    }

    fn hook(verdict: HookVerdict) -> HookRef {
        Arc::new(AskHook {
            verdict,
            calls: AtomicUsize::new(0),
        })
    }

    #[test]
    fn hook_allow_is_ignored_and_hook_deny_wins() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("*", ExecDecision::Allow)],
            ..ApprovalPolicy::default()
        };
        let allow = hook(HookVerdict::Allow);
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            std::slice::from_ref(&allow),
            &command(&["cargo", "test"]),
            None,
        );
        assert!(answer.is_allowed_once());

        let deny = hook(HookVerdict::deny("blocked by hook"));
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[deny],
            &command(&["cargo", "test"]),
            None,
        );
        match answer {
            PreAnswer::Denied { reason, .. } => assert!(reason.contains("blocked by hook")),
            other => panic!("expected denied, got {other:?}"),
        }
    }

    #[test]
    fn hook_ask_cannot_be_loosened_by_allow_rules() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("*", ExecDecision::Allow)],
            ..ApprovalPolicy::default()
        };
        let ask = hook(HookVerdict::ask("look closer"));
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[ask],
            &command(&["cargo", "test"]),
            None,
        );
        assert!(answer.is_ask());
    }

    #[test]
    fn panicking_and_slow_hooks_deny() {
        let policy = ApprovalPolicy::default();
        let ctx = ApprovalContext::interactive();
        let request = command(&["cargo", "test"]);

        let panic_hook: HookRef = Arc::new(PanicHook);
        assert!(matches!(
            evaluate_pre_answer(&policy, &ctx, &[panic_hook], &request, None),
            PreAnswer::Denied { .. }
        ));

        let slow_hook: HookRef = Arc::new(SlowHook);
        assert!(matches!(
            evaluate_pre_answer(&policy, &ctx, &[slow_hook], &request, None),
            PreAnswer::Denied { .. }
        ));
    }

    #[test]
    fn deny_rules_beat_ask_and_allow() {
        let mut request = command(&["git", "push"]);
        request.capability = Some(Capability::Shell);
        let policy = ApprovalPolicy {
            exec_rules: vec![
                exec("*", ExecDecision::Allow),
                exec("git push", ExecDecision::Prompt),
            ],
            capability_rules: vec![capability_rule(Capability::Shell, RuleEffect::Deny)],
            ..ApprovalPolicy::default()
        };
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            None,
        );
        match answer {
            PreAnswer::Denied { reason, matched } => {
                assert!(reason.contains("denied"));
                assert!(matched.is_some());
            }
            other => panic!("expected denied, got {other:?}"),
        }
    }

    #[test]
    fn ask_rules_force_ask_before_allow() {
        let policy = ApprovalPolicy {
            exec_rules: vec![
                exec("*", ExecDecision::Allow),
                exec("git push", ExecDecision::PromptUser),
            ],
            ..ApprovalPolicy::default()
        };
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &command(&["git", "push", "--force"]),
            None,
        );
        match answer {
            PreAnswer::Ask { matched, .. } => assert!(matched.is_some()),
            other => panic!("expected ask, got {other:?}"),
        }
    }

    #[test]
    fn allow_rule_allows_and_reports_the_rule() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("cargo test", ExecDecision::Allow)],
            ..ApprovalPolicy::default()
        };
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &command(&["cargo", "test", "--all"]),
            None,
        );
        match answer {
            PreAnswer::AllowedOnce { matched } => {
                assert_eq!(matched.unwrap().pattern.as_deref(), Some("cargo test"));
            }
            other => panic!("expected allowed, got {other:?}"),
        }
    }

    #[test]
    fn always_ask_skips_allow_but_deny_still_wins() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("cargo test", ExecDecision::Allow)],
            ..ApprovalPolicy::default()
        };
        let request = command(&["cargo", "test"]).with_always_ask();
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            None,
        );
        assert!(answer.is_ask());

        let policy = ApprovalPolicy {
            exec_rules: vec![exec("cargo test", ExecDecision::Allow)],
            capability_rules: vec![capability_rule(Capability::Shell, RuleEffect::Deny)],
            ..ApprovalPolicy::default()
        };
        let mut request = command(&["cargo", "test"]).with_always_ask();
        request.capability = Some(Capability::Shell);
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            None,
        );
        assert!(matches!(answer, PreAnswer::Denied { .. }));
    }

    #[test]
    fn session_grant_allows_but_not_over_ask_or_always_ask() {
        let policy = ApprovalPolicy::default();
        let request = command(&["cargo", "test"]);
        let grant = SessionGrant::for_command(
            GrantScope::Session,
            &["cargo".to_owned(), "test".to_owned()],
            "/ws",
            Some(request.args_hash.as_str()),
        )
        .unwrap();
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            Some(&grant),
        );
        assert!(answer.is_allowed_once());

        let mut policy = ApprovalPolicy {
            exec_rules: vec![exec("cargo test", ExecDecision::Prompt)],
            ..ApprovalPolicy::default()
        };
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            Some(&grant),
        );
        assert!(answer.is_ask());

        policy.mode = ApprovalMode::Untrusted;
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            Some(&grant),
        );
        assert!(answer.is_ask());
    }

    #[test]
    fn never_plan_and_headless_reject_before_the_waterfall() {
        let policy = ApprovalPolicy {
            mode: ApprovalMode::Never,
            ..ApprovalPolicy::default()
        };
        assert!(matches!(
            evaluate_pre_answer(
                &policy,
                &ApprovalContext::interactive(),
                &[],
                &command(&["ls"]),
                None
            ),
            PreAnswer::Denied { .. }
        ));

        let policy = ApprovalPolicy::default();
        assert!(matches!(
            evaluate_pre_answer(
                &policy,
                &ApprovalContext::plan(),
                &[],
                &command(&["ls"]),
                None
            ),
            PreAnswer::Denied { .. }
        ));
        assert!(matches!(
            evaluate_pre_answer(
                &policy,
                &ApprovalContext::headless(),
                &[],
                &command(&["ls"]),
                None
            ),
            PreAnswer::Denied { .. }
        ));
    }

    #[test]
    fn granular_closed_category_rejects_and_enabled_category_asks() {
        let mut policy = ApprovalPolicy {
            mode: ApprovalMode::Granular,
            granular: Some(GranularPermissions {
                sandbox_approval: true,
                ..GranularPermissions::default()
            }),
            ..ApprovalPolicy::default()
        };
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &command(&["ls"]),
            None,
        );
        assert!(answer.is_ask());

        let tool = ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::ToolCall {
                call_id: "call".to_owned(),
                tool_name: "mcp_tool".to_owned(),
                args_summary: "{}".to_owned(),
            },
            "test",
        )
        .with_capability(Capability::Mcp);
        let answer =
            evaluate_pre_answer(&policy, &ApprovalContext::interactive(), &[], &tool, None);
        assert!(matches!(answer, PreAnswer::Denied { .. }));

        policy.granular = None;
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &command(&["ls"]),
            None,
        );
        assert!(matches!(answer, PreAnswer::Denied { .. }));
    }

    #[test]
    fn protected_paths_are_never_allowed_by_rules() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("*", ExecDecision::Allow)],
            ..ApprovalPolicy::default()
        };
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &command(&["git", "-C", ".git", "status"]),
            None,
        );
        match answer {
            PreAnswer::Ask { reason, .. } => assert!(reason.contains("受保护路径")),
            other => panic!("expected protected-path ask, got {other:?}"),
        }

        let policy = ApprovalPolicy {
            capability_rules: vec![capability_rule(Capability::FsWrite, RuleEffect::Allow)],
            ..ApprovalPolicy::default()
        };
        let request = tool_request("edit_file", Capability::FsWrite, r#"{"path":"AGENTS.md"}"#);
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            None,
        );
        assert!(answer.is_ask());
    }

    #[test]
    fn protected_config_writes_are_denied_outright() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("*", ExecDecision::Allow)],
            ..ApprovalPolicy::default()
        };
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &command(&["rm", ".witcode/approval.json"]),
            None,
        );
        match answer {
            PreAnswer::Denied { reason, .. } => assert!(reason.contains("受保护配置")),
            other => panic!("expected config denial, got {other:?}"),
        }

        let policy = ApprovalPolicy {
            capability_rules: vec![capability_rule(Capability::FsWrite, RuleEffect::Allow)],
            ..ApprovalPolicy::default()
        };
        let request = tool_request(
            "edit_file",
            Capability::FsWrite,
            r#"{"path":".witcode/rules.json"}"#,
        );
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            None,
        );
        assert!(matches!(answer, PreAnswer::Denied { .. }));
    }

    #[test]
    fn protected_path_scan_ignores_non_path_tool_content() {
        let policy = ApprovalPolicy {
            capability_rules: vec![capability_rule(Capability::FsWrite, RuleEffect::Allow)],
            ..ApprovalPolicy::default()
        };
        let request = tool_request(
            "edit_file",
            Capability::FsWrite,
            r#"{"path":"src/lib.rs","content":"AGENTS.md is documented here"}"#,
        );
        let answer = evaluate_pre_answer(
            &policy,
            &ApprovalContext::interactive(),
            &[],
            &request,
            None,
        );
        assert!(answer.is_allowed_once());
    }

    #[test]
    fn malformed_policy_is_unavailable() {
        let policy = ApprovalPolicy {
            exec_rules: vec![exec("", ExecDecision::Allow)],
            ..ApprovalPolicy::default()
        };
        assert_eq!(
            evaluate_pre_answer(
                &policy,
                &ApprovalContext::interactive(),
                &[],
                &command(&["ls"]),
                None
            ),
            PreAnswer::Unavailable
        );
    }
}

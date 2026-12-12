//! Approval policy helpers: tier constants, rule ordering and validation.
//!
//! Contract: `data/decisions/0009-p9-approval-contract.md` §2/§3 and
//! `data/SPEC-v2.md` §6.1. The policy data shape is owned by P8
//! (`crate::profile::schema`) and re-exported by [`super::types`]; this module
//! only adds evaluation-time constants, ordering and validation. It never
//! redefines those types.

use std::cmp::Ordering;

use super::types::{
    ApprovalError, ApprovalPolicy, ApprovalRequest, ApprovalSubject, Capability, CapabilityRule,
    ExecRule, RuleRef,
};

/// Lowest rule tier: rules scoped to the current session (`session`).
pub const TIER_SESSION: u8 = 1;
/// Workspace-scoped rule tier (`workspace`).
pub const TIER_WORKSPACE: u8 = 2;
/// User-scoped rule tier (`user`).
pub const TIER_USER: u8 = 3;
/// Team-scoped rule tier (`team`).
pub const TIER_TEAM: u8 = 4;
/// Highest rule tier: administrator policy (`admin`).
pub const TIER_ADMIN: u8 = 5;

/// Lowest accepted tier value.
pub const MIN_TIER: u8 = TIER_SESSION;
/// Highest accepted tier value.
pub const MAX_TIER: u8 = TIER_ADMIN;

/// Tier assigned to a rule that omits `tier`.
pub const DEFAULT_TIER: u8 = TIER_USER;

/// Priority assigned to a rule that omits `priority`.
pub const DEFAULT_PRIORITY: i32 = 0;

/// Normalised `(tier, priority)` key used to order rules.
///
/// Ordering is **descending**: higher tiers first and, inside one tier, higher
/// priorities first, as required by 0009 §2. Sorting with
/// [`sort_by_precedence`] therefore puts the first matching rule at the front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuleOrder {
    /// Normalised tier (`1..=5`).
    pub tier: u8,
    /// Normalised priority inside the tier.
    pub priority: i32,
}

impl RuleOrder {
    /// Normalises an optional `(tier, priority)` pair.
    ///
    /// Missing values become [`DEFAULT_TIER`]/[`DEFAULT_PRIORITY`];
    /// out-of-range values are clamped so ordering stays total. Policies with
    /// invalid values are rejected by [`validate_policy`] before evaluation.
    pub fn new(tier: Option<u8>, priority: Option<i64>) -> Self {
        Self {
            tier: normalize_tier(tier),
            priority: normalize_priority(priority),
        }
    }

    /// `(tier, priority)` tuple used for tie-breaking between rule sources.
    pub fn key(self) -> (u8, i32) {
        (self.tier, self.priority)
    }
}

impl Ord for RuleOrder {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .tier
            .cmp(&self.tier)
            .then_with(|| other.priority.cmp(&self.priority))
    }
}

impl PartialOrd for RuleOrder {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Clamps an optional tier to the documented range.
pub fn normalize_tier(tier: Option<u8>) -> u8 {
    tier.unwrap_or(DEFAULT_TIER).clamp(MIN_TIER, MAX_TIER)
}

/// Clamps an optional priority to `i32`.
pub fn normalize_priority(priority: Option<i64>) -> i32 {
    match priority {
        None => DEFAULT_PRIORITY,
        Some(value) => i32::try_from(value).unwrap_or(if value.is_negative() {
            i32::MIN
        } else {
            i32::MAX
        }),
    }
}

/// Sorts `rules` so that the first element has the highest precedence.
///
/// The sort is stable: rules with identical `(tier, priority)` keep their
/// original vector order, which makes "first match" deterministic.
pub fn sort_by_precedence<T>(rules: &mut [T], order: impl FnMut(&T) -> RuleOrder) {
    rules.sort_by_key(order);
}

/// Validates the rule-shape parts of a policy.
///
/// A malformed policy must never be evaluated permissively: the caller turns
/// [`ApprovalError::InvalidPolicy`] into a denial. `mode`/`granular` are not
/// validated here; a missing `granular` block is treated as "all categories
/// disabled" by [`granular_category_enabled`], which is fail-closed.
pub fn validate_policy(policy: &ApprovalPolicy) -> Result<(), ApprovalError> {
    for (index, rule) in policy.exec_rules.iter().enumerate() {
        validate_pattern(&format!("exec_rules[{index}].pattern"), &rule.pattern)?;
        validate_tier(&format!("exec_rules[{index}].tier"), rule.tier)?;
        validate_priority(&format!("exec_rules[{index}].priority"), rule.priority)?;
    }
    for (index, rule) in policy.capability_rules.iter().enumerate() {
        if let Some(pattern) = rule.match_pattern.as_deref() {
            validate_pattern(&format!("capability_rules[{index}].match"), pattern)?;
        }
        if let Some(exclude) = rule.exclude.as_deref() {
            validate_pattern(&format!("capability_rules[{index}].exclude"), exclude)?;
        }
        validate_tier(&format!("capability_rules[{index}].tier"), rule.tier)?;
        validate_priority(
            &format!("capability_rules[{index}].priority"),
            rule.priority,
        )?;
    }
    Ok(())
}

fn validate_pattern(field: &str, pattern: &str) -> Result<(), ApprovalError> {
    if pattern.trim().is_empty() {
        return Err(ApprovalError::invalid_policy(format!(
            "{field} must not be empty"
        )));
    }
    Ok(())
}

fn validate_tier(field: &str, tier: Option<u8>) -> Result<(), ApprovalError> {
    match tier {
        Some(tier) if !(MIN_TIER..=MAX_TIER).contains(&tier) => Err(ApprovalError::invalid_policy(
            format!("{field} must be within {MIN_TIER}..={MAX_TIER}, got {tier}"),
        )),
        _ => Ok(()),
    }
}

fn validate_priority(field: &str, priority: Option<i64>) -> Result<(), ApprovalError> {
    match priority {
        Some(value) if i32::try_from(value).is_err() => Err(ApprovalError::invalid_policy(
            format!("{field} must fit in i32, got {value}"),
        )),
        _ => Ok(()),
    }
}

/// Granular-permission category a request belongs to (0009 §2).
///
/// [`GranularCategory::Rules`] is reserved for rule-administration requests;
/// P9 subjects do not carry enough information to classify those, so no
/// request maps there yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GranularCategory {
    /// Shell/sandbox execution approval.
    Sandbox,
    /// Approval-rule administration.
    Rules,
    /// Skill invocation approval.
    Skill,
    /// Generic permission request.
    Permissions,
    /// MCP elicitation approval.
    Mcp,
}

/// Classifies a request for the granular switches.
///
/// Commands are sandbox approvals. Tool calls are classified by their explicit
/// capability (falling back to the subject hint); unknown or unclassified
/// capabilities map to [`GranularCategory::Permissions`] so a disabled switch
/// still rejects them.
pub fn granular_category(request: &ApprovalRequest) -> GranularCategory {
    match &request.subject {
        ApprovalSubject::Command { .. } => GranularCategory::Sandbox,
        ApprovalSubject::ToolCall { .. } => match request.capability() {
            Some(Capability::Shell) => GranularCategory::Sandbox,
            Some(Capability::Mcp) => GranularCategory::Mcp,
            Some(Capability::Skill) => GranularCategory::Skill,
            _ => GranularCategory::Permissions,
        },
    }
}

/// Whether `policy.granular` enables `category`.
///
/// A missing `granular` block means every category is disabled, which makes
/// `mode=granular` reject everything instead of silently allowing it.
pub fn granular_category_enabled(policy: &ApprovalPolicy, category: GranularCategory) -> bool {
    let Some(granular) = policy.granular.as_ref() else {
        return false;
    };
    match category {
        GranularCategory::Sandbox => granular.sandbox_approval,
        GranularCategory::Rules => granular.rules,
        GranularCategory::Skill => granular.skill_approval,
        GranularCategory::Permissions => granular.request_permissions,
        GranularCategory::Mcp => granular.mcp_elicitations,
    }
}

/// One exec rule plus its normalised position.
#[derive(Debug, Clone, Copy)]
pub struct RankedExecRule<'a> {
    /// Original policy vector index.
    pub index: usize,
    /// Rule borrowed from the policy snapshot.
    pub rule: &'a ExecRule,
    /// Normalised tier/priority.
    pub rank: RuleOrder,
}

impl RankedExecRule<'_> {
    /// Audit-safe reference to this rule.
    pub fn rule_ref(&self) -> RuleRef {
        RuleRef::exec(
            self.index,
            self.rule.pattern.clone(),
            self.rank.tier,
            self.rank.priority,
        )
    }
}

/// One capability rule plus its normalised position.
#[derive(Debug, Clone, Copy)]
pub struct RankedCapabilityRule<'a> {
    /// Original policy vector index.
    pub index: usize,
    /// Rule borrowed from the policy snapshot.
    pub rule: &'a CapabilityRule,
    /// Normalised tier/priority.
    pub rank: RuleOrder,
}

impl RankedCapabilityRule<'_> {
    /// Audit-safe reference to this rule.
    pub fn rule_ref(&self) -> RuleRef {
        RuleRef::capability(
            self.index,
            self.rule.capability,
            self.rule.match_pattern.clone(),
            self.rank.tier,
            self.rank.priority,
        )
    }
}

/// Rules sorted for first-hit evaluation.
///
/// Within each vector, the first element has the highest precedence (tier
/// descending, priority descending, original index ascending). Deny/ask/allow
/// precedence across effects is enforced by [`super::rules`].
#[derive(Debug, Clone, Default)]
pub struct RuleSet<'a> {
    exec: Vec<RankedExecRule<'a>>,
    capability: Vec<RankedCapabilityRule<'a>>,
}

impl<'a> RuleSet<'a> {
    /// Builds and sorts both rule vectors from a policy snapshot.
    pub fn new(policy: &'a ApprovalPolicy) -> Self {
        let mut exec: Vec<RankedExecRule<'a>> = policy
            .exec_rules
            .iter()
            .enumerate()
            .map(|(index, rule)| RankedExecRule {
                index,
                rule,
                rank: RuleOrder::new(rule.tier, rule.priority),
            })
            .collect();
        // Stable sort: equal ranks keep declaration order ("first hit").
        exec.sort_by_key(|rule| rule.rank);

        let mut capability: Vec<RankedCapabilityRule<'a>> = policy
            .capability_rules
            .iter()
            .enumerate()
            .map(|(index, rule)| RankedCapabilityRule {
                index,
                rule,
                rank: RuleOrder::new(rule.tier, rule.priority),
            })
            .collect();
        capability.sort_by_key(|rule| rule.rank);

        Self { exec, capability }
    }

    /// Exec rules in visit order.
    pub fn exec(&self) -> &[RankedExecRule<'a>] {
        &self.exec
    }

    /// Capability rules in visit order.
    pub fn capability(&self) -> &[RankedCapabilityRule<'a>] {
        &self.capability
    }

    /// Total number of rules.
    pub fn len(&self) -> usize {
        self.exec.len() + self.capability.len()
    }

    /// Whether the policy has no rules.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Minimal glob matcher shared by exec/capability rules and grants.
///
/// `*` matches any run of characters (including spaces), `?` matches exactly
/// one character. There is no character-class or escape syntax.
pub(crate) fn glob_matches(pattern: &str, value: &str) -> bool {
    fn inner(pattern: &[u8], value: &[u8]) -> bool {
        match pattern.split_first() {
            None => value.is_empty(),
            Some((b'*', rest)) => {
                inner(rest, value) || (!value.is_empty() && inner(pattern, &value[1..]))
            }
            Some((b'?', rest)) => !value.is_empty() && inner(rest, &value[1..]),
            Some((byte, rest)) => value.first() == Some(byte) && inner(rest, &value[1..]),
        }
    }
    inner(pattern.as_bytes(), value.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::approval::types::{
        ApprovalMode, CapabilityRule, ExecDecision, ExecRule, GranularPermissions, RuleEffect,
    };

    fn exec(pattern: &str, tier: Option<u8>, priority: Option<i64>) -> ExecRule {
        ExecRule {
            pattern: pattern.to_owned(),
            decision: ExecDecision::Allow,
            tier,
            priority,
            extra: BTreeMap::new(),
        }
    }

    fn capability_rule(capability: Capability) -> CapabilityRule {
        CapabilityRule {
            capability,
            match_pattern: None,
            exclude: None,
            effect: RuleEffect::Allow,
            tier: None,
            priority: None,
            extra: BTreeMap::new(),
        }
    }

    fn command(argv: &[&str]) -> ApprovalRequest {
        ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::Command {
                argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: "C:/ws".to_owned(),
                call_id: None,
            },
            "test",
        )
    }

    fn tool(capability: Option<Capability>) -> ApprovalRequest {
        let request = ApprovalRequest::new(
            "agent",
            "corr",
            ApprovalSubject::ToolCall {
                call_id: "call-1".to_owned(),
                tool_name: "tool".to_owned(),
                args_summary: "{}".to_owned(),
            },
            "test",
        );
        match capability {
            Some(capability) => request.with_capability(capability),
            None => request,
        }
    }

    #[test]
    fn tier_constants_are_ordered_and_policy_defaults_to_on_request() {
        let tiers = [
            TIER_SESSION,
            TIER_WORKSPACE,
            TIER_USER,
            TIER_TEAM,
            TIER_ADMIN,
        ];
        assert!(tiers.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(MIN_TIER, TIER_SESSION);
        assert_eq!(MAX_TIER, TIER_ADMIN);
        assert_eq!(DEFAULT_TIER, TIER_USER);
        assert_eq!(DEFAULT_PRIORITY, 0);
        assert_eq!(ApprovalPolicy::default().mode, ApprovalMode::OnRequest);
    }

    #[test]
    fn rule_order_sorts_tier_then_priority_descending() {
        let mut orders = vec![
            RuleOrder::new(Some(TIER_SESSION), Some(99)),
            RuleOrder::new(Some(TIER_ADMIN), Some(0)),
            RuleOrder::new(Some(TIER_ADMIN), Some(7)),
            RuleOrder::new(None, None),
        ];
        sort_by_precedence(&mut orders, |order| *order);
        let keys: Vec<(u8, i32)> = orders.iter().map(|order| order.key()).collect();
        assert_eq!(
            keys,
            vec![
                (TIER_ADMIN, 7),
                (TIER_ADMIN, 0),
                (DEFAULT_TIER, DEFAULT_PRIORITY),
                (TIER_SESSION, 99),
            ]
        );
    }

    #[test]
    fn normalization_defaults_and_clamps() {
        assert_eq!(normalize_tier(None), DEFAULT_TIER);
        assert_eq!(normalize_tier(Some(0)), MIN_TIER);
        assert_eq!(normalize_tier(Some(9)), MAX_TIER);
        assert_eq!(normalize_priority(None), DEFAULT_PRIORITY);
        assert_eq!(normalize_priority(Some(i64::MIN)), i32::MIN);
        assert_eq!(normalize_priority(Some(i64::MAX)), i32::MAX);
    }

    #[test]
    fn validation_accepts_defaults_and_rejects_malformed_rules() {
        let mut policy = ApprovalPolicy::default();
        assert!(validate_policy(&policy).is_ok());

        policy.exec_rules = vec![exec("   ", None, None)];
        assert!(validate_policy(&policy).is_err());

        policy.exec_rules = vec![exec("git *", Some(0), None)];
        assert!(validate_policy(&policy).is_err());

        policy.exec_rules = vec![exec("git *", Some(9), None)];
        assert!(validate_policy(&policy).is_err());

        policy.exec_rules = vec![exec("git *", Some(TIER_USER), Some(i64::MAX))];
        assert!(validate_policy(&policy).is_err());

        policy.exec_rules.clear();
        let mut rule = capability_rule(Capability::FsRead);
        rule.exclude = Some(String::new());
        policy.capability_rules = vec![rule];
        assert!(validate_policy(&policy).is_err());
    }

    #[test]
    fn granular_categories_follow_subject_and_switches() {
        let mut policy = ApprovalPolicy::default();
        assert!(
            !granular_category_enabled(&policy, GranularCategory::Sandbox),
            "a missing granular block must stay closed"
        );

        policy.granular = Some(GranularPermissions {
            sandbox_approval: true,
            ..Default::default()
        });
        assert!(granular_category_enabled(
            &policy,
            GranularCategory::Sandbox
        ));
        assert!(!granular_category_enabled(&policy, GranularCategory::Mcp));

        assert_eq!(
            granular_category(&command(&["ls"])),
            GranularCategory::Sandbox
        );
        assert_eq!(
            granular_category(&tool(Some(Capability::Mcp))),
            GranularCategory::Mcp
        );
        assert_eq!(
            granular_category(&tool(Some(Capability::Skill))),
            GranularCategory::Skill
        );
        assert_eq!(
            granular_category(&tool(Some(Capability::FsRead))),
            GranularCategory::Permissions
        );
        assert_eq!(
            granular_category(&tool(None)),
            GranularCategory::Permissions
        );
    }
}

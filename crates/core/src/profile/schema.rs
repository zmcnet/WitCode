//! Engine Profile 纯数据契约（P8-A）。
//!
//! 契约来源：`data/decisions/0008-p8-profile-contract.md` §2、
//! `data/SPEC-v2.md` §5.1 与 §6.1。
//!
//! 本模块只定义可 serde 往返的数据类型，不实现 Prompt 组装、切换或审批
//! 求值。所有已知结构都带 `#[serde(flatten)] extra`，未知字段 parse →
//! serialize 后原样保留；已知字段类型错误由 serde 直接报错（fail-closed）。
//!
//! 校验规则见 [`super::validate`]。本模块的枚举类型即是 P8 的闭集：未知
//! `channel` 等取值在反序列化阶段失败，不会进入校验。

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, Unexpected, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::agent_loop::termination::TerminationPolicy;

/// P8 宿主支持的 parser 契约版本（decision 0008 §3.4）。
pub const HOST_PARSE_CONTRACT_VERSION: u32 = 1;

/// Profile 配置来源（四级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// 内置 Profile，受信 tier。
    BuiltIn,
    /// 项目级 Profile；不得提权。
    Project,
    /// 用户级 Profile。
    User,
    /// 插件贡献的 Profile；P15 才启用 restrict-only。
    Plugin,
}

/// 循环轮次上限。
///
/// JSON 形状为数字或字符串 `"infinite"`。只有显式 `"infinite"` 才会被
/// 反序列化为 [`MaxRounds::Infinite`]；字段缺失时反序列化直接失败，避免
/// “默认无限”的隐式放开。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxRounds {
    /// 有限轮次上限。
    Finite(u64),
    /// 显式无限；必须由有限 hard guard 兜底（见校验规则）。
    Infinite,
}

impl Serialize for MaxRounds {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Finite(limit) => serializer.serialize_u64(*limit),
            Self::Infinite => serializer.serialize_str("infinite"),
        }
    }
}

impl<'de> Deserialize<'de> for MaxRounds {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct MaxRoundsVisitor;

        impl Visitor<'_> for MaxRoundsVisitor {
            type Value = MaxRounds;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a non-negative integer or the string \"infinite\"")
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(MaxRounds::Finite(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                u64::try_from(value)
                    .map(MaxRounds::Finite)
                    .map_err(|_| E::custom("max_rounds must be non-negative"))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                // JSON 数字可能以浮点形式给出；只接受整数值，避免静默截断。
                let integral = value.fract() == 0.0;
                let in_range = value >= 0.0 && value <= u64::MAX as f64;
                if integral && in_range {
                    Ok(MaxRounds::Finite(value as u64))
                } else {
                    Err(E::custom(
                        "max_rounds must be a non-negative integer or \"infinite\"",
                    ))
                }
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if value == "infinite" {
                    Ok(MaxRounds::Infinite)
                } else {
                    Err(E::invalid_value(Unexpected::Str(value), &self))
                }
            }
        }

        deserializer.deserialize_any(MaxRoundsVisitor)
    }
}

/// 待处理用户输入的投递点；P8 固定为 tool batch 结束后的轮次边界。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingInputDelivery {
    /// 只在合法轮次边界投递。
    #[default]
    StepBoundary,
}

/// 按错误类别配置的重问次数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetryableErrorClasses {
    /// 格式错误。
    pub format: u32,
    /// 被审批/沙箱阻止的动作。
    pub blocked_action: u32,
    /// 语法错误。
    pub syntax: u32,
    /// 超时。
    pub timeout: u32,
    /// API 错误。
    pub api: u32,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 重试耗尽后的动作。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnExhausted {
    /// 中止。
    #[default]
    Abort,
    /// 自动提交已有改动。
    Autosubmit,
    /// 移交给伙伴/其他代理。
    Handoff,
}

/// 循环级重试策略，独立于 `crates/llm` 的请求级 `RetryPolicy`（P13 对齐）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoopRetryPolicy {
    /// 按错误类别的最大重问次数。
    pub by_error_class: RetryableErrorClasses,
    /// 总重问次数上限。
    pub max_requeries: u32,
    /// 反射消息模板。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reflection_template: Option<String>,
    /// 重试耗尽后的动作。
    pub on_exhausted: OnExhausted,
    /// 连续超时上限。
    pub max_consecutive_timeouts: u32,
    /// 总墙钟时间上限（毫秒）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_wall_clock_ms: Option<u64>,
    /// 总成本上限（美元）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 死循环检测阈值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoopGuard {
    /// 同一工具重复调用预警阈值。
    pub repeat_tool_limit: u64,
    /// 重复内容预警阈值。
    pub repeat_content_limit: u64,
    /// 多少轮后强制复核。
    pub review_after_rounds: u64,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for LoopGuard {
    fn default() -> Self {
        // SPEC §5.1：同一工具重复 5 次 / 内容重复 10 次预警，30 轮后复核。
        Self {
            repeat_tool_limit: 5,
            repeat_content_limit: 10,
            review_after_rounds: 30,
            extra: BTreeMap::new(),
        }
    }
}

/// 循环策略。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopPolicy {
    /// 轮次上限；缺失不是无限，而是解析失败。
    pub max_rounds: MaxRounds,
    /// 终止条件树与 hard guards；复用 P5 类型。
    pub termination: TerminationPolicy,
    /// 循环级重试策略；缺省使用 [`LoopRetryPolicy::default`]。
    #[serde(default)]
    pub retry_policy: LoopRetryPolicy,
    /// 待处理输入的投递点。
    #[serde(default)]
    pub pending_input_delivery: PendingInputDelivery,
    /// 可选死循环护栏。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_guard: Option<LoopGuard>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Prompt 段的激活方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activation {
    /// 永远激活。
    Always,
    /// 文件 glob 命中时激活（P8 不求值，记为 skipped）。
    FileGlob,
    /// 描述匹配时激活（P8 不求值，记为 skipped）。
    Description,
    /// 手动激活；P8 中 `manual` 视为未激活。
    Manual,
}

/// Prompt 注入位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionTarget {
    /// system prompt。
    System,
    /// 第一条 user 消息的附件。
    MetaUser,
}

/// Prompt cache 提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheHint {
    /// 稳定前缀。
    Stable,
    /// 动态内容，必须位于稳定前缀之后。
    Dynamic,
}

/// 段级条件表达式：纯数据、可序列化、可审计，不执行任意代码。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ConditionExpr {
    /// 字段等于值。
    Eq {
        /// 字段路径。
        field: String,
        /// 比较值。
        value: Value,
    },
    /// 字段不等于值。
    Neq {
        /// 字段路径。
        field: String,
        /// 比较值。
        value: Value,
    },
    /// 值在集合中。
    In {
        /// 字段路径。
        field: String,
        /// 集合值。
        value: Value,
    },
    /// 字符串包含。
    Contains {
        /// 字段路径。
        field: String,
        /// 子串或图案。
        value: Value,
    },
    /// 全部子条件成立。
    And {
        /// 子条件。
        children: Vec<ConditionExpr>,
    },
    /// 任一子条件成立。
    Or {
        /// 子条件。
        children: Vec<ConditionExpr>,
    },
    /// 取反。
    Not {
        /// 子条件。
        child: Box<ConditionExpr>,
    },
}

/// 可替换的 system prompt / meta user 段。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptSegment {
    /// 段 id，同一 Profile 内唯一。
    pub id: String,
    /// 排序优先级；必须有限。
    pub priority: f64,
    /// 段正文。
    pub content: String,
    /// 规则来源（如 `built-in`、`project:AGENTS.md`）。
    pub source: String,
    /// 正文摘要，用于审计。
    pub source_digest: String,
    /// 激活方式。
    pub activation: Activation,
    /// 规则层级（Team/Project/User 或 Workspace/Global）。
    pub precedence: i64,
    /// 组织强制规则；不可被同 id 覆盖（P8 校验拒绝重复 id）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub enforced: bool,
    /// 注入位置。
    pub injection_target: InjectionTarget,
    /// cache 提示。
    pub cache_hint: CacheHint,
    /// 可选激活条件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ConditionExpr>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 模型输出通道。
///
/// P8 parser 支持全部三个取值；未知取值在反序列化阶段失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// 自由文本。
    Text,
    /// 结构化 function call。
    FunctionCall,
    /// 命令行。
    Command,
}

/// 工具副作用范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideEffectScope {
    /// 无副作用。
    None,
    /// 工作区内。
    Workspace,
    /// git 操作。
    Git,
    /// 网络访问。
    Network,
    /// 系统级操作。
    System,
    /// 会话状态。
    Session,
    /// 用户交互。
    #[serde(rename = "userInteraction")]
    UserInteraction,
}

/// 工具风险等级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    /// 低。
    Low,
    /// 中。
    Medium,
    /// 高。
    High,
    /// 关键。
    Critical,
}

/// 工具输出保真模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputSafety {
    /// 默认：不得有损压缩。
    #[default]
    Exact,
    /// 允许结构化压缩。
    Compact,
    /// 原样透传。
    Passthrough,
}

/// 工具参数声明。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolArgument {
    /// 参数名；必须与 signature 占位符完全对应。
    pub name: String,
    /// 参数格式提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// 是否必填。
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 工具错误码。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolErrorCode {
    /// 错误码。
    pub code: String,
    /// 是否可重试。
    pub retryable: bool,
    /// 回灌模型的模板。
    pub template: String,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 工具运行环境要求。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolRequirements {
    /// shell 类型。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// 操作系统。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// 运行时。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 工具声明。
///
/// `input_schema` 原样保存，不镜像进 system prompt；`tool_schemas` 由模型
/// 请求的 tools 字段重新公告（decision 0008 §4）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDeclaration {
    /// 工具名，同一 Profile 内唯一。
    pub name: String,
    /// 面向模型的描述。
    pub description: String,
    /// 模型输出通道。
    pub channel: Channel,
    /// 调用签名，例如 `read_file({path})` 或 `apply_patch({{patch}})`。
    pub signature: String,
    /// 参数声明。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<ToolArgument>,
    /// 版本化 parser 实现槽。
    pub parser_ref: String,
    /// 版本化 normalizer 实现槽。
    pub normalizer_ref: String,
    /// 结构化错误码。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub error_codes: Vec<ToolErrorCode>,
    /// submit/exit/forfeit 类终止工具；必须无副作用。
    #[serde(default, skip_serializing_if = "is_false")]
    pub terminating: bool,
    /// 运行环境要求。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<ToolRequirements>,
    /// 参数 JSON Schema。
    pub input_schema: Value,
    /// 副作用范围。
    pub side_effect_scope: SideEffectScope,
    /// 风险等级。
    pub risk_level: RiskLevel,
    /// 是否只读。
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// 是否破坏性。
    #[serde(default, skip_serializing_if = "is_false")]
    pub destructive: bool,
    /// 结构化不可豁免标记。
    #[serde(default, skip_serializing_if = "is_false")]
    pub always_ask: bool,
    /// 计划模式下是否允许。
    #[serde(default, skip_serializing_if = "is_false")]
    pub allowed_in_plan_mode: bool,
    /// 大工具集按需加载 schema。
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    /// 输出保真模式。
    #[serde(default)]
    pub output_safety: OutputSafety,
    /// parser 契约版本；P8 宿主只接受 [`HOST_PARSE_CONTRACT_VERSION`]。
    ///
    /// 该字段是 decision 0008 §3.4 在 SPEC ToolDeclaration 形状上的补充；
    /// 缺省为宿主版本，便于旧 Profile 平滑解析。
    #[serde(default = "default_parse_contract_version")]
    pub parse_contract_version: u32,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_parse_contract_version() -> u32 {
    HOST_PARSE_CONTRACT_VERSION
}

/// 审批模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalMode {
    /// 完全不可信。
    Untrusted,
    /// 按请求询问；`ask` 是别名。
    #[default]
    #[serde(alias = "ask")]
    OnRequest,
    /// 细粒度开关。
    Granular,
    /// 从不询问（确定性拒绝）。
    Never,
}

/// granular 模式的细粒度开关；`false` 表示自动拒绝而非弹窗。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GranularPermissions {
    /// sandbox 审批。
    pub sandbox_approval: bool,
    /// 规则审批。
    pub rules: bool,
    /// skill 审批。
    pub skill_approval: bool,
    /// 权限请求。
    pub request_permissions: bool,
    /// MCP elicitations。
    pub mcp_elicitations: bool,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 命令模式规则的决策；`prompt` 映射为 ask。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecDecision {
    /// 放行。
    Allow,
    /// 询问。
    Prompt,
    /// 询问用户本人。
    PromptUser,
}

/// 命令模式 → 决策的静态规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRule {
    /// 命令模式。
    pub pattern: String,
    /// 决策。
    pub decision: ExecDecision,
    /// 规则层级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    /// 同层优先级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 能力名。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// 文件读。
    FsRead,
    /// 文件写。
    FsWrite,
    /// shell。
    Shell,
    /// MCP。
    Mcp,
    /// Web。
    Web,
    /// 子代理。
    Subagent,
    /// Skill。
    Skill,
    /// 网络。
    Network,
    /// 记忆。
    Memory,
}

/// 能力规则效果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleEffect {
    /// 拒绝。
    Deny,
    /// 询问。
    Ask,
    /// 放行。
    Allow,
}

/// 能力制规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityRule {
    /// 能力。
    pub capability: Capability,
    /// 匹配 glob。
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_pattern: Option<String>,
    /// 排除 glob。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<String>,
    /// 效果。
    pub effect: RuleEffect,
    /// 规则层级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    /// 同层优先级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 高风险动作二次审查开关（SPEC §6.1 中为布尔值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GuardianReview(pub bool);

/// 审批策略数据；P8 只解析与基本校验，不求值（P9 消费）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApprovalPolicy {
    /// 审批模式；缺省 `on-request`。
    pub mode: ApprovalMode,
    /// granular 模式开关。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granular: Option<GranularPermissions>,
    /// 命令模式规则。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exec_rules: Vec<ExecRule>,
    /// 能力制规则。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub capability_rules: Vec<CapabilityRule>,
    /// 二次审查开关。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guardian_review: Option<GuardianReview>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ApprovalPolicy {
    fn default() -> Self {
        Self {
            mode: ApprovalMode::OnRequest,
            granular: None,
            exec_rules: Vec::new(),
            capability_rules: Vec::new(),
            guardian_review: None,
            extra: BTreeMap::new(),
        }
    }
}

/// 权限模式（SPEC §6.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// 默认。
    Default,
    /// 受守护。
    Guarded,
    /// 计划模式。
    Plan,
    /// 接受编辑。
    AcceptEdits,
    /// 自动。
    Auto,
    /// 全自动；项目来源禁止。
    Yolo,
    /// 绕过；项目来源禁止。
    Bypass,
}

/// 模型成本档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CostClass {
    /// 前沿模型。
    Frontier,
    /// 标准模型。
    Standard,
    /// 经济模型。
    Economy,
}

/// 模型引用（SPEC §12）。
///
/// 与 `crates/llm::types::ModelRef` 的 JSON 形状一致；core 不依赖 llm
/// crate，故保留镜像定义，P13 统一时再收敛。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRef {
    /// provider 标识。
    pub provider: String,
    /// provider 内的模型名。
    pub model: String,
    /// 成本档位。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_class: Option<CostClass>,
    /// 上下文窗口覆盖。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// persona 自由字段（SPEC：`Record<string, unknown>`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Persona {
    /// persona 字段集合。
    pub fields: BTreeMap<String, Value>,
}

/// 记忆抽取模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryAutoExtract {
    /// 关闭。
    Off,
    /// 询问；默认。
    #[default]
    Ask,
    /// 自动。
    Auto,
}

/// 记忆作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryScope {
    /// 跨项目用户记忆。
    User,
    /// 仓库级。
    Project,
    /// 工作区级。
    Workspace,
    /// 本会话/本机。
    Local,
}

/// 长期记忆策略（SPEC §10.7）；P8 只解析，不消费。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryPolicy {
    /// 自动抽取模式。
    pub auto_extract: MemoryAutoExtract,
    /// 写入前人工确认。
    pub require_review: bool,
    /// 注入 top-k。
    pub inject_top_k: u64,
    /// 最小相似度。
    pub min_score: f64,
    /// 默认 Incognito。
    pub incognito_default: bool,
    /// 启用的作用域。
    pub scopes_enabled: Vec<MemoryScope>,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            auto_extract: MemoryAutoExtract::Ask,
            require_review: false,
            inject_top_k: 10,
            min_score: 0.7,
            incognito_default: false,
            scopes_enabled: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// 自包含 Engine Profile 契约包。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineProfile {
    /// Profile id，非空。
    pub id: String,
    /// 展示名，非空。
    pub display_name: String,
    /// 标签。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 描述。
    #[serde(default)]
    pub description: String,
    /// 配置来源。
    pub source: Source,
    /// 插件/受限 Profile 的收紧标记（P15）。
    ///
    /// 为 `true` 时有效权限不得高于父会话/声明：不得贡献 `allow` 规则、
    /// 不得使用提权 `permission_mode`，工具集只能收紧。插件来源 Profile
    /// 必须置 `true`（见 [`super::validate`]）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub restrict_only: bool,
    /// system prompt / meta user 分段。
    pub system_prompt_segments: Vec<PromptSegment>,
    /// 工具声明。
    pub tool_declarations: Vec<ToolDeclaration>,
    /// 工具白名单；缺省表示不限制。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// 工具黑名单；denylist 优先由 P9 执行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disallowed_tools: Option<Vec<String>>,
    /// Skill 白名单。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    /// MCP server 白名单。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Vec<String>>,
    /// 循环策略。
    pub loop_policy: LoopPolicy,
    /// 审批策略（P9 求值）。
    pub approval_policy: ApprovalPolicy,
    /// 权限模式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    /// 最大 turn 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u64>,
    /// 记忆策略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_policy: Option<MemoryPolicy>,
    /// 模型选择。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<ModelRef>,
    /// persona 自由字段。
    pub persona: Persona,
    /// 未知字段，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

//! 模型适配器数据契约（decision 0006 §3 / §7）。
//!
//! 本模块只定义纯数据与错误类型，不发起任何 IO。HTTP、SSE、注册表分别由
//! `adapter` / `sse` 模块实现（P6 后续任务）。所有类型均可 serde 往返，
//! 便于测试、账本事件与跨进程投影复用。

use std::fmt;

use serde::{Deserialize, Serialize};

/// 模型引用（SPEC §12）。
///
/// `cost_class` 与 `context_window` 是可选覆盖；缺省时由适配器能力决定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    /// provider 标识（如 `openai`）。
    pub provider: String,
    /// provider 内的模型名（如 `gpt-4.1`）。
    pub model: String,
    /// 成本档位；用于路由与降级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_class: Option<CostClass>,
    /// 上下文窗口覆盖；缺省时使用适配器能力值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
}

impl ModelRef {
    /// 用 provider 与模型名构造引用。
    #[must_use]
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            cost_class: None,
            context_window: None,
        }
    }
}

/// 模型成本档位（SPEC §11.3 / §12）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostClass {
    /// 前沿模型（主循环规划）。
    Frontier,
    /// 标准模型。
    Standard,
    /// 经济模型（摘要/记忆等治理操作）。
    Economy,
}

/// 适配器能力声明（decision 0006 §3）。
///
/// 能力缺失时注册必须失败（fail-closed），不得静默降级；校验由 `adapter`
/// 模块完成。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterCapabilities {
    /// 是否支持流式响应。
    pub streaming: bool,
    /// 是否支持工具调用。
    pub tool_calls: bool,
    /// 是否支持图像输入。
    pub vision: bool,
    /// 上下文窗口（token）。
    pub context_window: u32,
    /// 单次请求最大输入 token。
    pub max_input_tokens: u32,
    /// 单次请求最大输出 token。
    pub max_output_tokens: u32,
    /// 用量语义标识（如 `openai.chat.v1`）。
    pub usage_semantics: String,
    /// 计价表。
    pub cost_table: PriceTable,
}

/// 一次聊天补全请求（decision 0006 §3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    /// 模型名。
    pub model: String,
    /// 消息序列。
    pub messages: Vec<ChatMessage>,
    /// 可调用工具 schema。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolSchema>,
    /// 采样温度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// 输出 token 上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// 是否请求流式响应。
    #[serde(default)]
    pub stream: bool,
}

impl ChatRequest {
    /// 构造非流式请求；流式请求由调用方设置 `stream = true`。
    #[must_use]
    pub fn new(model: impl Into<String>, messages: Vec<ChatMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            tools: Vec::new(),
            temperature: None,
            max_tokens: None,
            stream: false,
        }
    }

    /// 附加工具 schema。
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<ToolSchema>) -> Self {
        self.tools = tools;
        self
    }

    /// 设置采样温度。
    #[must_use]
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// 设置输出 token 上限。
    #[must_use]
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// 切换为流式请求。
    #[must_use]
    pub fn streaming(mut self) -> Self {
        self.stream = true;
        self
    }
}

/// 聊天消息（decision 0006 §3）。
///
/// 与 P2 `ModelMessage` 字段对齐，但不跨 crate 依赖；接线时由宿主做映射。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// 角色。
    pub role: Role,
    /// 文本内容；工具调用消息可为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// assistant 消息携带的工具调用。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// tool 消息对应的调用 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    /// 构造 system 消息。
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self::text(Role::System, content)
    }

    /// 构造 user 消息。
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self::text(Role::User, content)
    }

    /// 构造 assistant 文本消息。
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::text(Role::Assistant, content)
    }

    /// 构造 tool 结果消息。
    #[must_use]
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
        }
    }

    fn text(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
}

/// 消息角色（decision 0006 §3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// 系统提示。
    System,
    /// 用户输入。
    User,
    /// 模型输出。
    Assistant,
    /// 工具结果。
    Tool,
}

/// 工具 schema（OpenAI function calling 的扁平表示）。
///
/// `parameters` 为 JSON Schema；适配器负责包装为 provider 协议形状。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSchema {
    /// 工具名。
    pub name: String,
    /// 工具描述。
    #[serde(default)]
    pub description: String,
    /// 参数 JSON Schema。
    pub parameters: serde_json::Value,
}

impl ToolSchema {
    /// 构造工具 schema。
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: serde_json::Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

/// 完整工具调用（decision 0006 §3）。
///
/// 流式响应中的分片由 [`StreamEvent::ToolCallDelta`] 表达；本类型只表示
/// 累积完成后的调用。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// provider 分配的调用 id。
    pub id: String,
    /// 工具名。
    pub name: String,
    /// 参数 JSON 文本（provider 原样返回，可能非规范化）。
    pub arguments: String,
}

impl ToolCall {
    /// 构造完整工具调用。
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }
}

/// 一次聊天补全的非流式响应（decision 0006 §3）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    /// 聚合后的文本。
    pub text: String,
    /// 完整工具调用。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// provider 的结束原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    /// 用量；provider 未返回时为 `None`，不做估算。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// 流式事件（decision 0006 §3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    /// 文本增量。
    TextDelta {
        /// 新增文本。
        text: String,
    },
    /// 工具调用增量。
    ToolCallDelta {
        /// 工具调用序号。
        index: u32,
        /// 首次分片携带的调用 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// 首次分片携带的工具名。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// 参数 JSON 文本增量。
        arguments_delta: String,
    },
    /// 用量（通常来自最后一个 chunk）。
    Usage(Usage),
    /// 流结束。
    Done {
        /// provider 的结束原因。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_reason: Option<String>,
    },
    /// 流内错误。
    Error {
        /// 可解释的错误信息。
        message: String,
        /// 是否可重试（已发出内容后必须为 `false`）。
        retryable: bool,
    },
}

/// token 用量（decision 0006 §7）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// 输入 token 总数（含缓存命中与缓存写入）。
    pub input_tokens: u64,
    /// 缓存命中并复用的输入 token。
    pub cached_input_tokens: u64,
    /// 写入缓存的输入 token。
    pub cache_write_input_tokens: u64,
    /// 输出 token。
    pub output_tokens: u64,
    /// 推理 token；视为已包含在 `output_tokens` 中。
    pub reasoning_tokens: u64,
    /// 用量语义标识（如 `openai.chat.v1`）。
    pub semantics: String,
}

/// 每百万 token 单价表（decision 0006 §7）。
///
/// `Default` 为未配置状态（空版本/币种、零单价），`usage::validate_price_table`
/// 会拒绝用它计费。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PriceTable {
    /// 价格表版本。
    pub version: String,
    /// 可计费输入单价 / Mtok。
    pub input_per_mtok: f64,
    /// 缓存命中输入单价 / Mtok。
    pub cached_input_per_mtok: f64,
    /// 缓存写入单价 / Mtok。
    pub cache_write_per_mtok: f64,
    /// 输出单价 / Mtok。
    pub output_per_mtok: f64,
    /// 币种（如 `USD`）。
    pub currency: String,
}

/// 一次调用的成本（decision 0006 §7）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageCost {
    /// 可计费输入成本。
    pub input: f64,
    /// 缓存命中输入成本。
    pub cached_input: f64,
    /// 缓存写入成本。
    pub cache_write: f64,
    /// 输出成本。
    pub output: f64,
    /// 总分（各分部之和）。
    pub total: f64,
    /// 币种。
    pub currency: String,
    /// 价格表版本。
    pub price_table_version: String,
}

/// 账本记录（P6 最小字段集，decision 0006 §7）。
///
/// P6 不写 SQLite；调用方将本记录序列化为 `usage/recorded` 事件 payload 落账。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecord {
    /// 记录 id；由落账方分配。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 会话 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// turn id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// step id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    /// agent id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// 操作类型（如 `chat` / `compact` / `summarize`）。
    pub operation: String,
    /// provider 标识。
    pub provider: String,
    /// 模型名。
    pub model: String,
    /// provider 请求 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// token 用量。
    pub usage: Usage,
    /// 成本。
    pub cost: UsageCost,
    /// 用量语义标识。
    pub usage_semantics: String,
    /// 本次调用消耗的重试次数。
    #[serde(default)]
    pub retry_count: u32,
    /// 端到端延迟（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

/// 适配器错误分类（decision 0006 §5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmErrorKind {
    /// 配置缺失或非法。
    Configuration,
    /// 鉴权失败（401/403）。
    Authentication,
    /// 限流（429）。
    RateLimited,
    /// 连接失败或连接中断。
    Transport,
    /// 读写超时。
    Timeout,
    /// 其他 HTTP 状态码错误。
    HttpStatus,
    /// 响应解析失败。
    Parse,
    /// 能力未实现（如占位适配器）。
    NotImplemented,
    /// 调用方取消。
    Cancelled,
    /// 未归类错误。
    Other,
}

impl LlmErrorKind {
    /// 稳定的字符串标识（用于日志与展示）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::Authentication => "authentication",
            Self::RateLimited => "rate_limited",
            Self::Transport => "transport",
            Self::Timeout => "timeout",
            Self::HttpStatus => "http_status",
            Self::Parse => "parse",
            Self::NotImplemented => "not_implemented",
            Self::Cancelled => "cancelled",
            Self::Other => "other",
        }
    }

    /// 无 HTTP 状态码时该分类的默认可重试性。
    #[must_use]
    pub const fn is_retryable_by_default(self) -> bool {
        matches!(self, Self::Transport | Self::Timeout | Self::RateLimited)
    }
}

impl fmt::Display for LlmErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 适配器错误（decision 0006 §5）。
///
/// `status` 为 provider 返回的 HTTP 状态码（若有）；`retryable` 供
/// `retry::RetryFailure` 在无状态码时分类。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmError {
    /// 错误分类。
    pub kind: LlmErrorKind,
    /// 是否可重试（无状态码时生效；有状态码时以状态码分类为准）。
    pub retryable: bool,
    /// HTTP 状态码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// 可解释的错误信息。
    pub message: String,
}

impl LlmError {
    /// 按分类构造无状态码错误，可重试性取该分类默认值。
    #[must_use]
    pub fn new(kind: LlmErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            retryable: kind.is_retryable_by_default(),
            status: None,
            message: message.into(),
        }
    }

    /// 连接错误（可重试）。
    #[must_use]
    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(LlmErrorKind::Transport, message)
    }

    /// 读写超时（可重试）。
    #[must_use]
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(LlmErrorKind::Timeout, message)
    }

    /// 解析错误；调用方决定是否可重试（SSE 半包可重试）。
    #[must_use]
    pub fn parse(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            kind: LlmErrorKind::Parse,
            retryable,
            status: None,
            message: message.into(),
        }
    }

    /// 配置错误（不可重试）。
    #[must_use]
    pub fn configuration(message: impl Into<String>) -> Self {
        Self::new(LlmErrorKind::Configuration, message)
    }

    /// 能力未实现（不可重试）。
    #[must_use]
    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::new(LlmErrorKind::NotImplemented, message)
    }

    /// 兼容既有调用方的构造名（`LlmError::NotImplemented(...)`）。
    ///
    /// 与 [`Self::not_implemented`] 等价；保留 PascalCase 以匹配已冻结的
    /// 测试 API。
    #[allow(non_snake_case)]
    #[must_use]
    pub fn NotImplemented(message: String) -> Self {
        Self::not_implemented(message)
    }

    /// 按 HTTP 状态码构造；5xx/408/425/429 可重试，其余 4xx 不可重试。
    #[must_use]
    pub fn from_status(status: u16, message: impl Into<String>) -> Self {
        let kind = match status {
            401 | 403 => LlmErrorKind::Authentication,
            429 => LlmErrorKind::RateLimited,
            _ => LlmErrorKind::HttpStatus,
        };
        Self {
            kind,
            retryable: matches!(status, 408 | 425 | 429 | 500..=599),
            status: Some(status),
            message: message.into(),
        }
    }

    /// 错误分类。
    #[must_use]
    pub const fn kind(&self) -> LlmErrorKind {
        self.kind
    }

    /// 是否可重试（无状态码语义）。
    #[must_use]
    pub const fn retryable(&self) -> bool {
        self.retryable
    }

    /// HTTP 状态码。
    #[must_use]
    pub const fn status(&self) -> Option<u16> {
        self.status
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)?;
        if let Some(status) = self.status {
            write!(f, " (http status {status})")?;
        }
        Ok(())
    }
}

impl std::error::Error for LlmError {}

/// 适配器挂载失败（decision 0006 §4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum MountError {
    /// 能力声明缺失或非法；`missing` 列出字段名。
    #[error("adapter {adapter} is missing required capabilities: {missing:?}")]
    MissingCapabilities {
        /// 适配器 id。
        adapter: String,
        /// 缺失字段名。
        missing: Vec<String>,
    },
    /// 重复注册同一 id。
    #[error("adapter {adapter} is already registered")]
    DuplicateAdapter {
        /// 适配器 id。
        adapter: String,
    },
}

/// 工具输出保真模式（SPEC §10.3 / decision 0007）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputSafety {
    /// 不得有损压缩；超限只做头尾 + 指针。
    #[default]
    Exact,
    /// 允许结构化压缩。
    Compact,
    /// 原样透传。
    Passthrough,
}

/// 工具风险等级（SPEC §5.1 / decision 0007）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    /// 低风险。
    Low,
    /// 中风险。
    Medium,
    /// 高风险。
    High,
    /// 关键风险。
    Critical,
}

/// 工具副作用范围（SPEC §5.1 / decision 0007）。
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn role_serializes_lowercase() {
        assert_eq!(serde_json::to_value(Role::System).unwrap(), json!("system"));
        assert_eq!(serde_json::to_value(Role::User).unwrap(), json!("user"));
        assert_eq!(
            serde_json::to_value(Role::Assistant).unwrap(),
            json!("assistant")
        );
        assert_eq!(serde_json::to_value(Role::Tool).unwrap(), json!("tool"));
    }

    #[test]
    fn stream_event_round_trips() {
        let events = vec![
            StreamEvent::TextDelta {
                text: "hi".to_owned(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".to_owned()),
                name: Some("read_file".to_owned()),
                arguments_delta: "{\"path\":".to_owned(),
            },
            StreamEvent::Usage(Usage {
                input_tokens: 3,
                semantics: "openai.chat.v1".to_owned(),
                ..Usage::default()
            }),
            StreamEvent::Done {
                finish_reason: Some("tool_calls".to_owned()),
            },
            StreamEvent::Error {
                message: "boom".to_owned(),
                retryable: false,
            },
        ];
        for event in events {
            let text = serde_json::to_string(&event).expect("serialize");
            let restored: StreamEvent = serde_json::from_str(&text).expect("deserialize");
            assert_eq!(restored, event);
        }
    }

    #[test]
    fn llm_error_exposes_contract_fields_and_compat_constructor() {
        let err = LlmError::NotImplemented("fake".to_owned());
        assert_eq!(err.kind, LlmErrorKind::NotImplemented);
        assert!(!err.retryable);
        assert_eq!(err.status, None);
        assert_eq!(err.message, "fake");

        let http = LlmError::from_status(429, "slow down");
        assert_eq!(http.kind, LlmErrorKind::RateLimited);
        assert!(http.retryable);
        assert_eq!(http.status, Some(429));

        let client = LlmError::from_status(400, "bad");
        assert!(!client.retryable);
        assert_eq!(client.status, Some(400));
    }

    #[test]
    fn mount_error_renders_missing_fields() {
        let err = MountError::MissingCapabilities {
            adapter: "a".to_owned(),
            missing: vec!["context_window".to_owned()],
        };
        assert!(format!("{err:?}").contains("context_window"));
        assert_eq!(
            err.to_string(),
            "adapter a is missing required capabilities: [\"context_window\"]"
        );
    }

    #[test]
    fn side_effect_scope_uses_spec_wire_names() {
        assert_eq!(
            serde_json::to_value(SideEffectScope::UserInteraction).unwrap(),
            json!("userInteraction")
        );
        assert_eq!(
            serde_json::to_value(SideEffectScope::Workspace).unwrap(),
            json!("workspace")
        );
        assert_eq!(
            serde_json::to_value(OutputSafety::default()).unwrap(),
            json!("exact")
        );
    }

    #[test]
    fn chat_request_builder_sets_optional_fields() {
        let request = ChatRequest::new("m", vec![ChatMessage::user("hello")])
            .with_tools(vec![ToolSchema::new("t", "d", json!({"type": "object"}))])
            .with_temperature(0.2)
            .with_max_tokens(64)
            .streaming();
        assert_eq!(request.model, "m");
        assert_eq!(request.temperature, Some(0.2));
        assert_eq!(request.max_tokens, Some(64));
        assert!(request.stream);
        assert_eq!(request.tools.len(), 1);
    }
}

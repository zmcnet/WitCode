//! WitCode 模型适配器与路由 crate（P6）。
//!
//! 模块边界（decision 0006）：
//! - [`types`]：纯数据契约（请求/响应/流事件/用量/错误）；
//! - [`retry`]：重试策略、退避、凭证与休眠抽象；
//! - [`usage`]：用量与成本计算；
//! - [`adapter`]：适配器 trait 与注册表；
//! - [`embeddings`]：OpenAI 兼容 embeddings 客户端（P18）；
//! - [`anthropic`]：Anthropic Messages 适配器（H1）；
//! - [`sse`]：OpenAI 兼容流解析与工具调用累积；
//! - [`routing`]：按操作与成本档位选择模型（P13）；
//! - [`failover`]：按 Profile 配置链做故障转移（P13）。
//!
//! 本 crate 使用同步阻塞 IO，不引入 async 运行时。

pub mod adapter;
pub mod anthropic;
pub mod embeddings;
pub mod failover;
pub mod retry;
pub mod routing;
pub mod sse;
pub mod types;
pub mod usage;

pub use adapter::{AdapterRegistry, Config, ModelAdapter, OpenAiCompatibleAdapter};
pub use anthropic::{AnthropicAdapter, ANTHROPIC_VERSION, USAGE_SEMANTICS};
pub use embeddings::{embeddings_endpoint, EmbeddingsConfig, OpenAiEmbeddings, EMBEDDINGS_PATH};
pub use failover::{
    BudgetView, CallEstimate, FailoverChain, FailoverDecision, FailoverRouter, ModelFailoverEvent,
};
pub use retry::{RecordingSleeper, RetryPolicy, Sleeper, StaticToken, SystemSleeper, TokenSource};
pub use routing::{
    route, route_decision, ModelDowngradedEvent, Operation, RouteDecision, RouteReason,
};
pub use types::{
    AdapterCapabilities, ChatMessage, ChatRequest, ChatResponse, CostClass, LlmError, LlmErrorKind,
    ModelRef, MountError, OutputSafety, PriceTable, RiskLevel, Role, SideEffectScope, StreamEvent,
    ToolCall, ToolSchema, Usage, UsageCost, UsageRecord,
};

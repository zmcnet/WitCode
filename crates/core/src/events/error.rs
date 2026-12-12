//! 事件总线错误类型。

use thiserror::Error;

use super::registry::DispatchMode;
use super::EventDomain;

/// 事件总线与事件校验的返回类型。
pub type Result<T> = std::result::Result<T, BusError>;

/// 事件封套、注册表与派发过程中可能出现的错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BusError {
    /// 事件 schema 版本不是当前支持的版本。
    #[error("unsupported event schema version: {0}")]
    UnsupportedVersion(u16),
    /// 事件 kind 不在注册表闭集中。
    #[error("unknown event kind: {0}")]
    UnknownKind(String),
    /// 事件的 domain 与注册表登记的 domain 不一致。
    #[error("event kind {kind} registered for domain {expected:?}, got {actual:?}")]
    DomainMismatch {
        kind: String,
        expected: EventDomain,
        actual: EventDomain,
    },
    /// 订阅时使用的派发模式与注册表登记的模式不一致。
    #[error("event kind {kind} registered for dispatch mode {expected:?}, got {actual:?}")]
    ModeMismatch {
        kind: String,
        expected: DispatchMode,
        actual: DispatchMode,
    },
    /// 处理器类型（观察者/中间件）与派发模式不匹配。
    #[error("event handler type does not match dispatch mode {mode:?}")]
    HandlerMismatch { mode: DispatchMode },
    /// payload 不是 JSON object。
    #[error("event payload must be a JSON object")]
    InvalidPayload,
    /// waterfall 处理器既没有调用 `next.run`，也没有返回错误。
    #[error("waterfall handler for kind {kind} did not call next")]
    WaterfallSkipped { kind: String },
    /// 处理器内重入调用 `EventBus::dispatch`。
    #[error("reentrant event dispatch is not allowed")]
    ReentrantDispatch,
    /// 注册表里重复登记同一个 kind。
    #[error("event kind already registered: {0}")]
    DuplicateKind(String),
    /// 处理器返回的业务错误（保留消息文本）。
    #[error("event handler failed: {0}")]
    Handler(String),
}

impl BusError {
    /// 构造一个处理器业务错误。
    pub fn handler(message: impl Into<String>) -> Self {
        Self::Handler(message.into())
    }
}

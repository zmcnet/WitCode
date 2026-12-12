//! payload 辅助函数。
//!
//! P2 的事件 payload 统一为 `serde_json::Value`，但契约要求顶层必须是
//! JSON object；P6 再在此基础上引入强类型。

use serde_json::{Map, Value};

use super::{BusError, Result};

/// 校验 payload 顶层是 JSON object，并返回只读引用。
pub fn ensure_object(payload: &Value) -> Result<&Map<String, Value>> {
    payload.as_object().ok_or(BusError::InvalidPayload)
}

/// 校验 payload 顶层是 JSON object，并返回可变引用。
pub fn ensure_object_mut(payload: &mut Value) -> Result<&mut Map<String, Value>> {
    payload.as_object_mut().ok_or(BusError::InvalidPayload)
}

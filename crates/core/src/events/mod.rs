//! 事件封套、kind 注册表与五模式事件总线。
//!
//! P2 契约见 `data/decisions/0002-p2-event-log-contract.md`：
//! 事件三域（session/agent/capability）、kind 闭集注册表、五种派发模式。
//! 本模块不负责持久化；会话日志由 `session` 模块基于本模块的事件类型实现。

mod bus;
mod error;
pub mod payload;
mod registry;

pub use bus::{EventBus, Handler, Next, SubscriptionId};
pub use error::{BusError, Result};
pub use registry::{DispatchMode, EventKindSpec, EventRegistry};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

/// 当前事件 schema 版本；P2 固定为 1。
pub const EVENT_VERSION: u16 = 1;

/// 事件三域。
///
/// 只有 `Session` 域事件进入持久化日志；`Agent`/`Capability` 域只走总线。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventDomain {
    /// 会话域：落盘、可重放。
    Session,
    /// 代理域：流式增量与运行态，不落盘。
    Agent,
    /// 能力域：插件/工具挂载事件，不落盘。
    Capability,
}

/// 追加式事件流中的一条事件（JSON snake_case 封套）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// 事件 schema 版本，P2 固定为 1。
    pub version: u16,
    /// 事件 id，UUID v7（时间有序）。
    pub id: Uuid,
    /// 所属会话 id。
    pub session_id: String,
    /// 每会话单调递增序号；由存储层分配，调用方构造时为 0。
    pub seq: u64,
    /// 事件产生时间（UTC，RFC3339 序列化）。
    pub ts: DateTime<Utc>,
    /// 事件域。
    pub domain: EventDomain,
    /// 事件 kind，必须在注册表闭集内。
    pub kind: String,
    /// 子代理归属；主代理事件为 `None`。
    #[serde(default)]
    pub agent_id: Option<String>,
    /// 所属 turn；不适用时为 `None`。
    #[serde(default)]
    pub turn_id: Option<String>,
    /// 所属 step；不适用时为 `None`。
    #[serde(default)]
    pub step_id: Option<String>,
    /// 事件载荷，顶层必须是 JSON object。
    pub payload: Value,
}

impl Event {
    fn base(
        domain: EventDomain,
        session_id: impl Into<String>,
        kind: impl Into<String>,
        payload: Value,
    ) -> Result<Self> {
        payload::ensure_object(&payload)?;
        Ok(Self {
            version: EVENT_VERSION,
            id: Uuid::now_v7(),
            session_id: session_id.into(),
            seq: 0,
            ts: Utc::now(),
            domain,
            kind: kind.into(),
            agent_id: None,
            turn_id: None,
            step_id: None,
            payload,
        })
    }

    /// 构造 session 域事件；`seq` 为 0，落盘时由存储层分配。
    pub fn new_session(
        session_id: impl Into<String>,
        kind: impl Into<String>,
        payload: Value,
    ) -> Result<Self> {
        Self::base(EventDomain::Session, session_id, kind, payload)
    }

    /// 构造 agent 域事件（带 `agent_id`）。
    pub fn new_agent(
        session_id: impl Into<String>,
        agent_id: impl Into<String>,
        kind: impl Into<String>,
        payload: Value,
    ) -> Result<Self> {
        let mut event = Self::base(EventDomain::Agent, session_id, kind, payload)?;
        event.agent_id = Some(agent_id.into());
        Ok(event)
    }

    /// 构造 capability 域事件。
    pub fn new_capability(
        session_id: impl Into<String>,
        kind: impl Into<String>,
        payload: Value,
    ) -> Result<Self> {
        Self::base(EventDomain::Capability, session_id, kind, payload)
    }

    /// 设置 `agent_id`。
    #[must_use]
    pub fn with_agent_id(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = Some(agent_id.into());
        self
    }

    /// 设置 `turn_id`。
    #[must_use]
    pub fn with_turn_id(mut self, turn_id: impl Into<String>) -> Self {
        self.turn_id = Some(turn_id.into());
        self
    }

    /// 设置 `step_id`。
    #[must_use]
    pub fn with_step_id(mut self, step_id: impl Into<String>) -> Self {
        self.step_id = Some(step_id.into());
        self
    }

    /// 设置 `seq`（重放/fixture 场景使用）。
    #[must_use]
    pub fn with_seq(mut self, seq: u64) -> Self {
        self.seq = seq;
        self
    }

    /// 设置事件 `id`（fixture 场景使用）。
    #[must_use]
    pub fn with_id(mut self, id: Uuid) -> Self {
        self.id = id;
        self
    }

    /// 设置事件时间（fixture 场景使用）。
    #[must_use]
    pub fn with_ts(mut self, ts: DateTime<Utc>) -> Self {
        self.ts = ts;
        self
    }

    /// 按注册表校验事件：版本、kind、domain 与 payload 形状。
    pub fn validate(&self, registry: &EventRegistry) -> Result<()> {
        if self.version != EVENT_VERSION {
            return Err(BusError::UnsupportedVersion(self.version));
        }
        let spec = registry
            .spec(&self.kind)
            .ok_or_else(|| BusError::UnknownKind(self.kind.clone()))?;
        if spec.domain != self.domain {
            return Err(BusError::DomainMismatch {
                kind: self.kind.clone(),
                expected: spec.domain,
                actual: self.domain,
            });
        }
        payload::ensure_object(&self.payload)?;
        Ok(())
    }

    /// 以 object 形式读取 payload。
    pub fn payload_object(&self) -> Result<&Map<String, Value>> {
        payload::ensure_object(&self.payload)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn constructors_set_version_v7_seq_zero() {
        let event = Event::new_session(
            "session-1",
            "session/created",
            json!({"workspace_key": "w"}),
        )
        .expect("valid event");
        assert_eq!(event.version, EVENT_VERSION);
        assert_eq!(event.id.get_version_num(), 7);
        assert_eq!(event.seq, 0);
        assert_eq!(event.domain, EventDomain::Session);
        assert!(event.agent_id.is_none());
        assert!(event.turn_id.is_none());
        assert!(event.step_id.is_none());
        assert!(event.ts <= Utc::now());
    }

    #[test]
    fn new_agent_and_capability_set_domain_and_agent() {
        let agent = Event::new_agent("s", "agent-1", "agent/heartbeat", json!({}))
            .expect("valid agent event");
        assert_eq!(agent.domain, EventDomain::Agent);
        assert_eq!(agent.agent_id.as_deref(), Some("agent-1"));

        let capability = Event::new_capability("s", "capability/mounted", json!({}))
            .expect("valid capability event");
        assert_eq!(capability.domain, EventDomain::Capability);
        assert!(capability.agent_id.is_none());
    }

    #[test]
    fn builders_set_optional_fields() {
        let id = Uuid::now_v7();
        let ts = Utc::now();
        let event = Event::new_session("s", "turn/started", json!({}))
            .expect("valid event")
            .with_agent_id("a")
            .with_turn_id("t")
            .with_step_id("step")
            .with_seq(42)
            .with_id(id)
            .with_ts(ts);
        assert_eq!(event.agent_id.as_deref(), Some("a"));
        assert_eq!(event.turn_id.as_deref(), Some("t"));
        assert_eq!(event.step_id.as_deref(), Some("step"));
        assert_eq!(event.seq, 42);
        assert_eq!(event.id, id);
        assert_eq!(event.ts, ts);
    }

    #[test]
    fn payload_must_be_json_object() {
        for payload in [json!([]), json!("text"), json!(1), json!(null), json!(true)] {
            let error = Event::new_session("s", "session/created", payload)
                .expect_err("non-object payload must be rejected");
            assert_eq!(error, BusError::InvalidPayload);
        }
    }

    #[test]
    fn serde_round_trip_preserves_envelope() {
        let event = Event::new_session("session-1", "message/user", json!({"text": "hi"}))
            .expect("valid event")
            .with_turn_id("turn-1");
        let value = serde_json::to_value(&event).expect("serialize");

        assert_eq!(value["version"], json!(1));
        assert_eq!(value["domain"], json!("session"));
        assert_eq!(value["agent_id"], json!(null));
        assert_eq!(value["turn_id"], json!("turn-1"));
        assert!(value["payload"].is_object());

        let restored: Event = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored, event);
    }

    #[test]
    fn domains_serialize_as_snake_case() {
        assert_eq!(
            serde_json::to_value(EventDomain::Session).expect("serialize"),
            json!("session")
        );
        assert_eq!(
            serde_json::to_value(EventDomain::Agent).expect("serialize"),
            json!("agent")
        );
        assert_eq!(
            serde_json::to_value(EventDomain::Capability).expect("serialize"),
            json!("capability")
        );
        let parsed: EventDomain = serde_json::from_value(json!("capability")).expect("deserialize");
        assert_eq!(parsed, EventDomain::Capability);
    }

    #[test]
    fn validate_rejects_unsupported_version_and_unknown_kind() {
        let registry = EventRegistry::v1();
        let mut event = Event::new_session("s", "session/created", json!({})).expect("valid");
        assert!(event.validate(&registry).is_ok());

        event.version = 2;
        assert_eq!(
            event.validate(&registry).expect_err("version 2 rejected"),
            BusError::UnsupportedVersion(2)
        );

        event.version = EVENT_VERSION;
        event.kind = "not/registered".to_owned();
        assert_eq!(
            event
                .validate(&registry)
                .expect_err("unknown kind rejected"),
            BusError::UnknownKind("not/registered".to_owned())
        );
    }

    #[test]
    fn validate_rejects_domain_mismatch_and_bad_payload() {
        let registry = EventRegistry::v1();

        let event = Event::new_session("s", "agent/heartbeat", json!({})).expect("valid");
        assert_eq!(
            event.validate(&registry).expect_err("domain mismatch"),
            BusError::DomainMismatch {
                kind: "agent/heartbeat".to_owned(),
                expected: EventDomain::Agent,
                actual: EventDomain::Session,
            }
        );

        let mut event = Event::new_session("s", "session/created", json!({})).expect("valid");
        event.payload = json!(["not", "an", "object"]);
        assert_eq!(
            event.validate(&registry).expect_err("bad payload"),
            BusError::InvalidPayload
        );
    }
}

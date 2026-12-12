//! Budget reservations: the estimate held against a budget layer while a
//! sub-agent/partner call is in flight (decision 0013 §2).
//!
//! A reservation is **never permanent**. Every reservation carries
//! `expires_at_ms`; the guard stops counting an expired reservation even if the
//! owning agent never reports back (crashed/killed/late). Cleanup then either
//! settles actual usage or releases the estimate.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 默认预留有效期：5 分钟。
///
/// spawn/咨询通常以分钟计；超过该时限仍未结算的预留按过期处理，避免孤儿
/// 预留永久占用预算。
pub const DEFAULT_RESERVATION_TTL_MS: u64 = 300_000;

/// 预留生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationStatus {
    /// 仍占用预算。
    Active,
    /// 已按实际 usage 结算（可能小于或大于预留）。
    Settled,
    /// 已主动释放，预留额度归还。
    Released,
    /// 已过期，预留额度归还。
    Expired,
}

impl ReservationStatus {
    /// 稳定的字符串标识（事件/日志/展示用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Settled => "settled",
            Self::Released => "released",
            Self::Expired => "expired",
        }
    }
}

/// 一次预留（decision 0013 §2 字段）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reservation {
    /// 预留 id（UUID v7）。
    pub id: String,
    /// 占用的 agent id。
    pub agent_id: String,
    /// 预留金额（USD）。
    pub usd: f64,
    /// 预留 token。
    pub tokens: u64,
    /// 过期时间（Unix 毫秒）；`now >= expires_at_ms` 即过期。
    pub expires_at_ms: u64,
}

impl Reservation {
    /// 分配一个新 id 并构造预留。
    #[must_use]
    pub fn new(agent_id: impl Into<String>, usd: f64, tokens: u64, expires_at_ms: u64) -> Self {
        Self::with_id(
            Uuid::now_v7().to_string(),
            agent_id,
            usd,
            tokens,
            expires_at_ms,
        )
    }

    /// 用调用方提供的 id 构造预留（fixture/重放场景）。
    #[must_use]
    pub fn with_id(
        id: impl Into<String>,
        agent_id: impl Into<String>,
        usd: f64,
        tokens: u64,
        expires_at_ms: u64,
    ) -> Self {
        Self {
            id: id.into(),
            agent_id: agent_id.into(),
            usd,
            tokens,
            expires_at_ms,
        }
    }

    /// 在 `now_ms` 时刻是否已过期。
    #[must_use]
    pub const fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn new_assigns_unique_v7_ids() {
        let first = Reservation::new("sub-a", 1.5, 1_000, 10_000);
        let second = Reservation::new("sub-a", 1.5, 1_000, 10_000);

        assert_ne!(first.id, second.id);
        assert_eq!(first.agent_id, "sub-a");
        assert_eq!(first.usd, 1.5);
        assert_eq!(first.tokens, 1_000);
        assert_eq!(first.expires_at_ms, 10_000);
    }

    #[test]
    fn expiry_is_inclusive_at_deadline() {
        let reservation = Reservation::with_id("r1", "sub-a", 1.0, 10, 5_000);
        assert!(!reservation.is_expired(4_999));
        assert!(reservation.is_expired(5_000));
        assert!(reservation.is_expired(5_001));
    }

    #[test]
    fn status_serde_and_labels_are_stable() {
        for (status, expected) in [
            (ReservationStatus::Active, "active"),
            (ReservationStatus::Settled, "settled"),
            (ReservationStatus::Released, "released"),
            (ReservationStatus::Expired, "expired"),
        ] {
            assert_eq!(status.as_str(), expected);
            let value = serde_json::to_value(status).expect("serialize");
            assert_eq!(value, serde_json::json!(expected));
            let round_trip: ReservationStatus = serde_json::from_value(value).expect("deserialize");
            assert_eq!(round_trip, status);
        }
    }

    #[test]
    fn reservation_serde_round_trip() {
        let reservation = Reservation::with_id("r1", "partner-a", 2.25, 4_096, 1_700_000_000_000);
        let value = serde_json::to_value(&reservation).expect("serialize");
        assert_eq!(value["agent_id"], serde_json::json!("partner-a"));
        let restored: Reservation = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored, reservation);
    }
}

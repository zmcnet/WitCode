//! 用量与成本计算（decision 0006 §7 / SPEC §11.1）。
//!
//! 计价口径：
//! - `billable_input = input_tokens - cached_input_tokens`（饱和减法，防负数）；
//! - `reasoning_tokens` 视为已包含在 `output_tokens` 中，不重复计费；
//! - `cache_write_input_tokens` 单独按缓存写入单价计费，不从 input 中扣减；
//! - 单价按每百万 token 计；金额四舍五入到 6 位小数，总分等于各分部之和；
//! - 价格表版本/币种随成本一起返回，供 `usage/recorded` 事件落账。

use std::fmt;

use crate::types::{PriceTable, Usage, UsageCost, UsageRecord};

/// 金额保留的小数位。
pub const COST_DECIMALS: u32 = 6;

const TOKENS_PER_MILLION: f64 = 1_000_000.0;
const COST_SCALE: f64 = 1_000_000.0;

/// 成本计算错误。
#[derive(Debug, Clone, PartialEq)]
pub enum CostError {
    /// 价格表版本为空。
    EmptyPriceTableVersion,
    /// 价格表币种为空。
    EmptyCurrency,
    /// 单价为负数或非有限值。
    InvalidPrice {
        /// 出错的单价字段名。
        field: &'static str,
        /// 原始单价。
        value: f64,
    },
    /// 计算结果溢出为非有限值。
    NonFiniteCost,
}

impl fmt::Display for CostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPriceTableVersion => write!(f, "price table version is empty"),
            Self::EmptyCurrency => write!(f, "price table currency is empty"),
            Self::InvalidPrice { field, value } => {
                write!(f, "invalid price for {field}: {value}")
            }
            Self::NonFiniteCost => write!(f, "computed cost is not finite"),
        }
    }
}

impl std::error::Error for CostError {}

/// 校验价格表：版本/币种非空，四个单价均为有限的非负数。
pub fn validate_price_table(table: &PriceTable) -> Result<(), CostError> {
    if table.version.trim().is_empty() {
        return Err(CostError::EmptyPriceTableVersion);
    }
    if table.currency.trim().is_empty() {
        return Err(CostError::EmptyCurrency);
    }
    for (field, value) in [
        ("input_per_mtok", table.input_per_mtok),
        ("cached_input_per_mtok", table.cached_input_per_mtok),
        ("cache_write_per_mtok", table.cache_write_per_mtok),
        ("output_per_mtok", table.output_per_mtok),
    ] {
        if !value.is_finite() || value < 0.0 {
            return Err(CostError::InvalidPrice { field, value });
        }
    }
    Ok(())
}

/// 可计费输入 token：`input_tokens - cached_input_tokens`（饱和减法）。
#[must_use]
pub fn billable_input_tokens(usage: &Usage) -> u64 {
    usage.input_tokens.saturating_sub(usage.cached_input_tokens)
}

/// 按每百万 token 单价计算金额（不做舍入）。
#[must_use]
pub fn per_mtok(tokens: u64, price_per_mtok: f64) -> f64 {
    tokens as f64 * price_per_mtok / TOKENS_PER_MILLION
}

/// 金额四舍五入到 [`COST_DECIMALS`] 位小数。
#[must_use]
pub fn round_cost(value: f64) -> f64 {
    (value * COST_SCALE).round() / COST_SCALE
}

/// 按价格表计算一次调用的用量成本。
///
/// `cached_input_tokens` 超过 `input_tokens` 时按 `input_tokens` 封顶，
/// 既保证可计费输入不为负，也避免缓存单价被重复放大。
pub fn compute_cost(usage: &Usage, table: &PriceTable) -> Result<UsageCost, CostError> {
    validate_price_table(table)?;

    let cached_input_tokens = usage.cached_input_tokens.min(usage.input_tokens);
    let billable_input = usage.input_tokens - cached_input_tokens;

    let input = round_cost(per_mtok(billable_input, table.input_per_mtok));
    let cached_input = round_cost(per_mtok(cached_input_tokens, table.cached_input_per_mtok));
    let cache_write = round_cost(per_mtok(
        usage.cache_write_input_tokens,
        table.cache_write_per_mtok,
    ));
    // reasoning_tokens 视为已包含在 output_tokens 中，不再单独加价。
    let output = round_cost(per_mtok(usage.output_tokens, table.output_per_mtok));

    let total = round_cost(input + cached_input + cache_write + output);
    if !total.is_finite() {
        return Err(CostError::NonFiniteCost);
    }

    Ok(UsageCost {
        input,
        cached_input,
        cache_write,
        output,
        total,
        currency: table.currency.clone(),
        price_table_version: table.version.clone(),
    })
}

/// 将账本记录序列化为 `usage/recorded` 事件 payload 的 JSON 文本。
///
/// 序列化失败意味着账本无法落账，调用方必须按 fail-closed 处理，不得静默丢弃。
pub fn usage_record_json(record: &UsageRecord) -> Result<String, serde_json::Error> {
    serde_json::to_string(record)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn usage(
        input_tokens: u64,
        cached_input_tokens: u64,
        cache_write_input_tokens: u64,
        output_tokens: u64,
        reasoning_tokens: u64,
    ) -> Usage {
        Usage {
            input_tokens,
            cached_input_tokens,
            cache_write_input_tokens,
            output_tokens,
            reasoning_tokens,
            semantics: "openai.chat.v1".to_owned(),
        }
    }

    fn price_table() -> PriceTable {
        PriceTable {
            version: "2026-12-01".to_owned(),
            input_per_mtok: 3.0,
            cached_input_per_mtok: 0.3,
            cache_write_per_mtok: 3.75,
            output_per_mtok: 15.0,
            currency: "USD".to_owned(),
        }
    }

    #[test]
    fn zero_usage_costs_nothing() {
        let cost = compute_cost(&usage(0, 0, 0, 0, 0), &price_table()).expect("valid");
        assert_eq!(cost.input, 0.0);
        assert_eq!(cost.cached_input, 0.0);
        assert_eq!(cost.cache_write, 0.0);
        assert_eq!(cost.output, 0.0);
        assert_eq!(cost.total, 0.0);
        assert_eq!(cost.currency, "USD");
        assert_eq!(cost.price_table_version, "2026-12-01");
    }

    #[test]
    fn cached_input_is_subtracted_from_billable_input() {
        let table = price_table();
        let usage = usage(1_000_000, 400_000, 50_000, 100_000, 20_000);
        let cost = compute_cost(&usage, &table).expect("valid");

        // (1_000_000 - 400_000) * 3.0 / 1e6
        assert_eq!(cost.input, 1.8);
        // 400_000 * 0.3 / 1e6
        assert_eq!(cost.cached_input, 0.12);
        // 50_000 * 3.75 / 1e6
        assert_eq!(cost.cache_write, 0.1875);
        // 100_000 * 15.0 / 1e6；reasoning 已含在 output，不重复加
        assert_eq!(cost.output, 1.5);
        assert_eq!(cost.total, 3.6075);
        assert_eq!(
            billable_input_tokens(&usage),
            600_000,
            "billable input = input - cached input"
        );
    }

    #[test]
    fn reasoning_tokens_are_not_billed_twice() {
        let table = price_table();
        let without_reasoning = usage(0, 0, 0, 100_000, 0);
        let with_reasoning = usage(0, 0, 0, 100_000, 80_000);
        let a = compute_cost(&without_reasoning, &table).expect("valid");
        let b = compute_cost(&with_reasoning, &table).expect("valid");
        assert_eq!(a.output, 1.5);
        assert_eq!(b.output, 1.5);
        assert_eq!(a.total, b.total);
    }

    #[test]
    fn cached_tokens_above_input_are_clamped() {
        let usage = usage(100, 500, 0, 0, 0);
        assert_eq!(billable_input_tokens(&usage), 0);
        let cost = compute_cost(&usage, &price_table()).expect("valid");
        assert_eq!(cost.input, 0.0);
        // 缓存输入按 input_tokens 封顶计费。
        assert_eq!(cost.cached_input, 0.000_03);
        assert_eq!(cost.total, 0.000_03);
    }

    #[test]
    fn cost_is_rounded_half_away_from_zero_to_six_decimals() {
        let table = price_table();
        // 1 token * $2.5/Mtok = $0.0000025 -> $0.000003
        let cost = compute_cost(
            &usage(1, 0, 0, 0, 0),
            &PriceTable {
                input_per_mtok: 2.5,
                ..table
            },
        )
        .expect("valid");
        assert_eq!(cost.input, 0.000_003);
        assert_eq!(cost.total, 0.000_003);

        assert_eq!(round_cost(0.000_002_49), 0.000_002);
        assert_eq!(round_cost(0.000_002_5), 0.000_003);
        assert_eq!(round_cost(1.234_567_89), 1.234_568);
    }

    #[test]
    fn total_equals_sum_of_rounded_parts() {
        let table = price_table();
        let usage = usage(3, 1, 0, 2, 0);
        let cost = compute_cost(&usage, &table).expect("valid");
        assert_eq!(
            cost.total,
            round_cost(cost.input + cost.cached_input + cost.cache_write + cost.output)
        );
    }

    #[test]
    fn per_mtok_uses_million_token_units() {
        assert_eq!(per_mtok(1_000_000, 3.0), 3.0);
        assert_eq!(per_mtok(500_000, 3.0), 1.5);
        assert_eq!(per_mtok(0, 3.0), 0.0);
    }

    #[test]
    fn invalid_price_tables_are_rejected() {
        let mut table = price_table();
        table.version.clear();
        assert_eq!(
            compute_cost(&usage(1, 0, 0, 0, 0), &table),
            Err(CostError::EmptyPriceTableVersion)
        );

        let mut table = price_table();
        table.currency = "  ".to_owned();
        assert_eq!(
            compute_cost(&usage(1, 0, 0, 0, 0), &table),
            Err(CostError::EmptyCurrency)
        );

        let mut table = price_table();
        table.output_per_mtok = -1.0;
        assert_eq!(
            compute_cost(&usage(1, 0, 0, 0, 0), &table),
            Err(CostError::InvalidPrice {
                field: "output_per_mtok",
                value: -1.0,
            })
        );

        let mut table = price_table();
        table.cache_write_per_mtok = f64::NAN;
        assert!(matches!(
            compute_cost(&usage(1, 0, 0, 0, 0), &table),
            Err(CostError::InvalidPrice {
                field: "cache_write_per_mtok",
                ..
            })
        ));
    }

    #[test]
    fn cost_serialization_is_stable() {
        let cost = compute_cost(
            &usage(1_000_000, 400_000, 50_000, 100_000, 20_000),
            &price_table(),
        )
        .expect("valid");
        let json = serde_json::to_value(&cost).expect("serialize");
        assert_eq!(
            json,
            json!({
                "input": 1.8,
                "cached_input": 0.12,
                "cache_write": 0.1875,
                "output": 1.5,
                "total": 3.6075,
                "currency": "USD",
                "price_table_version": "2026-12-01",
            })
        );

        let text = serde_json::to_string(&cost).expect("serialize");
        assert_eq!(
            text,
            r#"{"input":1.8,"cached_input":0.12,"cache_write":0.1875,"output":1.5,"total":3.6075,"currency":"USD","price_table_version":"2026-12-01"}"#
        );
        let restored: UsageCost = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(restored, cost);
    }

    #[test]
    fn usage_record_serialization_is_stable() {
        let usage = usage(1_000_000, 400_000, 50_000, 100_000, 20_000);
        let cost = compute_cost(&usage, &price_table()).expect("valid");
        let record = UsageRecord {
            id: None,
            session_id: Some("session-1".to_owned()),
            turn_id: Some("turn-1".to_owned()),
            step_id: None,
            agent_id: Some("agent-1".to_owned()),
            operation: "chat".to_owned(),
            provider: "openai".to_owned(),
            model: "gpt-4.1".to_owned(),
            request_id: None,
            usage,
            cost,
            usage_semantics: "openai.chat.v1".to_owned(),
            retry_count: 2,
            latency_ms: Some(1_234),
        };

        let text = usage_record_json(&record).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&text).expect("parse");
        assert_eq!(value["operation"], json!("chat"));
        assert_eq!(value["usage_semantics"], json!("openai.chat.v1"));
        assert_eq!(value["retry_count"], json!(2));
        assert_eq!(value["latency_ms"], json!(1_234));
        assert_eq!(text, usage_record_json(&record).expect("stable"));
    }
}

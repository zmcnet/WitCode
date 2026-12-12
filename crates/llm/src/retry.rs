//! 重试与鉴权抽象（decision 0006 §5）。
//!
//! 本模块只提供策略与执行器，不发起任何 HTTP 请求。适配器在每次尝试时
//! 通过 [`TokenSource::token`] 取凭证，并用 [`RetryRunner`] 统一处理
//! 429/5xx/连接错误/超时重试与 401 刷新。
//!
//! 退避公式（decision 0006）：
//! `delay = min(base * 2^retry_index, max_delay) + (retry_index * 7919) % (delay / 4 + 1)`。
//! 其中 `retry_index` 从 0 开始（0 = 第一次重试），抖动是确定性的，便于测试。

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::types::LlmError;

/// 确定性抖动乘数（质数，decision 0006 §5）。
const JITTER_MULTIPLIER: u64 = 7919;

/// 重试策略（decision 0006 §5 的默认值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetryPolicy {
    /// 非流式请求的最大尝试次数（含首次尝试）。
    pub max_request_attempts: u32,
    /// 流式请求的最大尝试次数（含首次尝试）。
    pub max_stream_attempts: u32,
    /// 指数退避的基准延迟（毫秒）。
    pub base_delay_ms: u64,
    /// 单次退避延迟上限（毫秒）。
    pub max_delay_ms: u64,
    /// 401 时是否刷新凭证后重试一次。
    pub refresh_on_401: bool,
    /// 429 是否按可重试处理。
    pub retry_on_429: bool,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_request_attempts: 4,
            max_stream_attempts: 5,
            base_delay_ms: 500,
            max_delay_ms: 30_000,
            refresh_on_401: true,
            retry_on_429: true,
        }
    }
}

impl RetryPolicy {
    /// 第 `retry_index` 次重试（0 起）的退避延迟。
    #[must_use]
    pub fn delay_for_retry(&self, retry_index: u32) -> u64 {
        backoff_ms(self, retry_index)
    }

    /// 非流式请求的最大尝试次数，至少为 1。
    #[must_use]
    pub fn request_attempts(&self) -> u32 {
        self.max_request_attempts.max(1)
    }

    /// 流式请求的最大尝试次数，至少为 1。
    #[must_use]
    pub fn stream_attempts(&self) -> u32 {
        self.max_stream_attempts.max(1)
    }
}

/// 退避延迟：`min(base * 2^retry_index, max_delay)` 加确定性抖动。
///
/// `retry_index` 从 0 开始；指数与抖动索引都封顶到 63，保证极大重试序号
/// 不溢出且与 `retry_index = 63` 的结果一致。
#[must_use]
pub fn backoff_ms(policy: &RetryPolicy, retry_index: u32) -> u64 {
    let index = retry_index.min(63);
    let factor = 1u128 << index;
    let raw = u128::from(policy.base_delay_ms).saturating_mul(factor);
    let capped = raw.min(u128::from(policy.max_delay_ms)) as u64;
    let jitter_window = capped / 4 + 1;
    let jitter = u64::from(index).saturating_mul(JITTER_MULTIPLIER) % jitter_window;
    capped.saturating_add(jitter)
}

/// 可重试错误的抽象视图。
///
/// 适配器错误（[`LlmError`]）与测试错误都通过该 trait 参与重试分类。
pub trait RetryFailure {
    /// HTTP 状态码（若有）。
    fn status(&self) -> Option<u16>;
    /// 适配器给出的可重试标记（用于连接错误、读取超时等无状态码错误）。
    fn is_retryable(&self) -> bool;
}

impl RetryFailure for LlmError {
    fn status(&self) -> Option<u16> {
        self.status
    }

    fn is_retryable(&self) -> bool {
        self.retryable
    }
}

/// 错误的重试分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryClass {
    /// 退避后重试。
    Retry,
    /// 401：刷新凭证后立即重试一次，不退避。
    RefreshToken,
    /// 不可重试。
    Fatal,
}

/// 状态码的重试分类（decision 0006 §5）。
#[must_use]
pub fn classify_status(status: u16, policy: &RetryPolicy) -> RetryClass {
    match status {
        401 if policy.refresh_on_401 => RetryClass::RefreshToken,
        401 => RetryClass::Fatal,
        408 | 425 => RetryClass::Retry,
        429 if policy.retry_on_429 => RetryClass::Retry,
        500..=599 => RetryClass::Retry,
        _ => RetryClass::Fatal,
    }
}

/// 错误的重试分类；无状态码时以适配器的 `retryable` 标记为准。
#[must_use]
pub fn classify_error<E: RetryFailure + ?Sized>(error: &E, policy: &RetryPolicy) -> RetryClass {
    match error.status() {
        Some(status) => classify_status(status, policy),
        None if error.is_retryable() => RetryClass::Retry,
        None => RetryClass::Fatal,
    }
}

/// 错误是否应按退避策略重试（401 刷新路径不算）。
#[must_use]
pub fn is_retryable<E: RetryFailure + ?Sized>(error: &E, policy: &RetryPolicy) -> bool {
    classify_error(error, policy) == RetryClass::Retry
}

/// 下一次尝试的决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    /// 等待 `delay_ms` 后重试。
    RetryAfter {
        /// 退避延迟（毫秒）。
        delay_ms: u64,
    },
    /// 刷新凭证后立即重试（不退避）。
    RefreshToken,
    /// 终止，不再重试。
    Fatal,
}

/// 根据错误与已尝试次数决定下一步。
///
/// `attempt` 为已经完成的尝试次数（首次失败后为 1）；`refreshed` 表示本次
/// 调用是否已经刷新过凭证（401 只刷新一次）。
#[must_use]
pub fn decide_retry<E: RetryFailure + ?Sized>(
    error: &E,
    attempt: u32,
    refreshed: bool,
    max_attempts: u32,
    policy: &RetryPolicy,
) -> RetryDecision {
    let max_attempts = max_attempts.max(1);
    if attempt >= max_attempts {
        return RetryDecision::Fatal;
    }
    match error.status() {
        Some(401) if policy.refresh_on_401 && !refreshed => RetryDecision::RefreshToken,
        Some(401) => RetryDecision::Fatal,
        _ => match classify_error(error, policy) {
            RetryClass::Retry => RetryDecision::RetryAfter {
                delay_ms: backoff_ms(policy, attempt.saturating_sub(1)),
            },
            RetryClass::RefreshToken | RetryClass::Fatal => RetryDecision::Fatal,
        },
    }
}

/// 非流式请求在失败后是否还能重试。
#[must_use]
pub fn should_retry_request<E: RetryFailure + ?Sized>(
    attempt: u32,
    error: &E,
    policy: &RetryPolicy,
) -> bool {
    attempt < policy.request_attempts() && is_retryable(error, policy)
}

/// 流式请求在失败后是否还能重试。
///
/// `attempt` 为已经完成的尝试次数（首次失败后为 1）。只要已发出任何
/// `TextDelta`/`ToolCallDelta`（`content_emitted = true`），就绝不再重试。
#[must_use]
pub fn should_retry_stream(attempt: u32, content_emitted: bool, policy: &RetryPolicy) -> bool {
    !content_emitted && attempt < policy.stream_attempts()
}

/// 凭证来源。
///
/// 适配器不得自行读取环境变量或密钥文件；token 一律由调用方注入。
pub trait TokenSource: Send + Sync {
    /// 当前凭证。
    fn token(&self) -> Result<String, LlmError>;

    /// 刷新凭证并返回新值；401 时由重试执行器调用。
    fn refresh(&self) -> Result<String, LlmError>;
}

/// 固定凭证（测试与静态配置）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticToken {
    token: String,
}

impl StaticToken {
    /// 用给定 token 构造。
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
        }
    }

    /// 当前 token 的字符串切片。
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.token
    }
}

impl TokenSource for StaticToken {
    fn token(&self) -> Result<String, LlmError> {
        Ok(self.token.clone())
    }

    fn refresh(&self) -> Result<String, LlmError> {
        Ok(self.token.clone())
    }
}

/// 休眠抽象；测试注入记录器以避免真实等待。
pub trait Sleeper: Send + Sync {
    /// 休眠 `ms` 毫秒。
    fn sleep(&self, ms: u64);
}

/// 生产休眠器。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemSleeper;

impl Sleeper for SystemSleeper {
    fn sleep(&self, ms: u64) {
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }
}

/// 记录延迟的测试休眠器。
#[derive(Debug, Default)]
pub struct RecordingSleeper {
    sleeps: Mutex<Vec<u64>>,
}

impl RecordingSleeper {
    /// 构造空的记录器。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 已记录的延迟序列（毫秒）。
    #[must_use]
    pub fn recorded(&self) -> Vec<u64> {
        self.lock().clone()
    }

    /// 已记录的休眠调用次数。
    #[must_use]
    pub fn calls(&self) -> usize {
        self.lock().len()
    }

    /// 已记录的延迟总和（毫秒）。
    #[must_use]
    pub fn total_ms(&self) -> u64 {
        self.lock().iter().copied().sum()
    }

    /// 取走并清空已记录的延迟序列。
    #[must_use]
    pub fn take(&self) -> Vec<u64> {
        std::mem::take(&mut *self.lock())
    }

    fn lock(&self) -> MutexGuard<'_, Vec<u64>> {
        self.sleeps.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Sleeper for RecordingSleeper {
    fn sleep(&self, ms: u64) {
        self.lock().push(ms);
    }
}

/// 一次重试执行的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryOutcome<T> {
    /// 成功值。
    pub value: T,
    /// 总尝试次数（含首次尝试）。
    pub attempts: u32,
    /// 重试次数（`attempts - 1`，含 401 刷新后的一次重试）。
    pub retry_count: u32,
    /// 累计退避延迟（毫秒）。
    pub total_delay_ms: u64,
}

/// 通用重试执行器。
///
/// 每次尝试调用 `attempt_fn(attempt)`（`attempt` 从 1 开始）；401 刷新通过
/// 可选的 `refresh` 闭包完成。退避延迟写入 [`Sleeper`]，测试用
/// [`RecordingSleeper`] 断言序列。
pub struct RetryRunner<'a> {
    policy: &'a RetryPolicy,
    max_attempts: u32,
    sleeper: &'a dyn Sleeper,
}

impl<'a> RetryRunner<'a> {
    /// 构造执行器；`max_attempts` 至少按 1 处理。
    #[must_use]
    pub fn new(policy: &'a RetryPolicy, max_attempts: u32, sleeper: &'a dyn Sleeper) -> Self {
        Self {
            policy,
            max_attempts: max_attempts.max(1),
            sleeper,
        }
    }

    /// 按 `max_request_attempts` 构造非流式执行器。
    #[must_use]
    pub fn for_request(policy: &'a RetryPolicy, sleeper: &'a dyn Sleeper) -> Self {
        Self::new(policy, policy.request_attempts(), sleeper)
    }

    /// 按 `max_stream_attempts` 构造流式执行器（调用方仍需在已发内容后放弃重试）。
    #[must_use]
    pub fn for_stream(policy: &'a RetryPolicy, sleeper: &'a dyn Sleeper) -> Self {
        Self::new(policy, policy.stream_attempts(), sleeper)
    }

    /// 实际使用的最大尝试次数。
    #[must_use]
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// 执行带重试的闭包。
    ///
    /// `refresh` 为 `None` 时 401 直接终止；刷新失败时返回刷新错误。
    pub fn run<T, E, F>(
        &self,
        mut refresh: Option<&mut dyn FnMut() -> Result<(), E>>,
        mut attempt_fn: F,
    ) -> Result<RetryOutcome<T>, E>
    where
        E: RetryFailure,
        F: FnMut(u32) -> Result<T, E>,
    {
        let mut attempt: u32 = 1;
        let mut refreshed = false;
        let mut total_delay_ms: u64 = 0;

        loop {
            match attempt_fn(attempt) {
                Ok(value) => {
                    return Ok(RetryOutcome {
                        value,
                        attempts: attempt,
                        retry_count: attempt - 1,
                        total_delay_ms,
                    });
                }
                Err(error) => {
                    if attempt >= self.max_attempts {
                        return Err(error);
                    }
                    match decide_retry(&error, attempt, refreshed, self.max_attempts, self.policy) {
                        RetryDecision::RefreshToken => {
                            let Some(refresh_fn) = refresh.as_mut() else {
                                return Err(error);
                            };
                            let refresh_fn: &mut dyn FnMut() -> Result<(), E> = &mut **refresh_fn;
                            match refresh_fn() {
                                Ok(()) => refreshed = true,
                                Err(refresh_error) => return Err(refresh_error),
                            }
                        }
                        RetryDecision::RetryAfter { delay_ms } => {
                            self.sleeper.sleep(delay_ms);
                            total_delay_ms = total_delay_ms.saturating_add(delay_ms);
                        }
                        RetryDecision::Fatal => return Err(error),
                    }
                    attempt += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct TestError {
        status: Option<u16>,
        retryable: bool,
    }

    impl RetryFailure for TestError {
        fn status(&self) -> Option<u16> {
            self.status
        }

        fn is_retryable(&self) -> bool {
            self.retryable
        }
    }

    fn status_error(status: u16) -> TestError {
        TestError {
            status: Some(status),
            retryable: matches!(status, 408 | 425 | 429 | 500..=599),
        }
    }

    fn connection_error() -> TestError {
        TestError {
            status: None,
            retryable: true,
        }
    }

    fn fatal_error() -> TestError {
        TestError {
            status: None,
            retryable: false,
        }
    }

    #[test]
    fn default_policy_matches_contract() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.max_request_attempts, 4);
        assert_eq!(policy.max_stream_attempts, 5);
        assert_eq!(policy.base_delay_ms, 500);
        assert_eq!(policy.max_delay_ms, 30_000);
        assert!(policy.refresh_on_401);
        assert!(policy.retry_on_429);
        assert_eq!(policy.request_attempts(), 4);
        assert_eq!(policy.stream_attempts(), 5);
    }

    #[test]
    fn zero_attempt_policy_is_clamped_to_one() {
        let policy = RetryPolicy {
            max_request_attempts: 0,
            max_stream_attempts: 0,
            ..RetryPolicy::default()
        };
        assert_eq!(policy.request_attempts(), 1);
        assert_eq!(policy.stream_attempts(), 1);
    }

    #[test]
    fn backoff_is_exponential_with_deterministic_jitter() {
        let policy = RetryPolicy::default();
        assert_eq!(backoff_ms(&policy, 0), 500);
        assert_eq!(backoff_ms(&policy, 1), 1_138);
        assert_eq!(backoff_ms(&policy, 2), 2_307);
        assert_eq!(backoff_ms(&policy, 3), 4_734);
        assert_eq!(backoff_ms(&policy, 4), 9_661);
        // 指数超过 upper bound 后封顶，抖动仍按封顶值计算。
        assert_eq!(backoff_ms(&policy, 10), 34_180);
    }

    #[test]
    fn backoff_handles_zero_and_huge_attempts_without_overflow() {
        let policy = RetryPolicy {
            base_delay_ms: 0,
            ..RetryPolicy::default()
        };
        assert_eq!(backoff_ms(&policy, 0), 0);
        assert_eq!(backoff_ms(&policy, 100), 0);

        let policy = RetryPolicy::default();
        assert_eq!(backoff_ms(&policy, u32::MAX), backoff_ms(&policy, 63));
        assert_eq!(backoff_ms(&policy, u32::MAX), 33_831);
    }

    #[test]
    fn status_classification_follows_policy() {
        let policy = RetryPolicy::default();
        assert_eq!(classify_status(401, &policy), RetryClass::RefreshToken);
        assert_eq!(classify_status(429, &policy), RetryClass::Retry);
        assert_eq!(classify_status(408, &policy), RetryClass::Retry);
        assert_eq!(classify_status(425, &policy), RetryClass::Retry);
        assert_eq!(classify_status(500, &policy), RetryClass::Retry);
        assert_eq!(classify_status(503, &policy), RetryClass::Retry);
        assert_eq!(classify_status(400, &policy), RetryClass::Fatal);
        assert_eq!(classify_status(404, &policy), RetryClass::Fatal);

        let no_refresh = RetryPolicy {
            refresh_on_401: false,
            ..RetryPolicy::default()
        };
        assert_eq!(classify_status(401, &no_refresh), RetryClass::Fatal);

        let no_retry_429 = RetryPolicy {
            retry_on_429: false,
            ..RetryPolicy::default()
        };
        assert_eq!(classify_status(429, &no_retry_429), RetryClass::Fatal);
        // 5xx 不受 retry_on_429 影响。
        assert_eq!(classify_status(500, &no_retry_429), RetryClass::Retry);
    }

    #[test]
    fn error_classification_prefers_status_then_retryable_flag() {
        let policy = RetryPolicy::default();
        assert_eq!(
            classify_error(&status_error(429), &policy),
            RetryClass::Retry
        );
        assert_eq!(
            classify_error(&status_error(400), &policy),
            RetryClass::Fatal
        );
        assert_eq!(
            classify_error(&connection_error(), &policy),
            RetryClass::Retry
        );
        assert_eq!(classify_error(&fatal_error(), &policy), RetryClass::Fatal);
        assert!(is_retryable(&connection_error(), &policy));
        assert!(!is_retryable(&status_error(401), &policy));
    }

    #[test]
    fn decisions_respect_attempt_budget_and_refresh_once() {
        let policy = RetryPolicy::default();
        assert_eq!(
            decide_retry(&status_error(429), 1, false, 4, &policy),
            RetryDecision::RetryAfter { delay_ms: 500 }
        );
        assert_eq!(
            decide_retry(&status_error(429), 4, false, 4, &policy),
            RetryDecision::Fatal
        );
        assert_eq!(
            decide_retry(&status_error(401), 1, false, 4, &policy),
            RetryDecision::RefreshToken
        );
        assert_eq!(
            decide_retry(&status_error(401), 1, true, 4, &policy),
            RetryDecision::Fatal
        );
        assert_eq!(
            decide_retry(&status_error(400), 1, false, 4, &policy),
            RetryDecision::Fatal
        );
    }

    #[test]
    fn stream_retry_is_forbidden_after_content() {
        let policy = RetryPolicy::default();
        assert!(should_retry_stream(1, false, &policy));
        assert!(should_retry_stream(4, false, &policy));
        assert!(!should_retry_stream(5, false, &policy));
        assert!(!should_retry_stream(1, true, &policy));
        assert!(!should_retry_stream(0, true, &policy));
    }

    #[test]
    fn request_retry_helper_checks_budget_and_classification() {
        let policy = RetryPolicy::default();
        assert!(should_retry_request(1, &status_error(429), &policy));
        assert!(!should_retry_request(4, &status_error(429), &policy));
        assert!(!should_retry_request(1, &status_error(400), &policy));
    }

    #[test]
    fn runner_retries_with_backoff_then_succeeds() {
        let policy = RetryPolicy::default();
        let sleeper = RecordingSleeper::new();
        let runner = RetryRunner::for_request(&policy, &sleeper);

        let mut script = vec![status_error(429), status_error(429), status_error(500)];
        let outcome = runner
            .run(None, |_attempt| match script.pop() {
                Some(error) => Err(error),
                None => Ok("ok"),
            })
            .expect("eventually succeeds");

        assert_eq!(outcome.value, "ok");
        assert_eq!(outcome.attempts, 4);
        assert_eq!(outcome.retry_count, 3);
        assert_eq!(outcome.total_delay_ms, 500 + 1_138 + 2_307);
        assert_eq!(sleeper.recorded(), vec![500, 1_138, 2_307]);
    }

    #[test]
    fn runner_refreshes_401_once_without_sleeping() {
        let policy = RetryPolicy::default();
        let sleeper = RecordingSleeper::new();
        let runner = RetryRunner::for_request(&policy, &sleeper);
        let mut refresh_calls = 0;

        let mut script = vec![status_error(401)];
        let outcome = runner
            .run(
                Some(&mut || {
                    refresh_calls += 1;
                    Ok::<(), TestError>(())
                }),
                |_attempt| match script.pop() {
                    Some(error) => Err(error),
                    None => Ok(7),
                },
            )
            .expect("refresh then succeeds");

        assert_eq!(outcome.value, 7);
        assert_eq!(outcome.attempts, 2);
        assert_eq!(outcome.retry_count, 1);
        assert_eq!(outcome.total_delay_ms, 0);
        assert_eq!(refresh_calls, 1);
        assert!(sleeper.recorded().is_empty());
    }

    #[test]
    fn runner_stops_after_refresh_failure() {
        let policy = RetryPolicy::default();
        let sleeper = RecordingSleeper::new();
        let runner = RetryRunner::for_request(&policy, &sleeper);
        let mut attempts = 0;

        let error = runner
            .run(
                Some(&mut || {
                    Err(TestError {
                        status: None,
                        retryable: false,
                    })
                }),
                |_attempt| {
                    attempts += 1;
                    Err::<(), _>(status_error(401))
                },
            )
            .expect_err("refresh failure is terminal");

        assert_eq!(attempts, 1);
        assert_eq!(error, fatal_error());
        assert!(sleeper.recorded().is_empty());
    }

    #[test]
    fn runner_returns_fatal_immediately() {
        let policy = RetryPolicy::default();
        let sleeper = RecordingSleeper::new();
        let runner = RetryRunner::for_request(&policy, &sleeper);
        let mut attempts = 0;

        let error = runner
            .run(None, |_attempt| {
                attempts += 1;
                Err::<(), _>(status_error(400))
            })
            .expect_err("4xx is fatal");

        assert_eq!(attempts, 1);
        assert_eq!(error, status_error(400));
        assert!(sleeper.recorded().is_empty());
    }

    #[test]
    fn runner_stops_when_attempt_budget_is_exhausted() {
        let policy = RetryPolicy::default();
        let sleeper = RecordingSleeper::new();
        let runner = RetryRunner::for_request(&policy, &sleeper);
        let mut attempts = 0;

        let error = runner
            .run(None, |_attempt| {
                attempts += 1;
                Err::<(), _>(status_error(503))
            })
            .expect_err("exhausted");

        assert_eq!(attempts, 4);
        assert_eq!(error, status_error(503));
        assert_eq!(sleeper.calls(), 3);
    }

    #[test]
    fn static_token_returns_and_refreshes_to_same_value() {
        let tokens = StaticToken::new("sk-test");
        assert_eq!(tokens.token().expect("token"), "sk-test");
        assert_eq!(tokens.refresh().expect("refresh"), "sk-test");
        assert_eq!(tokens.as_str(), "sk-test");
    }

    #[test]
    fn recording_sleeper_accumulates_delays() {
        let sleeper = RecordingSleeper::new();
        sleeper.sleep(10);
        sleeper.sleep(20);
        assert_eq!(sleeper.calls(), 2);
        assert_eq!(sleeper.total_ms(), 30);
        assert_eq!(sleeper.recorded(), vec![10, 20]);
        assert_eq!(sleeper.take(), vec![10, 20]);
        assert!(sleeper.recorded().is_empty());
    }
}

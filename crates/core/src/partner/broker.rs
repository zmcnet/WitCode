//! Partner broker: per-decision-point de-duplication, bounded parallelism,
//! ordered fallback and budget pre-checks (SPEC §13, decision 0016 §1).
//!
//! The broker is synchronous and shareable (`Clone`). It never executes tools,
//! never writes the workspace and never lets a partner failure escape:
//! timeouts/unavailable/invalid output become envelopes and the next profile is
//! tried in order.
//!
//! Wall-clock timeouts are owned by the [`PartnerCaller`] transport (the adapter
//! receives `profile.deadline_ms` / `request.deadline_ms`). The broker cannot
//! preempt a synchronous caller safely; it records the returned
//! [`ConsultStatus::Timeout`] and continues with the fallback chain.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use super::validate::validate_parsed_result;
use super::{
    evaluate_quorum, ConsultEnvelope, ConsultPanel, ConsultRequest, ConsultStatus, PartnerError,
    PartnerProfile, Projection, Quorum, TransportKind,
};

/// Transport boundary implemented by the engine/adapter.
///
/// The caller owns the provider call, deadline enforcement, and building the
/// [`ConsultEnvelope`] (including real [`crate::budget::UsageRecord`] usage).
/// It must validate raw output with [`super::validate_result`] before returning
/// `Ok`; the broker re-validates as a second line of defence.
pub trait PartnerCaller: Send + Sync {
    /// Calls one partner with a frozen projection.
    fn consult(
        &self,
        profile: &PartnerProfile,
        request: &ConsultRequest,
        projection: &Projection,
    ) -> Result<ConsultEnvelope, PartnerError>;
}

/// Shareable partner broker.
#[derive(Clone)]
pub struct PartnerBroker {
    inner: Arc<BrokerInner>,
}

struct BrokerInner {
    caller: Arc<dyn PartnerCaller>,
    limiter: Limiter,
    panels: Mutex<HashMap<String, Arc<PanelCell>>>,
}

impl PartnerBroker {
    /// Builds a broker around a caller with a hard parallelism cap (minimum 1).
    #[must_use]
    pub fn new(caller: Arc<dyn PartnerCaller>, max_parallel: usize) -> Self {
        Self {
            inner: Arc::new(BrokerInner {
                caller,
                limiter: Limiter::new(max_parallel.max(1)),
                panels: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Convenience constructor for a concrete caller.
    #[must_use]
    pub fn with_caller<C>(caller: C, max_parallel: usize) -> Self
    where
        C: PartnerCaller + 'static,
    {
        Self::new(Arc::new(caller), max_parallel)
    }

    /// Configured parallelism cap.
    #[must_use]
    pub fn max_parallel(&self) -> usize {
        self.inner.limiter.max
    }

    /// Number of decision points currently in flight (including queued
    /// leaders). Useful for diagnostics/tests.
    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        lock(&self.inner.panels).len()
    }

    /// Number of callers currently waiting for a de-duplicated panel.
    #[must_use]
    pub fn waiting_count(&self) -> usize {
        lock(&self.inner.panels)
            .values()
            .map(|cell| cell.waiters())
            .sum()
    }

    /// Consults the profile list for one decision point.
    ///
    /// Concurrent calls with the same non-empty `decision_point_id` share one
    /// panel: the first call becomes the leader and later callers block on the
    /// panel's condition variable and receive the same panel. Calls beyond
    /// `max_parallel` queue (they are never rejected).
    ///
    /// Profiles are tried in order until quorum is met or the list is
    /// exhausted. Any non-`Ok` attempt increments the fallback attempt counter
    /// and marks subsequent transports as `Fallback`.
    pub fn consult(
        &self,
        request: ConsultRequest,
        profiles: &[PartnerProfile],
        projection: &Projection,
        quorum: Quorum,
    ) -> ConsultPanel {
        let key = if request.decision_point_id.is_empty() {
            format!("__anonymous:{}", request.consult_id)
        } else {
            request.decision_point_id.clone()
        };

        let (cell, leader) = {
            let mut panels = lock(&self.inner.panels);
            if let Some(existing) = panels.get(&key) {
                (Arc::clone(existing), false)
            } else {
                let cell = Arc::new(PanelCell::new());
                panels.insert(key.clone(), Arc::clone(&cell));
                (cell, true)
            }
        };

        if !leader {
            return cell.wait();
        }

        let outcome = catch_unwind(AssertUnwindSafe(|| {
            self.run_consult(&request, profiles, projection, quorum)
        }));
        let panel = match outcome {
            Ok(panel) => panel,
            Err(_) => panic_panel(&request, profiles, quorum),
        };

        cell.complete(panel.clone());
        lock(&self.inner.panels).remove(&key);
        panel
    }

    fn run_consult(
        &self,
        request: &ConsultRequest,
        profiles: &[PartnerProfile],
        projection: &Projection,
        quorum: Quorum,
    ) -> ConsultPanel {
        let _permit = self.inner.limiter.acquire();

        let enabled: Vec<&PartnerProfile> =
            profiles.iter().filter(|profile| profile.enabled).collect();
        let required = quorum.required_for(enabled.len());
        let request_budget_exhausted =
            request.budget.max_tokens == 0 || request.budget.max_usd <= 0.0;

        let mut envelopes = Vec::new();
        let mut spent_tokens = 0_u64;
        let mut spent_usd = 0.0_f64;
        let mut attempt = 0_u32;
        let mut had_failure = false;
        let mut valid_count = 0_usize;

        for profile in enabled {
            let transport = if had_failure {
                TransportKind::Fallback
            } else {
                TransportKind::Primary
            };

            let envelope = if request_budget_exhausted
                || !budget_allows(profile, request, spent_tokens, spent_usd)
            {
                ConsultEnvelope::synthetic(
                    request.clone(),
                    profile,
                    ConsultStatus::BudgetExhausted,
                    vec!["partner budget exhausted before consult".to_owned()],
                )
            } else {
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    self.inner.caller.consult(profile, request, projection)
                }));
                match outcome {
                    Ok(Ok(envelope)) => envelope,
                    Ok(Err(error)) => envelope_from_error(request, profile, error),
                    Err(_) => ConsultEnvelope::synthetic(
                        request.clone(),
                        profile,
                        ConsultStatus::Unavailable,
                        vec!["partner caller panicked".to_owned()],
                    ),
                }
            };

            let envelope = normalize_envelope(envelope, request, profile, attempt, transport);
            let status = envelope.status;
            let is_valid = status == ConsultStatus::Ok && envelope.result.is_some();

            spent_tokens = spent_tokens.saturating_add(envelope.usage.budget_tokens());
            let cost = envelope.usage.cost_usd();
            if cost.is_finite() && cost >= 0.0 {
                spent_usd += cost;
            } else {
                // Fail closed: a malformed cost makes every later check fail.
                spent_usd = f64::INFINITY;
            }

            envelopes.push(envelope);
            if is_valid {
                valid_count += 1;
            } else {
                had_failure = true;
                attempt = attempt.saturating_add(1);
            }

            if status == ConsultStatus::Cancelled {
                break;
            }
            if required > 0 && valid_count >= required {
                break;
            }
        }

        evaluate_quorum(quorum, &envelopes)
    }
}

fn budget_allows(
    profile: &PartnerProfile,
    request: &ConsultRequest,
    spent_tokens: u64,
    spent_usd: f64,
) -> bool {
    if profile.max_tokens == 0 || profile.max_usd <= 0.0 {
        return false;
    }
    let remaining_tokens = request.budget.max_tokens.saturating_sub(spent_tokens);
    let remaining_usd = request.budget.max_usd - spent_usd;
    profile.max_tokens <= remaining_tokens && profile.max_usd <= remaining_usd + 1e-9
}

fn normalize_envelope(
    mut envelope: ConsultEnvelope,
    request: &ConsultRequest,
    profile: &PartnerProfile,
    attempt: u32,
    transport: TransportKind,
) -> ConsultEnvelope {
    envelope.request = request.clone();
    envelope.partner_id = profile.id.clone();
    envelope.profile_id = profile.id.clone();
    envelope.profile_digest = request.scope.profile_digest.clone();
    envelope.snapshot_digest = request.snapshot.digest.clone();
    envelope.attempt = attempt;
    envelope.transport = transport;

    if envelope.status == ConsultStatus::Ok {
        let validation_error = match envelope.result.as_ref() {
            Some(result) => validate_parsed_result(result, &request.snapshot.digest)
                .err()
                .map(|error| error.to_string()),
            None => Some("status `ok` without a result".to_owned()),
        };
        if let Some(error) = validation_error {
            envelope.status = ConsultStatus::InvalidOutput;
            envelope.result = None;
            envelope.validation_errors.push(error);
        }
    } else if envelope.result.is_some() {
        envelope.result = None;
        envelope.validation_errors.push(format!(
            "status `{}` must not carry a result",
            envelope.status
        ));
    }

    envelope
}

fn envelope_from_error(
    request: &ConsultRequest,
    profile: &PartnerProfile,
    error: PartnerError,
) -> ConsultEnvelope {
    let status = match &error {
        PartnerError::Timeout(_) => ConsultStatus::Timeout,
        PartnerError::BudgetExhausted(_) => ConsultStatus::BudgetExhausted,
        PartnerError::InvalidOutput(_) => ConsultStatus::InvalidOutput,
        PartnerError::Cancelled(_) => ConsultStatus::Cancelled,
        PartnerError::InvalidRequest(_)
        | PartnerError::Unavailable(_)
        | PartnerError::Internal(_) => ConsultStatus::Unavailable,
    };
    ConsultEnvelope::synthetic(request.clone(), profile, status, vec![error.to_string()])
}

fn panic_panel(
    request: &ConsultRequest,
    profiles: &[PartnerProfile],
    quorum: Quorum,
) -> ConsultPanel {
    let mut envelopes = Vec::new();
    for (index, profile) in profiles
        .iter()
        .filter(|profile| profile.enabled)
        .enumerate()
    {
        let transport = if index == 0 {
            TransportKind::Primary
        } else {
            TransportKind::Fallback
        };
        envelopes.push(
            ConsultEnvelope::synthetic(
                request.clone(),
                profile,
                ConsultStatus::Unavailable,
                vec!["partner caller panicked".to_owned()],
            )
            .with_attempt(index as u32)
            .with_transport(transport),
        );
    }
    evaluate_quorum(quorum, &envelopes)
}

struct PanelCell {
    state: Mutex<Option<ConsultPanel>>,
    ready: Condvar,
    waiters: AtomicUsize,
}

impl PanelCell {
    fn new() -> Self {
        Self {
            state: Mutex::new(None),
            ready: Condvar::new(),
            waiters: AtomicUsize::new(0),
        }
    }

    fn wait(&self) -> ConsultPanel {
        self.waiters.fetch_add(1, Ordering::SeqCst);
        let panel = {
            let mut state = lock(&self.state);
            loop {
                if let Some(panel) = state.as_ref() {
                    break panel.clone();
                }
                state = self
                    .ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        self.waiters.fetch_sub(1, Ordering::SeqCst);
        panel
    }

    fn waiters(&self) -> usize {
        self.waiters.load(Ordering::SeqCst)
    }

    fn complete(&self, panel: ConsultPanel) {
        *lock(&self.state) = Some(panel);
        self.ready.notify_all();
    }
}

struct Limiter {
    max: usize,
    state: Mutex<LimiterState>,
    available: Condvar,
}

struct LimiterState {
    active: usize,
    next_ticket: u64,
    serving: u64,
}

impl Limiter {
    fn new(max: usize) -> Self {
        Self {
            max,
            state: Mutex::new(LimiterState {
                active: 0,
                next_ticket: 0,
                serving: 0,
            }),
            available: Condvar::new(),
        }
    }

    fn acquire(&self) -> Permit<'_> {
        let mut state = lock(&self.state);
        let ticket = state.next_ticket;
        state.next_ticket = state.next_ticket.saturating_add(1);
        while state.serving != ticket || state.active >= self.max {
            state = self
                .available
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.serving = state.serving.saturating_add(1);
        state.active = state.active.saturating_add(1);
        drop(state);
        Permit { limiter: self }
    }
}

struct Permit<'a> {
    limiter: &'a Limiter,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.limiter.state);
        state.active = state.active.saturating_sub(1);
        drop(state);
        self.limiter.available.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

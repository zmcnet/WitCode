//! 五模式事件总线。

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use super::registry::{DispatchMode, EventRegistry};
use super::{BusError, Event, Result};

/// 订阅 id；单调递增，从 1 开始。
pub type SubscriptionId = u64;

/// Emit/Parallel 观察者处理器：不可修改事件。
pub type ObserverHandler = Arc<dyn for<'a> Fn(&'a Event) -> Result<()> + Send + Sync>;

/// Waterfall/Serial/Bail 中间件处理器：可修改事件，并通过 `Next` 决定是否继续。
pub type MiddlewareHandler = Arc<dyn for<'a> Fn(&'a mut Event, Next) -> Result<()> + Send + Sync>;

/// 事件处理器。
///
/// 观察者与中间件的签名不同，因此通过该枚举显式区分；`on` 会校验
/// handler 类型与派发模式是否匹配。
#[derive(Clone)]
pub enum Handler {
    /// `Fn(&Event) -> Result<()>`，用于 `Emit` 与 `Parallel`。
    Observer(ObserverHandler),
    /// `Fn(&mut Event, Next) -> Result<()>`，用于 `Waterfall`、`Serial`、`Bail`。
    Middleware(MiddlewareHandler),
}

impl Handler {
    /// 构造观察者处理器。
    pub fn observer<F>(handler: F) -> Self
    where
        F: for<'a> Fn(&'a Event) -> Result<()> + Send + Sync + 'static,
    {
        Self::Observer(Arc::new(handler))
    }

    /// 构造中间件处理器。
    pub fn middleware<F>(handler: F) -> Self
    where
        F: for<'a> Fn(&'a mut Event, Next) -> Result<()> + Send + Sync + 'static,
    {
        Self::Middleware(Arc::new(handler))
    }
}

/// 中间件链的续行令牌。
///
/// 每次调用 `run` 消费 `Next`，因此同一个 handler 只能续行一次。
pub struct Next {
    chain: Arc<DispatchChain>,
    index: usize,
    called: Arc<AtomicBool>,
}

impl Next {
    /// 执行余下处理器。
    pub fn run(self, event: &mut Event) -> Result<()> {
        self.called.store(true, Ordering::Relaxed);
        run_chain(self.chain, self.index, event)
    }
}

#[derive(Clone)]
struct Subscriber {
    id: SubscriptionId,
    kind: String,
    mode: DispatchMode,
    handler: Handler,
}

struct DispatchChain {
    subscribers: Vec<Subscriber>,
}

/// 事件总线：持有注册表与订阅列表。
///
/// 派发时先按注册表校验事件，再对 handler 快照逐个/并发调用；快照意味着
/// handler 内部可以安全地 `on`/`unsubscribe`，不会与派发锁互相阻塞。
pub struct EventBus {
    registry: EventRegistry,
    next_subscription_id: AtomicU64,
    subscriptions: RwLock<Vec<Subscriber>>,
    active_kinds: Mutex<HashSet<String>>,
}

impl EventBus {
    /// 使用给定注册表构造总线。
    pub fn new(registry: EventRegistry) -> Self {
        Self {
            registry,
            next_subscription_id: AtomicU64::new(1),
            subscriptions: RwLock::new(Vec::new()),
            active_kinds: Mutex::new(HashSet::new()),
        }
    }

    /// 使用 P2 v1 注册表构造总线。
    pub fn v1() -> Self {
        Self::new(EventRegistry::v1())
    }

    /// 只读访问注册表。
    pub fn registry(&self) -> &EventRegistry {
        &self.registry
    }

    /// 订阅一个 kind。
    ///
    /// 要求 kind 已注册、`mode` 与注册表一致、handler 类型与 `mode` 匹配。
    pub fn on(&self, kind: &str, mode: DispatchMode, handler: Handler) -> Result<SubscriptionId> {
        let spec = self
            .registry
            .spec(kind)
            .ok_or_else(|| BusError::UnknownKind(kind.to_owned()))?;
        if spec.mode != mode {
            return Err(BusError::ModeMismatch {
                kind: kind.to_owned(),
                expected: spec.mode,
                actual: mode,
            });
        }

        let expects_observer = matches!(mode, DispatchMode::Emit | DispatchMode::Parallel);
        let is_observer = matches!(&handler, Handler::Observer(_));
        if expects_observer != is_observer {
            return Err(BusError::HandlerMismatch { mode });
        }

        let id = self.next_subscription_id.fetch_add(1, Ordering::Relaxed);
        self.subscriptions_mut().push(Subscriber {
            id,
            kind: kind.to_owned(),
            mode,
            handler,
        });
        Ok(id)
    }

    /// 取消订阅；幂等（不存在时返回 `false`）。
    pub fn unsubscribe(&self, id: SubscriptionId) -> bool {
        let mut subscriptions = self.subscriptions_mut();
        let before = subscriptions.len();
        subscriptions.retain(|subscriber| subscriber.id != id);
        subscriptions.len() != before
    }

    /// 当前订阅总数。
    pub fn subscriber_count(&self) -> usize {
        self.subscriptions().len()
    }

    /// 派发事件。
    ///
    /// 先做重入检测（同一 kind 在任意线程上同时派发都视为重入，包括
    /// `Parallel` handler 起新线程的绕过路径），再按注册表校验
    /// （版本/kind/domain/payload），最后按该 kind 登记的派发模式执行订阅者。
    pub fn dispatch(&self, event: &mut Event) -> Result<()> {
        let _guard = self.enter_dispatch(&event.kind)?;
        event.validate(self.registry())?;

        let mode = self
            .registry
            .spec(&event.kind)
            .ok_or_else(|| BusError::UnknownKind(event.kind.clone()))?
            .mode;
        let subscribers = self.snapshot(&event.kind);
        if subscribers.is_empty() {
            return Ok(());
        }

        match mode {
            DispatchMode::Emit => run_observers(&subscribers, event),
            DispatchMode::Parallel => run_parallel(&subscribers, event),
            DispatchMode::Waterfall | DispatchMode::Serial | DispatchMode::Bail => {
                run_chain(Arc::new(DispatchChain { subscribers }), 0, event)
            }
        }
    }

    fn snapshot(&self, kind: &str) -> Vec<Subscriber> {
        self.subscriptions()
            .iter()
            .filter(|subscriber| subscriber.kind == kind)
            .cloned()
            .collect()
    }

    fn enter_dispatch(&self, kind: &str) -> Result<DispatchGuard<'_>> {
        let mut active = self
            .active_kinds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !active.insert(kind.to_owned()) {
            return Err(BusError::ReentrantDispatch);
        }
        drop(active);
        Ok(DispatchGuard {
            bus: self,
            kind: kind.to_owned(),
        })
    }

    fn subscriptions(&self) -> std::sync::RwLockReadGuard<'_, Vec<Subscriber>> {
        self.subscriptions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn subscriptions_mut(&self) -> std::sync::RwLockWriteGuard<'_, Vec<Subscriber>> {
        self.subscriptions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn run_observers(subscribers: &[Subscriber], event: &Event) -> Result<()> {
    let mut first_error = None;
    for subscriber in subscribers {
        let result = match &subscriber.handler {
            Handler::Observer(handler) => handler(event),
            Handler::Middleware(_) => Err(BusError::HandlerMismatch {
                mode: subscriber.mode,
            }),
        };
        if let Err(error) = result {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn run_parallel(subscribers: &[Subscriber], event: &Event) -> Result<()> {
    let results: Vec<Result<()>> = std::thread::scope(|scope| {
        let handles: Vec<_> = subscribers
            .iter()
            .map(|subscriber| {
                scope.spawn(move || match &subscriber.handler {
                    Handler::Observer(handler) => handler(event),
                    Handler::Middleware(_) => Err(BusError::HandlerMismatch {
                        mode: DispatchMode::Parallel,
                    }),
                })
            })
            .collect();

        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err(BusError::handler("parallel event handler panicked")))
            })
            .collect()
    });

    for result in results {
        result?;
    }
    Ok(())
}

fn run_chain(chain: Arc<DispatchChain>, start: usize, event: &mut Event) -> Result<()> {
    let Some(subscriber) = chain.subscribers.get(start) else {
        return Ok(());
    };

    let called = Arc::new(AtomicBool::new(false));
    let next = Next {
        chain: Arc::clone(&chain),
        index: start + 1,
        called: Arc::clone(&called),
    };

    let result = match &subscriber.handler {
        Handler::Middleware(handler) => handler(event, next),
        Handler::Observer(_) => Err(BusError::HandlerMismatch {
            mode: subscriber.mode,
        }),
    };

    match subscriber.mode {
        DispatchMode::Waterfall => match result {
            Ok(()) if !called.load(Ordering::Relaxed) => Err(BusError::WaterfallSkipped {
                kind: subscriber.kind.clone(),
            }),
            other => other,
        },
        DispatchMode::Serial | DispatchMode::Bail => result,
        DispatchMode::Emit | DispatchMode::Parallel => Err(BusError::HandlerMismatch {
            mode: subscriber.mode,
        }),
    }
}

struct DispatchGuard<'a> {
    bus: &'a EventBus,
    kind: String,
}

impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        self.bus
            .active_kinds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.kind);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;
    use std::time::Duration;

    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::events::{EventDomain, EventRegistry};

    fn test_bus(mode: DispatchMode) -> (Arc<EventBus>, String) {
        let kind = "test/event".to_owned();
        let registry = EventRegistry::empty().with_kind(kind.clone(), EventDomain::Agent, mode);
        (Arc::new(EventBus::new(registry)), kind)
    }

    fn test_event(kind: &str) -> Event {
        Event::new_agent("session-1", "agent-1", kind, json!({})).expect("valid test event")
    }

    #[test]
    fn emit_invokes_every_handler_in_registration_order() {
        let (bus, kind) = test_bus(DispatchMode::Emit);
        let calls = Arc::new(Mutex::new(Vec::new()));
        for label in ["first", "second", "third"] {
            let calls = Arc::clone(&calls);
            bus.on(
                &kind,
                DispatchMode::Emit,
                Handler::observer(move |_| {
                    calls.lock().expect("lock").push(label);
                    Ok(())
                }),
            )
            .expect("subscribe");
        }

        bus.dispatch(&mut test_event(&kind)).expect("dispatch");
        assert_eq!(
            calls.lock().expect("lock").clone(),
            vec!["first", "second", "third"]
        );
    }

    #[test]
    fn emit_runs_all_handlers_and_returns_first_error() {
        let (bus, kind) = test_bus(DispatchMode::Emit);
        let calls = Arc::new(Mutex::new(Vec::new()));

        bus.on(
            &kind,
            DispatchMode::Emit,
            Handler::observer(|_| Err(BusError::handler("first error"))),
        )
        .expect("subscribe");
        let calls_for_second = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Emit,
            Handler::observer(move |_| {
                calls_for_second.lock().expect("lock").push("second");
                Ok(())
            }),
        )
        .expect("subscribe");
        bus.on(
            &kind,
            DispatchMode::Emit,
            Handler::observer(|_| Err(BusError::handler("third error"))),
        )
        .expect("subscribe");

        let error = bus
            .dispatch(&mut test_event(&kind))
            .expect_err("first error returned");
        assert_eq!(error, BusError::Handler("first error".to_owned()));
        assert_eq!(calls.lock().expect("lock").clone(), vec!["second"]);
    }

    #[test]
    fn waterfall_runs_in_order_and_allows_mutation() {
        let (bus, kind) = test_bus(DispatchMode::Waterfall);
        let calls = Arc::new(Mutex::new(Vec::new()));

        let calls_one = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Waterfall,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_one.lock().expect("lock").push("one");
                event.payload["order"] = json!(["one"]);
                next.run(event)
            }),
        )
        .expect("subscribe");

        let calls_two = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Waterfall,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_two.lock().expect("lock").push("two");
                assert_eq!(event.payload["order"], json!(["one"]));
                event.payload["order"] = json!(["one", "two"]);
                next.run(event)
            }),
        )
        .expect("subscribe");

        let calls_three = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Waterfall,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_three.lock().expect("lock").push("three");
                next.run(event)
            }),
        )
        .expect("subscribe");

        let mut event = test_event(&kind);
        bus.dispatch(&mut event).expect("dispatch");
        assert_eq!(
            calls.lock().expect("lock").clone(),
            vec!["one", "two", "three"]
        );
        assert_eq!(event.payload["order"], json!(["one", "two"]));
    }

    #[test]
    fn waterfall_requires_next() {
        let (bus, kind) = test_bus(DispatchMode::Waterfall);
        bus.on(
            &kind,
            DispatchMode::Waterfall,
            Handler::middleware(|_: &mut Event, _next: Next| Ok(())),
        )
        .expect("subscribe");

        let error = bus
            .dispatch(&mut test_event(&kind))
            .expect_err("skipped waterfall errors");
        assert_eq!(error, BusError::WaterfallSkipped { kind: kind.clone() });
    }

    #[test]
    fn waterfall_propagates_error_without_wrapping_it_as_skipped() {
        let (bus, kind) = test_bus(DispatchMode::Waterfall);
        bus.on(
            &kind,
            DispatchMode::Waterfall,
            Handler::middleware(|_: &mut Event, _next: Next| Err(BusError::handler("veto"))),
        )
        .expect("subscribe");

        let error = bus
            .dispatch(&mut test_event(&kind))
            .expect_err("handler error");
        assert_eq!(error, BusError::Handler("veto".to_owned()));
    }

    #[test]
    fn parallel_runs_handlers_concurrently() {
        let (bus, kind) = test_bus(DispatchMode::Parallel);
        let barrier = Arc::new(Barrier::new(2));
        for _ in 0..2 {
            let barrier = Arc::clone(&barrier);
            bus.on(
                &kind,
                DispatchMode::Parallel,
                Handler::observer(move |_| {
                    barrier.wait();
                    Ok(())
                }),
            )
            .expect("subscribe");
        }

        let (sender, receiver) = mpsc::channel();
        let mut event = test_event(&kind);
        let bus_for_thread = Arc::clone(&bus);
        let worker = thread::spawn(move || {
            sender
                .send(bus_for_thread.dispatch(&mut event))
                .expect("send result");
        });

        let result = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("parallel handlers must overlap (barrier would deadlock if serial)");
        worker.join().expect("worker");
        result.expect("dispatch");
    }

    #[test]
    fn parallel_reports_first_error_in_registration_order() {
        let (bus, kind) = test_bus(DispatchMode::Parallel);
        let barrier = Arc::new(Barrier::new(2));

        let barrier_first = Arc::clone(&barrier);
        bus.on(
            &kind,
            DispatchMode::Parallel,
            Handler::observer(move |_| {
                barrier_first.wait();
                thread::sleep(Duration::from_millis(20));
                Err(BusError::handler("first registered"))
            }),
        )
        .expect("subscribe");

        let barrier_second = Arc::clone(&barrier);
        bus.on(
            &kind,
            DispatchMode::Parallel,
            Handler::observer(move |_| {
                barrier_second.wait();
                Err(BusError::handler("second registered"))
            }),
        )
        .expect("subscribe");

        let error = bus
            .dispatch(&mut test_event(&kind))
            .expect_err("errors reported");
        assert_eq!(error, BusError::Handler("first registered".to_owned()));
    }

    #[test]
    fn serial_stops_when_next_is_not_called() {
        let (bus, kind) = test_bus(DispatchMode::Serial);
        let calls = Arc::new(Mutex::new(Vec::new()));

        let calls_one = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Serial,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_one.lock().expect("lock").push("one");
                next.run(event)
            }),
        )
        .expect("subscribe");

        let calls_two = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Serial,
            Handler::middleware(move |_: &mut Event, _next: Next| {
                calls_two.lock().expect("lock").push("two");
                Ok(())
            }),
        )
        .expect("subscribe");

        let calls_three = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Serial,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_three.lock().expect("lock").push("three");
                next.run(event)
            }),
        )
        .expect("subscribe");

        bus.dispatch(&mut test_event(&kind)).expect("dispatch");
        assert_eq!(calls.lock().expect("lock").clone(), vec!["one", "two"]);
    }

    #[test]
    fn serial_runs_in_order_when_every_handler_calls_next() {
        let (bus, kind) = test_bus(DispatchMode::Serial);
        let calls = Arc::new(Mutex::new(Vec::new()));
        for label in ["one", "two", "three"] {
            let calls = Arc::clone(&calls);
            bus.on(
                &kind,
                DispatchMode::Serial,
                Handler::middleware(move |event: &mut Event, next: Next| {
                    calls.lock().expect("lock").push(label);
                    next.run(event)
                }),
            )
            .expect("subscribe");
        }

        bus.dispatch(&mut test_event(&kind)).expect("dispatch");
        assert_eq!(
            calls.lock().expect("lock").clone(),
            vec!["one", "two", "three"]
        );
    }

    #[test]
    fn bail_stops_on_first_error() {
        let (bus, kind) = test_bus(DispatchMode::Bail);
        let calls = Arc::new(Mutex::new(Vec::new()));

        let calls_one = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Bail,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_one.lock().expect("lock").push("one");
                next.run(event)
            }),
        )
        .expect("subscribe");

        let calls_two = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Bail,
            Handler::middleware(move |_: &mut Event, _next: Next| {
                calls_two.lock().expect("lock").push("two");
                Err(BusError::handler("denied"))
            }),
        )
        .expect("subscribe");

        let calls_three = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Bail,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_three.lock().expect("lock").push("three");
                next.run(event)
            }),
        )
        .expect("subscribe");

        let error = bus
            .dispatch(&mut test_event(&kind))
            .expect_err("bail error");
        assert_eq!(error, BusError::Handler("denied".to_owned()));
        assert_eq!(calls.lock().expect("lock").clone(), vec!["one", "two"]);
    }

    #[test]
    fn bail_without_next_is_successful_termination() {
        let (bus, kind) = test_bus(DispatchMode::Bail);
        let calls = Arc::new(Mutex::new(Vec::new()));

        let calls_one = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Bail,
            Handler::middleware(move |_: &mut Event, _next: Next| {
                calls_one.lock().expect("lock").push("one");
                Ok(())
            }),
        )
        .expect("subscribe");

        let calls_two = Arc::clone(&calls);
        bus.on(
            &kind,
            DispatchMode::Bail,
            Handler::middleware(move |event: &mut Event, next: Next| {
                calls_two.lock().expect("lock").push("two");
                next.run(event)
            }),
        )
        .expect("subscribe");

        bus.dispatch(&mut test_event(&kind)).expect("dispatch");
        assert_eq!(calls.lock().expect("lock").clone(), vec!["one"]);
    }

    #[test]
    fn unknown_kind_is_rejected_on_dispatch_and_subscribe() {
        let bus = EventBus::v1();

        let mut event =
            Event::new_session("s", "not/registered", json!({})).expect("valid envelope");
        assert_eq!(
            bus.dispatch(&mut event).expect_err("unknown kind"),
            BusError::UnknownKind("not/registered".to_owned())
        );

        let error = bus
            .on(
                "not/registered",
                DispatchMode::Emit,
                Handler::observer(|_| Ok(())),
            )
            .expect_err("unknown kind on subscribe");
        assert_eq!(error, BusError::UnknownKind("not/registered".to_owned()));
    }

    #[test]
    fn mode_mismatch_is_rejected() {
        let bus = EventBus::v1();
        let error = bus
            .on(
                "session/created",
                DispatchMode::Waterfall,
                Handler::middleware(|_: &mut Event, _next: Next| Ok(())),
            )
            .expect_err("mode mismatch");
        assert_eq!(
            error,
            BusError::ModeMismatch {
                kind: "session/created".to_owned(),
                expected: DispatchMode::Emit,
                actual: DispatchMode::Waterfall,
            }
        );
    }

    #[test]
    fn handler_type_must_match_dispatch_mode() {
        let bus = EventBus::v1();
        let error = bus
            .on(
                "session/created",
                DispatchMode::Emit,
                Handler::middleware(|_: &mut Event, _next: Next| Ok(())),
            )
            .expect_err("middleware handler cannot observe");
        assert_eq!(
            error,
            BusError::HandlerMismatch {
                mode: DispatchMode::Emit
            }
        );
    }

    #[test]
    fn domain_mismatch_is_rejected() {
        let bus = EventBus::v1();
        let mut event = Event::new_session("s", "agent/heartbeat", json!({})).expect("valid");
        assert_eq!(
            bus.dispatch(&mut event).expect_err("domain mismatch"),
            BusError::DomainMismatch {
                kind: "agent/heartbeat".to_owned(),
                expected: EventDomain::Agent,
                actual: EventDomain::Session,
            }
        );
    }

    #[test]
    fn unsubscribe_is_idempotent() {
        let (bus, kind) = test_bus(DispatchMode::Emit);
        let calls = Arc::new(AtomicU64::new(0));

        let calls_for_handler = Arc::clone(&calls);
        let id = bus
            .on(
                &kind,
                DispatchMode::Emit,
                Handler::observer(move |_| {
                    calls_for_handler.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }),
            )
            .expect("subscribe");

        bus.dispatch(&mut test_event(&kind)).expect("dispatch");
        assert!(bus.unsubscribe(id));
        bus.dispatch(&mut test_event(&kind)).expect("dispatch");
        assert!(!bus.unsubscribe(id));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn reentrant_dispatch_is_rejected() {
        let (bus, kind) = test_bus(DispatchMode::Emit);
        let inner_called = Arc::new(AtomicBool::new(false));

        let bus_for_handler = Arc::clone(&bus);
        let kind_for_handler = kind.clone();
        let inner_called_for_handler = Arc::clone(&inner_called);
        bus.on(
            &kind,
            DispatchMode::Emit,
            Handler::observer(move |_| {
                inner_called_for_handler.store(true, Ordering::Relaxed);
                let mut nested = test_event(&kind_for_handler);
                bus_for_handler.dispatch(&mut nested)
            }),
        )
        .expect("subscribe");

        let error = bus
            .dispatch(&mut test_event(&kind))
            .expect_err("reentrant dispatch");
        assert_eq!(error, BusError::ReentrantDispatch);
        assert!(inner_called.load(Ordering::Relaxed));
    }

    #[test]
    fn reentrant_dispatch_from_a_spawned_parallel_thread_is_rejected() {
        let (bus, kind) = test_bus(DispatchMode::Parallel);
        let (result_tx, result_rx) = mpsc::channel();

        let bus_for_handler = Arc::clone(&bus);
        let kind_for_handler = kind.clone();
        bus.on(
            &kind,
            DispatchMode::Parallel,
            Handler::observer(move |_| {
                let (inner_tx, inner_rx) = mpsc::channel();
                let bus = Arc::clone(&bus_for_handler);
                let inner_kind = kind_for_handler.clone();
                thread::spawn(move || {
                    let mut nested = test_event(&inner_kind);
                    let _ = inner_tx.send(bus.dispatch(&mut nested));
                });
                let inner = inner_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("inner dispatch result");
                result_tx.send(inner).expect("send inner result");
                Ok(())
            }),
        )
        .expect("subscribe");

        bus.dispatch(&mut test_event(&kind))
            .expect("outer dispatch");
        assert_eq!(
            result_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("reentrancy must be reported")
                .expect_err("same-kind dispatch from a parallel thread is reentrant"),
            BusError::ReentrantDispatch
        );
    }
}

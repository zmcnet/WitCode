//! Transport abstraction for the executable plugin host (P17-A).
//!
//! The host never creates a process. It sends and receives newline-delimited
//! JSON through a [`PluginTransport`] built by the caller. The P17-B Tauri
//! layer constructs the real transport through the sandbox execution world;
//! [`MemoryDuplexTransport`] is the deterministic in-memory test double used
//! by `p17_host` and by P17-D integration tests.
//!
//! A transport must honour the timeout it is given: return
//! [`HostError::Timeout`] when no message arrives in time. Closing/erroring the
//! transport is what makes the host enter [`super::HostState::Crashed`].

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::error::HostError;

/// One bidirectional plugin transport.
pub trait PluginTransport: Send {
    /// Sends one framing line to the plugin.
    ///
    /// The line already ends with `\n`; implementations write it verbatim.
    fn send(&mut self, line: &str, timeout: Duration) -> Result<(), HostError>;

    /// Receives one framing line from the plugin, waiting up to `timeout`.
    ///
    /// Returning [`HostError::Timeout`] is not a crash. Returning
    /// [`HostError::TransportClosed`] or [`HostError::Transport`] is.
    fn recv(&mut self, timeout: Duration) -> Result<String, HostError>;

    /// Terminates the underlying transport (close pipes / kill the child).
    ///
    /// Idempotent; called by the host when shutdown times out or after a crash.
    fn terminate(&mut self) -> Result<(), HostError>;
}

/// One reply produced by a [`MemoryDuplexTransport`] handler.
pub type MemoryReply = Result<Value, HostError>;

type MemoryHandler = Box<dyn Fn(&Value) -> Vec<MemoryReply> + Send>;

#[derive(Debug, Default)]
struct MemoryShared {
    incoming: VecDeque<Result<String, HostError>>,
    sent: Vec<Value>,
    terminated: bool,
}

#[derive(Debug, Default)]
struct MemoryState {
    shared: Mutex<MemoryShared>,
    available: Condvar,
}

/// Shared handle for injecting messages/errors and inspecting sent requests.
///
/// The handle keeps working after the transport is moved into
/// [`super::PluginHost`], which is what makes asynchronous `event`
/// notifications testable from another thread.
#[derive(Debug, Clone)]
pub struct MemoryTransportHandle {
    state: Arc<MemoryState>,
}

impl MemoryTransportHandle {
    /// Queues one raw framing line.
    pub fn push_line(&self, line: impl Into<String>) {
        let mut shared = self.lock();
        shared.incoming.push_back(Ok(line.into()));
        drop(shared);
        self.state.available.notify_all();
    }

    /// Queues one JSON message.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidProtocol`] when the value cannot be serialized.
    pub fn push_json(&self, value: &Value) -> Result<(), HostError> {
        let line = serde_json::to_string(value).map_err(|error| {
            HostError::invalid_protocol(format!("cannot encode in-memory reply: {error}"))
        })?;
        self.push_line(line);
        Ok(())
    }

    /// Queues a transport error, simulating a crash or a transport failure.
    pub fn push_error(&self, error: HostError) {
        let mut shared = self.lock();
        shared.incoming.push_back(Err(error));
        drop(shared);
        self.state.available.notify_all();
    }

    /// Requests the host sent, in order.
    #[must_use]
    pub fn sent(&self) -> Vec<Value> {
        self.lock().sent.clone()
    }

    /// Most recent request sent by the host.
    #[must_use]
    pub fn last_request(&self) -> Option<Value> {
        self.lock().sent.last().cloned()
    }

    /// Whether [`PluginTransport::terminate`] was called.
    #[must_use]
    pub fn is_terminated(&self) -> bool {
        self.lock().terminated
    }

    /// Marks the shared transport terminated and wakes a blocked receiver.
    ///
    /// This mirrors [`PluginTransport::terminate`] from the test side without
    /// owning the transport half.
    pub fn terminate(&self) {
        let mut shared = self.lock();
        shared.terminated = true;
        drop(shared);
        self.state.available.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, MemoryShared> {
        self.state
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Deterministic in-memory duplex transport for tests and P17-D.
///
/// The handler runs on every host request and returns the plugin messages that
/// should become available to the host. Returning an empty vector leaves the
/// host waiting until its deadline; returning `Err(HostError::TransportClosed)`
/// simulates a crash. The error is delivered to [`PluginTransport::recv`], so
/// the current request fails and the host transitions to `Crashed`.
///
/// `recv` waits on a condition variable for injected messages, so a test can
/// push an `event` from another thread and observe it arrive within the
/// deadline.
pub struct MemoryDuplexTransport {
    state: Arc<MemoryState>,
    handler: MemoryHandler,
}

impl MemoryDuplexTransport {
    /// Builds a transport and a shared handle.
    pub fn new<F>(handler: F) -> (Self, MemoryTransportHandle)
    where
        F: Fn(&Value) -> Vec<MemoryReply> + Send + 'static,
    {
        let state = Arc::new(MemoryState::default());
        (
            Self {
                state: Arc::clone(&state),
                handler: Box::new(handler),
            },
            MemoryTransportHandle { state },
        )
    }

    /// Builds a transport that never answers (timeout tests).
    pub fn silent() -> (Self, MemoryTransportHandle) {
        Self::new(|_| Vec::new())
    }

    fn lock(&self) -> MutexGuard<'_, MemoryShared> {
        self.state
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Debug for MemoryDuplexTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MemoryDuplexTransport")
            .finish_non_exhaustive()
    }
}

impl PluginTransport for MemoryDuplexTransport {
    fn send(&mut self, line: &str, _timeout: Duration) -> Result<(), HostError> {
        let value: Value = serde_json::from_str(line.trim()).map_err(|error| {
            HostError::invalid_protocol(format!("host wrote invalid JSON: {error}"))
        })?;
        {
            let mut shared = self.lock();
            if shared.terminated {
                return Err(HostError::TransportClosed);
            }
            shared.sent.push(value.clone());
        }

        let replies = (self.handler)(&value);
        {
            let mut shared = self.lock();
            for reply in replies {
                match reply {
                    Ok(value) => shared.incoming.push_back(Ok(value.to_string())),
                    Err(error) => shared.incoming.push_back(Err(error)),
                }
            }
        }
        self.state.available.notify_all();
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<String, HostError> {
        let deadline = Instant::now().checked_add(timeout);
        let mut shared = self.lock();
        loop {
            if shared.terminated {
                return Err(HostError::TransportClosed);
            }
            if let Some(reply) = shared.incoming.pop_front() {
                return reply;
            }
            let wait_for = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(HostError::timeout("receive", timeout));
                    }
                    deadline - now
                }
                None => timeout,
            };
            let (next, waited) = self
                .state
                .available
                .wait_timeout(shared, wait_for)
                .unwrap_or_else(PoisonError::into_inner);
            shared = next;
            if waited.timed_out() {
                if shared.terminated {
                    return Err(HostError::TransportClosed);
                }
                if shared.incoming.is_empty() {
                    return Err(HostError::timeout("receive", timeout));
                }
            }
        }
    }

    fn terminate(&mut self) -> Result<(), HostError> {
        let mut shared = self.lock();
        shared.terminated = true;
        drop(shared);
        self.state.available.notify_all();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn memory_duplex_answers_and_records_requests() {
        let (mut transport, handle) = MemoryDuplexTransport::new(|request| {
            let id = request["id"].as_u64().expect("id");
            vec![Ok(json!({"jsonrpc": "2.0", "id": id, "result": {}}))]
        });

        transport
            .send(
                "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
                Duration::from_secs(1),
            )
            .expect("send");
        let line = transport
            .recv(Duration::from_secs(1))
            .expect("queued reply");
        let value: Value = serde_json::from_str(&line).expect("json");
        assert_eq!(value["id"], json!(1));

        assert_eq!(handle.sent().len(), 1);
        assert_eq!(
            handle.last_request().expect("request")["method"],
            json!("initialize")
        );
        assert!(!handle.is_terminated());
    }

    #[test]
    fn memory_duplex_supports_async_injection_and_timeout() {
        let (mut transport, handle) = MemoryDuplexTransport::silent();
        assert!(matches!(
            transport.recv(Duration::from_millis(1)),
            Err(HostError::Timeout { .. })
        ));

        handle
            .push_json(&json!({"jsonrpc": "2.0", "method": "ready"}))
            .expect("push");
        let line = transport.recv(Duration::from_secs(1)).expect("injected");
        assert!(line.contains("ready"));
    }

    #[test]
    fn recv_waits_for_a_message_injected_from_another_thread() {
        let (mut transport, handle) = MemoryDuplexTransport::silent();
        let producer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            handle
                .push_json(&json!({"jsonrpc": "2.0", "method": "ready"}))
                .expect("push");
        });

        let line = transport
            .recv(Duration::from_secs(1))
            .expect("delayed message");
        assert!(line.contains("ready"));
        producer.join().expect("producer");
    }

    #[test]
    fn terminate_wakes_a_blocked_receiver() {
        let (mut transport, handle) = MemoryDuplexTransport::silent();
        let terminator = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            handle.terminate();
        });
        assert!(matches!(
            transport.recv(Duration::from_secs(1)),
            Err(HostError::TransportClosed)
        ));
        terminator.join().expect("terminator");
    }

    #[test]
    fn terminate_closes_send_and_recv() {
        let (mut transport, handle) = MemoryDuplexTransport::silent();
        transport.terminate().expect("terminate");
        assert!(handle.is_terminated());
        assert!(matches!(
            transport.recv(Duration::from_secs(1)),
            Err(HostError::TransportClosed)
        ));
        assert!(matches!(
            transport.send("{}", Duration::from_secs(1)),
            Err(HostError::TransportClosed)
        ));
    }

    #[test]
    fn handler_errors_are_delivered_to_recv() {
        let (mut transport, _handle) =
            MemoryDuplexTransport::new(|_| vec![Err(HostError::TransportClosed)]);
        transport
            .send(
                "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"shutdown\",\"params\":{}}",
                Duration::from_secs(1),
            )
            .expect("send");
        assert!(matches!(
            transport.recv(Duration::from_secs(1)),
            Err(HostError::TransportClosed)
        ));
    }
}

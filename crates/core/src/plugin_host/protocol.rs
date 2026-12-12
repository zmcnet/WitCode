//! Strict JSON-RPC 2.0 codec for the executable plugin protocol (P17-A).
//!
//! Contract: `data/decisions/0019-p17-plugin-isolation.md` §2.
//!
//! One JSON document per line (`\n`). Host requests are `initialize`,
//! `capability/call`, `capability/subscribe` and `shutdown`. Plugin messages
//! are either responses to those requests or the `ready`, `event` and `log`
//! notifications. Everything else is [`HostError::InvalidProtocol`]:
//! unknown methods, unknown envelope fields, unknown parameter fields,
//! plugin-initiated requests and missing/duplicate response payloads.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::error::HostError;
use super::types::PROTOCOL_VERSION;

/// JSON-RPC version string.
pub const JSONRPC_VERSION: &str = "2.0";

/// Host request method names.
pub const METHOD_INITIALIZE: &str = "initialize";
/// Host request method name for capability calls.
pub const METHOD_CAPABILITY_CALL: &str = "capability/call";
/// Host request method name for capability subscriptions.
pub const METHOD_CAPABILITY_SUBSCRIBE: &str = "capability/subscribe";
/// Host request method name for graceful shutdown.
pub const METHOD_SHUTDOWN: &str = "shutdown";

/// Plugin notification method name for readiness.
pub const NOTIFICATION_READY: &str = "ready";
/// Plugin notification method name for subscription events.
pub const NOTIFICATION_EVENT: &str = "event";
/// Plugin notification method name for logs.
pub const NOTIFICATION_LOG: &str = "log";

/// Closed set of host request methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostMethod {
    /// `initialize`.
    Initialize,
    /// `capability/call`.
    CapabilityCall,
    /// `capability/subscribe`.
    CapabilitySubscribe,
    /// `shutdown`.
    Shutdown,
}

impl HostMethod {
    /// Canonical method name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initialize => METHOD_INITIALIZE,
            Self::CapabilityCall => METHOD_CAPABILITY_CALL,
            Self::CapabilitySubscribe => METHOD_CAPABILITY_SUBSCRIBE,
            Self::Shutdown => METHOD_SHUTDOWN,
        }
    }

    /// Parses a canonical host method name.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            METHOD_INITIALIZE => Some(Self::Initialize),
            METHOD_CAPABILITY_CALL => Some(Self::CapabilityCall),
            METHOD_CAPABILITY_SUBSCRIBE => Some(Self::CapabilitySubscribe),
            METHOD_SHUTDOWN => Some(Self::Shutdown),
            _ => None,
        }
    }
}

impl fmt::Display for HostMethod {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// `initialize` parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitializeParams {
    /// Host version (`CARGO_PKG_VERSION`).
    #[serde(rename = "hostVersion")]
    pub host_version: String,
    /// Plugin id being initialized.
    #[serde(rename = "pluginId")]
    pub plugin_id: String,
    /// Granted capability names (canonical P15 names).
    pub grants: Vec<String>,
}

/// `initialize` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitializeResult {
    /// Plugin protocol version; must equal [`PROTOCOL_VERSION`].
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    /// Capability ids the plugin serves.
    pub capabilities: Vec<String>,
}

impl InitializeResult {
    /// Validates protocol version and capability ids.
    ///
    /// # Errors
    ///
    /// [`HostError::InvalidProtocol`] for a mismatched protocol version,
    /// blank capability id or duplicate capability id.
    pub fn validate(&self) -> Result<(), HostError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(HostError::invalid_protocol(format!(
                "unsupported plugin protocol version {:?}; expected {:?}",
                self.protocol_version, PROTOCOL_VERSION
            )));
        }
        let mut seen = BTreeSet::new();
        for capability in &self.capabilities {
            if capability.trim().is_empty() {
                return Err(HostError::invalid_protocol(
                    "initialize result capability ids must not be empty",
                ));
            }
            if !seen.insert(capability) {
                return Err(HostError::invalid_protocol(format!(
                    "initialize result repeats capability {capability:?}"
                )));
            }
        }
        Ok(())
    }
}

/// `capability/call` parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallParams {
    /// Host correlation id echoed by the plugin in the result.
    #[serde(rename = "requestId")]
    pub request_id: u64,
    /// Capability id (must be in the closed gateway table on the host side).
    pub capability: String,
    /// Capability payload.
    pub payload: Value,
}

/// `capability/call` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallResult {
    /// Echo of [`CallParams::request_id`].
    #[serde(rename = "requestId")]
    pub request_id: u64,
    /// Success flag.
    pub ok: bool,
    /// Result payload when `ok` is true. `Some(Value::Null)` is a valid
    /// explicit null payload; `None` is only valid for failures and is omitted
    /// on serialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    /// Failure message when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl CallResult {
    /// Converts a validated result into the host-facing value.
    ///
    /// # Errors
    ///
    /// [`HostError::CallFailed`] when the plugin answered `ok: false`.
    pub fn into_payload(self) -> Result<Value, HostError> {
        if self.ok {
            Ok(self.payload.unwrap_or(Value::Null))
        } else {
            Err(HostError::CallFailed {
                request_id: self.request_id,
                message: self
                    .error
                    .unwrap_or_else(|| "plugin reported a failed capability call".to_owned()),
            })
        }
    }
}

/// `capability/subscribe` parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscribeParams {
    /// Host correlation id echoed by the plugin in the result.
    #[serde(rename = "requestId")]
    pub request_id: u64,
    /// Capability id (must be a subscribe capability on the host side).
    pub capability: String,
    /// Subscription filter (validated by the host gateway, not here).
    pub filter: Value,
}

/// `capability/subscribe` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscribeResult {
    /// Echo of [`SubscribeParams::request_id`].
    #[serde(rename = "requestId")]
    pub request_id: u64,
    /// Subscription id used by `event` notifications.
    #[serde(rename = "subscriptionId")]
    pub subscription_id: u64,
}

/// `shutdown` parameters (empty object).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownParams {}

/// `shutdown` result (empty object).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownResult {}

/// `ready` notification parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadyParams {
    /// Plugin protocol version; must equal [`PROTOCOL_VERSION`].
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
}

/// `event` notification parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventParams {
    /// Subscription id returned by `capability/subscribe`.
    #[serde(rename = "subscriptionId")]
    pub subscription_id: u64,
    /// Event payload.
    pub payload: Value,
}

/// Log level closed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// Debug log.
    Debug,
    /// Informational log.
    Info,
    /// Warning.
    Warn,
    /// Error.
    Error,
}

impl LogLevel {
    /// Stable wire/audit name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// `log` notification parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogParams {
    /// Closed log level.
    pub level: LogLevel,
    /// Log message (host truncates before auditing).
    pub message: String,
}

/// JSON-RPC error object sent by the plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcErrorObject {
    /// Numeric JSON-RPC error code.
    pub code: i64,
    /// Error message.
    pub message: String,
    /// Optional structured data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// One decoded plugin-to-host message.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginMessage {
    /// Successful response with an unparsed result payload.
    Response {
        /// Request id echoed by the plugin.
        id: u64,
        /// Method-specific result, validated by the caller.
        result: Value,
    },
    /// JSON-RPC error response.
    ErrorResponse {
        /// Request id echoed by the plugin.
        id: u64,
        /// Error object.
        error: RpcErrorObject,
    },
    /// `ready` notification.
    Ready(ReadyParams),
    /// `event` notification.
    Event(EventParams),
    /// `log` notification.
    Log(LogParams),
}

/// Encodes one JSON-RPC host request as a single framing line.
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] when the parameters cannot be serialized.
pub fn encode_request<T: Serialize>(
    id: u64,
    method: HostMethod,
    params: &T,
) -> Result<String, HostError> {
    encode_line(&serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "method": method.as_str(),
        "params": params,
    }))
}

/// Encodes a success response (test/plugin-side helper).
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] when the value cannot be serialized.
pub fn encode_success_response(id: u64, result: Value) -> Result<String, HostError> {
    encode_line(&serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    }))
}

/// Encodes an error response (test/plugin-side helper).
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] when the value cannot be serialized.
pub fn encode_error_response(
    id: u64,
    code: i64,
    message: impl Into<String>,
) -> Result<String, HostError> {
    encode_line(&serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": { "code": code, "message": message.into() },
    }))
}

/// Encodes a `ready` notification (test/plugin-side helper).
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] when the value cannot be serialized.
pub fn encode_ready(protocol_version: &str) -> Result<String, HostError> {
    encode_line(&serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "method": NOTIFICATION_READY,
        "params": { "protocolVersion": protocol_version },
    }))
}

/// Encodes an `event` notification (test/plugin-side helper).
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] when the value cannot be serialized.
pub fn encode_event(subscription_id: u64, payload: Value) -> Result<String, HostError> {
    encode_line(&serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "method": NOTIFICATION_EVENT,
        "params": { "subscriptionId": subscription_id, "payload": payload },
    }))
}

/// Encodes a `log` notification (test/plugin-side helper).
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] when the value cannot be serialized.
pub fn encode_log(level: LogLevel, message: &str) -> Result<String, HostError> {
    encode_line(&serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "method": NOTIFICATION_LOG,
        "params": { "level": level.as_str(), "message": message },
    }))
}

/// Encodes any JSON value as one newline-terminated framing line.
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] when the value cannot be serialized.
pub fn encode_line(value: &Value) -> Result<String, HostError> {
    let mut encoded = serde_json::to_string(value).map_err(|error| {
        HostError::invalid_protocol(format!("cannot encode JSON-RPC message: {error}"))
    })?;
    encoded.push('\n');
    Ok(encoded)
}

/// Decodes one line received from the plugin.
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] for malformed JSON, a wrong JSON-RPC
/// version, unknown enclosing fields, plugin-initiated requests, unknown
/// notification methods, unknown notification parameter fields, missing
/// ids/payloads, or both/neither `result` and `error`.
pub fn decode_plugin_line(line: &str) -> Result<PluginMessage, HostError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(HostError::invalid_protocol("empty JSON-RPC line"));
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|error| HostError::invalid_protocol(format!("malformed JSON: {error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| HostError::invalid_protocol("JSON-RPC message must be an object"))?;

    let jsonrpc = object
        .get("jsonrpc")
        .and_then(Value::as_str)
        .ok_or_else(|| HostError::invalid_protocol("JSON-RPC message is missing jsonrpc"))?;
    if jsonrpc != JSONRPC_VERSION {
        return Err(HostError::invalid_protocol(format!(
            "unsupported JSON-RPC version {jsonrpc:?}; expected {JSONRPC_VERSION:?}"
        )));
    }

    let has_method = object.contains_key("method");
    let has_id = object.contains_key("id");
    let has_result = object.contains_key("result");
    let has_error = object.contains_key("error");

    if has_method {
        if has_id {
            return Err(HostError::invalid_protocol(
                "plugin-initiated JSON-RPC requests are not supported",
            ));
        }
        if has_result || has_error {
            return Err(HostError::invalid_protocol(
                "plugin notifications must not carry result or error",
            ));
        }
        ensure_allowed_keys(object, &["jsonrpc", "method", "params"], "notification")?;
        let method = object
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| HostError::invalid_protocol("notification method must be a string"))?;
        let params = object
            .get("params")
            .ok_or_else(|| HostError::invalid_protocol("notification is missing params"))?
            .clone();
        return match method {
            NOTIFICATION_READY => serde_json::from_value::<ReadyParams>(params)
                .map(PluginMessage::Ready)
                .map_err(|error| {
                    HostError::invalid_protocol(format!("invalid ready notification: {error}"))
                }),
            NOTIFICATION_EVENT => serde_json::from_value::<EventParams>(params)
                .map(PluginMessage::Event)
                .map_err(|error| {
                    HostError::invalid_protocol(format!("invalid event notification: {error}"))
                }),
            NOTIFICATION_LOG => serde_json::from_value::<LogParams>(params)
                .map(PluginMessage::Log)
                .map_err(|error| {
                    HostError::invalid_protocol(format!("invalid log notification: {error}"))
                }),
            other => Err(HostError::invalid_protocol(format!(
                "unknown plugin notification method {other:?}"
            ))),
        };
    }

    ensure_allowed_keys(object, &["jsonrpc", "id", "result", "error"], "response")?;
    let id = object
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| HostError::invalid_protocol("JSON-RPC response is missing a numeric id"))?;
    match (has_result, has_error) {
        (true, false) => Ok(PluginMessage::Response {
            id,
            result: object.get("result").cloned().unwrap_or(Value::Null),
        }),
        (false, true) => {
            let error = serde_json::from_value::<RpcErrorObject>(
                object.get("error").cloned().unwrap_or(Value::Null),
            )
            .map_err(|error| {
                HostError::invalid_protocol(format!("invalid JSON-RPC error object: {error}"))
            })?;
            Ok(PluginMessage::ErrorResponse { id, error })
        }
        (true, true) => Err(HostError::invalid_protocol(
            "JSON-RPC response contains both result and error",
        )),
        (false, false) => Err(HostError::invalid_protocol(
            "JSON-RPC response contains neither result nor error",
        )),
    }
}

/// Parses and validates an `initialize` result.
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] for schema violations, a protocol version
/// mismatch, blank capabilities or duplicate capabilities.
pub fn parse_initialize_result(value: Value) -> Result<InitializeResult, HostError> {
    let result: InitializeResult = serde_json::from_value(value).map_err(|error| {
        HostError::invalid_protocol(format!("invalid initialize result: {error}"))
    })?;
    result.validate()?;
    Ok(result)
}

/// Parses a `capability/call` result and checks the requestId echo.
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] for schema violations, a mismatched
/// requestId, or inconsistent `ok`/`payload`/`error`.
pub fn parse_call_result(value: Value, expected_request_id: u64) -> Result<CallResult, HostError> {
    let object = value
        .as_object()
        .ok_or_else(|| HostError::invalid_protocol("capability/call result must be an object"))?;
    let has_payload = object.contains_key("payload");
    let has_error = object.contains_key("error");

    let result: CallResult = serde_json::from_value(value).map_err(|error| {
        HostError::invalid_protocol(format!("invalid capability/call result: {error}"))
    })?;
    if result.request_id != expected_request_id {
        return Err(HostError::invalid_protocol(format!(
            "capability/call result requestId {} does not echo {}",
            result.request_id, expected_request_id
        )));
    }
    if result.ok {
        if !has_payload {
            return Err(HostError::invalid_protocol(
                "capability/call result with ok:true must carry payload",
            ));
        }
        if has_error {
            return Err(HostError::invalid_protocol(
                "capability/call result with ok:true must not carry error",
            ));
        }
        Ok(result)
    } else {
        if !has_error {
            return Err(HostError::invalid_protocol(
                "capability/call result with ok:false is missing error",
            ));
        }
        if has_payload {
            return Err(HostError::invalid_protocol(
                "capability/call result with ok:false must not carry payload",
            ));
        }
        match result.error.as_deref() {
            Some(message) if message.trim().is_empty() => Err(HostError::invalid_protocol(
                "capability/call result with ok:false must carry a non-empty error",
            )),
            Some(_) => Ok(result),
            None => Err(HostError::invalid_protocol(
                "capability/call result with ok:false error must be a string",
            )),
        }
    }
}

/// Parses a `capability/subscribe` result and checks the requestId echo.
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] for schema violations or a mismatched
/// requestId.
pub fn parse_subscribe_result(
    value: Value,
    expected_request_id: u64,
) -> Result<SubscribeResult, HostError> {
    let result: SubscribeResult = serde_json::from_value(value).map_err(|error| {
        HostError::invalid_protocol(format!("invalid capability/subscribe result: {error}"))
    })?;
    if result.request_id != expected_request_id {
        return Err(HostError::invalid_protocol(format!(
            "capability/subscribe result requestId {} does not echo {}",
            result.request_id, expected_request_id
        )));
    }
    Ok(result)
}

/// Parses a `shutdown` result; the result must be exactly `{}`.
///
/// # Errors
///
/// [`HostError::InvalidProtocol`] for schema violations.
pub fn parse_shutdown_result(value: Value) -> Result<ShutdownResult, HostError> {
    serde_json::from_value(value)
        .map_err(|error| HostError::invalid_protocol(format!("invalid shutdown result: {error}")))
}

fn ensure_allowed_keys(
    object: &Map<String, Value>,
    allowed: &[&str],
    context: &str,
) -> Result<(), HostError> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(HostError::invalid_protocol(format!(
                "unknown {context} field {key:?}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn host_requests_encode_with_the_camel_case_contract() {
        let line = encode_request(
            7,
            HostMethod::CapabilityCall,
            &CallParams {
                request_id: 11,
                capability: "sessions.list".to_owned(),
                payload: json!({"limit": 1}),
            },
        )
        .expect("encode");
        assert!(line.ends_with('\n'));

        let value: Value = serde_json::from_str(line.trim()).expect("json");
        assert_eq!(value["jsonrpc"], json!("2.0"));
        assert_eq!(value["id"], json!(7));
        assert_eq!(value["method"], json!("capability/call"));
        assert_eq!(value["params"]["requestId"], json!(11));
        assert_eq!(value["params"]["capability"], json!("sessions.list"));
    }

    #[test]
    fn decodes_responses_and_notifications() {
        let response = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "protocolVersion": "1", "capabilities": ["echo"] }
        })
        .to_string();
        match decode_plugin_line(&response).expect("response") {
            PluginMessage::Response { id, result } => {
                assert_eq!(id, 3);
                assert_eq!(result["protocolVersion"], json!("1"));
            }
            other => panic!("expected response, got {other:?}"),
        }

        let ready = encode_ready("1").expect("ready");
        assert_eq!(
            decode_plugin_line(&ready).expect("ready"),
            PluginMessage::Ready(ReadyParams {
                protocol_version: "1".to_owned()
            })
        );

        let event = encode_event(9, json!({"kind": "x"})).expect("event");
        assert_eq!(
            decode_plugin_line(&event).expect("event"),
            PluginMessage::Event(EventParams {
                subscription_id: 9,
                payload: json!({"kind": "x"})
            })
        );

        let log = encode_log(LogLevel::Warn, "careful").expect("log");
        assert_eq!(
            decode_plugin_line(&log).expect("log"),
            PluginMessage::Log(LogParams {
                level: LogLevel::Warn,
                message: "careful".to_owned()
            })
        );
    }

    #[test]
    fn rejects_unknown_methods_and_fields() {
        let unknown_method = json!({
            "jsonrpc": "2.0",
            "method": "capability/delete",
            "params": {}
        })
        .to_string();
        assert!(matches!(
            decode_plugin_line(&unknown_method),
            Err(HostError::InvalidProtocol { .. })
        ));

        let unknown_envelope_field = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {},
            "future": true
        })
        .to_string();
        assert!(matches!(
            decode_plugin_line(&unknown_envelope_field),
            Err(HostError::InvalidProtocol { .. })
        ));

        let unknown_params_field = json!({
            "jsonrpc": "2.0",
            "method": "log",
            "params": { "level": "info", "message": "x", "future": 1 }
        })
        .to_string();
        assert!(matches!(
            decode_plugin_line(&unknown_params_field),
            Err(HostError::InvalidProtocol { .. })
        ));
    }

    #[test]
    fn rejects_plugin_initiated_requests_and_bad_responses() {
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "host/readFile",
            "params": {}
        })
        .to_string();
        assert!(matches!(
            decode_plugin_line(&request),
            Err(HostError::InvalidProtocol { .. })
        ));

        let missing_id = json!({"jsonrpc": "2.0", "result": {}}).to_string();
        assert!(matches!(
            decode_plugin_line(&missing_id),
            Err(HostError::InvalidProtocol { .. })
        ));

        let both = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {},
            "error": {"code": -32603, "message": "boom"}
        })
        .to_string();
        assert!(matches!(
            decode_plugin_line(&both),
            Err(HostError::InvalidProtocol { .. })
        ));

        let neither = json!({"jsonrpc": "2.0", "id": 1}).to_string();
        assert!(matches!(
            decode_plugin_line(&neither),
            Err(HostError::InvalidProtocol { .. })
        ));

        let wrong_version = json!({"jsonrpc": "1.0", "id": 1, "result": {}}).to_string();
        assert!(matches!(
            decode_plugin_line(&wrong_version),
            Err(HostError::InvalidProtocol { .. })
        ));
    }

    #[test]
    fn response_results_are_validated_per_method() {
        let init = parse_initialize_result(json!({
            "protocolVersion": "1",
            "capabilities": ["echo"]
        }))
        .expect("init");
        assert_eq!(init.capabilities, vec!["echo".to_owned()]);
        assert!(parse_initialize_result(json!({
            "protocolVersion": "2",
            "capabilities": []
        }))
        .is_err());
        assert!(parse_initialize_result(json!({
            "protocolVersion": "1",
            "capabilities": ["echo", "echo"]
        }))
        .is_err());

        let call = parse_call_result(
            json!({"requestId": 5, "ok": true, "payload": {"text": "hi"}}),
            5,
        )
        .expect("call");
        assert_eq!(call.into_payload().expect("payload"), json!({"text": "hi"}));

        assert!(parse_call_result(json!({"requestId": 6, "ok": true, "payload": {}}), 5).is_err());
        assert!(parse_call_result(json!({"requestId": 5, "ok": true}), 5).is_err());
        assert!(parse_call_result(json!({"requestId": 5, "ok": true, "payload": null}), 5).is_ok());
        assert!(
            parse_call_result(json!({"requestId": 5, "ok": false, "error": "denied"}), 5)
                .expect("error result")
                .into_payload()
                .is_err()
        );
        assert!(parse_call_result(json!({"requestId": 5, "ok": false}), 5).is_err());
        assert!(parse_call_result(
            json!({"requestId": 5, "ok": false, "error": "x", "payload": 1}),
            5
        )
        .is_err());
        assert!(parse_call_result(
            json!({"requestId": 5, "ok": false, "error": "x", "payload": null}),
            5
        )
        .is_err());

        // Our own wire type must round-trip both success-null and failure
        // shapes without emitting a forbidden payload on failure.
        let success_null = CallResult {
            request_id: 5,
            ok: true,
            payload: Some(Value::Null),
            error: None,
        };
        let value = serde_json::to_value(&success_null).expect("serialize success");
        assert!(value.get("payload").is_some());
        assert_eq!(
            parse_call_result(value, 5)
                .expect("success null")
                .into_payload()
                .expect("payload"),
            Value::Null
        );
        let failure = CallResult {
            request_id: 5,
            ok: false,
            payload: None,
            error: Some("denied".to_owned()),
        };
        let value = serde_json::to_value(&failure).expect("serialize failure");
        assert!(value.get("payload").is_none());
        assert!(parse_call_result(value, 5).is_ok());

        let sub = parse_subscribe_result(json!({"requestId": 2, "subscriptionId": 9}), 2)
            .expect("subscribe");
        assert_eq!(sub.subscription_id, 9);
        assert!(parse_subscribe_result(json!({"requestId": 3, "subscriptionId": 9}), 2).is_err());

        assert!(parse_shutdown_result(json!({})).is_ok());
        assert!(parse_shutdown_result(json!({"future": 1})).is_err());
    }

    #[test]
    fn error_responses_are_strict() {
        let line = encode_error_response(4, -32603, "boom").expect("error");
        match decode_plugin_line(&line).expect("decode") {
            PluginMessage::ErrorResponse { id, error } => {
                assert_eq!(id, 4);
                assert_eq!(error.code, -32603);
                assert_eq!(error.message, "boom");
            }
            other => panic!("expected error response, got {other:?}"),
        }

        let extra = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "error": {"code": -32603, "message": "boom", "future": true}
        })
        .to_string();
        assert!(matches!(
            decode_plugin_line(&extra),
            Err(HostError::InvalidProtocol { .. })
        ));
    }

    #[test]
    fn host_method_names_round_trip() {
        for method in [
            HostMethod::Initialize,
            HostMethod::CapabilityCall,
            HostMethod::CapabilitySubscribe,
            HostMethod::Shutdown,
        ] {
            assert_eq!(HostMethod::parse(method.as_str()), Some(method));
        }
        assert_eq!(HostMethod::parse("unknown"), None);
        assert_eq!(LogLevel::Error.to_string(), "error");
    }
}

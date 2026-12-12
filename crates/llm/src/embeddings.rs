//! OpenAI 兼容 embeddings 客户端（decision 0020 §6）。
//!
//! 本模块只负责 `POST {root}/v1/embeddings` 的传输、状态码映射、错误脱敏与
//! 重试接线（复用 [`crate::retry::RetryRunner`]）。凭证一律通过
//! [`TokenSource`] 注入，错误信息中不会出现 token。
//!
//! 与聊天适配器一致：同步阻塞 IO，不引入 async 运行时；调用方负责把向量
//! 交给记忆子系统。

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::retry::{RetryPolicy, RetryRunner, Sleeper, TokenSource};
use crate::types::LlmError;

/// 错误信息中保留的 provider 响应体字符数上限。
const MAX_ERROR_BODY_CHARS: usize = 512;

/// OpenAI 兼容 embeddings 的固定路径后缀。
pub const EMBEDDINGS_PATH: &str = "/v1/embeddings";

/// embeddings 客户端配置。
#[derive(Debug, Clone)]
pub struct EmbeddingsConfig {
    /// provider 根地址；可带或不带结尾 `/v1`，由 [`embeddings_endpoint`]
    /// 归一化，避免出现 `/v1/v1/embeddings`。
    pub base_url: String,
    /// embedding 模型名（如 `text-embedding-3-small`）。
    pub model: String,
    /// 重试策略；429/5xx/连接错误按策略退避。
    pub retry_policy: RetryPolicy,
    /// 单次请求超时。
    pub timeout: Duration,
}

/// 归一化并拼接 embeddings endpoint。
///
/// 仅去掉最后一个 `/v1` 段：`https://host` 与 `https://host/v1` 都得到
/// `https://host/v1/embeddings`，而 `https://host/api/v1` 得到
/// `https://host/api/v1/embeddings`。末尾斜杠会被忽略。
#[must_use]
pub fn embeddings_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let root = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    format!("{root}{EMBEDDINGS_PATH}")
}

/// OpenAI 兼容的同步 embeddings 客户端。
///
/// 凭证只通过 [`TokenSource`] 注入；错误信息会先脱敏 token 再截断。
pub struct OpenAiEmbeddings {
    config: EmbeddingsConfig,
    tokens: Arc<dyn TokenSource>,
    sleeper: Arc<dyn Sleeper>,
    client: reqwest::blocking::Client,
}

impl OpenAiEmbeddings {
    /// 按配置构造客户端。
    ///
    /// # Errors
    ///
    /// HTTP 客户端构建失败时返回 [`LlmError`] 的传输分类。
    pub fn new(
        config: EmbeddingsConfig,
        tokens: Arc<dyn TokenSource>,
        sleeper: Arc<dyn Sleeper>,
    ) -> Result<Self, LlmError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|err| LlmError::transport(format!("client build: {err}")))?;
        Ok(Self {
            config,
            tokens,
            sleeper,
            client,
        })
    }

    /// 实际请求的 endpoint（已归一化）。
    #[must_use]
    pub fn endpoint(&self) -> String {
        embeddings_endpoint(&self.config.base_url)
    }

    /// 配置中的模型名。
    #[must_use]
    pub fn model(&self) -> &str {
        &self.config.model
    }

    /// 批量生成向量；返回顺序与 `input` 一致。
    ///
    /// 空输入不发起网络请求，直接返回空列表。
    ///
    /// # Errors
    ///
    /// - 传输/超时：可重试，按 [`RetryPolicy`] 退避；
    /// - 401：刷新凭证后重试一次；
    /// - 429/5xx：按策略重试；
    /// - 其他 4xx、响应形状/数值非法：不可重试。
    pub fn embed(&self, input: &[String]) -> Result<Vec<Vec<f32>>, LlmError> {
        if input.is_empty() {
            return Ok(Vec::new());
        }

        let url = self.endpoint();
        let body = json!({
            "model": self.config.model,
            "input": input,
        });
        let runner = RetryRunner::for_request(&self.config.retry_policy, self.sleeper.as_ref());
        let mut refresh = || -> Result<(), LlmError> { self.tokens.refresh().map(|_| ()) };

        let outcome = runner.run(
            Some(&mut refresh as &mut dyn FnMut() -> Result<(), LlmError>),
            |_attempt| {
                let token = self.tokens.token()?;
                let response = self
                    .client
                    .post(&url)
                    .bearer_auth(&token)
                    .json(&body)
                    .send()
                    .map_err(transport_error)?;
                let status = response.status().as_u16();
                let text = response.text().map_err(transport_error)?;
                if !(200..300).contains(&status) {
                    return Err(map_status(status, &text, &token));
                }
                let value: Value = serde_json::from_str(&text).map_err(|err| {
                    LlmError::parse(format!("invalid embeddings JSON: {err}"), false)
                })?;
                parse_response(value, input.len())
            },
        )?;
        Ok(outcome.value)
    }

    /// 单条文本的便捷封装。
    ///
    /// # Errors
    ///
    /// 与 [`OpenAiEmbeddings::embed`] 相同；响应缺少向量时按解析错误处理。
    pub fn embed_one(&self, text: &str) -> Result<Vec<f32>, LlmError> {
        let input = [text.to_owned()];
        let mut vectors = self.embed(&input)?;
        if vectors.len() != 1 {
            return Err(LlmError::parse(
                "embeddings response did not contain exactly one vector",
                false,
            ));
        }
        Ok(vectors.remove(0))
    }
}

fn map_status(status: u16, body: &str, token: &str) -> LlmError {
    let redacted = if token.is_empty() {
        body.to_owned()
    } else {
        body.replace(token, "[redacted]")
    };
    let mut message: String = redacted.chars().take(MAX_ERROR_BODY_CHARS).collect();
    if redacted.chars().count() > MAX_ERROR_BODY_CHARS {
        message.push_str("...");
    }
    LlmError::from_status(
        status,
        format!("embeddings endpoint returned HTTP {status}: {message}"),
    )
}

fn transport_error(error: reqwest::Error) -> LlmError {
    if error.is_timeout() {
        LlmError::timeout(format!("embeddings request timed out: {error}"))
    } else {
        LlmError::transport(format!("embeddings transport error: {error}"))
    }
}

fn parse_response(value: Value, expected: usize) -> Result<Vec<Vec<f32>>, LlmError> {
    let mut wire: WireResponse = serde_json::from_value(value)
        .map_err(|err| LlmError::parse(format!("invalid embeddings response: {err}"), false))?;
    if wire.data.len() != expected {
        return Err(LlmError::parse(
            format!(
                "embeddings response contains {} vectors, expected {expected}",
                wire.data.len()
            ),
            false,
        ));
    }

    // OpenAI 返回 `index`；只有全部条目都带 index 时才重排，避免把缺失
    // index 的兼容实现按默认 0 错误排序。
    if wire.data.iter().all(|item| item.index.is_some()) {
        wire.data.sort_by_key(|item| item.index);
        for (position, item) in wire.data.iter().enumerate() {
            if item.index != Some(position) {
                return Err(LlmError::parse(
                    "embeddings response has duplicate or missing indexes",
                    false,
                ));
            }
        }
    }

    wire.data
        .into_iter()
        .map(|item| {
            if item.embedding.is_empty() {
                return Err(LlmError::parse(
                    "embeddings response contains an empty vector",
                    false,
                ));
            }
            if !item.embedding.iter().all(|value| value.is_finite()) {
                return Err(LlmError::parse(
                    "embeddings response contains a non-finite value",
                    false,
                ));
            }
            Ok(item.embedding)
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct WireResponse {
    #[serde(default)]
    data: Vec<WireEmbedding>,
}

#[derive(Debug, Deserialize)]
struct WireEmbedding {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    embedding: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use tiny_http::{Header, Response, Server, StatusCode};

    use super::*;
    use crate::retry::{RecordingSleeper, StaticToken};

    type Handler = Arc<dyn Fn(usize) -> (u16, String) + Send + Sync>;

    #[derive(Clone)]
    struct RecordedRequest {
        path: String,
        headers: Vec<(String, String)>,
        body: Value,
    }

    struct MockServer {
        addr: SocketAddr,
        hits: Arc<AtomicUsize>,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        stop: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl MockServer {
        fn start(handler: Handler) -> Self {
            let server = Server::http(("127.0.0.1", 0)).expect("bind mock server");
            let addr = server
                .server_addr()
                .to_ip()
                .expect("mock server must bind an ip address");
            let hits = Arc::new(AtomicUsize::new(0));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));

            let join = {
                let hits = Arc::clone(&hits);
                let requests = Arc::clone(&requests);
                let stop = Arc::clone(&stop);
                thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        match server.recv_timeout(Duration::from_millis(10)) {
                            Ok(Some(mut request)) => {
                                let hit = hits.fetch_add(1, Ordering::SeqCst);
                                let path = request.url().to_owned();
                                let headers = request
                                    .headers()
                                    .iter()
                                    .map(|header| {
                                        (
                                            header.field.as_str().as_str().to_ascii_lowercase(),
                                            header.value.as_str().to_owned(),
                                        )
                                    })
                                    .collect();
                                let mut raw = String::new();
                                let _ = request.as_reader().read_to_string(&mut raw);
                                let body = serde_json::from_str(&raw).unwrap_or(Value::Null);
                                requests.lock().expect("lock").push(RecordedRequest {
                                    path,
                                    headers,
                                    body,
                                });

                                let (status, payload) = handler(hit);
                                let response = Response::from_string(payload)
                                    .with_status_code(StatusCode(status))
                                    .with_header(
                                        Header::from_bytes("Content-Type", "application/json")
                                            .expect("valid content type"),
                                    );
                                let _ = request.respond(response);
                            }
                            Ok(None) => {}
                            Err(_) => break,
                        }
                    }
                })
            };

            Self {
                addr,
                hits,
                requests,
                stop,
                join: Some(join),
            }
        }

        fn base_url(&self) -> String {
            format!("http://{}", self.addr)
        }

        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }

        fn requests(&self) -> Vec<RecordedRequest> {
            self.requests.lock().expect("lock").clone()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn config(base_url: &str) -> EmbeddingsConfig {
        EmbeddingsConfig {
            base_url: base_url.to_owned(),
            model: "text-embedding-test".to_owned(),
            retry_policy: RetryPolicy::default(),
            timeout: Duration::from_secs(5),
        }
    }

    fn build(base_url: &str, sleeper: Arc<RecordingSleeper>) -> OpenAiEmbeddings {
        OpenAiEmbeddings::new(
            config(base_url),
            Arc::new(StaticToken::new("sk-embedding-test")),
            sleeper,
        )
        .expect("build client")
    }

    fn response_body(vectors: &[Vec<f32>]) -> String {
        let data: Vec<Value> = vectors
            .iter()
            .enumerate()
            .map(|(index, vector)| json!({ "index": index, "embedding": vector }))
            .collect();
        json!({
            "object": "list",
            "model": "text-embedding-test",
            "data": data,
        })
        .to_string()
    }

    fn header<'a>(request: &'a RecordedRequest, name: &str) -> Option<&'a str> {
        request
            .headers
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn endpoint_avoids_v1_duplication() {
        for (raw, expected) in [
            (
                "https://api.example.com",
                "https://api.example.com/v1/embeddings",
            ),
            (
                "https://api.example.com/",
                "https://api.example.com/v1/embeddings",
            ),
            (
                "https://api.example.com/v1",
                "https://api.example.com/v1/embeddings",
            ),
            (
                "https://api.example.com/v1/",
                "https://api.example.com/v1/embeddings",
            ),
            (
                "https://api.example.com/proxy/v1",
                "https://api.example.com/proxy/v1/embeddings",
            ),
            ("http://[::1]:8080", "http://[::1]:8080/v1/embeddings"),
        ] {
            assert_eq!(embeddings_endpoint(raw), expected, "base_url {raw}");
        }
    }

    #[test]
    fn embed_posts_model_and_input_and_parses_vectors() {
        let server = MockServer::start(Arc::new(|_hit| {
            (
                200,
                response_body(&[vec![0.1, 0.2, 0.3], vec![0.4, 0.5, 0.6]]),
            )
        }));
        let sleeper = Arc::new(RecordingSleeper::new());
        let client = build(&format!("{}/v1", server.base_url()), Arc::clone(&sleeper));

        let vectors = client
            .embed(&["rust async".to_owned(), "python sync".to_owned()])
            .expect("embed");

        assert_eq!(vectors, vec![vec![0.1, 0.2, 0.3], vec![0.4, 0.5, 0.6]]);
        assert_eq!(server.hits(), 1);
        let requests = server.requests();
        let request = &requests[0];
        assert_eq!(request.path, "/v1/embeddings");
        assert_eq!(
            header(request, "authorization"),
            Some("Bearer sk-embedding-test")
        );
        assert_eq!(header(request, "content-type"), Some("application/json"));
        assert_eq!(request.body["model"], json!("text-embedding-test"));
        assert_eq!(request.body["input"], json!(["rust async", "python sync"]));
        assert!(sleeper.recorded().is_empty());
    }

    #[test]
    fn embed_one_returns_the_single_vector() {
        let server = MockServer::start(Arc::new(|_hit| (200, response_body(&[vec![1.0, 0.0]]))));
        let client = build(&server.base_url(), Arc::new(RecordingSleeper::new()));
        assert_eq!(client.embed_one("hello").expect("embed"), vec![1.0, 0.0]);
    }

    #[test]
    fn empty_input_does_not_hit_the_server() {
        let server = MockServer::start(Arc::new(|_hit| (200, response_body(&[]))));
        let client = build(&server.base_url(), Arc::new(RecordingSleeper::new()));
        assert!(client.embed(&[]).expect("empty").is_empty());
        assert_eq!(server.hits(), 0);
    }

    #[test]
    fn response_indexes_are_respected() {
        let server = MockServer::start(Arc::new(|_hit| {
            (
                200,
                json!({
                    "data": [
                        {"index": 1, "embedding": [0.0, 1.0]},
                        {"index": 0, "embedding": [1.0, 0.0]},
                    ]
                })
                .to_string(),
            )
        }));
        let client = build(&server.base_url(), Arc::new(RecordingSleeper::new()));
        let vectors = client
            .embed(&["first".to_owned(), "second".to_owned()])
            .expect("embed");
        assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    }

    #[test]
    fn malformed_responses_are_rejected() {
        for payload in [
            // Wrong number of vectors.
            response_body(&[vec![1.0]]),
            // Empty vector.
            json!({"data": [{"index": 0, "embedding": []}]}).to_string(),
            // Non-finite value.
            json!({"data": [{"index": 0, "embedding": [1.0, null]}]}).to_string(),
            // Duplicate index.
            json!({"data": [
                {"index": 0, "embedding": [1.0]},
                {"index": 0, "embedding": [2.0]}
            ]})
            .to_string(),
            "not json".to_owned(),
        ] {
            let server = MockServer::start(Arc::new(move |_hit| (200, payload.clone())));
            let sleeper = Arc::new(RecordingSleeper::new());
            let client = build(&server.base_url(), Arc::clone(&sleeper));
            let error = client
                .embed(&["a".to_owned(), "b".to_owned()])
                .expect_err("malformed response");
            assert_eq!(error.kind, crate::types::LlmErrorKind::Parse);
            assert!(!error.retryable);
            assert_eq!(server.hits(), 1, "parse errors must not retry");
            assert!(sleeper.recorded().is_empty());
        }
    }

    #[test]
    fn client_errors_are_fatal_and_redact_the_token() {
        let server = MockServer::start(Arc::new(|_hit| {
            (400, "bad request for sk-embedding-test".to_owned())
        }));
        let sleeper = Arc::new(RecordingSleeper::new());
        let client = build(&server.base_url(), Arc::clone(&sleeper));

        let error = client.embed_one("hi").expect_err("400 is fatal");
        assert_eq!(error.status, Some(400));
        assert!(!error.retryable);
        assert!(
            !error.message.contains("sk-embedding-test"),
            "token leaked: {}",
            error.message
        );
        assert!(error.message.contains("[redacted]"), "{}", error.message);
        assert_eq!(server.hits(), 1);
        assert!(sleeper.recorded().is_empty());
    }

    #[test]
    fn server_errors_retry_with_backoff_then_succeed() {
        let server = MockServer::start(Arc::new(|hit| {
            if hit < 2 {
                (503, "try again".to_owned())
            } else {
                (200, response_body(&[vec![0.5, 0.5]]))
            }
        }));
        let sleeper = Arc::new(RecordingSleeper::new());
        let client = build(&server.base_url(), Arc::clone(&sleeper));

        let vectors = client.embed_one("hello").expect("eventually succeeds");
        assert_eq!(vectors, vec![0.5, 0.5]);
        assert_eq!(server.hits(), 3);
        assert_eq!(
            sleeper.recorded(),
            vec![
                RetryPolicy::default().delay_for_retry(0),
                RetryPolicy::default().delay_for_retry(1)
            ]
        );
    }

    #[test]
    fn rate_limit_exhaustion_returns_the_last_error() {
        let server = MockServer::start(Arc::new(|_hit| (429, "slow down".to_owned())));
        let sleeper = Arc::new(RecordingSleeper::new());
        let client = build(&server.base_url(), Arc::clone(&sleeper));

        let error = client.embed_one("hi").expect_err("exhausted");
        assert_eq!(error.status, Some(429));
        assert_eq!(server.hits(), 4);
        assert_eq!(sleeper.calls(), 3);
    }

    #[test]
    fn unauthorized_refreshes_once_without_backoff() {
        let server = MockServer::start(Arc::new(|hit| {
            if hit == 0 {
                (401, "invalid key".to_owned())
            } else {
                (200, response_body(&[vec![0.1, 0.9]]))
            }
        }));
        let sleeper = Arc::new(RecordingSleeper::new());
        let client = build(&server.base_url(), Arc::clone(&sleeper));

        let vectors = client.embed_one("hi").expect("refresh then succeed");
        assert_eq!(vectors, vec![0.1, 0.9]);
        assert_eq!(server.hits(), 2);
        assert!(sleeper.recorded().is_empty());
    }
}

# 0006 模型适配器 v1 契约（P6）

- 编号：0006
- 标题：OpenAI 兼容适配器、SSE 流、工具调用、用量/成本、重试与 401/429
- 日期：2026-12-07
- 状态：已接受（P6 实施依据）
- 决策者：主代理

## 背景

P6 要单 provider 端到端（流式/工具/用量/重试），但 P5 的 loop 是同步状态机。为避免把 async 运行时扩散到整个核心，P6 采用**同步阻塞 HTTP + SSE 迭代器**；P13 再做 failover 链、P8 做 Profile 接线。

## 决定

### 1. 范围

- 只做 OpenAI Chat Completions 兼容协议（`POST {base_url}/v1/chat/completions`）。
- 不做 failover 链、多 provider 路由、真实计费、OS keyring（P13/P15）。
- 适配器声明能力；能力缺失时**挂载失败**，不静默降级。

### 2. 依赖

- `reqwest`（blocking + json + rustls-tls，禁用默认 native-tls）。
- dev：`tiny_http`（mock SSE server）、`tempfile`（如需）。
- 不引入 tokio/async-trait；流式通过 `Iterator<Item = Result<StreamEvent, LlmError>>`。

### 3. 类型

```rust
pub struct ModelRef { pub provider: String, pub model: String, pub cost_class: Option<CostClass>, pub context_window: Option<u32> }
pub struct AdapterCapabilities {
  pub streaming: bool,
  pub tool_calls: bool,
  pub vision: bool,
  pub context_window: u32,
  pub max_input_tokens: u32,
  pub max_output_tokens: u32,
  pub usage_semantics: String,       // 如 "openai.chat.v1"
  pub cost_table: PriceTable,
}
pub struct ChatRequest {
  pub model: String,
  pub messages: Vec<ChatMessage>,
  pub tools: Vec<ToolSchema>,
  pub temperature: Option<f32>,
  pub max_tokens: Option<u32>,
  pub stream: bool,
}
pub struct ChatMessage { pub role: Role, pub content: Option<String>, pub tool_calls: Vec<ToolCall>, pub tool_call_id: Option<String> }
pub struct ToolCall { pub id: String, pub name: String, pub arguments: String } // 流式累积后的完整值
pub enum StreamEvent {
  TextDelta { text: String },
  ToolCallDelta { index: u32, id: Option<String>, name: Option<String>, arguments_delta: String },
  Usage(Usage),
  Done { finish_reason: Option<String> },
  Error { message: String, retryable: bool },
}
pub struct ChatResponse { pub text: String, pub tool_calls: Vec<ToolCall>, pub finish_reason: Option<String>, pub usage: Option<Usage> }
```

- `ChatMessage` 与 P2 `ModelMessage` 字段对齐，但不跨 crate 依赖；P8/P6 接线时做映射。
- `Role`：system/user/assistant/tool。

### 4. Adapter trait 与注册

```rust
pub trait ModelAdapter: Send + Sync {
  fn id(&self) -> &str;
  fn capabilities(&self) -> &AdapterCapabilities;
  fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError>;
  fn stream(&self, req: ChatRequest) -> Result<Box<dyn Iterator<Item = Result<StreamEvent, LlmError>> + Send>, LlmError>;
}

pub struct AdapterRegistry { /* id -> Arc<dyn ModelAdapter> */ }
impl AdapterRegistry {
  pub fn register(&mut self, adapter: Arc<dyn ModelAdapter>) -> Result<(), MountError>;
  pub fn get(&self, id: &str) -> Option<Arc<dyn ModelAdapter>>;
}
```

- 注册校验：id 非空、`context_window>0`、`max_output_tokens>0`、`usage_semantics` 非空、`cost_table.version` 非空；任一缺失 → `MountError::MissingCapabilities { adapter, missing }`。
- 重复 id → `MountError::DuplicateAdapter`。
- 适配器不读环境变量存密钥；token 由 `TokenSource` 注入。

### 5. 鉴权与重试

```rust
pub trait TokenSource: Send + Sync { fn token(&self) -> Result<String, LlmError>; fn refresh(&self) -> Result<String, LlmError>; }
pub trait Sleeper: Send + Sync { fn sleep(&self, ms: u64); }
```

- 默认 `RetryPolicy { max_request_attempts:4, max_stream_attempts:5, base_delay_ms:500, max_delay_ms:30_000, refresh_on_401:true, retry_on_429:true }`。
- 可重试：429、5xx、连接错误、读取超时；不可重试：其他 4xx、解析错误（除 SSE 半包）。
- 401：调用 `TokenSource::refresh()` 后重试一次；刷新失败 → 终止。
- 退避：`delay = min(base * 2^attempt, max_delay)` + 确定性抖动 `(attempt * 7919) % (delay/4 + 1)`；测试通过 `Sleeper` 记录，不真实 sleep。
- 流式：**只要已发出任何 TextDelta/ToolCallDelta，就不再重试**；错误带 `retryable=false` 返回。未发出内容前可按 stream attempts 重试。
- 流空闲超时 300s（读取下一条 SSE 的阻塞超时）；超时按可重试处理（未发出内容时）。
- 重试次数/延迟进入响应元数据，供 P13 账本使用。

### 6. SSE 解析

- 按行读取，处理 `data:`、空行、`[DONE]`、注释 `:`；忽略未知字段。
- 每个 data JSON 解析为 chunk；提取 `choices[0].delta.content`、`delta.tool_calls[]`（index/id/function.name/arguments 增量）、`finish_reason`、顶层 `usage`。
- tool_calls 按 index 累积：id/name 取首个非空，arguments 字符串拼接。
- `usage` 可在最后 chunk（`stream_options.include_usage=true`）；缺失时 `Usage` 为 None，不估算。
- 非法 JSON：若行不完整（流截断）→ 可重试错误；完整但非法 → 不可重试解析错误。

### 7. 用量与成本

```rust
pub struct Usage { pub input_tokens:u64, pub cached_input_tokens:u64, pub cache_write_input_tokens:u64, pub output_tokens:u64, pub reasoning_tokens:u64, pub semantics:String }
pub struct PriceTable { pub version:String, pub input_per_mtok:f64, pub cached_input_per_mtok:f64, pub cache_write_per_mtok:f64, pub output_per_mtok:f64, pub currency:String }
pub struct UsageCost { pub input:f64, pub cached_input:f64, pub cache_write:f64, pub output:f64, pub total:f64, pub currency:String, pub price_table_version:String }
```

- `billable_input = input - cached_input`；reasoning 若已含在 output 不再加；成本按 per-million 计算。
- `UsageRecord`（P6 最小）包含 session/turn/agent/operation/provider/model/usage/cost/usage_semantics/retry_count/latency_ms。
- 事件：在 `crates/core/src/events/registry.rs` 增加 `usage/recorded`（session 域，Emit），payload 为 UsageRecord JSON；P13 扩展账本。
- 不在 P6 写 SQLite；调用方通过事件落账。

### 8. 测试与验收

- mock server（tiny_http）：
  - 正常 SSE：text + tool_call 增量 + usage + [DONE]。
  - 401 一次后刷新成功；断言 refresh 调用 1 次、重试成功。
  - 429 两次后成功；断言 3 次尝试、Sleeper 收到退避序列。
  - 流中途断开（已发出 TextDelta）→ 不重试、返回可解释错误。
  - 工具参数分片累积正确、finish_reason 正确。
  - 能力缺失挂载失败、重复 id 失败。
- 不访问真实网络；mock 绑定 127.0.0.1:0。
- 验收脚本 `data/acceptance/P6/accept.sh|ps1`：fmt/clippy/test workspace + `cargo test -p witcode-llm`，打印 `P6 ACCEPTANCE PASSED`。

### 9. 文件归属

- A：`crates/llm/src/{lib,types,adapter,sse}.rs`、`crates/llm/Cargo.toml`、根 `Cargo.toml` 依赖。
- B：`crates/llm/src/{retry,usage}.rs`、`crates/core/src/events/registry.rs`（仅加 `usage/recorded`）。
- C：`crates/llm/tests/p6_mock.rs`（mock server 测试）。
- D：`data/acceptance/P6/**`、`crates/llm/tests/p6_edge.rs`（能力/重试/解析边界）。

## 后果

- 正面：不引入 async 运行时；流式与重试可确定性测试；能力缺失 fail-closed。
- 负面/代价：阻塞 IO 占一个线程；流式重试语义保守；真实 provider 差异需 P13/P15 适配。
- 后续需要关注：P13 failover 链与账本必须复用 Usage/Retry 契约；P8 工具 schema 需与 ToolSchema 对齐。

## 参考

- SPEC §5.1、§11.1、§12
- DEVELOPMENT-PLAN P6

## P6 实施记录（2026-12-07）

- reqwest 0.12.28（blocking + rustls），未引入 tokio；tiny_http 0.12 仅 dev。
- `LlmError` 采用 struct `{kind,retryable,status,message}`，提供 `from_status`（保留 401/429/5xx 语义）、`NotImplemented` 等构造；`RetryFailure` 直接读字段。
- `OpenAiCompatibleAdapter`：`Config {id,base_url,model,capabilities,retry_policy,timeout,stream_idle_timeout}` + `new(config, Arc<dyn TokenSource>, Arc<dyn Sleeper>)`；complete 用 `RetryRunner::for_request`，stream 用 `for_stream` 握手；请求体始终带 `stream`，tools 包装为 OpenAI function 形状，流请求带 `stream_options.include_usage=true`。
- 流迭代器：`[DONE]` 只发一次 `Done`；EOF 有 finish_reason 时补发；读/解析错误强制 `retryable=false`；token 从错误体替换为 `[redacted]`。
- `stream_idle_timeout` 作为流式请求的 per-request timeout 近似；reqwest blocking 无 read_timeout，已在代码注释说明。
- `usage/recorded` 已加入 core EventRegistry（29 kind），实际事件构造/发射留给 P13 账本或宿主。
- mock 测试用 SSE 帧截断模拟 mid-stream 断连（tiny_http 无法主动 FIN keep-alive）；覆盖 401 刷新、429 两次退避 [500,1138]、工具分片、usage、请求体形状。

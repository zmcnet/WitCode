# 0014 可用性硬化（H1）：宿主编排、双协议 provider、加密密钥库

- 编号：0014
- 标题：`witcode-engine` 宿主编排、OpenAI 兼容 + Anthropic 双协议、settings.json、加密 secrets、桌面端真实对话闭环
- 日期：2026-12-07
- 状态：已接受（H1 实施依据）
- 决策者：主代理（用户确认：先做可用性硬化；两种协议都要；密钥用本地加密配置文件）

## 背景

P1–P13 的组件全部通过库级测试与 MVP 验收，但桌面端没有宿主编排：
`submit_intent(send_message)` 只追加 `message/user`，没有模型调用、工具执行、审批交互。
H1 的目标是把 P5–P13 缝成一条真实可用的桌面链路，不是新增产品功能。

H1 不做：伙伴/记忆（P14）、插件市场/Web（P15）、外部运行时（P16）、插件隔离（P17）、
流式 UI（H1 用 `complete()` 非流式，最终消息一次投影）、真实上下文 L2 摘要（保留 hook，H2 再接）。

## 决定

### 1. 新增 crate `crates/engine`

- root `Cargo.toml` 的 `members` 改为 `["crates/*"]`，`crates/engine` 自动纳入；`src-tauri` 仍 `exclude`。
- `witcode-engine` 依赖：`witcode-core`、`witcode-llm`、`witcode-tools`、`witcode-sandbox`、
  `serde`、`serde_json`、`thiserror`、`uuid`、`chrono`、`sha2`。
- 方向：`engine -> {core, llm, tools, sandbox}`；`tools -> core`；`core` 不依赖 `llm`/`tools`。
- `src-tauri` 增加 `witcode-engine` 依赖。

### 2. Settings（`crates/core/src/settings/`）

```rust
pub enum ProviderProtocol { OpenAiCompatible, Anthropic }

pub struct PricingConfig {
    pub input_per_mtok: f64,        // 可计费输入，美元/百万 token
    pub cached_input_per_mtok: f64, // 缓存命中输入
    pub cache_write_per_mtok: f64,  // 缓存写入
    pub output_per_mtok: f64,       // 输出
    pub currency: String,           // default "USD"
    pub version: String,            // default "user-v1"
}

pub struct ProviderConfig {
    pub id: String,                 // [a-z0-9-]{1,40}
    pub display_name: String,
    pub protocol: ProviderProtocol,
    pub base_url: String,           // OpenAI: 根地址（不含 /v1）；Anthropic: https://api.anthropic.com
    pub model: String,
    pub context_window: u32,        // default 128_000
    pub max_input_tokens: u32,      // default context_window
    pub max_output_tokens: u32,     // default 8_192
    pub cost_class: String,         // "frontier" | "standard" | "economy"（core 不依赖 llm）
    pub request_timeout_secs: u64,  // default 120
    pub stream_idle_timeout_secs: u64, // default 60
    #[serde(default)]
    pub pricing: PricingConfig,     // 缺省全 0；USD 预算仅在价格非 0 时生效
}

pub struct Settings {
    pub version: u32,               // 1
    pub active_provider: Option<String>,
    pub providers: Vec<ProviderConfig>,
    pub workspace_root: Option<String>,
    pub session_budget_usd: Option<f64>,
    pub max_steps_per_turn: u32,    // default 16, clamp 1..=64
    pub system_prompt: String,      // 默认内置简短提示词，可编辑
}

pub struct SettingsStore { path: PathBuf }
impl SettingsStore {
    pub fn new(data_root: &Path) -> Self;                  // <data>/settings.json
    pub fn load(&self) -> Result<Settings, SettingsError>; // 缺失 => Settings::default()
    pub fn save(&self, settings: &Settings) -> Result<(), SettingsError>; // 原子写
}
impl Settings { pub fn validate(&self) -> Result<(), SettingsError>; }
```

- 文件格式 JSON，原子写（临时文件 + rename）。
- 校验：provider id 非空/唯一/字符集；`active_provider` 必须命中；`base_url` 必须 `http(s)`、
  无 userinfo/fragment；`model` 非空；`context_window > 0`；`max_tokens <= context_window`；
  `session_budget_usd > 0`（若存在）；`system_prompt` 长度 <= 64k；
  `pricing` 各单价必须是有限非负数，`currency` 3 位字母，`version` 非空。
- 价格表全 0 时 USD 预算不生效；UI 必须提示，只配 USD 预算时给出“未配置单价”警告。
- **禁止密钥落 settings.json**：解析后递归扫描 key（大小写不敏感包含 `api_key`/`apikey`/`token`/`secret`/`password`）→
  `SettingsError::SecretInSettings`。
- 不含 env 覆盖逻辑；测试用临时目录。`WITCODE_DATA_DIR` 由宿主读取（可选）。

### 3. Secrets（`crates/core/src/secrets/`）

加密文件 `<data>/secrets.enc.json`，v1：

```json
{"v":1,
 "kdf":{"algo":"argon2id","salt":"<b64>","m_cost":65536,"t_cost":3,"p_cost":1},
 "aead":{"algo":"xchacha20poly1305","nonce":"<b64>","ciphertext":"<b64>"}}
```

- KDF：Argon2id（m=65536 KiB, t=3, p=1, 32-byte key）。
- AEAD：XChaCha20-Poly1305；AAD 必须绑定 header，防参数降级：
  `b"witcode-secrets-v1|argon2id|m=65536|t=3|p=1|salt=<b64url-no-pad>"`。
- plaintext：`{"v":1,"secrets":{"<provider_id>":{"api_key":"..."}}}`。
- 新写入必须使用新随机 nonce 与 salt（rekey 时可刷新 salt）。
- 权限：unix 0600；Windows 尽力而为（记录为残余风险）。
- 原子写；临时文件与目标同目录。

```rust
pub enum SecretsStatus { NotInitialized, Locked }

pub struct SecretsStore { /* path */ }
impl SecretsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self;
    pub fn status(&self) -> Result<SecretsStatus, SecretsError>;
    pub fn initialize(&self, password: &str) -> Result<SecretsSession, SecretsError>;
    pub fn unlock(&self, password: &str) -> Result<SecretsSession, SecretsError>;
}

pub struct SecretsSession { /* decrypted map + key material */ }
impl SecretsSession {
    pub fn get(&self, provider_id: &str) -> Option<&str>;
    pub fn set(&mut self, provider_id: &str, api_key: &str) -> Result<(), SecretsError>;
    pub fn remove(&mut self, provider_id: &str) -> Result<bool, SecretsError>;
    pub fn save(&self, store: &SecretsStore) -> Result<(), SecretsError>; // 重新加密
    pub fn change_password(&mut self, store: &SecretsStore, new_password: &str) -> Result<(), SecretsError>;
    pub fn lock(&mut self);
}
```

- 错误：`NotInitialized`、`AlreadyInitialized`、`UnlockFailed`（密码错误与篡改不可区分）、
  `Corrupt`、`WeakPassword`（<8 字符）、`Io`；任何错误与 `Debug` 不得包含明文密钥/密码。
- 内存中密码/key/plaintext 使用 `zeroize`；`debug_assert` 不含密钥。
- `initialize` 已存在 → `AlreadyInitialized`；`unlock` 未初始化 → `NotInitialized`。
- 新增 workspace 依赖：`argon2`、`chacha20poly1305`、`zeroize`、`base64`、`getrandom`（或等价随机源）。

### 4. Anthropic adapter（`crates/llm/src/anthropic.rs`）

- `AnthropicAdapter::new(config: Config, tokens: Arc<dyn TokenSource>, sleeper: Arc<dyn Sleeper>)`，
  实现 `ModelAdapter`；id 由 `Config.id` 决定。
- 端点：`{base_url}/v1/messages`；头：`x-api-key: <token>`、`anthropic-version: 2023-06-01`、
  `content-type: application/json`；`Authorization` 不发送。
- 请求映射：
  - system：把所有 `Role::System` 消息合并为顶层 `system` 字符串（保留顺序）；
  - `Role::User` → `{role:"user", content:[{type:"text",text}]}`；
  - assistant 文本 → `text` block；`tool_calls[]` → `{type:"tool_use", id, name, input}`；
  - `Role::Tool`（tool_call_id）→ 合并进一条 user 消息的 `tool_result` block：
    `{role:"user", content:[{type:"tool_result", tool_use_id, content}]}`；
    连续 tool 结果按原顺序放入同一 user 消息，不拆分。
  - `tools` → `{name, description, input_schema}`；`max_tokens` 必填（缺省用 capabilities.max_output_tokens）。
- 响应映射：`content[]` 的 `text` 拼接；`tool_use` → `ToolCall`；`stop_reason` 透传；
  `usage.input_tokens/output_tokens/cache_creation_input_tokens/cache_read_input_tokens`
  映射到 `Usage`（`semantics = "anthropic.messages.v1"`）。
- SSE：事件 `message_start`、`content_block_start`、`content_block_delta`（`text_delta` / `input_json_delta`）、
  `content_block_stop`、`message_delta`、`message_stop`、`ping`、`error`；
  输出 `StreamEvent::{TextDelta, ToolCallDelta, Usage, Done}`（与 OpenAI 流保持同一枚举语义）。
- 错误：401 → `LlmErrorKind::Auth`（不重试）；429/5xx/超时 → 交给 `RetryRunner`；
  400/422 → `InvalidRequest`；`error.type=overloaded_error` → 视为 5xx 可重试；错误信息脱敏。
- `Config.capabilities.streaming/tool_calls` 必须为 true；`usage_semantics` 用 `anthropic.messages.v1`。
- 不引入 async；沿用 blocking reqwest。

### 5. Engine（`crates/engine/`）

#### 5.1 抽象

```rust
pub trait SessionLog: Send + Sync {
    fn append(&self, session_id: &str, event: Event) -> Result<Event, EngineError>;
    fn read_all(&self, session_id: &str) -> Result<Vec<Event>, EngineError>;
}

pub struct EngineConfig {
    pub workspace_root: PathBuf,
    pub artifacts_root: PathBuf,             // <data>/artifacts
    pub log: Arc<dyn SessionLog>,
    pub registry: Arc<ToolRegistry>,
    pub adapter: Arc<dyn ModelAdapter>,
    pub model: String,
    pub system_prompt: String,
    pub approval: Arc<ApprovalService>,
    pub context_policy: ContextPolicy,
    pub budget_limits: BudgetLimits,
    pub max_steps: u32,                      // 1..=64
    pub sandbox: Option<Arc<ExecutionWorld>>,
}

pub struct Engine { /* ... */ }

impl Engine {
    pub fn new(config: EngineConfig) -> Result<Self, EngineError>;
    pub fn run_turn(&self, session_id: &str) -> Result<TurnOutcome, EngineError>;
    pub fn cancel(&self, session_id: &str) -> bool;
    pub fn is_running(&self, session_id: &str) -> bool;
}

pub enum TurnTermination { Completed, MaxSteps, Cancelled, BudgetStop, ModelError, ToolAbort }
pub struct TurnOutcome {
    pub turn_id: String,
    pub termination: TurnTermination,
    pub steps: u32,
    pub text: String,
    pub tool_calls: u32,
    pub usage: Usage,           // 累计
}
```

- 同一 session 同时只允许一个 turn；重入返回 `EngineError::TurnInProgress`。
- `Engine` 可跨多个 turn 复用；预算与上下文状态按 session 保留在 Engine 内
  （H1 宿主每 session 建一个 Engine）。
- `SessionLog` 的宿主实现负责“写日志 + 更新投影 + 广播”；引擎只 append，不碰 projection。

#### 5.2 turn 流程（H1 固化）

1. 校验无进行中 turn；写入 `turn/started {turn_id}`。
2. `read_all` → `derive_messages` → 转 `ChatMessage`；`system_prompt` 作为首条 `system` 消息前置。
3. 步骤循环 `1..=max_steps`：
   - 取消标志 → `turn/aborted {reason:"user"}`，返回 `Cancelled`。
   - 上下文：先按 `ContextPolicy` 判断是否 L1；超阈值时调用 `clear_old_tool_results`
     （artifact 落盘由 L1/offload 负责），写 `context/cleared` + `context/cache_break`。
     H1 不调用 L2/L3；`ContextState` 仍更新，供 H2 接摘要。
   - 预算：`BudgetGuard::check("main", AgentKind::Main, estimate)`。
     `Stop` → 写 `budget/action` + `turn/aborted {reason:"budget"}`，返回 `BudgetStop`；
     `Degrade/Notify` → 写 `budget/action`，继续（H1 无备用模型，不切换）。
   - `adapter.complete(ChatRequest { model, messages, tools, max_tokens: Some(...) })`。
   - 错误：写 `turn/aborted {reason:"model_error", error:<脱敏>}`，返回 `ModelError`。
   - 追加 `message/assistant {text, tool_calls:[{call_id,name,args}]}`。
   - usage 存在：写 `usage/recorded` 并 `BudgetGuard::record_usage`（成本用
     `llm::usage` + `adapter.capabilities().cost_table`）；失败按 fail-closed 处理。
   - 无 tool_calls → `turn/completed {stop:"completed"}`，返回 `Completed`。
   - 每个 tool call 按顺序：
     - 追加 `tool/call {call_id, name, args}`。
     - 审批：只读工具（`read_file`、`glob`、`grep`、`shell_recall`）`read_only=true` 且
       `capability` 按工具映射；写/执行工具用 `ApprovalRequest::new(...).with_capability(...)`
       并 `args_hash = sha256(canonical_json(args))`。
       调用 `ApprovalService::evaluate(&req, &ApprovalContext::interactive(), &[])`。
       `AllowedOnce` 之外：合成 `message/tool` 错误结果 `已拒绝，不要重试: <reason>`；
       `Abort` → `turn/aborted {reason:"approval_abort"}`，返回 `ToolAbort`。
     - 执行 `registry.execute(name, &mut ctx, args)`；`ToolContext` 每 turn 构造一次，
       共享 `FileState`、`FilePipeline`、可选 `ShellManager`、`sandbox`；
       `external_write_gate = None`（越界写默认拒绝，H2 再接审批 gate）。
     - 工具结果经 `context::offload::ingest_tool_result`（L0）后追加
       `message/tool {call_id, name, status, body}`；`body` 必须可被 `derive_messages` 读取。
   - 循环继续；达到 max_steps → `turn/completed {stop:"max_steps"}`，返回 `MaxSteps`。
4. 保证：无论成功/失败/取消，`turn/started` 必有且仅有一个终态（`turn/completed` 或 `turn/aborted`）。

#### 5.3 事件 payload（必须与 P2 投影一致）

- `turn/started {turn_id}`；`turn/completed {turn_id, stop}`；`turn/aborted {reason}`。
- `message/assistant {text, tool_calls:[{call_id,name,args}]}`。
- `message/tool {call_id, name, status, body}`（`derive_messages` 读 `call_id`/`body`）。
- `tool/call {call_id, name, args}`。
- `usage/recorded`：完整 P13 UsageRecord JSON（含 cost/agent/profile 字段）。
- `budget/action {action, reason?}`；`context/*` 按 P12 契约。
- 审批审计由宿主 `AuditSink` 写 `approval/asked|decided`，引擎不重复写。

### 6. 宿主接线（`src-tauri/`）

新增命令（全部加入 `capabilities/default.json`）：

- `settings_get() -> SettingsView`（含 provider 列表、active、workspace、budget；**不含任何密钥**）
- `settings_save(settings: Settings) -> ()`（保存前 `validate`）
- `secrets_status() -> {initialized, unlocked}`
- `secrets_initialize(password) -> ()`
- `secrets_unlock(password) -> ()`；`secrets_lock() -> ()`
- `secrets_set_api_key(provider_id, api_key) -> ()`；`secrets_clear_api_key(provider_id) -> ()`
- `provider_test(provider_id) -> {ok, latency_ms, model}`（最小 `complete` 请求，不写会话）
- `approval_answer(correlation_id, decision, reason?, scope?) -> ()`
- `submit_intent` 扩展：`SendMessage` 先落 `message/user`，再在后台线程启动
  `Engine::run_turn`；`CancelRun` 调 `Engine::cancel`，若没有进行中 turn 再退回写 `turn/aborted`。
- `approval_asked` 通过独立 Tauri event `witcode://approval-requested` 推给 UI；
  `approval_answer` 命令把决定送入宿主 `ApprovalAnswerer`（按 correlation_id 配对）。
- 宿主实现 `SessionLog`：append → 更新对应 `ProjectionHub` → 广播 delta。
- 宿主实现 `AuditSink`：把 `ApprovalAudit` 映射为 `approval/asked|decided` 事件写回 SessionLog。
- 启动流程：settings 缺失给默认值；secrets 未初始化时 UI 引导设置主密码；
  provider 未配置/未解锁时发送消息返回可读错误，不静默使用空 key。

UI（`ui/src/`）：

- `settings/SettingsPanel.tsx`：provider 增删改（协议、base_url、model、context_window、
  max_output、cost_class、超时）、active 选择、workspace、session 预算、system prompt；
  “测试连接”；密钥输入（写入后只显示“已配置”，不回显）；主密码初始化/解锁/锁定。
- 主界面：发送后显示“运行中”，终态消息一次出现；取消按钮接 `CancelRun`。
- `ApprovalCard` 接入 `witcode://approval-requested`，提交 `approval_answer`；
  拒绝理由走现有 `RejectionInput`。
- `mockTransport` 保持可用（无 Tauri 时）；settings 面板在 mock 下可用内存态。
- 不新增 UI 依赖、不做流式渲染。

### 7. 测试与验收

- A：`crates/core/tests/h1_settings.rs`、`h1_secrets.rs`（与 D 的文件边界二选一，本契约把
  `crates/core/tests/h1_*` 全部给 D；A 只写模块内 `#[cfg(test)]` 单测）。
- A：`crates/llm/tests/h1_anthropic.rs` 给 D；A 在 `anthropic.rs` 内写解析/映射单测。
- B：`crates/engine/tests/h1_engine.rs` 给 D；B 在模块内写单测 + 一个 `fake_log`。
- C：UI 组件测试放 `ui/src/settings/*.test.tsx`；Rust 命令层测试放 `src-tauri/src/` 内。
- D：
  - `h1_anthropic.rs`：tiny_http mock `/v1/messages`，覆盖 complete、SSE、tool_use、
    401/429、usage 映射、tool_result 回传形状、错误脱敏。
  - `h1_settings.rs`：默认值、原子写、校验拒绝、密钥键拒绝、roundtrip。
  - `h1_secrets.rs`：初始化/解锁/错误密码/篡改/无明文/换密码/删除/非确定性 nonce。
  - `h1_engine.rs`：脚本化 `ModelAdapter`（无网络）跑通：
    用户消息→assistant 文本→`turn/completed`；tool_call→审批拒绝→结果回传→下一轮；
    审批通过→工具真实写文件；取消；预算 Stop；max_steps；usage/recorded。
  - `data/acceptance/H1/accept.sh|ps1` → 最终输出 **`H1 ACCEPTANCE PASSED`**；
    包含 fmt/clippy/workspace tests/UI vitest/UI build/上述 e2e。
- 手工验收（主代理）：`just dev` 打开窗口，配置本地 mock/真实 provider，发消息得到回复，
  触发一次写文件审批并批准，确认事件/投影/用量落盘。

### 8. 文件归属（并行 4 代理）

- **A（provider + settings + secrets）**
  - 可改：`crates/llm/src/anthropic.rs`（新）、`crates/llm/src/lib.rs`、`crates/llm/Cargo.toml`、
    `crates/core/src/settings/**`（新）、`crates/core/src/secrets/**`（新）、
    `crates/core/src/lib.rs`、`crates/core/Cargo.toml`、root `Cargo.toml`（workspace deps）、
    `tmp/h1/a/**`。
  - 禁改：`crates/engine/**`、`src-tauri/**`、`ui/**`、`crates/core/tests/**`。
- **B（engine）**
  - 可改：`crates/engine/**`（新）、`tmp/h1/b/**`。
  - 禁改：其余全部（尤其 root `Cargo.toml`、`crates/core/**`）。
- **C（Tauri + UI）**
  - 可改：`src-tauri/Cargo.toml`、`src-tauri/src/**`、`src-tauri/capabilities/default.json`、
    `ui/src/**`、`ui/package.json`（仅必要 script 不动依赖）、`tmp/h1/c/**`。
  - 禁改：`crates/**`、root `Cargo.toml`。
- **D（测试/验收）**
  - 可改：`crates/llm/tests/h1_anthropic.rs`（新）、`crates/core/tests/h1_settings.rs`、
    `crates/core/tests/h1_secrets.rs`（新）、`crates/engine/tests/h1_engine.rs`（新）、
    `data/acceptance/H1/**`、`tmp/h1/d/**`。
  - 禁改：所有 `src/**` 实现文件、`ui/**`、`src-tauri/**`、root `Cargo.toml`。

### 9. 依赖与风险

- 新依赖：`argon2`、`chacha20poly1305`、`zeroize`、`base64`、`getrandom`（A 统一加 workspace 版本）。
- H1 不做 token 流式渲染；`complete()` 期间 UI 只显示运行态。
- H1 不接 L2/L3 真实摘要；长会话只做 L0/L1，`ContextPolicy` 的 L2 触发保留但不执行。
- 密钥文件加密不防“已解锁会话内的恶意同进程代码”；进程内仍以明文存在于内存，靠 zeroize 缩短生命周期。
- Windows 文件权限非 0600 语义，作为残余风险记录。
- 真实 provider 的网络/计费行为无法在 CI 全量验证；CI 用 mock server，手工验收用真实 key。

## H1 实施记录（2026-12-07）

- 新增 `crates/engine`（`witcode-engine`）：`SessionLog`、`EngineConfig`、`Engine::{new,run_turn,cancel,is_running}`、`TurnOutcome/TurnTermination`；turn 循环串起 `derive_messages` → 预算检查 → `adapter.complete` → `message/assistant` → `usage/recorded` → 工具审批/执行 → `message/tool` → 终态。
- 预算 fail-closed：成本表不可计算时首轮即 `BudgetStop`；provider 无 usage 时按调用前估算生成 `UsageRecord{source:Estimated}` 入账；计量/序列化/落账失败统一 `budget/action(Stop)` + `turn/aborted(budget)`。
- 工具：只读白名单 `read_file/glob/grep/shell_recall` 放行，其余（含未知工具，默认 `FsWrite`）走 `ApprovalService::evaluate`；拒绝会写 `message/tool`（含 `已拒绝，不要重试`）回到模型；`Abort` 终止 turn；越界写默认拒绝（`external_write_gate=None`）。
- 上下文：L0 超阈值 offload + `context/offloaded`，L1 按策略清理 + `context/cleared` + `context/cache_break`；H1 不执行 L2/L3。
- Anthropic adapter：`/v1/messages`、`x-api-key` + `anthropic-version: 2023-06-01`、system 顶层、tool_use/tool_result 映射、SSE 聚合、usage（cache 字段）映射、401 不重试、429/5xx 重试、错误 token 脱敏。
- settings：`settings.json` 原子写、严格校验、递归密钥键拒绝；`PricingConfig`（四个单价 + currency + version，默认全 0）驱动宿主 `PriceTable`，UI 在“有 USD 预算但单价全 0”时警告。
- secrets：`secrets.enc.json` v1，Argon2id(65536,3,1) + XChaCha20-Poly1305，AAD 绑定 header，每次保存新 salt/nonce，Unix 0600，zeroize，错误不泄露密码/key；错密码与篡改统一 `UnlockFailed`。
- Tauri：`settings_get/save`、`secrets_status/initialize/unlock/lock/set_api_key/clear_api_key`、`provider_test`、`approval_answer`；`submit_intent` 先校验 provider/key/engine 再落 `message/user`，后台 `run_turn`；`CancelRun` 先唤醒审批等待再置取消位。`HostSessionLog` 持久化→投影→广播；`HostAuditSink` 写 `approval/asked|decided`；`UiAnswerer` 经 `witcode://approval-requested` 与 `approval_answer` 配对，超时=Unavailable、取消=Cancelled。
- UI：设置面板（provider/协议/base_url/model/窗口/超时/单价/币种/版本/system prompt/session 预算/主密码/密钥/连接测试）、运行横幅与取消、审批卡接线；密钥写入后清空输入且不回显；mock 模式保留。
- 验收：`bash data/acceptance/H1/accept.sh` → **`H1 ACCEPTANCE PASSED`**（fmt/clippy/workspace tests、h1_anthropic 8、h1_settings 19、h1_secrets 12、h1_engine 8、UI 73 tests + build、src-tauri check）。
- 偏差：`LlmErrorKind` 无 `InvalidRequest`，400/422 映射为 `HttpStatus`；锁定 session 的变更返回 `NotInitialized`（无 `Locked` 变体）；审批卡的 edit diff 由宿主从 `args_summary` 合成（引擎不提供完整正文）；`approval_answer` 仅接受 session scope；宿主 `sandbox=None`（`sandbox_exec` fail-closed，`shell_exec` 走 PTY 且必须审批）。
- 残余：未接 P11 claim/自动恢复；L1 每 step 重新派生可能重复写 `context/cleared`；并发两次发送可能产生孤儿 `message/user`（第二次 `TurnInProgress`）；Windows 密钥文件无 0600 语义；真实 provider 需手工验收。
- 手工端到端（2026-12-07，`just dev` + 本地 mock OpenAI）：设置 provider/单价 → 初始化并解锁密钥库 → 写入 key（不回显）→ 发送消息 → `write_file` 审批卡 → 批准 → 工具真实写文件 → 第二次模型调用 → 最终回复；事件链与 usage 成本（0.0002 USD，user-v1 价表）验证通过。审批等待期间投影会短暂显示“结果缺失（interrupted）”，结果到达后恢复。“保存并测试连接”按钮在自动化下未触发，需人工确认。

# P20 / S1：流式输出契约（decision 0022）

## 背景

S1 的目标是让模型回复逐 token 出现在桌面端对话里，工具调用参数逐步出现，取消能立刻中断流。约束来自接手文档 §5：

- 事件日志是唯一真源，`SessionStore` 只接受 `domain="session"`；
- `derive_messages` 只认 `message/user|assistant|tool`；
- 投影 `ProjectionHub.apply` 每次全量重派生，不能每个 token 写一条事件；
- 不引入 tokio/async（decision 0006：同步阻塞 + 迭代器）。

## 决策（路线 B）

流式增量走**独立非持久通道**，最终消息照旧落日志：

```
ModelAdapter::stream()  ──StreamEvent──►  Engine 累积 + 节流
                                             │
                                             ├─ StreamSink::on_text_delta
                                             ├─ StreamSink::on_tool_args_delta
                                             └─ StreamSink::on_stream_end
                                                     │
                              HostStreamSink ──emit──► Tauri event
                                                     │
UI 内存态 streaming tail ◄── witcode://stream-delta / stream-end
                                                     │
                        message/assistant 落投影 ────┴──► 清空尾巴，切回投影真源
```

### 引擎侧

`crates/engine/src/stream.rs`：

```rust
pub trait StreamSink: Send + Sync {
    fn on_text_delta(&self, session_id: &str, turn_id: &str, step: u32, delta: &str);
    fn on_tool_args_delta(
        &self, session_id: &str, turn_id: &str, step: u32,
        index: u32, name: Option<&str>, delta: &str,
    );
    fn on_stream_end(&self, session_id: &str, turn_id: &str, reason: &str);
}
```

- 所有方法返回 `()`：流式是展示通道，宿主 emit 失败不能把 turn 变成错误。
- `EngineConfig.stream_sink: Option<Arc<dyn StreamSink>>`。
- 仅当 `stream_sink.is_some() && adapter.capabilities().streaming` 时走 `adapter.stream()`；
  否则保持 `complete()`，非流式行为逐字节不变。
- 文本按"累积 ≥ 32 字符或距上次 flush ≥ 25ms"节流；工具参数分片直接透传；
  流结束、遇到工具调用、Usage、Done 时强制 flush 剩余文本。
- 取消响应：`adapter.stream()` 的阻塞迭代器交给 pump 线程，经 `mpsc` 转发事件；
  turn 线程以 `recv_timeout(25ms)` 轮询 `slot.is_cancelled()`。取消时立即 drop
  receiver、flush 已缓冲文本、回调 `on_stream_end(..., "cancelled")`，再走既有
  `turn/aborted {reason:"user"}`；worker 线程在下次 send 失败或迭代器结束/空闲超时后
  自行退出（不 join，避免再次阻塞）。残余：被取消连接的 TCP 读可能直到 provider
  下一个事件或 `stream_idle_timeout` 才真正关闭，但 turn 与 UI 已在 25ms 内回到空闲。
- 流内 `StreamEvent::Error` 视为 `LlmError`，走既有 `model_error` 分支（错误经
  `sanitize_error`：去换行、截断 500 字符）。
- 聚合结果组装成等价 `ChatResponse`，`message/assistant` 仍只写一次，
  `usage/recorded`、审批、工具执行、`turn/completed` 顺序不变。
- 每个走过流式的 step 恰好一次 `on_stream_end`，reason 取
  `completed|cancelled|error`（预算/审批/步数等终止发生在模型流正常结束之后，
  由投影状态与 `message/assistant` 清理 UI 尾巴；UI 容忍未知 reason）。
- 流内取消时先 flush 已缓冲文本再发 `cancelled`；握手阶段
  `LlmErrorKind::NotImplemented` 回退 `complete()` 且不产生任何 sink 回调。

### 宿主侧

- `witcode://stream-delta` payload：
  `{ sessionId, turnId, step, textDelta?, toolCallIndex?, toolName?, toolArgsDelta? }`
- `witcode://stream-end` payload：`{ sessionId, turnId, reason }`
- 不新增 Tauri command（避免 ACL 三处同步），只用 `emit`。
- `DesktopState.stream: Arc<StreamBridge>` 参照 `ApprovalBridge` 的 attach 模式；
  emit 失败只记 stderr。
- `settings.streaming_enabled`（默认 `true`）决定 `ensure_engine` 是否挂 sink。

### UI 侧

- `ui/src/lib/stream.ts`：严格 normalize（非法 payload 丢弃，fail-closed），
  按 turnId/step 累积文本与工具参数。
- `sessionManager` 维护 `streaming: StreamingTail | null`，只在内存：
  跨会话 delta 忽略；以下任一情况清空——收到匹配且 reason 为
  `cancelled`/`error`/未知值的 `stream-end`、投影里 assistant 消息数量增加、
  会话状态离开 `running`、切换/新建会话、resync。匹配的
  `stream-end(completed)` 不清尾巴：引擎紧接着写入 `message/assistant`，
  尾巴保留到投影消息落地再被替换，避免中间闪空/闪回“正在工作”。
- `ChatView` 在 turns 之后渲染尾巴（`data-streaming="true"`、
  `.chat-message-streaming`），有文本时隐藏"正在工作"三点指示器，并保持贴底滚动；
  当最后一条可见投影消息已是完整的 assistant 最终回复（无 tool_calls）时也隐藏三点，
  避免 `message/assistant` 已落地而 `turn/completed` 尚未到达的短窗口里闪一下指示器。
- 设置「常规」页新增「流式输出」开关；`vite dev` 的 mock transport 也按契约
  分块发 delta，保证纯前端可演示。

## 不做

- 流式 delta 不进日志（不进 SessionStore / SQLite / JSONL / ProjectionHub）；
- 不改 `SessionStore` 的 domain 校验与 `derive_messages` 事件白名单；
- 不引入 async 运行时；
- 不削弱审批/沙箱 fail-closed；
- 不做多通道并行流（伙伴调用仍走 `complete()`）。

## 验收

见 `data/acceptance/P20/accept.sh`：fmt/clippy/workspace tests、`p20_stream`、
`p20_stream_adapter`（真实 `OpenAiCompatibleAdapter` 对本地 SSE mock 的引擎端到端，
验证 `stream:true` 请求、delta 顺序、usage 与单次 `message/assistant`）、
P19 回归、UI lint/typecheck/test/build、src-tauri 串行测试、`p4_acl`。
人工验收：设置 provider → 发长回复 → 逐词出现 → 中途取消 → 状态回 idle 且消息不重复。

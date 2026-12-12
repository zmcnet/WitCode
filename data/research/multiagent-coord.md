# 多智能体编排框架的通信与协作语义调研（供 WitCode 伙伴/子代理契约取经）

调研日期：2026-12-06。只读源码与公开文档，未执行任何仓库代码。
本文只提取与 WitCode 三个正交能力相关的内容：**伙伴（顾问型 Agent）**、**子代理消息投递**、**SessionSnapshot 持久化**，外加终止条件、写冲突与预算护栏。

**固定版本（可复核）**

| 框架 | 仓库 | HEAD | 提交时间 |
|---|---|---|---|
| LangGraph | langchain-ai/langgraph | `c3c96ae` | 2026-12-06T10:17:56Z |
| AutoGen | microsoft/autogen | `8390985` | 2026-11-12T10:19:33Z |
| CrewAI | crewAIInc/crewAI | `4a8b2e5` | 2026-12-04T19:03:48-03:00 |
| MetaGPT | geekan/MetaGPT | `11cdf46` | 2026-01-21T18:12:32+08:00 |

本地只读副本：`C:\Data\work\agent\WitCode\tmp\multiagent-{langgraph,autogen,crewai,metagpt}\repo`。

---

## 0. 结论先行

1. **四个框架没有一个把"顾问型 Agent"当成独立一等公民**。最接近的是 AutoGen 的 `HandoffTermination` + `Swarm`（把控制权交给另一个 agent）与 CrewAI 的 `AskQuestionTool`（同步问同事），但两者都返回**纯字符串**、无结构化裁决、无并发咨询汇总。WitCode 的 `PartnerConsultResult` 反而是四者中最严格的，只缺**请求侧契约**（幂等、截止时间、预算、快照冻结）与**汇总语义**。
2. **唯一值得整套照抄的是 AutoGen 的终止条件对象模型**：`TerminationCondition` 抽象 + `__and__`/`__or__` 组合子 + 每次评估返回带证据的 `StopMessage` + 触发后必须 `reset()` 的一次性语义。WitCode 规格书 v1 里 `termination_conditions: string[]` 是明显的弱项（并行产出的 `SPEC-v2.md` §5.2 已改为结构化，本文 §6.4 给出可执行的条件树与恢复语义）。
3. **消息投递做得最严谨的是 AutoGen 与 LangGraph，而不是 CrewAI/MetaGPT**。AutoGen 有 per-agent 串行队列、FIFO 锁、RPC vs 发布两种投递、竞争发言者 join 屏障；LangGraph 有 superstep 屏障 + 写前日志 + 中断/恢复。CrewAI 的"delegation"其实是**同步递归函数调用**，没有队列与 ack；MetaGPT 是**广播 + 动作类型订阅**，死信只打日志。
4. **持久化最完整的是 LangGraph**：`checkpoint_ns` 命名空间树、`pending_writes` 写前日志、`source: input|loop|update|fork` 元数据、`durability: sync|async|exit`、`get_state_history` 时间旅行、`copy_thread`/`prune`。WitCode 的 `SessionSnapshot` 应拆成「不可变快照 + 追加式事件日志 + 按命名空间的检查点」，并补 `checkpoint_ns = agent:<id>`。
5. **最大共性风险**：所有框架的"恢复"都会**重放未完成节点的全部前置逻辑**（LangGraph 明说节点从头重跑、副作用必须幂等）。WitCode 的子代理会改工作区，必须采用**写前记录 + 副作用幂等键 + 恢复时版本校验**，否则恢复 = 重复写文件。

---

## 1. LangGraph

### 1.1 调用形态（顾问位置）

LangGraph 没有伙伴概念；顾问位置由 **subagent-as-tool** 或 **handoff** 承担。官方多智能体文档把 supervisor 描述为"主 agent 把专家当工具，所有路由都经过主 agent"，并明确 subagent"按设计无状态"（stateless by design），上下文由主 agent 持有、worker 每次全新开始。这正好证明 WitCode 的伙伴定位可行：**无状态不是缺陷，是可隔离性**。

`Send`/`Command(goto=...)` 支持一次向同一节点扇出多份独立输入（map-reduce 模式，`libs/langgraph/langgraph/types.py:811`），可作为"同一决策点并发咨询 N 个伙伴"的编排原型；但 `Send` 的返回值仍汇入主图 channel，**没有 per-consultant 的结果槽**。

### 1.2 消息投递语义

- **BSP/superstep 屏障**：一个 superstep 内所有任务并行执行，全部结束后统一 `apply_writes`；写入按 `writes_sort_key(task_path, task_id, idx)` 排序以保证确定性重放（`libs/langgraph/langgraph/pregel/_algo.py:254`）。
- **冲突检测**：`LastValue.update` 在一个 step 内收到多于一个值直接抛 `INVALID_CONCURRENT_GRAPH_UPDATE`，提示改用带 reducer 的 `Annotated` key（`libs/langgraph/langgraph/channels/last_value.py:47`）。这是"乐观并发 + 显式 reducer"的组合。
- **pub/sub**：`Topic` channel 支持 `accumulate=false`（每 step 清空）与 `true`（跨 step 累积），另有 `NamedBarrierValue` 等全部命名值到齐才放行（`channels/topic.py`、`channels/named_barrier_value.py`）。
- **寻址**：`checkpoint_ns` 给每个子图独立命名空间；父图与子图各自有 checkpointer（`Checkpointer = None|bool|BaseCheckpointSaver`，`types.py:111`，`False` 显式禁用、`None` 继承）。
- **无超时/死信概念**；`TimeoutPolicy` 只有 `run_timeout`（硬墙钟）与 `idle_timeout`（无进展），且注明依赖 asyncio 取消、同步阻塞代码不生效（`types.py:531-556`）。

### 1.3 写冲突

工作区写冲突不是 LangGraph 的职责；它只保证**状态 channel** 的写冲突检测。文件层面靠节点自己实现。决策：WitCode 不能只抄 channel 语义，资源锁要自建（见 §5.3）。

### 1.4 终止条件与失败恢复 ⭐

- `RetryPolicy` 是**按节点**配置的具名元组：`initial_interval/backoff_factor/max_interval/max_attempts/retry_on`，`retry_on` 接受异常类、异常类序列或判定函数（`types.py:497`）。
- 终止靠 `recursion_limit`（纯计数，超限抛错，`main.py:3118`），没有领域语义的终止对象。
- **`interrupt()`**：在节点内抛出 `GraphInterrupt`，必须配 checkpointer；恢复用 `Command(resume=...)`，值即 `interrupt()` 的返回值。关键语义（官方 interrupts 文档原文）：
  - "The node restarts from the beginning of the node where the `interrupt` was called"——**整个节点从头重跑**；
  - "Side effects called before `interrupt` must be idempotent"；
  - "Do not wrap `interrupt` calls in try/except"；
  - 同一节点多个 interrupt 按**调用顺序**匹配恢复值，故不能有条件跳过；并行分支要按 `interrupt_id` 映射。
  - `Interrupt` 对象带 `id` 与 `response_schema`（JSON Schema），恢复值会被 schema 校验（`types.py:663-703`）。
- **写前日志**：任务执行时先用 `put_writes` 落盘（`pregel/_loop.py:484`），恢复时 `_reapply_writes_to_succeeded_nodes` 把已落盘写回已成功节点，避免重跑已完成的兄弟任务；只有未写完成的节点会重跑。
- **人工中断可持久化**：`StateSnapshot.interrupts` 与 `PregelTask.interrupts` 一起进快照，读最新状态时只含**仍待回答**的 interrupt（`types.py:784-808`）。

### 1.5 预算护栏

只有 `recursion_limit` 与节点级 `RetryPolicy`；无 token/费用预算。缓存用 `CachePolicy(key_func, ttl)`（`types.py:600`），可减少重复调用但不算预算。

### 1.6 持久化 ⭐

- `BaseCheckpointSaver` 接口：`get_tuple/list/put/put_writes/delete_thread/delete_for_runs/copy_thread/prune`（`libs/checkpoint/langgraph/checkpoint/base/__init__.py:200+`）。
- `Checkpoint` 结构：`v/id/ts/channel_values/channel_versions/versions_seen/updated_channels`；`id` 单调递增可排序（`base/__init__.py:91`）。
- `CheckpointMetadata.source` 闭集 `input|loop|update|fork`、`step`（input 为 -1）、`parents` 命名空间映射、`run_id`（`base/__init__.py:37-70`）。
- **Durability 三档**：`sync`（下个 step 前同步落盘）、`async`（下个 step 执行期间异步落盘）、`exit`（仅退出时落盘）（`types.py:100-106`）。文档建议生产用持久 saver，并提示 checkpoint 体量会推高延迟与存储成本、需要 prune。
- 消息 reducer `add_messages` 按 `id` 合并：同 id 覆盖、`RemoveMessage` 墓碑、`REMOVE_ALL_MESSAGES` 清空，批处理不变式（`graph/message.py:74-97`、`pregel/_messages.py:451`）。这是 `SessionSnapshot.history` 增量持久化的直接参考。

---

## 2. AutoGen

### 2.1 调用形态（顾问位置）

没有顾问；`HandoffMessage` + `Swarm` 是"移交控制权"。Swarm 的 `select_speaker` **只认最后一条 handoff 的 target**，恢复时若 target 不在参与者里就报错，并给出"用新的 HandoffMessage 续跑"的修复指引（`teams/_group_chat/_swarm_group_chat.py:44-73, 87-100`）。`HandoffTermination(target=...)` 把"等待某人接手"变成一种终止原因（`conditions/_terminations.py:313`）。

`AskQuestion` 类工具不存在——问题通过 `HandoffMessage`/文本完成，**返回不带结构**。

### 2.2 消息投递语义 ⭐

- **两种投递**：`send_message` 是 RPC（`is_rpc=True`，等待对端 `on_message` 返回值，捕获异常），`publish_message` 是发布订阅（`is_rpc=False`，入全局队列后后台分发，不等待）。二者都有 `CancellationToken`（`_single_threaded_agent_runtime.py:332-430`）。
- **订阅即过滤**：`Subscription` 协议 = `id/is_match(topic_id)/map_to_agent(topic_id)`；`TypeSubscription` 按 topic **type** 完全匹配，并用 topic **source** 作为 agent key（`_type_subscription.py:39-55`），因此同一 type 的不同来源路由到不同实例。`DefaultSubscription` 是 `topic_type="default"` 的语法糖。
- **无订阅者不报错**：`_process_publish` 拿到 `recipients` 后逐个投递，空集合直接结束（`_single_threaded_agent_runtime.py:557-575`）——**没有死信队列**，只在事件日志里留下痕迹。
- **轮次边界**：群聊 manager 用 `sequential_message_types=[GroupChatStart, GroupChatAgentResponse, ..., GroupChatReset]` 标记必须串行的消息类型，`SequentialRoutedAgent` 用一个 **FIFO 锁**保证这些类型按到达顺序处理（`_sequential_routed_agent.py:38-60`）。其它类型（如聊天事件）走并发路径。
- **竞争发言者屏障**：`_active_speakers` 数组记录并发发言者，收到一个响应只移除自己，**全部清空后**才评估终止与选下一个 speaker（`_base_group_chat_manager.py:152-193`）。这就是"tool batch 结束后的轮次边界"的服务端实现样板。
- **群聊线程**：所有消息进 `_message_thread`，并整体进 `save_state`（`message_thread/current_turn/next_speaker_index/message_buffer`）。天花板是 `max_turns`，与终止条件并行检查（`_base_group_chat_manager.py:214-222`）。
- **pause/resume 是协作式的**：`pause()` 给每个参与者与 manager 发 `GroupChatPause`，靠 agent 自己实现 `on_pause`；文档明说 `cancellation_token.cancel()` 可能留下不一致状态（`_base_group_chat.py:657-723`）。

### 2.3 写冲突

无。全部 agent 共享同一个 runtime 对象图，状态靠各自 `save_state`。

### 2.4 终止条件 ⭐⭐（本调研最重要的可复用设计）

```python
class TerminationCondition(ABC):
    terminated: bool
    async def __call__(self, messages) -> StopMessage | None
    async def reset(self) -> None
    def __and__(self, other) -> TerminationCondition
    def __or__(self, other) -> TerminationCondition
```

（`autogen_agentchat/base/_termination.py:15-86`，组合子 `__and__`/`__or__` 在 `:79-86`）

- **一次性 + 状态化**：触发后再调用抛 `TerminatedException`；必须 `reset()`。团队在终止后自动 reset 条件与轮次（`_base_group_chat_manager.py:195-222`）。
- **组合语义**：`AndTerminationCondition` 对**所有未终止子条件** `asyncio.gather`（**不短路**，保证证据齐全），任意子条件返回 `None` 则整组不终止，全部返回 StopMessage 才终止并拼接 content/source。`OrTerminationCondition` 全部评估，任一 StopMessage 即终止并拼接（`_termination.py:92-178`）。
- **内置条件覆盖了预算与外部信号**：`MaxMessageTermination`（可含 agent event）、`TokenUsageTermination`（总/入/出三档，从 `message.models_usage` 累加）、`TimeoutTermination`（墙钟）、`ExternalTermination`（外部置位）、`HandoffTermination`、`SourceMatchTermination`、`FunctionCallTermination`、`FunctionalTermination`（任意谓词，**持有 callable，不可序列化**）（`conditions/_terminations.py`）。
- **文档明确要求**：必须始终带一个停止条件，防止无限运行；优先用内置条件，只在特殊场景子类化。
- 终止结果落在 `TaskResult.stop_reason`（`base/_task.py:15`），是可读的原因字符串。

### 2.5 预算

`TokenUsageTermination` 是唯一内建预算；`max_turns` 独立于终止条件，二者都会被检查。MagenticOne 另有 `max_stalls`：`is_progress_being_made=false` 或 `is_in_loop=true` 累加 stall，达到上限进入收尾（`_magentic_one_orchestrator.py:300-400`），并带 `max_json_retries=10` 的 ledger 解析重试。

### 2.6 持久化

- `Agent.save_state/load_state` 返回/接收 JSON 可序列化 Mapping（`autogen_core/_agent.py:49-58`）；团队 `save_state` 汇总所有参与者与 manager 的嵌套字典（`{"agent_states": {name: ...}}`，`_base_group_chat.py:748-796`）。
- 运行时**禁止运行中载入**：`load_state` 时若 `_is_running` 直接 `RuntimeError("The team cannot be loaded while it is running.")`（`:808`）。
- 没有版本号、没有迁移、没有 pruning；自定义 agent 默认空实现。

---

## 3. CrewAI

### 3.1 调用形态（顾问位置）

`allow_delegation=True` 时给 agent 挂两个工具：`DelegateWorkTool`（派活）与 `AskQuestionTool`（问同事）。schema 都是 `{task|question, context, coworker}`，**`_execute` 返回 `str`**：新建一个 `Task(description=task, agent=selected, expected_output="manager_request")`，然后**同步调用** `selected.execute_task(...)`（`tools/agent_tools/base_agent_tools.py:66-122`）。工具描述要求"share absolutely everything you know, don't reference things"（`translations/en.json:58-59`）——把上下文传递交给模型，而不是框架。

- 无结构化返回（纯文本塞回调用方 tool result）。
- 无 ack、无队列、无超时：慢同事直接阻塞调用方整个 query loop。
- **无递归深度限制**：只有每 agent `max_iter`（默认 25，`agents/agent_builder/base_agent.py:285`）与 `max_iter*10` 的 `max_method_calls`（`agents/agent_executor.py:281`），A 派 B、B 派 A 的互相递归只受迭代数兜底。
- hierarchical 模式的 manager 是**特殊 agent**：强制 `allow_delegation=True`、必须没有自有工具、由 crew 注入派活工具（`crew.py:1540-1576`）。

### 3.2 消息投递语义

没有消息队列这一层。并行只有两种：

- `async_execution=True` 的 task 用 `asyncio.create_task` / `execute_async` 预启动，但**必须以最多一个异步任务收尾**，且异步任务不能把其它异步任务当 context（`crew.py:800-880`）。
- `kickoff_for_each` 对输入列表逐项执行。

task 间"上下文"是 `context=[task,...]` 静态声明，取 `_get_context` 拼进提示词。没有任何寻址、优先级、TTL、死信。

### 3.3 写冲突

无锁。所有 agent 直接写同一工作区；`Task.output` 与 `output_file` 由框架串行落盘。

### 3.4 终止与失败恢复 ⭐

- 迭代上限 `max_iter` 超限后**强制再问一次 LLM 要最终答案**（`handle_max_iterations_exceeded`，`utilities/agent_utils.py:388`），这是"超限也要产出"的优雅降级，值得抄。
- 工具失败有 `ToolFailurePolicy`（`base_agent.py:288`）。
- 没有可组合终止条件对象；终止靠单 agent 迭代数与 crew 任务列表耗尽。

### 3.5 预算

`max_rpm`（crew 级，agent 继承同一 `RPMController`）+ `max_iter`。无 token/费用预算。

### 3.6 持久化 ⭐（事件溯源式检查点）

- `CheckpointConfig{location, on_events[], provider: Json|Sqlite, max_checkpoints, restore_from}`，默认每 `task_completed` 写一次（`state/checkpoint_config.py:160-195`）。
- 事件类型是巨大的闭集（task/agent/llm/tool/memory/mcp/flow/human_feedback…，同文件 `:9-110`），事件以**有向图节点**存储，边类型 `parent/child/trigger/triggered_by/next/previous/...`（`state/event_record.py`）。
- 恢复 = `restore_from` + `from_checkpoint`，从头重放事件；监听器用 `is_replaying()` 自我抑制副作用（`events/event_bus.py:74-84`）。
- Flow 的 `@human_feedback(message, emit=[...], default_outcome, provider)`：暂停时持久化 `PendingFeedbackContext{flow_id, flow_class, method_name, method_output, emit, default_outcome, execution_uuid, trace_context, method_outputs}`，**跨进程**用 `Flow.from_pending(flow_id)` + `resume(feedback)` 恢复，人工反馈经 LLM 折叠成 `emit` 路由标签（`flow/async_feedback/types.py`、`flow/runtime/__init__.py:1270-1420`）。
- `event_record.py` 用读写锁保护图结构；`max_checkpoints` 写入后裁剪最旧。

---

## 4. MetaGPT

### 4.1 调用形态（顾问位置）

SOP 角色分工，没有顾问。角色通过 `_watch(actions)` 订阅**动作类型**，通过 `send_to` 指定接收者名字/标签（`roles/role.py:284-292, 410-419`）。没有结构化裁决。

### 4.2 消息投递语义

- 全局 `Environment.publish_message` 遍历 `member_addrs`，`is_send_to` 命中则 `role.put_message` 进**私有 msg_buffer**；无接收者只 `logger.warning("Message no recipients")`，仍写入 `env.history`（`environment/base_env.py:175-195`）——**无死信队列**。
- 角色 `_observe` 从 buffer `pop_all()`，按 `cause_by in watch or name in send_to` 过滤，未命中的消息被丢弃；`observe_all_msg_from_buffer=True` 时可保留全部供知晓（`role.py:399-427`）。
- buffer 无上限、无 TTL、无优先级；`is_idle` 全部角色空闲即整体结束（`base_env.py:229-234`）。
- 恢复靠 `latest_observed_msg` 标记 `recovered`，`_observe` 先 `find_news(observed=[latest])` 再退回 buffer（`role.py:179-181, 403-406`）——**按最后观测点去重**，是"至少一次 + 幂等消费"的雏形。

### 4.3 写冲突

无锁；写冲突靠**每项目一个 Git 仓库**，`archive()` 把变更 `add_change` 后 `commit`（`utils/git_repository.py:114-131, 237-246`）。冲突以 Git 的合并语义呈现，不是实时互斥。

### 4.4 终止与失败恢复

- `Team.run(n_round)` 双退出条件：`n_round` 耗尽 或 `env.is_idle`；每轮 `_check_balance()`，费用超预算抛 `NoMoneyException` 中断（`team.py:98-137`）。
- 无终止条件对象、无重试策略、无中断恢复 API；`serialize/deserialize` 把整个 Team `model_dump` 成 `team.json` 再重建（`team.py:59-80`）。

### 4.5 预算

`invest(total)` 设 `cost_manager.max_budget`，只在**每轮开始**检查一次，超限抛异常而非优雅收尾（`team.py:92-100`）。

### 4.6 持久化

全量 JSON + Git 仓库快照；无检查点版本、无 pending 写、无 pruning。

---

## 5. 横向对照

| 维度 | LangGraph | AutoGen | CrewAI | MetaGPT | WitCode 应取 |
|---|---|---|---|---|---|
| 顾问调用是否无状态 | 子代理设计上无状态 | handoff 共享线程（有状态） | 同步调用、共享 crew 记忆（有状态） | 角色长期存活（有状态） | **无状态 + 冻结快照** |
| 返回是否结构化 | 自定义 | `HandoffMessage`/`StopMessage` | 纯字符串 | 无 | **JSON Schema 严格校验** |
| 并发咨询汇总 | `Send` 扇出，无结果槽 | `_active_speakers` join 屏障 | 无 | 无 | **Panel + quorum + dissent** |
| 轮次边界 | superstep 屏障 | FIFO 锁 + join 屏障（样板） | 无（同步阻塞） | 无（轮询 buffer） | **after_tool_batch 队列** |
| 超时 | `TimeoutPolicy`（协作取消） | `CancellationToken` | 无 | 无 | **deadline + 协作取消** |
| 死信 | 无 | 无（空订阅静默） | 无 | 仅日志 | **DLQ + 结构化拒绝原因** |
| 写冲突 | channel 单值检测 + reducer | 无 | 无 | Git 合并 | **资源租约 + 版本校验** |
| 可组合终止条件 | 仅 `recursion_limit` | ✅ `&` / `\|` 树 + StopMessage | 仅 `max_iter` | `n_round`+idle | **条件树 + StopReason** |
| 断点恢复 | ✅ checkpoint + pending writes | `save_state`（禁止运行中载入） | ✅ 事件重放 + `is_replaying` | 全量 JSON | **checkpoint + 重放抑制** |
| 人工中断 | ✅ `interrupt`/`Command(resume)` | `HandoffTermination` + pause | ✅ `@human_feedback` + `from_pending` | 无 | **interrupt 栈 + resume 令牌** |
| 预算 | 无 | token 终止条件 | `max_rpm` | 每轮预算检查 | **预留-结算账本** |

---

## 6. 对 WitCode 的具体建议

### 6.1 伙伴契约（补请求侧与汇总，不改"无状态/不写工作区"）

规格书 v1 的 3.5 只定义了返回结构。缺的是：**同一决策点的并发去重、截止时间、预算上限、快照冻结、结果校验与降级、失败顺延的可审计记录**。以下均为类型层草案（沿用规格书的 `Step`/`ArtifactRef`/`Usage`，`SnapshotRef`/`EvidenceRef`/`BlobRef`/`EventCursor` 为本文新增）。与并行产出的 `SPEC-v2.md` 的对齐关系见 §7.1。

```ts
// partner/contract.ts
export type Verdict = 'approve' | 'reject' | 'conditional' | 'insufficient_info'

export interface RiskFinding {
  description: string
  severity: 'low' | 'medium' | 'high'
  evidence?: EvidenceRef[]        // 让 verdict 可核验，抑制空话
}
export interface EvidenceRef {
  path: string
  startLine?: number
  endLine?: number
  excerpt?: string
  snapshotDigest: string          // 证据必须锚定到冻结快照
}

export interface ConsultRequest {
  consultId: string               // UUID，重试复用
  decisionPointId: string         // 同一决策点（如 "write:src/core/session.ts"）用于折叠并发
  partnerId: string
  question: string
  snapshot: SnapshotRef           // { snapshotId, digest } —— 冻结，不带可变引用
  scope: { paths: string[]; diffRef?: string; profileDigest: string }
  deadlineMs: number              // 单次咨询硬截止
  budget: { maxTokens: number; maxUsd: number }
  locale?: string
}

export interface ConsultResult {
  verdict: Verdict
  guidance: string
  risks: RiskFinding[]
  confidence?: number             // 0–1，可缺省
  assumptions?: string[]          // 结论依赖的假设，供主代理复核
  blocking?: boolean              // 该伙伴主观认为"不应继续"（软建议，不拦工具）
  requestedInfo?: string[]        // verdict=insufficient_info 时缺什么
}

export type ConsultStatus =
  | 'ok' | 'timeout' | 'unavailable' | 'invalid_output'
  | 'budget_exhausted' | 'cancelled'

export interface ConsultEnvelope {
  request: ConsultRequest
  partnerId: string
  profileId: string
  profileDigest: string
  snapshotDigest: string
  transport: 'primary' | 'fallback'   // 顺延必须留痕
  attempt: number
  status: ConsultStatus
  result?: ConsultResult
  usage: Usage
  startedAt: string
  endedAt: string
  validationErrors?: string[]
}

export interface ConsultPanel {
  decisionPointId: string
  quorum: { kind: 'any' | 'majority' | 'all'; min: number }
  quorumMet: boolean
  envelopes: ConsultEnvelope[]
  synthesis?: {
    verdict: Verdict
    guidance: string
    dissent: string[]            // 少数派意见必须保留
    blockingRisks: RiskFinding[]
  }
}

export interface PartnerBroker {
  consult(req: ConsultRequest, signal: AbortSignal): Promise<ConsultEnvelope>
  consultPanel(
    reqs: ConsultRequest[],
    opts: { quorum: ConsultPanel['quorum']; panelDeadlineMs: number },
    signal: AbortSignal,
  ): Promise<ConsultPanel>
}
```

硬性规则（建议写进 `advisor_policy` 段与 broker 实现）：

1. **并发上限来自配置**（3.5 的 1-N），超出排队而非拒绝；同一 `decisionPointId` 的第二次咨询在首个未完成时返回同一 panel 句柄（去重）。
2. **降级不失败**：`timeout/unavailable/invalid_output` 都返回 envelope，由主代理决定是否 `insufficient_info` → 问用户。绝不让咨询异常打断工具批次。
3. **校验**：`result` 走严格 JSON Schema；至多一次"修复重试"；`verdict` 与 `risks[].severity` 越界即 `invalid_output`。
4. **顺延链**：按 tags 过滤 → description 排序 → `transport:'fallback'`，与 3.4 故障接力共用重试器；每次顺延都记录，便于解释"为什么是这个伙伴"。
5. **预算**：每次咨询独立 `maxTokens/maxUsd`，超出即 `budget_exhausted`，计入会话总预算。
6. **伙伴无工具、无写权限**：broker 只给它 `SnapshotRef` 的只读展开 + 显式 `scope.paths` 内容；在契约上禁止它返回"补丁"，只返回裁决与证据。

### 6.2 子代理消息协议

规格书 3.6 的 `send_message(to: name, content) -> ack` 需要三处加强：**代数栅栏（防重启后发错）、投递点声明、结构化拒绝 + 死信**。

```ts
// agent/messaging.ts
export type DeliveryClass = 'control' | 'steer' | 'inform'
export type DeliveryPoint =
  | 'after_tool_batch'    // 默认：当前 tool batch 全部结束后
  | 'next_model_call'     // 下一次组装提示词前（steer 用）
  | 'immediate'           // 仅 control（pause/abort/resume），可打断等待

export interface AgentAddress {
  sessionId: string
  agentId: string
  generation: number      // 每次 spawn/resume 递增；旧代发来的消息判 stale
}

export interface Envelope<T = unknown> {
  messageId: string
  seq: number             // 每 (from,to) 单调
  from: AgentAddress
  to: AgentAddress
  class: DeliveryClass
  point: DeliveryPoint
  body: T
  createdAt: string
  ttlMs: number
  correlationId?: string  // 请求-应答配对
}

export type RejectReason =
  | 'unknown_recipient' | 'stale_generation' | 'no_active_turn'
  | 'agent_stopped' | 'inbox_full' | 'not_allowed' | 'expired' | 'duplicate'

export type Ack =
  | { ok: true; status: 'queued'; seq: number; point: DeliveryPoint }
  | { ok: true; status: 'delivered'; seq: number }
  | { ok: false; status: 'rejected'; reason: RejectReason; retryAfterMs?: number }

export interface Inbox {
  enqueue(e: Envelope): Promise<Ack>
  drain(point: DeliveryPoint, limit: number): Envelope[]
  deadLetters(): DeadLetter[]     // {envelope, reason, rejectedAt}
  replayAfterResume(fromSeq: number): Promise<void>
}
```

硬性规则：

1. **只在 `after_tool_batch` / `next_model_call` 投递**；`control` 可 `immediate`（例如 abort 让工具循环在下一个检查点退出），但仍不打断单个工具执行。
2. **FIFO 按 (from,to) 保序**；跨发送者优先级只有 `control > steer > inform`，同级按全局 seq。
3. **有界队列**：`inform` 配额最小，溢出返回 `inbox_full`（含 `retryAfterMs`），由调用方决策；`control` 不丢。
4. **至少一次 + 幂等消费**：`messageId` 去重；`seq` 断档即触发补拉。恢复后重放 `queued` 且未过期的消息，`expired` 进死信。
5. **寻址解析**：`name → AgentAddress` 走注册表，解析失败 `unknown_recipient`；父代理必须带 `generation`，重启后旧引用返回 `stale_generation` 而不是误投。
6. **MVP 保持父子双向**；子-子由父中转时，父的 ack 即子间可达性证明（不做透明路由）。

### 6.3 写冲突与资源租约

`SideEffectDeclaration.resources` 是"目录级 + 资源类型级混合"，需先规范化，再进入租约表。

```ts
// workspace/claims.ts
export type ClaimKind = 'path' | 'glob' | 'resource'
export type ClaimMode = 'read' | 'write'

export interface ResourceClaim {
  kind: ClaimKind
  pattern: string                       // 绝对路径、glob 或 'git'/'network'/'system'
  mode: ClaimMode
}

export interface Lease {
  leaseId: string
  agent: AgentAddress
  claims: ResourceClaim[]
  acquiredAt: string
  expiresAt: string
  heartbeatAt: string
}

export interface ConflictReport {
  overlapping: Array<{ claim: ResourceClaim; heldBy: Lease }>
  resolution: 'queued' | 'reassigned' | 'rebased'
  retryAfterMs?: number
}

export interface ResourceArbiter {
  acquire(agent: AgentAddress, claims: ResourceClaim[], opts: { ttlMs: number; waitMs: number }): Promise<Lease | ConflictReport>
  renew(leaseId: string): Promise<void>
  release(leaseId: string): Promise<void>
  assertFresh(path: string, expected: VersionStamp): Promise<ConflictReport | null>
}

export interface VersionStamp { mtimeMs: number; size: number; sha256: string }
```

规则：

1. **写-写互斥按前缀重叠**：`src/core/` 与 `src/core/session.ts` 视为重叠；`tmp/<taskId>/` 默认独占，跨任务共享需显式 `write` 声明。
2. **读-读共享、读-写并发但带版本戳**；读者拿到 `VersionStamp`，落笔前 `assertFresh`，不匹配即 `rebased` 并让模型重读。
3. 租约有 TTL 与心跳；持有者崩溃由心跳过期自动回收，回收事件进日志（可解释"为什么文件被改"）。
4. **同一资源同一时刻只派一个写者**（规格书 3.6 语义），其余排队，`waitMs` 超时返回 `ConflictReport` 让主代理改派或串行化。
5. 临时工作区 `tmp/<sessionId>/<taskId>/` 由 spawn 时分配，任务结束由主代理汇总后清理。

### 6.4 终止条件与失败恢复

把 `EngineProfile.loop_policy.termination_conditions: string[]` 换成可序列化条件树；硬护栏始终隐式 AND。

```ts
// loop/termination.ts
export type TerminationLeaf =
  | { kind: 'max_rounds'; limit: number }
  | { kind: 'token_budget'; limit: number; scope: 'session' | 'agent' | 'subtree' }
  | { kind: 'cost_budget'; limitUsd: number }
  | { kind: 'wall_clock'; limitMs: number }
  | { kind: 'handoff'; target: string }
  | { kind: 'external'; signalId: string }
  | { kind: 'no_progress'; rounds: number; detector: 'artifact_digest' | 'step_repeat' }
  | { kind: 'text_mention'; text: string }
  | { kind: 'predicate'; expression: string }   // 受限表达式，不进沙箱

export type TerminationNode =
  | { op: 'any' | 'all' | 'not'; children: TerminationNode[] }
  | TerminationLeaf

export interface TerminationPolicy {
  root: TerminationNode
  evaluateOn: 'after_tool_batch' | 'after_round'
  resetOn: 'run_start' | 'resume'
  hardGuards: { maxRounds: number; maxTokens: number; maxCostUsd: number; maxWallClockMs: number }
}

export interface StopReason {
  kind: TerminationLeaf['kind']
  path: number[]                 // 条件树路径，可还原是哪一条触发
  evidence: { message?: string; usage?: Usage; artifactDigest?: string }
  stopMessage: string
  graceful: boolean              // true=可收尾；false=硬中断
}
```

规则：

1. **每轮评估全部叶子（不短路）**，以收集完整证据；`not` 只允许包单叶。
2. 条件**有状态且一次性**，触发后 `reset`（参考 AutoGen）；`resetOn:'resume'` 供"恢复后重新计轮"。
3. **超预算走优雅收尾**（参考 CrewAI `handle_max_iterations_exceeded`）：进入"只读 + 输出总结"模式，再产生 `StopReason{graceful:true}`，而不是直接抛异常。
4. **失败恢复**：每个工具调用的结果**在返回模型的同一 tick 内**落 `pending_writes`（值里带幂等键 `(taskId, toolCallId)`，参考 LangGraph `put_writes`）；恢复时已落写的 task 只回放写入、不重跑，未落写的 task 从头重跑，且重跑前 `assertFresh` 判断文件是否已被半途写过。注意 LangGraph 的写是"执行中"而非"执行前"落盘，崩溃窗口仍在——WitCode 需额外在调用前写一条 `intent` 事件（只记参数与目标路径），供恢复时审计比对。
5. **人工中断**：`interrupt(reason, responseSchema)` 持久化到 interrupt 栈（`interruptId` + 栈深），`resume(token)` 只接受匹配 `interruptId` 的值，schema 校验；同一 task 只允许一个未决中断。
6. 子代理不召集伙伴、不换 Profile（规格书 3.6），其 `TerminationPolicy` 由父在 spawn 时下发，只能**收紧**不能放宽。

### 6.5 预算护栏

```ts
// budget/ledger.ts
export interface BudgetScope { sessionId: string; subtreeRoot?: string; agentId?: string }

export interface Reservation { reservationId: string; scope: BudgetScope; tokens: number; usd: number }

export interface BudgetLedger {
  reserve(scope: BudgetScope, estimate: { tokens: number; usd: number }): Promise<Reservation | { exhausted: true }>
  settle(reservationId: string, actual: Usage): Promise<void>
  release(reservationId: string): Promise<void>
  snapshot(scope: BudgetScope): BudgetSnapshot
}
```

- 预留-结算模型，防止并发子代理把预算透支；`settle` 前的差额一直占用。
- 阈值事件：80% 告警（注入 system 提示"收敛"），100% 触发 `cost_budget` 叶子优雅收尾。
- 咨询走独立子账本，超限即 `budget_exhausted`，不影响执行预算。
- 所有 `Usage` 进事件日志，账单可按 profile/partner/agent 归集（对应 3.7 按 Profile 计费）。

### 6.6 SessionSnapshot 与检查点持久化 ⭐

现状 `SessionSnapshot.history: Message[]` 内联全量历史，恢复成本随会话线性增长，且无法表达"快照对应哪次写入"。建议三分：

```ts
// session/snapshot.ts
export type SnapshotSource = 'consult' | 'engine_switch' | 'failover' | 'restart' | 'user'

export interface SessionSnapshot {
  snapshotId: string
  sessionId: string
  createdAt: string
  source: SnapshotSource
  goal: string
  progressSteps: Step[]
  artifactsRefs: ArtifactRef[]
  openQuestions: string[]
  historyRef: { cursor: EventCursor; upToSeq: number }   // 只存游标，不内联
  digests: { artifacts: string; history: string }
}
```

```ts
// session/store.ts
export type Durability = 'sync' | 'async' | 'exit'

export interface CheckpointKey { threadId: string; checkpointNs: string; checkpointId: string }

export interface CheckpointMeta {
  v: 1
  id: string
  parentId: string | null
  ts: string
  source: 'input' | 'round' | 'update' | 'fork' | 'interrupt'
  step: number
  runId: string
  updatedChannels: string[]
}

export interface PendingWrite { taskId: string; taskPath: string; idx: number; channel: string; valueRef: BlobRef }

export interface SessionStore {
  putCheckpoint(threadId: string, ns: string, meta: CheckpointMeta, values: Record<string, BlobRef>): Promise<CheckpointKey>
  putWrites(key: CheckpointKey, writes: PendingWrite[], taskId: string, taskPath: string): Promise<void>
  getTuple(key: CheckpointKey): Promise<{ meta: CheckpointMeta; values: Record<string, BlobRef>; pendingWrites: PendingWrite[] } | null>
  list(threadId: string, filter: { source?: CheckpointMeta['source'] }, limit: number): AsyncIterable<unknown>
  fork(key: CheckpointKey, newThreadId: string): Promise<CheckpointKey>
  deleteThread(threadId: string): Promise<void>
  prune(threadId: string, strategy: 'keep_latest' | 'keep_n' | 'delete', n?: number): Promise<void>
}
```

SQLite 草案（WAL；大对象走文件 CAS，`blobs.sha256` 引用）：

```sql
PRAGMA journal_mode=WAL;
CREATE TABLE checkpoints(
  thread_id TEXT NOT NULL, checkpoint_ns TEXT NOT NULL, checkpoint_id TEXT NOT NULL,
  parent_id TEXT, v INTEGER NOT NULL, ts INTEGER NOT NULL, source TEXT NOT NULL,
  step INTEGER NOT NULL, run_id TEXT NOT NULL, updated_channels TEXT NOT NULL,
  PRIMARY KEY(thread_id, checkpoint_ns, checkpoint_id)
);
CREATE TABLE checkpoint_blobs(
  thread_id TEXT NOT NULL, checkpoint_ns TEXT NOT NULL, channel TEXT NOT NULL,
  version TEXT NOT NULL, sha256 TEXT NOT NULL, bytes INTEGER NOT NULL,
  PRIMARY KEY(thread_id, checkpoint_ns, channel, version)
);
CREATE TABLE checkpoint_writes(
  thread_id TEXT NOT NULL, checkpoint_ns TEXT NOT NULL, checkpoint_id TEXT NOT NULL,
  task_path TEXT NOT NULL, task_id TEXT NOT NULL, idx INTEGER NOT NULL,
  channel TEXT NOT NULL, sha256 TEXT NOT NULL,
  PRIMARY KEY(thread_id, checkpoint_ns, checkpoint_id, task_path, task_id, idx)
);
CREATE TABLE events(          -- 唯一真源，append-only
  session_id TEXT NOT NULL, seq INTEGER NOT NULL, ts INTEGER NOT NULL,
  kind TEXT NOT NULL, actor TEXT NOT NULL, payload_sha256 TEXT NOT NULL,
  PRIMARY KEY(session_id, seq)
);
CREATE TABLE snapshots(
  snapshot_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, created_at INTEGER NOT NULL,
  source TEXT NOT NULL, up_to_seq INTEGER NOT NULL, digest TEXT NOT NULL
);
CREATE TABLE dead_letters(
  message_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, reason TEXT NOT NULL, rejected_at INTEGER NOT NULL
);
```

规则：

1. **`checkpoint_ns` = `agent:<agentId>`（主代理为 `root`）**，子代理有独立 key 空间，父可枚举但不能写子命名空间（与 LangGraph 一致）。
2. **`sync` 为默认 durability**；`async` 仅用于流式 token 这类可重建数据；`exit` 只用于可完全重放的纯计算节点。
3. 事件日志是唯一真源，checkpoint/snapshot 都是派生投影；`model-visible means logged`。
4. **`fork`** 支撑"从某决策点重试"与伙伴咨询的只读试算；fork 出的 thread 复用父链但独立写入。
5. **恢复入口**：`resume(token)`，`token = {threadId, checkpointNs, checkpointId, interruptId?}`，带 `sessionEpoch` 栅栏；旧 epoch 的 resume 返回 `stale_session`。
6. **保留策略**：`max_checkpoints_per_thread` + 按 `source` 差异化（`round` 可密、`input`/`fork` 可疏）；`interrupt` 检查点永不自动裁剪。
7. 恢复前跑一致性校验：`checkpoint_writes` 全覆盖的 task 才跳过；存在 `pending_writes` 但无对应 blob 的 task 判"不可判定"，重跑并 `assertFresh`。

---

## 7. 与规格书的差异 / 需要修订的字段

| 规格书位置 | 现状 | 建议 |
|---|---|---|
| 3.5 `consult_partner(...)` | 只有入参与返回类型 | 改为 `consult(req: ConsultRequest, signal) -> ConsultEnvelope`，保留 `PartnerConsultResult` 作为 `result` |
| 3.5 并行数量 | 只说 1-N | 补 `decisionPointId` 去重、panel 截止、quorum（默认 `any`，可配 `majority`） |
| 3.6 `send_message(to: name, ...)` | name 定位 | 改 `AgentAddress{agentId, generation}`；ack 改结构化联合类型 |
| 3.6 "pending queue 与 stopped resume" | 只提存在 | 补 TTL、DLQ、溢出策略、重放去重 |
| 4 `EngineProfile.loop_policy.termination_conditions: string[]` | 字符串数组 | 改 `TerminationPolicy` 对象树 + `hardGuards`；Profile schema 升版 |
| 4 `SessionSnapshot.history: Message[]` | 内联全量 | 改 `historyRef` + digest；快照只作咨询/切换/接力输入 |
| 3.7 预算 | 只有配置项 | 补 `BudgetLedger` 预留-结算与 80%/100% 阈值语义 |

### 7.1 与 `SPEC-v2.md`（并行产出）的对齐

`data/SPEC-v2.md` 已吸收本调研的若干结论，落地时以其为准，本文作为细化与论证。冲突点按以下方式合并：

| SPEC-v2 位置 | 已有内容 | 本文补充 / 需合并的差异 |
|---|---|---|
| §5.2 `TerminationCondition` | 纯数据 `max_rounds/token_budget/no_tool_calls/submit_signal/all/any` | 本文叶子是超集：增 `cost_budget/wall_clock/handoff/external/no_progress/text_mention/predicate` 与可选 `not`；`StopReason.path` 为新增，建议采纳；`handoff` 可先落到 `submit_signal` 的特例 |
| §8.3 `AgentMessage` | 已有 `id` 幂等、`deadline_ms`、3 次重试后死信、结构化 ack 原因 | **缺 `generation` 代数栅栏、`DeliveryClass` 优先级、每对端点 `seq`**；建议把 ack 原因补 `stale_generation`/`inbox_full`，并区分 `pause`（边界）与 `abort`（立即） |
| §8.4 写冲突 | glob 资源 + 波次调度 + 越界拦截 | 本文补租约 TTL/心跳、`VersionStamp` 落笔前校验、`ConflictReport` 结构化；建议与波次调度并存：波次定顺序，租约防同波内重入 |
| §9 恢复契约 | claim、孤儿结算、checkpoint/restore/fork、hash 比对 | 本文补 `checkpoint_ns`、`pending_writes` 表结构、`source` 闭集、prune 保留策略；这些是实现 §9 所需的数据形状 |
| §11.1–11.2 预算 | 分层预留-结算、分级动作、fail-closed 记账 | 本文补咨询独立子账本与 `budget_exhausted` 作为咨询降级态（不是异常）；其余以 SPEC-v2 为准 |
| 3.5 `consult_partner` | 保留原签名 `(partner_id, question, snapshot, deadline_ms)` | 建议保持工具名与签名的向后兼容，`ConsultRequest/Envelope` 作为 broker 层内部形状；`deadline_ms` 直接映射 `ConsultRequest.deadlineMs` |

---

## 8. 差异与风险

1. **LangGraph 的图模型对 WitCode 过重**。WitCode 是工具驱动的 ReAct 循环，不是静态图；channel reducer、`StateGraph` 组合、`compile()` 都不必抄。**只抄四件事**：`checkpoint_ns`、写前日志、`interrupt`/`resume`、`durability` 三档。失配点：节点从头重跑要求工具副作用幂等，而文件写在 WitCode 是**非幂等**的——必须用 `assertFresh` + 幂等键补上，不能只靠"请写幂等代码"。
2. **AutoGen 的终止条件是唯一可直接移植的设计，但它的条件对象不可全序列化**。`FunctionalTermination` 持 callable，跨进程恢复会丢；内置条件也不带 `save_state`，进程重启后计数器归零。WitCode 必须让每个叶子都**数据化**（`kind + params`），`predicate` 用受限表达式。
3. **AutoGen 的 pause 是协作式的，且 `CancellationToken.cancel()` 会留下不一致状态**（源码注释自认）。WitCode 的"停止"必须区分：`pause`（边界，可恢复）与 `abort`（立即，标记 checkpoint 不完整，恢复时走校验重跑）。
4. **CrewAI 的 delegation 是同步递归，没有队列、ack、深度限制**。照抄会把"发消息"做成阻塞调用，子代理跑长任务时父代理完全停摆。`max_iter` 默认 25 是**每 agent 每次执行**的预算，不是调用树预算——A↔B 互派仍能打爆。WitCode 需 `max_depth`（建议默认 2）与子树 token 预算。
5. **CrewAI 的检查点是全量事件重放，靠监听器自愿 `is_replaying` 抑制副作用**。任何第三方监听器忘了判断就会重复触发（发通知、调外部 API、写文件）。WitCode 应把"重放抑制"做成宿主强制：重放阶段 `sideEffects: false` 由运行时注入，而不是靠插件自觉。
6. **MetaGPT 的"无接收者仅告警"在编程场景不可接受**：子代理已停止时 `send_message` 静默丢失会让父代理误以为已通知。必须有 `unknown_recipient`/`agent_stopped` 拒绝原因与死信可见性。
7. **MetaGPT 的 `_observe` 按 `cause_by in watch or name in send_to` 过滤**，未命中即丢，且 buffer 无界。WitCode 的订阅应按 `class` + 地址双匹配，且对 `inform` 做上限与 supersede（同 key 新消息折叠旧消息）。
8. **伙伴的共识偏差**：多个伙伴返回 `approve` 不代表正确，尤其同 model family 时相关性极高。所以 `dissent` 必须保留、`quorum` 默认 `any` 而非 `all`（`all` 会因一个 `insufficient_info` 卡死）、`blockingRisks` 单独提级给用户。
9. **快照过期**：伙伴看的是冻结快照，主代理可能在咨询期间已改了另外的文件。`ConsultEnvelope.snapshotDigest` 必须回传，主代理落笔前比对，不一致即视为 `insufficient_info` 重问，而不是直接采纳。
10. **checkpoint 体量与延迟**：LangGraph 文档明说 checkpoint 增长会推高延迟和存储成本。WitCode 每轮都落盘会放大 IO，需 `sync` 只用于"有副作用风险"的边界（工具批次前后、中断），纯推理轮次用 `async` 合批。
11. **共享工作区没有事务**。租约只能防"同时写"，防不了"写到一半崩溃"。恢复时必须用 `VersionStamp` 判断半成品并让模型重做该文件，不能假定文件完整。
12. **MVP 范围风险**：`fork`/时间旅行/条件树表达式这些能力容易被做成第二套 DSL。建议 MVP 只上：`max_rounds`/`token_budget`/`no_progress`/`text_mention` 四个叶子 + `any`/`all` 两种组合，其余后置。

---

## 9. 采纳 / 不采纳清单

**采纳**

- AutoGen：`TerminationCondition` 组合子形态、`StopMessage` 证据、触发后 `reset` 一次性语义、`max_turns` 与条件并行、token 终止条件、MagenticOne 的 stall 检测与 `max_json_retries`。
- AutoGen：`SequentialRoutedAgent` 的 FIFO 锁 + `_active_speakers` join 屏障（作为轮次边界的实现蓝本）。
- LangGraph：`checkpoint_ns`、`pending_writes` 写前日志、`interrupt`/`Command(resume)`、`durability` 三档、`CheckpointMetadata.source` 闭集、`copy_thread`/`prune`、`add_messages` 的 id 合并语义。
- CrewAI：`handle_max_iterations_exceeded` 的优雅收尾、`@human_feedback` 的 `PendingFeedbackContext`（含 `emit` 路由与 `default_outcome`）、`from_pending` 跨进程恢复、`is_replaying` 思路（升级为强制）。
- MetaGPT：`latest_observed_msg` 式恢复去重游标、`watch` 动作类型订阅（映射为伙伴 tags / 子代理 class 订阅）。

**不采纳**

- LangGraph 的 `StateGraph`/channel reducer 全套（过重）。
- CrewAI 的同步 delegation 作为消息层（只作为工具形态参考）。
- MetaGPT 的广播 + 无界 buffer + 仅日志死信。
- AutoGen 的 handoff 共享线程作为伙伴实现（伙伴必须无状态；handoff 留给子代理接管场景）。
- 任何框架的"运行中 `load_state`"（AutoGen 直接禁止；WitCode 统一走 `resume` 令牌）。

---

## 10. 来源清单

- LangGraph：`libs/langgraph/langgraph/types.py`（`Durability` 100、`Checkpointer` 111、`RetryPolicy` 497、`TimeoutPolicy` 531、`Interrupt` 663、`PregelTask` 744、`StateSnapshot` 784、`Send` 811、`Command` 906）；`libs/checkpoint/langgraph/checkpoint/base/__init__.py`（`CheckpointMetadata` 37、`Checkpoint` 91、`BaseCheckpointSaver` 200）；`libs/langgraph/langgraph/pregel/_algo.py`（`apply_writes` 233）；`pregel/_loop.py`（`put_writes` 484、`_resume_loaded_writes` 272）；`pregel/_io.py`（`map_command` 56）；`channels/last_value.py` 47、`channels/topic.py`、`channels/named_barrier_value.py`；`graph/message.py` 74；官方文档 `/oss/python/langgraph/interrupts`、`/persistence`、`/multi-agent`。
- AutoGen：`python/packages/autogen-agentchat/src/autogen_agentchat/base/_termination.py`、`conditions/_terminations.py`、`teams/_group_chat/_base_group_chat_manager.py`（91-222）、`_base_group_chat.py`（657-834）、`_swarm_group_chat.py`（44-113）、`_sequential_routed_agent.py`、`_magentic_one/_magentic_one_orchestrator.py`（300-400）；`autogen-core/src/autogen_core/_subscription.py`、`_type_subscription.py`、`_default_subscription.py`、`_message_context.py`、`_queue.py`、`_agent.py`、`_single_threaded_agent_runtime.py`（332-430、557-575）；官方文档 `/tutorial/termination`、`/tutorial/state`。
- CrewAI：`lib/crewai/src/crewai/tools/agent_tools/{base_agent_tools,agent_tools,delegate_work_tool,ask_question_tool}.py`、`translations/en.json` 58-59、`agents/agent_builder/base_agent.py` 274-290、`agents/agent_executor.py` 227-281、`utilities/agent_utils.py` 375-420、`crew.py`（800-880、1540-1576、1665-1700）、`state/checkpoint_config.py`、`state/event_record.py`、`events/event_bus.py` 74-84、`flow/async_feedback/types.py`、`flow/runtime/__init__.py` 1270-1420、`flow/persistence/base.py`。
- MetaGPT：`metagpt/memory/memory.py`、`metagpt/roles/role.py`（156-181、284-292、399-452）、`metagpt/environment/base_env.py`（175-234）、`metagpt/team.py`（59-137）、`metagpt/schema.py`（`Message.send_to` 239、`cause_by` 241）、`metagpt/utils/git_repository.py` 114-246。

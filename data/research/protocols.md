# WitCode 协议调研：MCP / A2A / ACP / AG-UI

调研日期：2026-12-06
调研方式：官方规范站点与 GitHub raw 直读（经本地代理 `http://127.0.0.1:7890` 抓取），只读文档，未执行任何下载代码。
对照文本：`data/SPEC-v2.md`（v2 草案）、`data/research/*.md`（既有框架调研）。

---

## 0. 版本矩阵与一句话结论

| 协议 | 当前规范版本（抓取时） | 维护方/站点 | 与 WitCode 的关系 |
|---|---|---|---|
| **MCP** | **2026-07-28**（`/specification/latest` 302 到该版）；上一版 2025-11-25 | modelcontextprotocol.io / `modelcontextprotocol/specification` | WitCode 作为 **MCP 客户端（Host）** 接入外部工具与资源 |
| **A2A** | **1.0.0**（前版 0.3.0 / 0.2.6） | a2aproject/A2A，a2a-protocol.org | 只借 **任务/消息/产物/寻址语义**，不做网络实现 |
| **ACP** | v1 稳定；**v2 Preview**（`protocolVersion: 2`） | Zed 主导，agentclientprotocol.com | 借 **审批交互与配置选择器** 的契约形状 |
| **AG-UI** | **1.0**（31 个事件 / 8 族） | ag-ui.com → docs.ag-ui.com | 借 **前端事件流与 snapshot/delta 投影** |

一句话结论：

1. **MCP 已从"有会话的 JSON-RPC"改成无状态、每请求携带能力、服务端反向请求改为 MRTR 的协议**（2026-07-28）。这直接简化 WitCode 的 Rust 客户端：不需要长驻反向请求处理器，但必须做 dual-era（`initialize` legacy）兼容。
2. MCP 明确承认**工具名只在单个 server 内唯一**，聚合方应自行加前缀；且 **tool annotations 不可信**。这正好落在 v2 §3.3 的"贡献点 + 信任"缺口上。
3. A2A 把 **Message（沟通）/ Artifact（产出）/ Task（状态机）** 三者分离，并区分 `contextId` 与 `taskId`；v2 §8.3 的 `AgentMessage.content: string` 缺这三层。
4. ACP 的权限请求是 **"Agent 提选项、Client 只选一个或取消；未知/错误一律不算批准"**；模式（modes）在 v2 被 **config options** 取代，且 **fs/terminal 客户端方法被删除、改用 MCP server**——这是对 WitCode "核心持有 fs/shell + MCP 为唯一扩展工具通道" 的最强外部背书。
5. AG-UI 的 **snapshot 整体替换 / delta 用 RFC 6902 原子应用 / 失配则重同步**，以及"录制交换即可重建 UI 每一刻所见"的设计原则，几乎就是 v2 §2 投影与 §9 日志真源的协议化表达。

---

## 1. MCP（Model Context Protocol）

来源：
- https://modelcontextprotocol.io/specification/2026-07-28 （index / architecture / basic / transports / authorization / tools / resources / prompts / elicitation / sampling / versioning / changelog）
- 规范以 TypeScript schema 为准：`schema/2026-07-28/schema.ts`

### 1.1 版本与范式变化（必须先看）

2026-07-28 是一次**破坏性重构**，changelog 列出的主要变化：

| # | 变化 | 对 WitCode 的含义 |
|---|---|---|
| 1 | 删除协议级会话与 `Mcp-Session-Id`；list 端点不再随连接变化 | 客户端可以按请求并发，不必为每个 server 维护"会话" |
| 2 | 删除 `initialize` / `notifications/initialized` 握手；每个请求在 `_meta` 携带 `io.modelcontextprotocol/protocolVersion`、`clientCapabilities`（必填）、`clientInfo`（建议） | Rust 侧 MCP client 变成纯请求-响应映射；但**旧 server 仍要 `initialize`** |
| 3 | 新增 `server/discover`（server MUST 实现）：返回支持的版本、capabilities、identity | 作为 stdio 时代探测（modern vs legacy）的首选 |
| 4 | 用 `subscriptions/listen` 取代 HTTP GET 与 `resources/subscribe`；通知带 `subscriptionId` | 一个长驻 POST 响应流承载变更通知 |
| 5 | 删除 `ping`、`logging/setLevel`、`notifications/roots/list_changed`；日志级别改为每请求 `_meta.logLevel` | 不再有连接级设置 |
| 6 | tasks 移出核心，成为官方扩展 `io.modelcontextprotocol/tasks`（polling + `tasks/update`） | 长任务不要绑在核心协议上 |
| 7 | 引入 **MRTR（Multi Round-Trip Requests）**：server 不再发起请求，而是在结果里返回 `resultType: "input_required"` + `inputRequests`，客户端带 `inputResponses` **重试原请求** | 审批/elicitation 的桥接方式彻底改变：无反向 JSON-RPC |
| 8 | 所有结果必须带 `resultType`（`complete` / `input_required`），缺失视为 `complete` | 解析器要有兼容分支 |
| 9 | 删除 SSE 可恢复性与消息重放（`Last-Event-ID` / event id） | 断流=丢请求，必须用新 request id 重发 |

> **关键判断**：v2 草案写于"2025-xx 最新版"的假设下。若继续按 2025-06-18 的 `initialize` + server 反向请求（sampling/elicitation）设计，会在 2026-07-28 server 上直接不兼容。WitCode 应把"支持的 MCP 修订版本"作为显式配置，而不是隐含假设。

### 1.2 原语（server features）

**Tools**（model-controlled）
- `tools/list`（支持 cursor/`nextCursor`）→ `Tool { name, title?, description?, inputSchema, outputSchema?, annotations?, icons? }`；结果带 `ttlMs`、`cacheScope: public|private`。
- `tools/call` → `content[]`（text/image/audio/resource_link/resource）+ `structuredContent`（任意 JSON，按 `outputSchema` 校验）+ `isError`。
- 工具名规则：长度 1–128；字符集 `A-Za-z0-9_.-`；**仅在单个 server 内唯一**。规范明确：聚合多个 server 的客户端"**SHOULD** implement a disambiguation strategy such as prefixing tool names with a server identifier"，且 `serverInfo.name` **不保证唯一、不可用于去重**。
- `annotations` 明确"**untrusted unless they come from trusted servers**"。
- 服务端 SHOULD 以确定性顺序返回工具（利于缓存与 prompt cache）。

**Resources**（application-driven，URI 寻址）
- `resources/list`、`resources/read`、`resources/templates/list`；`Resource { uri, name, mimeType?, size? }`；内容为 text 或 base64 blob。
- annotations：`audience: ["user"|"assistant"]`、`priority`、`lastModified`。
- 常见 URI scheme：`https://`、`file://`、`git://`、自定义。

**Prompts**（user-controlled）
- `prompts/list`、`prompts/get`，带 arguments；典型呈现为 slash command。
- 语义是"用户显式选择"，不是模型自动调用——与 tools 的控制主体相反。

**Client features**
- Elicitation：见 §1.5。
- Sampling / Roots：**已废弃**（sampling 自 2026-07-28 起 deprecated，至少保留 12 个月；新实现不应采用，建议直接对接模型厂商 API）。
- Logging：deprecated。

### 1.3 Transports

- **stdio**：客户端启动子进程，newline-delimited JSON-RPC；stdout 只能有协议消息，日志走 stderr；断连语义由进程生命周期决定。
- **Streamable HTTP**：单一 MCP endpoint，只接受 POST；每个 JSON-RPC 消息一个 POST；响应为单个 JSON 或**请求作用域的 SSE 流**（通知 + 最终响应）；**无 GET 流、无协议级 session、无 SSE 重放**。必须校验 `Origin`（防 DNS rebinding），本地 server 建议只绑 127.0.0.1。
- 自定义 transport 允许，但必须保留 JSON-RPC 格式、消息模式与每请求元数据。
- 请求头镜像：`MCP-Protocol-Version`、`Mcp-Method`、`Mcp-Name`；工具参数可经 `x-mcp-header` 镜像为 `Mcp-Param-*`（仅原始类型、禁止敏感参数）。

### 1.4 授权（仅 HTTP transport）

- 基于 OAuth 2.1 draft-13 子集：RFC 6750（Bearer）、RFC 8414 / OIDC Discovery、RFC 9728（Protected Resource Metadata，**MCP server MUST 实现**）、RFC 8707（`resource` 参数，token 绑定 audience）、RFC 9207（`iss` 校验）。
- 客户端注册三选一，优先级：**Client ID Metadata Documents（推荐）** > 预注册 > **DCR（已 deprecated，仅兼容）**。
- 授权服务器发现：PRM → `authorization_servers` → AS metadata。
- Scope：server SHOULD 在 `WWW-Authenticate` 里给 `scope`，client 以其为准做 step-up；不得假设与 `scopes_supported` 的集合关系。
- stdio transport **SHOULD NOT** 走 OAuth，凭据从环境取。
- 安全红线：禁止 token passthrough（server 不得拿 client 的 token 去访问第三方）；凭据按 issuer 绑定，不得跨 AS 复用。

### 1.5 Elicitation（唯一的"向用户要东西"原语）

- 两种 mode：
  - `form`：`requestedSchema` 只允许**扁平对象**（string/number/boolean/enum，多选 enum 数组），支持 `default`、`format: email|uri|date|date-time`。
  - `url`：带外交互（OAuth、支付、密钥录入）；数据不经过 MCP client。
- 三分支响应：`accept` / `decline` / `cancel`；server 必须分别处理。
- 安全：
  - form mode **MUST NOT** 请求密码/API key/token/支付凭证；这类必须走 URL mode。
  - client MUST 显示"是哪个 server 在要信息"，允许审阅/修改/拒绝。
  - URL mode：不得预取、不得无同意打开、必须展示完整 URL 与域名、必须用不能被子进程/LLM 检查的受控浏览器。
- 结构：`InputRequiredResult.inputRequests` 里放 `{ method: "elicitation/create", params }`，客户端在重试原请求时带 `inputResponses`；`requestState` 由 server 自编码，客户端原样回传。

### 1.6 Capability negotiation 与兼容

- **无握手**：每个请求带 `clientCapabilities`；server 在 `server/discover` 结果里声明 capabilities。
- 服务端不得使用客户端未声明的能力；缺能力返回 `MissingRequiredClientCapabilityError`（`-32021`，HTTP 400）。
- 版本不匹配返回 `UnsupportedProtocolVersionError`（`-32022`），`data.supported` 列出可接受版本，客户端选共同版本重试。
- 扩展经 capabilities 的 `extensions` map 协商（如 `io.modelcontextprotocol/tasks`、`io.modelcontextprotocol/ui`）。
- **Dual-era 兼容**：modern（2026-07-28+）vs legacy（≤2025-11-25，`initialize` 握手）。客户端探测方式：
  - stdio：先发 `server/discover`，收到"非 modern 的已知错误"则回退 `initialize`；
  - HTTP：先发 modern 请求，检查 400 响应体是否含 modern 错误，再决定回退。
  - era 是 server 的属性，应缓存（stdio 按进程、HTTP 按 origin）。

### 1.7 对 v2 §3.3 的接入点建模（MCP → 贡献点 + 信任）

v2 §3.3 已把 `mcp_server` 列为贡献点。根据规范，建议把它拆成**三个不同信任级别的东西**，否则会把"数据"和"可执行代码"混在一个贡献点里：

| 层 | 形态 | 信任级别 | 放进哪个贡献点 |
|---|---|---|---|
| **MCP transport/client** | 核心能力（stdio 子进程、Streamable HTTP、SSE 解析、OAuth） | 核心，不可被插件替换 | 不进贡献点；Rust 核心固定实现（与 §3.2 执行流水线同级） |
| **MCP server 定义** | 数据：`{id, transport, command/url, env, allowedTools, declarationDigest}` | 需用户批准；stdio 等于"启动任意进程" | `mcp_server` 贡献点（声明式，非代码） |
| **MCP 工具/资源投影** | 运行时把 `tools/list` 投影进 `tool_registry`，把 resources 投影进只读资源视图 | 跟随 server 的信任记录 | `tool_registry`（只读投影，不产生新权限） |

**工具命名空间（硬建议）**
- 注册名采用 `mcp:<serverId>:<rawToolName>`，`serverId` 是**宿主分配、稳定、唯一**的 id（来自插件清单/用户配置），**不是** `serverInfo.name`。
- 原始名可能含 `.`（合法），与 WitCode 自身 `namespace.tool` 命名冲突；注册时做一次**保留前缀 + 冲突检测**，冲突即拒绝该 server 的整批工具并写日志，不做静默改名（静默改名会让模型看到的工具与审计记录不一致）。
- `always_ask`、`risk_level`、`side_effect_scope` 一律由宿主按"server 信任档 + 工具名/参数模式"赋值；MCP `annotations` 只能作为**展示提示**，不得映射为 `read_only: true` 或降低审批。

**服务器批准（信任记录）**
- 批准对象是 `{serverId, transport, 启动命令/URL, env 键名（不含值）, 工具清单摘要, 批准时间, 批准档位}`，摘要绑定（类似 §3.3 的 `declarationDigest`）。server 配置变更（命令、URL、env、工具集）→ 回到 pending。
- stdio server 的启动必须走 §3.2 流水线的 pre-execute（argv 声明 + 沙箱判定 + 审批），不能由插件在加载时静默 spawn。
- HTTP server 的 OAuth 凭据按 issuer 存 keyring，`resource` 参数绑定本 server；**禁止**把 token 透传给下游工具。
- 每次 `tools/call` 前展示 server 身份（elicitation 的 MUST 同理），审计只记 `serverId + tool + 参数摘要`，不记正文。

**能力映射**
- `tools` → WitCode 工具；`resources` → 只读资源（不是工具）；`prompts` → UI slash command（用户触发），三者控制主体不同，不能都塞进 tool_registry。
- `elicitation/create` → WitCode 的**独立 Elicitation 请求**（不是 ApprovalRequest）：复用 §6.1 `granular.mcp_elicitations` 开关；用户拒绝/取消要区分，且写 `mcp/elicitation-*` 日志。
- `InputRequiredResult` 的重试语义 → 流水线里"同一 call 的多次往返"必须共享 `call_id`，但 JSON-RPC `id` 每次不同；日志按 `call_id` 聚合。
- 不要实现 MCP sampling。若未来要支持，必须作为独立贡献点并显式标注"越过模型路由/计费"，默认关闭。

---

## 2. A2A（Agent2Agent Protocol 1.0）

来源：
- https://a2a-protocol.org/latest/specification/ （v1.0.0）
- `https://raw.githubusercontent.com/a2aproject/A2A/main/specification/a2a.proto`（字段以 proto 为准；站点 md 里的 `proto_to_table` 未展开）
- 规范正文：`docs/specification.md`

### 2.1 Agent Card 与发现

- 位置：`https://{domain}/.well-known/agent-card.json`；也支持注册表/目录/直接配置。
- 必填：`name`、`description`、`supportedInterfaces[]`（有序，**第一个为首选**）、`version`、`capabilities`、`defaultInputModes`、`defaultOutputModes`、`skills[]`。
- `AgentInterface { url, protocolBinding, protocolVersion, tenant? }`：`tenant` 是路由限定符，请求必须与所选 interface 的值完全一致。
- `AgentCapabilities { streaming?, pushNotifications?, extensions[], extendedAgentCard? }`。
- `AgentSkill { id, name, description, tags[], examples?, inputModes?, outputModes?, securityRequirements? }`。
- 签名：可选 JWS（RFC 7515）+ JCS 规范化（RFC 8785）；签名字段自身排除；默认值/可选字段按 protobuf presence 规则处理。
- 认证信息在卡里用 `securitySchemes` / `securityRequirements` 声明；`extendedAgentCard` 可要求认证后再取（更详细的能力卡）。

### 2.2 Task 生命周期

`TaskState` 9 态（proto 枚举）：

```
UNSPECIFIED(0) → SUBMITTED(1) → WORKING(2)
                                   ├→ COMPLETED(3)   [terminal]
                                   ├→ FAILED(4)      [terminal]
                                   ├→ CANCELED(5)    [terminal]
                                   ├→ REJECTED(7)    [terminal]
                                   ├→ INPUT_REQUIRED(6)  [interrupted，可回 WORKING]
                                   └→ AUTH_REQUIRED(8)   [interrupted，可回 WORKING]
```

- `Task { id, contextId, status{state,message,timestamp}, artifacts[], history[], metadata }`。
- `taskId` **服务端生成**；客户端只能引用已存在的 task。`contextId` 逻辑分组多次 task/message，服务端可生成/接受，客户端应视为不透明。
- 多轮：`INPUT_REQUIRED` 后用同一 `taskId + contextId` 继续发消息；`taskId` 单独给出时服务端必须推断 `contextId`，不匹配必须拒绝。
- 11 个操作：`SendMessage`、`SendStreamingMessage`、`GetTask`、`ListTasks`、`CancelTask`、`SubscribeToTask`、Create/Get/List/Delete PushNotificationConfig、`GetExtendedAgentCard`。

### 2.3 Message / Part / Artifact（核心语义）

```text
Part = oneof { text: string | raw: bytes | url: string | data: JSON }
       + metadata, filename, media_type

Message = { messageId, contextId?, taskId?, role: user|agent,
            parts[], metadata?, extensions[], referenceTaskIds[] }

Artifact = { artifactId, name?, description?, parts[], metadata?, extensions[] }
```

规范原文的关键约束：

- **Messages 用于沟通，Artifacts 用于产出**："Messages SHOULD NOT be used to deliver task outputs. Results SHOULD BE returned using Artifacts"。
- Task history 只保证"部分消息"被持久化；**消息不是关键信息的可靠投递机制**（断流重连可能丢状态消息）。
- 幂等：`SendMessage` 可用 `messageId` 去重；`CancelTask` 幂等；Get/List 天然幂等。
- 流式事件只有两种：`TaskStatusUpdateEvent`、`TaskArtifactUpdateEvent`；artifact 事件带 `append` / `lastChunk`，支持分块累积。
- 同一 task 可有多个并发流；事件必须按生成顺序广播，每个流收到相同顺序；关闭一个流不影响其他流。

### 2.4 流式与推送

- `SendStreamingMessage` / `SubscribeToTask`：SSE；流必须以当前 `Task` 开始（或单条 `Message` 后立即关闭），以终态关闭。
- Push：`TaskPushNotificationConfig { id, taskId, url, token, authentication{scheme,credentials} }`；agent 以 `POST application/a2a+json` 发送 `StreamResponse`；**至少一次**，客户端需幂等 + 校验 taskId 匹配 + 校验来源。
- 三种投递机制（polling / streaming / push）**载荷同构**（都是 `StreamResponse`），只是通道不同。这是很好的设计：不要为不同通道定义不同事件。

### 2.5 寻址（重要：A2A 不是 P2P）

- 寻址对象是 **server endpoint/interface**（URL + protocolBinding + tenant），不是"某个 agent 名字"。发现靠 Agent Card/注册表。
- 一次交互内，寻址靠 `contextId`（会话分组）+ `taskId`（工作单元）+ `messageId`（消息去重/引用）。
- **没有** agent 之间的直接 peer 地址字段，也没有转发/路由协议；A2A 假设 client 主动发起、server 被动响应。
- 认证是标准 Web 身份（OAuth2/API key/mTLS/OIDC），"identity is handled at the protocol layer, not within A2A semantics"。
- `AUTH_REQUIRED` 是"任务中途需要授权"的显式态：凭据应带外获取；该状态本身**不构成**对任何操作的授权，也不自动延续到后续消息。

### 2.6 对 v2 §8.3 的启示（子代理消息协议）

v2 当前的 `AgentMessage { id, from, to, content: string, kind, reply_to?, deadline_ms? }` 与 A2A 对照，缺三样东西：

1. **分组层级**：需要 `context_id`（会话/任务上下文）+ `task_id`（工作单元）+ `message_id`（消息）三级。只有 `reply_to` 无法表达"这条消息属于哪个任务/哪次派发"，也无法在日志里按任务聚合。
2. **内容结构**：`content: string` 会把结构化数据、文件引用、二进制都压成字符串。建议改为 `parts: Part[]`（`text|data|url|raw`）+ `artifact_refs[]`；大产物单独存 artifact（`artifact_id, name, parts[], metadata`），消息只带引用。这同时服务 §10.1 的 L1 压缩（截断+指针）与 §9 的"大对象走会话目录树"。
3. **状态机的 interrupted 态**：v2 §8.2 是 `pending → running → (idle ↔ running)* → finished|killed|failed`，没有 `input_required` / `auth_required`。建议显式加 `waiting_input` 与 `waiting_approval`（后者与 §6 的 `awaiting_permission` 对齐），并让 `idle` 专指"无前台工作、可被唤醒"。A2A 的 `REJECTED` 也值得单独存在，不要并入 `failed`。

另外三条可直接借用的规则：

- **至少一次 + 按 id 幂等去重**（v2 已有），并明确"消息不是关键结果的可靠载体"：任务结果/产物以日志中的 artifact/task 记录为准，消息丢失不应导致结果丢失。
- **同一任务的多个订阅者独立、有序、互不影响**：主代理、UI、Web 端订阅同一子代理事件时，关闭一个订阅不影响其他；事件顺序是协议顺序，不是时间戳顺序（AG-UI 也同此）。
- **不要为"实时流"和"最终查询"定义两套事件**：统一 `status_update` + `artifact_update`，初次订阅先发当前 Task 快照，再增量。

**不要照搬的部分**：A2A 的 HTTP/SSE/webhook、Agent Card 签名、OAuth 发现链，对进程内子代理都是过度设计。WitCode 只需要它的**数据语义**，不需要它的**网络绑定**。

---

## 3. ACP（Agent Client Protocol）

来源：
- https://agentclientprotocol.com/protocol/v1/overview
- https://agentclientprotocol.com/protocol/v2/overview
- https://agentclientprotocol.com/protocol/v2/migration （v1→v2 破坏性变更清单）
- 相关页：tool-calls、session-config-options、session-modes（v1）、file-system（v1）、terminals（v1）、subagents、transports、schema

### 3.1 版本与通信模型

- JSON-RPC 2.0；双向请求；**不支持 batch**；request id 不得为 `null`。
- transport：**只有 stdio**（client 启动 agent 子进程，newline-delimited）；Streamable HTTP/WebSocket 还在 RFD。
- v1 稳定；v2 是 **Preview**（未冻结），但已明确取代若干 v1 方法。二者可在同一 endpoint 按 `initialize` 协商共存。
- 方法（v2）：

| 方向 | 方法 |
|---|---|
| Client → Agent（基线） | `initialize`、`session/new`、`session/prompt`、`session/list`、`session/resume`、`session/close`、`session/cancel`(notif) |
| Client → Agent（可选） | `auth/login`、`auth/logout`、`session/set_config_option`、`session/delete`、`tool_call/cancel`、`terminal/cancel` |
| Agent → Client（基线） | `session/request_permission` |
| Agent → Client（可选/通知） | `elicitation/create`、`elicitation/complete`、`session/update` |

v2 的 `session/prompt` 响应**只表示"消息已被接受"**，不再代表回合结束；结束由 `state_update` 的 `idle` + `stopReason` 表示。

### 3.2 权限请求（`session/request_permission`）

v2 参数：

```json
{
  "sessionId": "...",
  "title": "Approve file edit?",          // required, plain text
  "description": "...",                   // optional, markdown
  "subject": { "type": "tool_call", "toolCall": { "toolCallId": "call_001" } },
  "options": [
    { "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" },
    { "optionId": "reject-once", "name": "Reject", "kind": "reject_once" }
  ]
}
```

- `subject` 也可以是 `{ type: "command", command, cwd, toolCallId?, terminalId? }`（`cwd` 必须绝对路径）。
- 选项 kind 闭集：`allow_once` / `allow_always` / `reject_once` / `reject_always`；自定义 kind 必须以 `_` 开头。
- 响应只有两种：`{outcome:"selected", optionId}` 或 `{outcome:"cancelled"}`。
- **fail-closed 规则（规范原文）**：
  - `selected` 本身不是批准；Agent 必须把 `optionId` 与本次请求提供的选项匹配；匹配不到、kind 不认识、outcome 不认识 → **MUST NOT** 视为批准。
  - `cancelled` 后 Agent **MUST NOT** 继续操作。
  - 错误响应、连接中断 → Agent **MUST NOT** 当作批准。
  - 用户取消 prompt turn 时，Client **MUST** 回 `cancelled`。
- **记忆决策的所有权在 Agent**：`allow_always` 的作用域（工具/命令/目录）和时长由 Agent 决定，`name` 只是描述。
- Client **MAY** 按用户设置自动 allow/reject；但"automatic approval SHOULD NOT rely only on title or option name"。
- Agent **SHOULD NOT** 在无用户动作时切换到降低监督的模式/配置。

### 3.3 模式（modes）→ 配置选项（config options）

**v1**：`session/new` 返回 `modes: { currentModeId, availableModes[{id,name,description}] }`；`session/set_mode(modeId)`；Agent 可 `current_mode_update` 自报切换。模式常影响系统提示、工具可用性、是否请求权限。

**v2**：`session/set_mode` 删除，统一为 `configOptions`：

```json
{
  "configId": "mode",
  "name": "Session Mode",
  "category": "mode",              // mode|model|model_config|speed|thought_level
  "type": "select",                // select|boolean
  "currentValue": "ask",
  "options": [{ "value": "ask", "name": "Ask", "description": "..." }]
}
```

- `currentValue` **是 Agent 正在使用的值**，只能经 setup 响应、`set_config_option` 响应或 `config_option_update` 改变。
- 响应返回**完整列表**，Client 整体替换；Agent 可以返回与请求不同的 `currentValue`（例如并发调整）。
- 变更可在会话任意时刻发生；"变更是否作用于进行中的前台工作"由 Agent 决定。
- 未识别的 option type 必须原样保留、忽略但 Agent 继续用其 `currentValue`。
- 子会话的 config options 只读（当前没有任何 capability 允许 client 改）。

### 3.4 文件系统/终端代理调用（v1）与 v2 的删除

**v1**（client capabilities 控制）：
- `fs/read_text_file(sessionId, path, line?, limit?)` / `fs/write_text_file`；
- `terminal/create`、`terminal/output`、`terminal/wait_for_exit`、`terminal/kill`、`terminal/release`；
- 能力声明：`clientCapabilities.fs.{readTextFile,writeTextFile}`、`clientCapabilities.terminal`；Agent 必须先检查能力，否则不得调用。
- 作用域由 session 的 workspace roots 限定。

**v2 全部删除**。迁移文档的理由（原文要点）：
- 这些方法在少数 IDE 之外实现不一致；Agent 本来就要为不提供这些能力的 Client 准备自己的文件/执行路径。
- 想让 Agent 访问文件/未保存编辑器状态/命令执行，应该**给会话提供一个 MCP server**（`mcpServers` on `session/new`/`session/resume`），"puts those tools on the same footing as every other tool"。
- Agent 侧删除能力检查与双执行路径；文件变更用 `diff` content 报告；需要字节级命令展示时用 v2 新增的 **Agent-owned terminal**（display-only，不再恢复 client 侧执行）。

### 3.5 子代理（v2，值得对照 §8）

- Agent 可把子代理暴露为 **child session**：独立 `sessionId`，由 Agent 创建/拥有。
- `subagent_update`（在 parent session 上）宣布 child：`sessionId`（child）、`title`、`description`、`capabilities{cancel}`、`state`、`cwd`。
- 子会话的消息/思考/计划/工具调用以普通 `session/update` 到达，只是 `sessionId` 是 child。
- 父子消息用 `session_message` / `session_message_chunk`：`senderSessionId`、`recipientSessionId`、`senderMessageId`、`recipientMessageId`；**不得**伪装成 `user_message`。
- Client 对 child 的方法受限（allowlist）：只能 `session/cancel`（若 child 声明 `cancel`）和回答 Agent 发起的请求；`session/prompt`/`resume`/`close`/`set_config_option` 一律禁止。
- 父 session 关闭/连接丢失 → child 的归属与恢复有明确规则；`session/list` 不返回 child。
- usage/cost 单独一节，child 的消耗归属到根会话。

### 3.6 对 v2 §6 / §5.3 的启示

**审批契约（§6）**

可借：
1. **`subject` 结构化**：`ApprovalRequest` 增加 `subject: {type:'tool_call', call_id} | {type:'command', argv, cwd}`。当前只有 `call_id?`，命令类审批无法在审计里还原"到底批准了什么命令/在哪个 cwd"。
2. **`cancelled` 独立语义**：v2 的 `ApprovalOutcome` 已有 `cancelled`，但要明确"用户关闭弹窗/超时/连接断"都归 `cancelled` 还是 `unavailable`；ACP 的规则是"取消 → 不得继续"，WitCode 已是 fail-closed，建议把 `cancelled` 与 `rejected` 在回灌模型的文案上区分（`rejected` 带拒绝理由，`cancelled` 表示"未决"）。
3. **未知即拒绝**：ACP 明确"不认识的 outcome/kind 不得视为批准"。v2 §6.1 的闭集已覆盖，但应在 answerer 适配层再加一道：任何插件 answerer 返回非闭集值 → `unavailable`，并记 `approval/invalid-answer`。

不可照搬：
- **记忆决策所有权**：ACP 把 `allow_always` 的作用域交给 Agent（即"被审批方"）。WitCode 必须保持 §6.1 的 **宿主/规则所有权**（`exec_rules`、`approved_for_session` 由核心写日志），否则被审批的 Agent 可以自定义一个很宽的"always"作用域。
- **Agent 提供选项**：ACP 由 Agent 生成 options，Client 只能选。WitCode 的 answerer 应能返回宿主定义的决策（含 `approved_execpolicy_amendment`），而不是被限制在 Agent 给的选项里；Agent 给的 `title/description` 只作展示，不得作为自动批准依据。

**Profile 切换（§5.3）**

- ACP 的 `configOptions` 证明"**Agent 自描述可选值 + 完整列表替换 + currentValue 由 Agent 拥有**"是一种可用的 UX 契约；但它同时也证明：**谁能改、改了何时生效**必须写死，否则语义会漂移（ACP 自己都说"是否作用于进行中的工作由 Agent 决定"）。
- WitCode 的 Profile 是**宿主/插件拥有的契约包**，不是 Agent 自描述的模式，所以：
  - 保持 §5.3 的"执行中不可切换、请求入队、下一个 user message 前生效"——**不要**采用 ACP 的"任意时刻可切、语义由 Agent 决定"。
  - 但投影层可以借用 config-option 形状：`{configId:'profile', category:'mode', currentValue, options[]}`，前端只读展示 + 提交意图；切换成功写 `profile/switched`，失败写 `profile/switch-failed`，列表整体替换。
  - 明确"Agent 不得自行切换 Profile"（ACP 的 "SHOULD NOT switch to a mode that reduces oversight without user action" 是下限，WitCode 应更严：完全禁止 Agent 发起）。
- ACP v2 删除 fs/terminal、改用 MCP server，直接支持 v2 §3.2/§3.3 的"工具执行流水线固定在核心、MCP 是唯一外部工具通道"。建议在 §3.3 明确写一句：**不为 UI 插件提供 fs/terminal 代理方法；需要文件/命令能力的插件必须贡献 MCP server 或走核心工具**。这能避免重蹈 ACP v1 双执行路径的覆辙。

---

## 4. AG-UI（Agent-User Interaction Protocol 1.0）

来源：
- https://docs.ag-ui.com/spec/1.0/architecture
- https://docs.ag-ui.com/spec/1.0/basic/index （事件模型）
- https://docs.ag-ui.com/spec/1.0/events/{lifecycle,text-messages,tool-calls,state,reasoning,activity,subagents}
- https://docs.ag-ui.com/spec/1.0/basic/patterns/{snapshots,streaming,interrupt-resume}

### 4.1 模型

- 一次交互 = 一个 **run**：client 发一个 `RunAgentInput`，producer 回一串事件，以 `RUN_STARTED` / `RUN_FINISHED` / `RUN_ERROR` 包围。
- `RunAgentInput { threadId, runId, messages[], tools[], context[], state, forwardedProps?, resume?, protocolVersion? }`。
- **31 个事件 / 8 族**：

| 族 | 事件 | 模式 |
|---|---|---|
| Runs & steps | `RUN_STARTED` `RUN_FINISHED` `RUN_ERROR` `STEP_STARTED` `STEP_FINISHED` | lifecycle |
| Text messages | `TEXT_MESSAGE_START` `_CONTENT` `_END` `_CHUNK` | streaming |
| Tool calls | `TOOL_CALL_START` `_ARGS` `_END` `_CHUNK` `_RESULT` | streaming |
| Reasoning | `REASONING_START/END`、`REASONING_MESSAGE_*`、`REASONING_ENCRYPTED_VALUE` | streaming |
| State | `STATE_SNAPSHOT` `STATE_DELTA` `MESSAGES_SNAPSHOT` | snapshot–delta |
| Activity | `ACTIVITY_SNAPSHOT` `ACTIVITY_DELTA` | snapshot–delta |
| Subagents | `SUBAGENT_STARTED` `_FINISHED` `_ERROR` | lifecycle |
| Passthrough | `RAW` `CUSTOM` | standalone |

- 设计原则：
  1. agent 极易暴露（bridge 只做翻译，强制面只有 run lifecycle）；
  2. **"Everything observable is in the exchange"**——录制每个 run input 与其事件流，即可重建 UI 在每一刻知道什么；无侧信道；
  3. **tolerant reader, strict writer**：producer 只发 schema 定义的；consumer 必须容忍未知并 strip + warn；
  4. middleware 在 enforcement 之前运行；
  5. transport 只是绑定（SSE / protobuf），语义不随 wire 变。

### 4.2 Snapshot / Delta（最关键的一节）

- 三类值使用该模式：state（`STATE_SNAPSHOT` / `STATE_DELTA` / `MESSAGES_SNAPSHOT`）与 activity（`ACTIVITY_SNAPSHOT` / `ACTIVITY_DELTA`）。
- **Snapshot 是整体替换，不是合并**；快照之后，之前的 delta 全部作废，快照（无论应用还是拒绝）成为新基线。
- **Delta 是 RFC 6902 JSON Patch**，按序、**原子**应用；任一 op 失败则文档保持原样。
- producer **MUST NOT** 在 consumer 没有基线时发 delta；state 的初始基线是 `RunAgentInput.state`（没有则 `{}`）。
- 应用失败：不得保留部分结果；必须告警；可以保留旧值继续；producer 应发新 snapshot 重同步；consumer **MUST** 无条件接受下一个 snapshot。
- `MESSAGES_SNAPSHOT` 的对账规则（很细，值得抄）：
  - 同 id 消息**原地替换**（保留位置）；
  - 新 id 按快照顺序追加；
  - consumer 有、快照没有 → 删除；
  - 例外：client-only 的 activity 消息与多数 producer 不跟踪的 reasoning 消息可保留；但若快照本身包含任一 activity 消息，则视为"声明了完整 activity 集合"，不在其中的 activity 也要删。

### 4.3 生命周期、工具与中断

- `RUN_STARTED` 必须首事件（或 `RUN_ERROR`）；`runId` 在线程内不得复用；`messageId` 在线程内唯一且跨 run 稳定；所有 id 不透明、不得解析结构。
- 工具调用：
  - `TOOL_CALL_START`（`toolCallId`, `toolCallName`, `parentMessageId?`）→ `TOOL_CALL_ARGS`（delta，纯文本，不校验 JSON）→ `TOOL_CALL_END`（只保证完整，不保证合法）→ `TOOL_CALL_RESULT`。
  - **consumer 在 `TOOL_CALL_END` 之前不得对参数采取动作**。
  - `TOOL_CALL_RESULT` 本身是一条 message（有自己的 `messageId`），不重新打开调用。
  - 前端工具（application 在 `tools` 里声明的）由 application 执行；agent 执行的工具结果可同 run 返回，也可在下一次 run 的 messages 里带回。
- **中断/恢复**：协议没有 run 中途的输入通道。需要外部输入时，run 以 `RUN_FINISHED(outcome=interrupt)` 结束，携带 `Interrupt { id, reason, message, toolCallId?, responseSchema?, expiresAt? }`；下一次 run 的 `resume: ResumeEntry[]` 携带答案。**resume 列表必须覆盖被中断 run 的每一个 interrupt**（answered 或 abandoned），consumer 必须在发送前拒绝不完整列表。
- 子代理：
  - `subagentRunId` 标识**一次调用**（不是 agent 定义）；同一 run 内不得复用，后续 run 可继续同一挂起调用。
  - 带归因的事件必须与打开它的 `TEXT_MESSAGE_START`/`TOOL_CALL_START`/`STEP_STARTED` 的 owner 一致；不一致 consumer **MUST** 拒绝（否则会把 A 的内容追加进 B 的消息）。
  - 子代理可嵌套（`parentSubagentRunId`），可并行、事件可任意交错；consumer 不得假设连续，也不得因一个结束而关闭另一个的实体。
  - **没有 per-subagent state**：子代理的 state 事件更新的是 run 的 state，`subagentRunId` 只是 provenance。
  - **run 不得在仍有活跃子代理时结束**。
- usage：`RUN_FINISHED`/`RUN_ERROR` 的 `usage` 按 provider+model 一条；`cachedInputTokens` / `cacheWriteInputTokens` / `reasoningTokens` 是**分部，不得加到总数上**。

### 4.4 对 v2 §2 / §3.1 的启示（只读投影 + gen/rev）

AG-UI 与 WitCode 的权威模型相反（AG-UI 的 application 持有 state、执行前端工具；WitCode 核心是唯一权威），所以**只借机制，不借权威**：

1. **事件族词汇可直接复用**：`run/step/text/tool/state/activity/subagent` 覆盖了 WitCode 前端需要的全部投影面；`RAW/CUSTOM` 作为插件逃生舱（对应 §3.3 的 ui_panel 扩展）。
2. **snapshot + delta 契约落地为 gen/rev**：
   - `projection/snapshot { gen, rev, state }`：整体替换，前端丢弃旧基线；
   - `projection/delta { gen, base_rev, patch: JsonPatch }`：`gen` 必须匹配当前世代，`base_rev` 必须等于前端当前 rev；不匹配 → **不应用**，回 `projection/resync-request`，核心重发 snapshot（gen+1 或 rev 递增）。
   - delta 原子应用；失败保留旧值并告警；**绝不**部分应用。
   - 快照可随时发；核心在"无法保证前端基线一致"（重连、压缩、切换 Profile、日志回放）时必须主动发。
3. **消息对账**：`MESSAGES_SNAPSHOT` 的"同 id 原地替换、缺失即删、client-only 例外"规则可直接用于 §9 的 `deriveMessages(log)` 投影；但 WitCode 应更严：**不允许前端持有核心不知道的消息**（前端只读），所以不需要 activity 例外，规则可简化为"同 id 替换 + 缺失即删"。
4. **工具调用事件与审批的衔接**：
   - `TOOL_CALL_ARGS` 的流式 delta 只用于展示；**参数未完整前不得弹审批**（AG-UI 的 `TOOL_CALL_END` 规则）；
   - 审批以 `call_id + args_hash` 绑定，参数在审批后变化则审批失效；
   - `TOOL_CALL_RESULT` 作为独立日志条目（独立 `messageId`），不修改调用本身——这与 §3.2 的 `tools/result`（不可变终值）一致。
5. **子代理归因**：投影的每个事件带 `agent_id`（对应 AG-UI `subagentRunId`），并强制"同一消息/工具调用的后续事件 owner 必须一致"；主 turn 结束前必须关闭所有 child（或显式 kill），否则投影进入 `inconsistent` 状态并告警。这一条 v2 §8.2 目前没写。
6. **中断模型的选择**：AG-UI 的中断要求 run 结束、下一次 run 恢复；WitCode 的审批是 turn 内的 `awaiting_permission`。建议**不要**为了对齐 AG-UI 而把审批做成"结束回合"。但可以借它的 `resume` 覆盖规则做**跨进程恢复**：进程重启后，未决审批作为 `interrupt` 重新呈现，恢复时必须逐条回答或显式放弃（对应 §9 的恢复语义）。

---

## 5. 对 WitCode 的具体建议（5 条，标注章节）

### 建议 1（§3.3 / §3.4 / §6.1）：MCP 接入拆成"核心 transport + 声明式 server + 只读工具投影"，并建立服务器信任记录

- 核心固定实现 MCP client（stdio/Streamable HTTP、dual-era 探测、OAuth），**不作为可替换贡献点**；`mcp_server` 贡献点只承载**声明**（命令/URL/env/工具白名单），安装时逐项批准，摘要绑定。
- 工具注册名 `mcp:<serverId>:<tool>`，`serverId` 宿主分配；冲突拒绝整批，不静默改名。
- `risk_level` / `side_effect_scope` / `always_ask` 由宿主赋值；MCP `annotations` 仅展示，绝不降级审批。
- stdio server 启动走 §3.2 流水线与沙箱；HTTP server 的 OAuth 用 RFC 8707 `resource` 绑定，禁止 token passthrough。
- **风险**：MCP 2026-07-28 与存量 legacy server 并存，dual-era 探测逻辑会成为长期兼容负担；建议把"支持修订版本"做成配置并在日志里记录实际协商版本。

### 建议 2（§8.3 / §8.2 / §10.3）：子代理消息协议补"三级标识 + Parts + Artifact + interrupted 态"

- `AgentMessage` 增加 `context_id`、`task_id`，保留 `id` 作为幂等键；`content: string` 改为 `parts: Part[]`（`text|data|url|raw`）+ `artifact_refs[]`。
- 新增 `Artifact { artifact_id, name, parts[], metadata }`，大产物落会话目录树，消息只带引用（服务 §9 三轨存储与 §10.1 L1 压缩）。
- 状态机加 `waiting_input` / `waiting_approval` / `rejected`；`idle` 专指可唤醒的空闲。
- 明确"消息至少一次、按 id 去重；任务/产物以日志为权威，消息丢失不丢结果"。
- **风险**：结构化 Parts 会让日志体积与 schema 复杂度上升；建议 MVP 只实现 `text|data|url` 三种，`raw` 仅通过 artifact 引用，不在消息里内联 base64。

### 建议 3（§6 / §5.3）：审批吸收 ACP 的 `subject`/`cancelled`/未知即拒绝；但拒绝"被审批方定义规则"

- `ApprovalRequest` 增加结构化 `subject`（tool_call 或 command+argv+cwd），`reason` 保留为审计文本；`ApprovalDecision` 保持宿主闭集，插件 answerer 返回非法值 → `unavailable` + 日志。
- `cancelled`（未决/关闭/超时）与 `rejected`（明确拒绝，带理由回灌）在文案与日志上分离。
- **不采用** ACP 的"Agent 拥有 `allow_always` 作用域"：`approved_for_session` / `approved_execpolicy_amendment` 的规则由核心生成并写日志，Agent 只能看到结果。
- Profile 切换保持"入队 + 下一条 user message 前生效 + 运行中子代理用 spawn 快照"；前端投影用 config-option 形状展示，但 Agent 不得发起切换。
- **风险**：如果未来要兼容 ACP/其他客户端协议，宿主闭集与对端"Agent 提选项"模型需要一层适配；建议把适配放在 `approval_policy` 贡献点的边界上，核心契约不变。

### 建议 4（§2 / §3.1 / §9）：把投影协议写成"AG-UI 形状 + WitCode 权威"

- 事件族：`run/step/text/tool/state/activity/subagent`；`RAW/CUSTOM` 留给 ui_panel 插件。
- 快照：`{gen, rev, state}` 整体替换；delta：`{gen, base_rev, patch}`，RFC 6902 原子应用；失配 → 重同步，不部分应用。
- 消息对账："同 id 原地替换、缺失即删"；禁止前端持有核心不知道的消息（比 AG-UI 更严）。
- 工具参数流式只展示，完整后才可审批；`tool_result` 独立条目。
- 每个投影事件带 `agent_id`，owner 必须与开启事件一致；主 turn 不得在子代理活跃时结束。
- **风险**：AG-UI 的 `RunAgentInput.state` 往返与"前端执行工具"模型不能引入；一旦前端可以回写 state 或执行工具，§3.1 的"核心唯一权威"就破了。建议在协议层显式标注 `direction: core→client only`，客户端只能发 `intent`。

### 建议 5（§11 / §8.2）：token 账本按 provider+model 条目，分部不重复计数；预算护栏覆盖子代理生命周期

- 借 AG-UI 的 usage 规则：`inputTokens` 含缓存读/写，`outputTokens` 含 reasoning；`cachedInputTokens` / `cacheWriteInputTokens` / `reasoningTokens` 是**分部**，汇总时不得相加，避免双计。
- 账本条目带 `agent_id`（main/partner/sub）、`profile_id`、`model_ref`；子代理 kill/failed 时也要结算已发生用量（不能只在 finished 时记账）。
- 预算护栏增加"孤儿预算"：主 turn 结束时仍有活跃子代理 → 要么 kill 并结算，要么拒绝结束；对应 §8.2 状态机补规则。
- **风险**：不同 provider 的缓存/推理计数口径不同（AG-UI 也承认这点），需要 adapter 声明 `usage_semantics`，否则账本不可比。

---

## 6. 差异风险清单

| 协议 | 不能照搬到 WitCode 的部分 | 冲突点 | 建议处置 |
|---|---|---|---|
| MCP | 协议级 session / `initialize` 单一路径 | v2 草案隐含 2025-xx 假设；2026-07-28 已无 session | 显式版本配置 + dual-era 探测 + 日志记录协商版本 |
| MCP | Sampling / Roots | 已 deprecated；且 sampling 会绕过 §12 模型路由与 §11 计费 | 不实现；未来如做，独立贡献点 + 默认关闭 + 明确标注 |
| MCP | Tool annotations 作为风险元数据 | 规范明示 annotations 不可信 | 只作展示；风险分级由宿主赋值 |
| MCP | serverInfo.name 作为命名空间 | 规范明示不唯一 | 用宿主分配的 `serverId` |
| MCP | Elicitation 直接当审批 | elicitation 是"收集信息"，不是"授权执行" | 独立请求类型；`mcp_elicitations` 开关只管是否允许询问 |
| A2A | HTTP/SSE/webhook/Agent Card 签名/OAuth 发现 | 进程内子代理不需要网络栈；引入会放大攻击面 | 只借数据语义；不实现网络绑定 |
| A2A | 每个 message 建 Task | 子代理消息是高频、轻量的；Task 开销大 | Task 只在"派发工作单元"层建；信息/问答类消息不建 Task |
| A2A | 消息作为结果载体 | 规范自己说消息不可靠 | 结果落 artifact/task 记录，消息只做通知 |
| ACP | Agent 拥有 `allow_always` 作用域 | 被审批方定义审批范围，违背 fail-closed | 规则所有权留核心；Agent 只提请求 |
| ACP | 任意时刻切模式、语义由 Agent 决定 | 与 §5.3 的切换原子性冲突 | 保留入队 + 下一 user message 生效；Agent 不得发起 |
| ACP | Client 提供 fs/terminal 方法 | v2 已删除；双执行路径难审计 | 明确不为 UI 插件提供 fs/terminal 代理；走 MCP server 或核心工具 |
| ACP | v2 Preview | 未冻结，可能再变 | 只借契约形状，不实现 ACP wire；若未来要互操作，做 adapter 层 |
| AG-UI | application 持有 state、执行前端工具 | 与"核心唯一权威、前端只读"直接冲突 | 只借事件形状与 snapshot/delta 机制；客户端只能发 intent |
| AG-UI | run 中途无输入通道、interrupt 必须结束 run | WitCode 审批是 turn 内 `awaiting_permission` | 不改变 turn 内审批；interrupt/resume 只用于跨进程恢复 |
| AG-UI | tolerant reader 吞掉未知事件 | 会掩盖核心/前端版本漂移 | 投影层对未知事件告警并计数；关键族（run/tool/state）严格校验 |
| AG-UI | 全量 `MESSAGES_SNAPSHOT` | 长会话快照可能很大 | 分页/分段快照 + `rev` 游标；或只对"可见窗口"发快照 |

---

## 7. 参考链接（抓取于 2026-12-06）

**MCP**
- https://modelcontextprotocol.io/specification/2026-07-28
- https://modelcontextprotocol.io/specification/2026-07-28/architecture
- https://modelcontextprotocol.io/specification/2026-07-28/basic
- https://modelcontextprotocol.io/specification/2026-07-28/basic/transports
- https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http
- https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization
- https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning
- https://modelcontextprotocol.io/specification/2026-07-28/server/tools
- https://modelcontextprotocol.io/specification/2026-07-28/server/resources
- https://modelcontextprotocol.io/specification/2026-07-28/server/prompts
- https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation
- https://modelcontextprotocol.io/specification/2026-07-28/client/sampling
- https://modelcontextprotocol.io/specification/2026-07-28/changelog

**A2A**
- https://a2a-protocol.org/latest/specification/ （v1.0.0）
- https://github.com/a2aproject/A2A/blob/main/docs/specification.md
- https://github.com/a2aproject/A2A/blob/main/specification/a2a.proto

**ACP**
- https://agentclientprotocol.com/protocol/v1/overview
- https://agentclientprotocol.com/protocol/v2/overview
- https://agentclientprotocol.com/protocol/v2/migration
- https://agentclientprotocol.com/protocol/v2/tool-calls
- https://agentclientprotocol.com/protocol/v2/session-config-options
- https://agentclientprotocol.com/protocol/v2/subagents
- https://agentclientprotocol.com/protocol/v1/session-modes
- https://agentclientprotocol.com/protocol/v1/file-system
- https://agentclientprotocol.com/protocol/v1/terminals
- https://agentclientprotocol.com/protocol/v2/transports

**AG-UI**
- https://docs.ag-ui.com/spec/1.0/architecture
- https://docs.ag-ui.com/spec/1.0/basic
- https://docs.ag-ui.com/spec/1.0/events
- https://docs.ag-ui.com/spec/1.0/events/lifecycle
- https://docs.ag-ui.com/spec/1.0/events/tool-calls
- https://docs.ag-ui.com/spec/1.0/events/state
- https://docs.ag-ui.com/spec/1.0/events/subagents
- https://docs.ag-ui.com/spec/1.0/basic/patterns/snapshots
- https://docs.ag-ui.com/spec/1.0/basic/patterns/interrupt-resume

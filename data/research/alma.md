# Alma / herdr 调研报告（面向 WitCode 合入评估）

调研日期：2026-12-06
调研对象：Alma（https://alma.now，闭源 GUI）与其本机 agent 运行时 herdr（https://herdr.dev，开源）
调研方式：
- 通读 Alma 文档站（sitemap 全量：guide / features / settings / providers / plugins 共 40+ 页），并用 llms.txt 补全
- 通读 herdr 文档（llms.txt → v0.9.5 的 mdx 源文件）并**浅克隆** `github.com/herdrdev/herdr` 到 `C:\Data\work\agent\WitCode\tmp\herdr\`（62 MB，只读 grep/阅读，未构建、未执行）
- 交叉核对 herdr 源码：`src/detect/`、`src/api/schema/`、`src/integration/`、`src/pane/osc.rs`、`src/api/event_hub.rs`

**证据分级（全文统一）**
- 【文档】= Alma/herdr 官方文档明确写出
- 【源码】= herdr 仓库源码可见（Alma 闭源，无此项）
- 【推测】= 基于界面/截图/文档措辞的合理推断，未证实
- 【未知】= 拿不到，不编

**版本与许可**
| 项 | Alma | herdr |
|---|---|---|
| 版本 | v0.4.1707（2026-12-06 发布） | v0.9.5（stable，docs index 标注） |
| 许可 | 未发现公开源码/许可证；发行仓库 `yetone/alma-releases` 只发安装包 | Apache-2.0 |
| 语言/形态 | Electron 桌面 + iOS/Android（文档提到内置浏览器是 “Electron window”） | Rust 单二进制（README: “one rust binary, no electron”） |
| 规模 | 闭源，免费 | 54.4k stars / 4.4k forks；2026-03-27 创建；403 个 `.rs` 文件 |

---

## 0. 结论速览

1. Alma 的产品价值不在“自研 agent 内核”，而在**把已有终端 agent（Claude Code/Codex/pi）产品化成聊天 + 收件箱**，外加一个自研的聊天/工具/记忆壳。它的记忆系统是**产品级、全局、弱可审计**的：抽取→向量召回→注入，用户只能在设置里增删改，没有版本链、没有作用域隔离、没有“本次回答用了哪条记忆”的引用。
2. herdr 是**终端多路复用器 + agent 状态机 + 本地 JSON-lines Socket API**，不是 agent 框架。它不认识 ACP/stdio agent 协议；适配方式有四层：**前台进程识别 / 屏幕 manifest 正则 / 宿主 hook 上报 / 终端内 OSC 7501 上报**。它只存“会话引用（id 或 path）+ resume argv”，**不读 transcript**；聊天视图由客户端（Alma）自己解析各家原生 transcript 文件。
3. 对 WitCode 最有价值的三件事：**长期记忆的“可读可改可遗忘”产品形态**、**注意力收件箱的排序/去抖/静音语义**、**external agent runtime 的声明式适配层与状态仲裁规则**。Alma/herdr 的实现细节大多不能照搬（闭源、屏幕刮取、插件无沙箱、记忆无作用域），但契约可以重写进 SPEC。
4. 明确不建议采纳：Alma 的 “Approve All”、插件 `tool.willExecute` 可 cancel/改参、全局无作用域记忆、Remote Screen/中继、把 screen 猜测当权威状态。

---

## 1. Alma 是什么与产品结构

### 1.1 定位【文档】

Alma 官方一句话：**“Local-First, Memory-First AI Agent app”**，同时是 **herdr 的 GUI 客户端**。

- 免费（home: “Free on every platform”），macOS / Windows / Linux 桌面 + iPhone（TestFlight）+ Android（APK，公测）。
- 两条产品线合在一个 App 里：
  1. **自带 agent 的聊天工作台**：多 provider、工具、MCP、Skills、Artifacts、Workspace、定时任务、Channels。
  2. **herdr 的聊天化前端**：把 herdr 里跑的 Claude Code / Codex / pi 会话渲染成聊天，待授权/待回答置顶，可手机回复。

### 1.2 技术栈【文档+推测】

- Electron（Chrome Relay 文档把内置浏览器称作 “Electron window”）。
- 前端插件体系高度模仿 VS Code：`manifest.json` 的 `engines/activationEvents/contributes`、`activate(context)`、`Disposable`、`StatusBarItem`、`QuickPick`、`SecretStorage`、`extensionPath/globalStoragePath`【文档】；按 API 形态推断为**同进程 JS 扩展，无进程隔离**【推测】。
- 数据目录：macOS `~/Library/Application Support/alma/`、Windows `%APPDATA%/alma/`、Linux `~/.config/alma/`【文档】。

### 1.3 功能版图（Settings 目录是产品结构的可靠索引）【文档】

| 域 | 能力 |
|---|---|
| Providers | OpenAI / Anthropic / Gemini / DeepSeek / Azure / OpenRouter / 任意 OpenAI 兼容；含 Codex、Cursor 订阅登录 |
| Agents | “specialist crew”——子代理可转交工作，每个 agent 可配模型（无独立文档页） |
| Tools | 20+：文件读写编辑/Glob/Grep/Notebook、Bash/BashOutput/KillShell、WebFetch/WebSearch(Google/小红书)、Task/Todo/PlanMode、Recall、ToolSearch、Browser*、ChromeRelay*、Skill/SlashCommand |
| Workspaces | 线程 ↔ 项目目录；文件树、Git 状态/diff/commit/push、artifact workspace |
| Memory | 跨会话记忆：自动抽取、向量召回、设置内增删改、Incognito |
| MCP | Marketplace + stdio/remote(SSE)、OAuth、`serverName__toolName` 命名、输出压缩声明 |
| Skills | Claude Agent Skills 兼容（`SKILL.md` + progressive disclosure），四级来源 |
| Prompts / Prompt Apps | 快捷提示词；带输入字段、模型、工具、快捷键的可复用模板 |
| Artifacts | HTML/React/Mermaid/SVG/代码，预览面板 + dev server |
| Plugins | 工具/UI/主题/provider/transform/composite，插件市场 |
| Hooks | 生命周期 shell 命令 |
| Scheduled Tasks | 定时/一次性任务与运行历史 |
| Channels | Telegram / Discord / 飞书 / 微信 / 邮件 与 Alma 对话（仅设置页提及，无文档） |
| Secrets | 加密 token，作为环境变量给 agent，永不回显 |
| Remote Access | 手机配对；Team（共享 agents/threads） |
| Data | 存储位置、自动备份、导出/导入（设置、provider、聊天历史、prompt apps、项目、MCP、主题、记忆） |
| Usage | 按模型的 token/成本 |

> 注意：Channels / Team / Agents(crew) / Hooks 只在 Settings 总览表里出现，**没有对应文档页**，细节【未知】。

### 1.4 与 herdr 的关系

- Alma 只做**客户端**：连接本机 herdr server（Unix socket / Windows named pipe），发现顺序与 herdr 一致（`HERDR_SOCKET_PATH`/`HERDR_SOCKET` → `HERDR_SESSION` → 默认 socket），并读取登录 shell 环境以便找到从终端启动的 herdr【文档】。
- Alma 可以新建 workspace/tab、启动 agent、向 pane 输入；也可以随时切回真实终端视图【文档】。
- herdr 仍是进程与 PTY 的 owner；“关掉 Alma 不影响 agent”【文档】。

---

## 2. Memory 模型（最详细）

> 本节先列**文档明确**的行为，再给**WitCode 用的数据结构草案**（草案是本文设计，不是 Alma 内部结构；Alma 闭源，内部 schema【未知】）。

### 2.1 文档明确写出的机制【文档】

**四段流水线**
1. **Extraction**：对话过程中识别重要信息；`Auto-Summarization` 打开后“在对话结束后”自动抽取（原文 “after each conversation” / “after they end”，**是线程结束还是会话结束未写明**【未知】）。
2. **Storage**：每条记忆带语义 embedding 存本地。
3. **Retrieval**：每次生成回复前自动召回；“Query Rewriting” 打开时先用模型改写查询。
4. **Usage**：召回内容作为上下文提供给模型。

**两类来源**
- Automatic：用户偏好、重要事实、项目细节、技术知识。
- Manual：消息上 “Remember this”、让 AI “记住…”、Settings → Memory 手填。

**检索参数（默认值）**
| 设置 | 默认 | 范围/说明 |
|---|---|---|
| Max Retrieved | 10 | 1–20 |
| Similarity Threshold | 0.7 | 0–1（设置页显示 0–100%） |
| Query Rewriting | 开 | 用模型改写查询 |
| Auto-Retrieval | 开 | 每次回复前召回 |
| Auto-Summarization | 开 | 对话结束后抽取 |

**记忆对象属性**
- `content`（可编辑）
- `importance` 0–1（越高越容易被召回）
- `durability`：`permanent`（永不自动删除）/ `temporary`（维护期可能被裁剪）
- `tags`（自定义，用于过滤）
- `source`：`chat`（对话抽取）/ `manual`（用户创建）/ `auto`（系统创建）
- `created_at`
- `access_count`（被召回次数）
- `associated thread`（若来自对话，仅记录出处）
- embedding（可换模型后 **Rebuild Embeddings** 全量重建，可取消）

**召回与工具**
- 自动召回 + 显式 `Recall` 工具（模型可主动检索）。
- Settings → Memory 提供“搜索记忆”测试框，显示命中与相关度分数；开启 Query Rewriting 时还能看到改写后的查询。

**编辑与遗忘**
- 单条编辑（内容/importance/tags/durability）、单条删除、`Clear All`（不可撤销）。
- 最佳实践里建议“合并重复/相似记忆、更新过期信息”——**说明产品没有自动合并/冲突消解，靠人工**。
- `temporary` 由“维护”裁剪，但**没有 TTL/衰减公式/维护周期文档**【未知】。

**隐私边界**
- Incognito Mode：该线程**不召回、不创建**记忆，且被排除在记忆处理之外。
- 主页称 “Memory you can read … shows you every memory to edit or forget”。
- 嵌入模型可指向 OpenAI / Google / 自定义 OpenAI 兼容端点 → **记忆正文会发给 embedding provider**（文档未把它列为隐私风险，但这是事实上的数据出境点）。

### 2.2 作用域：全局，不是按工作区

- 文档中记忆只有**一个全局库**；`associated thread` 只是来源标注，不是作用域。
- 没有“项目记忆 / 工作区记忆 / 用户记忆”的分层，也没有“未信任工作区不注入项目记忆”的概念【文档中不存在】。
- 没有按 workspace 过滤召回的设置。
- 结论：**Alma 的记忆是 user-global + 线程出处**（高置信，基于“设置全局 + 无作用域字段 + 列表只显示关联线程”）。

### 2.3 可见性与可审计性

| 维度 | Alma 现状 | 证据 |
|---|---|---|
| 用户可见 | 设置内列表，可搜索/编辑/删除；显示来源、durability、创建时间、access_count、关联线程 | 【文档】 |
| 单次回答用了哪些记忆 | **无引用、无“本次召回”面板** | 【文档未提；推测无】 |
| 变更历史 | 无版本、无 diff、无 supersede 链；编辑即覆盖 | 【推测，高置信】 |
| 抽取理由 | 无（不展示“为什么记住这条”） | 【推测】 |
| 召回分数 | 仅 Settings 的测试搜索显示；对话中不显示 | 【文档】 |
| 删除语义 | 硬删（Clear All 明确不可撤销） | 【文档】 |

对 WitCode 的含义：Alma 的“可读可忘”是**产品级最小可用**，达不到 SPEC §9 “model-visible means logged” 与 §6 可审计的要求。WitCode 必须把记忆注入与记忆写入都变成**日志事件**，否则无法回放、无法解释、无法追责。

### 2.4 与线程/工作区的关系

```
Provider/Model ──┐
                 ├─ Thread（模型、system prompt、温度、工具集、标题、文件夹、归档）
Workspace ───────┘        │
                          ├─ Message（parts、usage、pricing）
                          └─ Memory（全局库；仅记录 source_thread_id）
Incognito(thread) ──→ 该线程不读不写记忆
```

- 线程是会话单位；工作区只是文件访问根 + 项目技能来源，**不构成记忆边界**。
- 同一工作区的两个线程共享全部记忆；不同工作区之间也共享。
- 删除线程不会删除其派生记忆（文档未说会级联；`associated thread` 仅展示）。

### 2.5 数据结构草案（WitCode 用，非 Alma 内部）

> 目标：可审计、可回放、可遗忘、可分层；与 SPEC §2 事件、§9 日志、§10 上下文、§6 审批对齐。

```ts
interface MemoryRecord {
  memory_id: string                 // ulid，稳定
  v: 1
  scope: 'user' | 'project' | 'local' | 'session'
                                    // 与 §5.1 memory_scope 对齐：
                                    // user=用户全局；project=workspaceKey 维度；
                                    // local=本机项目内、不同步；session=仅本会话
  workspace_key?: string            // scope=project|local 时必填（身份而非路径，见 §2）
  kind: 'preference' | 'fact' | 'project' | 'decision' | 'procedure' | 'error_lesson'
  content: string                   // 单条自包含、可独立阅读；≤ 2k chars（可配）
  source: {
    thread_id?: string
    message_ids: string[]
    turn_id?: string
    extractor: 'auto' | 'manual' | 'tool' | 'import'
    model?: string
    prompt_version?: string
  }
  created_at: string
  updated_at: string
  last_used_at?: string
  use_count: number
  importance: number                // 0..1，召回加权
  durability: 'permanent' | 'temporary'
  tags: string[]
  status: 'active' | 'superseded' | 'forgotten'
  supersedes?: string[]             // 合并/纠错链：新记录指向被取代者
  embedding?: { model: string; dim: number; index_ref: string }  // 向量不进事件日志
  consent: {
    reviewed_by_user: boolean       // 自动抽取默认 false
    incognito_excluded: boolean
    contains_secret: boolean        // 命中密钥模式则拒绝入库
  }
  policy_digest: string             // 写入时的记忆策略摘要，便于审计
}

type MemoryEvent =
  | { type: 'memory/extracted'; record: MemoryRecord; evidence_msg_ids: string[] }
  | { type: 'memory/confirmed'; memory_id: string; by: 'user' | 'policy' }
  | { type: 'memory/superseded'; old_id: string; new_id: string; reason: string }
  | { type: 'memory/forgotten'; memory_id: string; reason: 'user' | 'ttl' | 'scope_delete' | 'secret' }
  | { type: 'memory/retrieved'; query: string; rewritten_query?: string; hits: { memory_id: string; score: number; rendered_hash: string }[]; budget_tokens: number }
  | { type: 'memory/injected'; memory_ids: string[]; block_hash: string; position: 'meta_user' | 'tool_result' }
  | { type: 'memory/policy'; policy: MemoryPolicy }
```

**MemoryPolicy（建议挂到 EngineProfile / 会话）**
```ts
interface MemoryPolicy {
  read: { scopes: ('user'|'project'|'local'|'session')[]; max_items: number; min_score: number; budget_tokens: number }
  write: { auto_extract: boolean; require_review: boolean; allowed_kinds: string[]; deny_if_secret: true }
  retention: { temporary_ttl_days: number; decay_half_life_days?: number; max_records_per_scope: number }
  embedding: { provider: string; model: string; local_only: boolean }   // local_only 时不外发正文
  incognito: boolean
}
```

**检索打分（建议，替代单一 cosine 阈值）**
```
score = cosine_sim
      × (0.7 + 0.3 * importance)
      × recency_decay(last_used_at, half_life)
      × scope_bonus(project/local > user > session?)   // 由策略决定
过滤：status=active、未过期、未命中 secret、scope ∈ policy.read.scopes
排序：score desc，取 top-K；渲染为带 memory_id 的 meta-user 块
```

**与 SPEC 的落点**
- 新 §10.7「长期记忆」：上述 record/policy/检索/注入/遗忘。
- §2：新增 `MemoryRecord` 概念与 `memory/*` 事件族（持久事实，进 SessionLog）。
- §3.2：记忆注入发生在**上下文组装**（模型调用前），必须写 `memory/injected`；记忆写入走工具 `memory_write` 或后台任务，均经流水线。
- §6：`auto_extract` 的写入默认 `ask`（或 `require_review`），`user` scope 可由用户一次性授权；**永不把记忆写入当成 allow 的副作用**。
- §9：记忆库可由 `memory/*` 事件重建（DB 是索引，日志是真源）。
- §11：`operation: 'memory_extract' | 'memory_embed'` 单独计量（对应 Alma 的 Memory Tool Model）。
- §5.1：`memory_scope` 扩展为 `memory_policy`（保留旧字段做兼容）。

### 2.6 与 WitCode §10 的差距（Alma 没做的）

| 能力 | Alma | WitCode 应有 |
|---|---|---|
| 分层作用域 | 无（全局） | user / project / local / session，未信任工作区不注入 |
| 注入可回放 | 无 | `memory/injected` + 渲染 hash，日志可重建 |
| 冲突/纠错 | 人工合并 | `supersedes` 链 + 抽取时相似度查重 + LLM 合并决议（写日志） |
| 遗忘 | 单条/清空 | 级联（删 workspace/线程）、TTL、导出前 redaction |
| 召回解释 | 仅测试框 | 对话内可展开“本次用了 3 条记忆（分数/来源）” |
| 本地嵌入 | 否（必须 provider） | 可选本地 embedding；`local_only` 时禁止外发 |
| 秘密防护 | 最佳实践靠提示词 | 入库前 secret 扫描，命中即拒 + 记事件 |

---

## 3. Local-first / 同步 / 移动端

### 3.1 Local-first 的真实边界【文档】

- “Threads live in a database on your machine, and your keys talk straight to your providers.”（home）
- “Alma runs entirely on your desktop. Your API keys and conversation history stay on your machine - we don't operate any cloud servers that process your data.”（guide）
- 数据目录可配；支持自动备份；导出/导入可选内容（settings/providers/chat history/prompt apps/projects/MCP/themes/**memories**）。
- Secrets：加密存储的 token，作为环境变量注入给 agent，“never shown back”。

结论：**单机默认 local-first**；但“不运营云”与手机中继存在张力，见 3.2。

### 3.2 跨设备：配对 + 直连 + E2E relay【文档】

- 一台 Alma 可驱动多台电脑：另一台打开 Settings › Remote Access，复制 **pairing link**，本机 “Add computer…” 粘贴。
- 连接路径：**同局域网直连优先**，否则走 **端到端加密的 Alma relay**。
- 手机：iPhone（TestFlight）/ Android（APK）与电脑配对；可读/回所有 agent、新建 agent、收 push。
- 多机 agent 合并为一个列表，每条标注来源机器，回复路由回正确机器。

### 3.3 Remote Screen / 模拟器【文档】

- 手机可**实时看并操控 Mac 桌面**（需 Screen Recording + Accessibility 权限）；触摸=鼠标、真实键盘、双向剪贴板/听写。
- 可观看/操控电脑上的 iOS Simulator 或 Android emulator；可看 agent 的内置浏览器（画中画）。

### 3.4 文档矛盾（重要）

- `guide/threads` 写 “Sync — Threads sync automatically when: Using the same account / WebSocket connection is active; Sync status shown in sidebar footer.”
- 但 `guide/`、`home`、`features/herdr` 全部强调 local-first、无云处理；且没有任何“账号/登录”文档。
- 判断：**这是旧版本（可能是 Web 端/云同步时代）的残留文档**，与当前 local-first + 配对模型冲突。不能据此认为 Alma 有账号云同步【文档冲突，取 local-first + 配对为准】。

同类矛盾：
- `guide/` 说 Linux “Ubuntu 20.04 or equivalent (**coming soon**)”，但 home 提供 AppImage/deb/rpm，herdr 页面也说 Linux 客户端可用。
- MCP 工具命名 `serverName__toolName`（双下划线）；WitCode §3.3 用 `mcp:<serverId>:<rawToolName>`（不同，不能混）。

### 3.5 隐私边界小结

| 数据 | 是否离开本机 | 说明 |
|---|---|---|
| 线程/消息 | 默认否 | 本地 DB；导出由用户发起 |
| API key | 否（除直连 provider） | OS 级加密存储；直连 provider |
| 记忆正文 | **可能** | 走 embedding provider（OpenAI/Google/自定义） |
| 手机访问 | 是 | 局域网直连或 E2E relay；内容经 relay 但加密 |
| Remote Screen | 是 | 屏幕像素流经 relay（E2E），权限敏感 |
| Team 共享 | 未知 | 无文档 |

---

## 4. HITL 收件箱 UX

> 本节除文档外，使用了 Alma 官网主页的 3 张官方截图（`desk-herdr-light`、`ios-agents-light`、`ios-agent-ask-light`，2026-12-06 抓取），相关断言标【截图】。

### 4.1 状态模型与排序

**herdr 的服务端状态**（Alma 直接消费）【文档+源码】：
`blocked`（等人）/ `working` / `done`（完成且未被该客户端查看）/ `idle`（完成且已看过）/ `unknown`。

**注意力优先级**（`src/app/api_helpers.rs`）【源码】：
```rust
(Blocked, _)        => 4
(Idle, seen=false)  => 3   // done
(Working, _)        => 2
(Idle, seen=true)   => 1
(Unknown, _)        => 0
```
- `agent.view.set` 支持按 `attention desc, state_change_seq desc` 排序，也支持按 workspace/tab/pane 顺序、status、agent、seen 排序。
- `seen` 是**每个客户端各自**的：一个客户端看过，不清除另一个客户端的 Done 徽标【文档】。
- 状态向上 rollup：blocked 的 agent 让 pane/tab/workspace 都显示 blocked；working 让 workspace 显示 active；done 保留到你查看【文档】。

**Alma 的分组**：桌面侧栏为 `Needs you` / `Working` / `Settled`（按 workspace 再分组）；iOS 为 `Needs You` / `Working` / `Settled` / `Later`，顶部有 `All` + 各 workspace 过滤 chip（chip 上的橙点【推测】表示该 workspace 有待处理）【文档+截图】。
- 每条右侧的状态文案区分 **`Wants approval`（要批准）** 与 **`Asked you`（要回答）**——不是笼统的 “needs input”【截图】。
- 条目副标题显示 agent 自己的一句话摘要 + `~/workspace`；标题旁可带 issue/PR 徽标（如 `#812`）【截图】。
- `Settled` 里的绿点【推测】表示“已完成但未看”（对应 herdr 的 done/seen 区分）【截图+推测】。
- 可按状态或名称排序；可 mute 单个 workspace/tab【文档】。

### 4.2 通知与抑制

- Alma：agent 需要你或完成时发桌面通知；手机 push；可按 workspace/tab 静音【文档】。
- herdr：`ui.toast.delay_seconds` 默认 **1 秒**，且 **“只有延迟到期时 pane 仍处于同一状态才通知”**——天然过滤两次工具调用之间的假完成【文档】。
- Alma 发布说明另有一条客户端去抖：herdr agent 在两个工具调用之间短暂显示 finished 会导致提示音中途响；修复为 **“保持 done 2.5 秒后才报告完成”**（v0.4.1700）【文档·release notes】。

### 4.3 快捷回复

【文档】home + features/herdr：
- 多选题 → **按钮**（不是终端提示符）。
- 批准命令 → 直接点。
- 排队下一条消息（queue next message）。
- 发文件/照片。
- 也可切到真实终端手动输入。

【截图】桌面端审批卡片（内联在对话流底部，不打断 transcript）：
- 标题 `Do you want to proceed?`、副标题 `Bash command`、等宽命令预览（灰底）。
- 选项逐条成按钮：`1 Yes` / `2 Yes, and don't ask again for pnpm exec vitest commands in /Users/me/code/alma` / `3 No, and tell Claude what to do differently (esc)`。
- 卡片下方仍是 `Message Claude` 输入框 + 附件按钮。
- 页面底部状态条：`Opus 4.5 · medium effort`、`~/code/alma`、git 分支、`48k context`【截图】。

【截图】iOS 的 AskUserQuestion 表单：
- 多问题 tab：`Database / Tests / Submit`（当前 tab 有勾/高亮）。
- 选项：`1 SQLite` / `2 Postgres` / `3 Type something.` / `4 Chat about this`。
- 底部原样保留终端提示：`Enter to select · Tab/Arrow keys to navigate · Esc to cancel`。
- 表单右上角有关闭与“在终端中打开/查看”图标。

机制推断【推测，高置信】：
- herdr 的 socket API **没有** “读取审批选项 / 代选选项” 的方法，只有 `pane.read`（读屏）、`agent.prompt`（打字+回车）、`agent.send_keys`。因此 Alma 的“选项按钮”只能来自：
  1. 解析 `pane.read --source detection` 的屏幕文本，提取 `❯ 1. Yes / 2. …` 这类行；
  2. 用方向键/数字键 + Tab + Enter 回填。
- 截图证据强化了这一点：卡片文案、编号、`(esc)`、`Tab/Arrow keys to navigate` 与 Claude Code 终端对话框**逐字一致**，且 herdr 没有任何结构化审批 API【截图+源码】。
- 对 pi 这类“自己上报状态”的 agent，可能还能从原生 session 文件拿到结构化问题；而 Claude Code/Codex 的 transcript 是否包含“未决审批”不可依赖（与版本/落盘时机相关），所以**大概率要回到屏幕**。

这也解释了 herdr 文档的警告：**“idle 状态不是批准授权；不要因为误判 idle 就往审批对话框里打字”**【文档】。以及 `agent.prompt` 在 agent 已 `blocked` 时返回 `agent_blocked`，避免把回复打进审批框【文档】。

### 4.4 多 agent 并行时如何避免打扰

| 手段 | 实现 |
|---|---|
| 置顶 | blocked 永远排最前（attention=4） |
| 分组 | Needs you / Working / Settled（+ iOS 的 Later） |
| 未读 | done 未查看才占优先级 3；查看后降为 idle；Settled 里用绿点表示未读【截图】 |
| 静音 | workspace/tab 级 mute |
| 去抖 | 1s（herdr）/ 2.5s（Alma done）状态稳定后才通知 |
| 延迟复核 | 通知前重查状态，状态变了就不发 |
| 手机端 | 同样的分组 + push；多机合并列表带机器标签 |
| 活动流 | home 提到 “Today”：agents 与 routines 干了什么，一个 feed |

### 4.5 与 WitCode §6 的对照

| 维度 | Alma/herdr | WitCode §6 现状 | 结论 |
|---|---|---|---|
| 审批载荷 | 屏幕文本（截图可证：与终端逐字一致） | 结构化 `ApprovalRequest`（tool_call/command + args_hash） | **WitCode 更强，不要退回屏幕解析** |
| 选项 | 屏幕按钮（含 “don't ask again” 与 esc） | `ApprovalDecision` 闭集 | WitCode 可直接渲染按钮，无需解析 |
| 状态语义 | `Wants approval` vs `Asked you` 分开 | `ApprovalRequest` 与问题工具未统一收件箱 | **借鉴文案与分类** |
| 排序 | attention 4→0 | 无收件箱概念 | **借鉴排序与 rollup** |
| 未读 | per-client seen | 无 | 借鉴（但服务端仍是权威，见 R4） |
| 去抖 | 状态稳定 N 秒才通知 | 无 | 借鉴，写入 §6 |
| 上下文条 | 模型/effort/cwd/分支/context | 无统一呈现 | 借鉴（放进 §3.1 状态栏） |
| 批量批准 | “Approve All” | §6 明确禁止自动批准清单 | **拒绝**；最多做“同类低风险批量”，且逐条 args_hash 绑定 |
| 多 agent | 状态 rollup 到 workspace | §8 子代理状态面板 | 把 rollup 规则写进 §2 投影 |

### 4.6 截图还暴露的细节（可直接用于 UI 规格）

- 桌面侧栏顶部是 **机器选择器**（`This computer`）+ **Alma / Herdr 双模式切换**；多机是真实使用场景，不是附加功能【截图】。
- transcript 把工具调用折叠成一行（`Ran 1 command, read 1 file`、`Read 1 file, searched once`、`Edited 2 files`、`Worked for 4m 00s`），点开才展开【截图】。
- 工具行有独立图标与状态（✓ / spinner），审批问题以卡片形式“浮”在流末尾，而不是弹模态框【截图】。
- 输入框常驻 `Message Claude`，即“排队消息”与“回答审批”共用一个 composer；这对 WitCode 的 §3.1 布局与 §8.3 投递点是直接参照【截图】。

---

## 5. herdr 与外部 agent 适配架构

### 5.1 是什么

- 定位：**“the runtime your coding agents live on”**；终端 workspace manager（workspace → tab → pane → 真实 PTY）。
- 不是 agent 框架：不实现模型循环、不定义工具协议；agent 是 pane 里的普通前台进程。
- 单 Rust 二进制；server + 多个 client；client 可 detach，server 与 pane 继续跑。
- 支持约 20 个 agent 的“识别 + resume”，其中 5 个（Command Code、Crush、Kiro CLI、Muse Code、Prime Agent）是 agent 自己上报（无需安装集成）【文档】。

### 5.2 拓扑与协议

```
herdr client (TUI / GUI 客户端 / 脚本)
        │  newline-delimited JSON over UDS | Windows named pipe
        ▼
herdr server ── owns panes/PTYs, workspace/tab layout, agent state, session.json
        │
        ├── pane 1: claude (PTY)
        ├── pane 2: codex  (PTY)
        └── pane 3: shell
```

- 传输：**每行一个 JSON 请求**，`{id, method, params}` → `{id, result}` 或 `{id, error:{code,message}}`；订阅会保持连接并推送事件【文档】。
- 方法族：`session.snapshot`、`workspace.*`、`worktree.*`、`tab.*`、`pane.*`（含 `send_text/send_keys/send_input/read/report_agent/report_agent_session/report_metadata/release_agent`）、`agent.*`（list/get/read/prompt/wait/rename/focus/start/attach/view.set）、`events.subscribe/wait`、`integration.*`、`plugin.*`、`notification.show`、`server.*`【文档+源码】。
- 终端帧另有一套**二进制协议**（`src/protocol/`：surface_delta/scroll/reuse、render_ansi、wire），用于客户端渲染；JSON API 不传字节流【源码+文档 “numbered binary protocol remains”】。
- `agent.prompt` 可带 `wait {until, timeout_ms}`，一次调用完成“提交 + 等待”，避免竞态；若 agent 已 blocked，直接返回 `agent_blocked`，不发送输入【文档】。

### 5.3 状态模型与 rollup

- 状态：`blocked / working / done / idle / unknown`；CLI/API 的 `done` ≡ `idle && !seen`【文档】。
- 仲裁（源码可证的优先级意图）：
  1. **完整生命周期上报**（integration 明确报告 working/idle/blocked）优先于屏幕；
  2. 屏幕 manifest 的 `visible_blocker` 可以覆盖非 blocked 的上报（因为“看得见的审批框”比上报更新）；
  3. `skip_state_update` 的屏幕（transcript viewer / model picker）不更新状态；
  4. 无规则命中 → 已知 agent 回退 `idle`，并标注 `default_known_agent_idle_fallback`；
  5. 纯 shell/未知程序 → `unknown`。
- 关键安全语义【文档】：**blocked 检测刻意保守**（只匹配已知审批/问题 UI 的实时底屏）；回退是 idle 而不是 blocked；**idle 不是授权**；自动化若信任错误的 idle 可能往审批框里打字。
- `agent.wait` 是 server-owned、事件驱动，并**钉住解析到的 pane occupant**，防止 agent 被替换后误满足 wait【文档】。
- `state_change_seq` / `completion_seq`：状态迁移序号；后者表示“本次 idle 确实完成过工作”，与是否被查看无关【源码】。

### 5.4 四层适配（这是 external agent runtime 的核心）

| 层 | 机制 | 权威性 | 需要安装 | 适用 |
|---|---|---|---|---|
| 1. 进程识别 | 前台进程名 / `HERDR_AGENT` 环境提示 / `HERDR_PROCESS_DETECTION=child-groups` | 识别 agent 种类 | 否 | 所有 |
| 2. 屏幕 manifest | 对 pane 底屏/提示框/OSC title 跑正则规则 | 状态（默认） | 否 | Claude/Codex 等 TUI |
| 3. 宿主 hook 上报 | 向 socket `pane.report_agent` 报 `working/idle/blocked` + `resume_argv` | 状态（覆盖屏幕） | 是（写 agent 配置） | pi/OpenCode/Kimi/… |
| 4. OSC 7501（终端内带） | agent 在输出里发 `ESC ] 7501 ; state=... : app=... BEL/ST` | 状态（根 agent） | 否 | 任何愿意实现的 agent |

OSC 7501 细节【源码，**文档未记载**】：
- 支持查询：herdr 向 pane 写 `\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth`，agent 可据此宣告支持。
- 上报：`state ∈ {working, blocked, idle|done|error, clear}`，`app=<label>`，只接受**根**（`id=` 非空即拒绝），payload ≤ 4096B，禁止控制字符。
- `done`/`error` 都折叠为 `Idle`。
- 意义：给“不想装 hook、也不想被屏幕正则绑架”的 agent 一条**显式、带内、无特权**的上报通道。

### 5.5 Detection manifest 细节（可复用的声明式设计）

`distribution/agent-detection/*.toml`【源码】：
```toml
id = "claude"
version = "2026.10.11.1"
min_engine_version = 2
aliases = ["claude-code"]

[[rules]]
id = "live_blocked_form"
state = "blocked"
priority = 980
region = "after_last_horizontal_rule"
visible_blocker = true
contains = ["esc to cancel"]
any = [ { contains = ["enter to confirm"] }, ... ]
not  = [ { contains = ["do you want to proceed?"] }, ... ]
```
- 匹配器：`regex` / `line_regex` / `contains` / `any` / `all` / `not`，可组合。
- 区域（region）：`osc_title`、`osc_progress`、`bottom_non_empty_lines(N)`、`prompt_box_body`、`last_non_empty_above_prompt_box`、`after_last_horizontal_rule`、`after_last_prompt_marker`、`before_current_prompt_marker`、`whole_recent`、`whole_recent_without_current_prompt_marker`。
- 优先级 0–1100；命中最高优先级规则；`skip_state_update` 用于“用户正在看 transcript / 选模型菜单”这类**不应改状态**的屏幕。
- 规则带 `visible_blocker/visible_working/visible_idle` 证据标志，`agent explain` 可输出命中了哪条、哪个区域、哪些证据——**可解释性设计值得抄**。
- 远程更新：从 herdr.dev 拉 manifest，**自动应用**（可按 `[update] manifest_check=false` 关闭）；本地 override 永远优先；新增 agent 仍需升级 binary【文档】。

风险：远程 manifest 是**未签名的规则下发通道**（文档未提签名）。虽然规则只做分类、不执行动作，但恶意/错误规则可让客户端误判 blocked/idle。WitCode 若采纳，必须签名 + 只允许分类、不允许授权，并默认 fail-closed 到 `unknown`。

### 5.6 集成安装（hook 注入）

以 Claude Code 为例【文档+源码】：
- `herdr integration install claude` 写 `~/.claude/hooks/herdr-agent-state.sh`，并修改 `settings.json` 增加 hook 条目；只匹配 `SessionStart` 的 `startup|resume|clear|compact|fork`。
- hook 收到的 JSON 里有 `session_id`、`transcript_path`、`source`；hook 通过 **Python 直连 UDS** 发 `pane.report_agent_session`（不是 CLI），带 `agent_session_id`、`agent_session_path`、`seq`（纳秒时间戳，防乱序）。
- Codex：写 `hooks.json` + 确保 `[features] hooks = true`；Copilot/Cursor/Grok/Droid/Qwen/Qoder 类似；OpenCode/Kilo/Hermes 是插件文件；Kimi 写 `config.toml` 的 `[[hooks]]`。
- 所有安装都要求配置目录**已存在**，不创建；卸载只删自己的条目/脚本。
- 安装版本号强制：`integration status` 可查；旧版本 resume 会失败。

### 5.7 Resume：只存引用，不读 transcript

- 集成上报 `agent_session_id`（Claude/Codex/Copilot/Devin/Droid/Kimi/Qoder/Qwen/Grok/Cursor）或 `agent_session_path`（Pi/OMP）。
- 也支持 agent 自己上报 `resume_argv`：首元素必须是 PATH 上的裸命令名，≤64 参数、≤8KiB、不含单引号/控制字符；必须先 `report_agent` 持有 pane，否则 `resume_not_accepted`【文档】。
- server 重启后：按保存的 cwd + resume argv 重开 pane；失败的引用回退为普通 shell，**保留布局与错误**，不静默跳到 home【文档】。
- `AgentInfo.agent_session` 只暴露 `{source, agent, kind: 'id'|'path', value}`；`agent_session_path` 只作为**输入**接受，不在 `AgentInfo` 里回显 path【源码】。

**谁读 transcript？** 文档明确 “Claude Code, Codex and pi transcripts are read directly”【文档】，但 herdr 没有任何 transcript API，也不解析 JSONL（源码只有测试里的 `.jsonl` 文件名）。因此：
- GUI 客户端（Alma）自己实现 per-agent **transcript adapter**：按 `session_id`/`session_path` 定位原生 session 文件并解析【推测，高置信】。
- Claude Code 路径形如 `~/.claude/projects/<encoded-cwd>/<session-id>.jsonl`；Codex 在 `~/.codex/sessions/...jsonl`；pi 直接给 path【推测；具体格式随版本变化】。
- 截图显示 transcript 把工具调用折叠为 `Ran 1 command, read 1 file` / `Edited 2 files` / `Worked for 4m 00s` 这类**结构化摘要行**，同时又能在流末尾渲染**未决审批卡片**——说明 Alma 是“**读原生 transcript 渲染历史 + 读屏幕处理当前交互**”的混合模式【截图+推测，高置信】。
- 这解释了为什么只有 3 个 agent 有聊天视图，其余只有终端：**transcript adapter 是客户端工作量，不是运行时能力**。

### 5.8 插件与信任（反例）

- 插件 = `herdr-plugin.toml` + 任意 argv（Bash/JS/Lua/Rust 均可）；Herdr 只做 manifest 校验、启动、日志，**不沙箱、不审查代码**【文档】。
- 插件拥有**完整 CLI/socket 权限**（“the entire Herdr CLI is the plugin API”）【文档】。
- v1 只有 manifest 声明式能力：`[[startup]]`、`[[actions]]`、`[[events]]`、`[[panes]]`、`[[link_handlers]]`；无运行时注册、无托管存储 API。
- 安装：`plugin install owner/repo/subdir`，交互式显示源码/命令预览，构建后注册；`--yes` 跳过；`--ref` 固定版本。
- Marketplace = GitHub topic `herdr-plugin` 的自动索引（30 分钟刷新），无审核。

→ 与 WitCode §3.4 的“能力表 + 授权 + 审计 + 只收紧”完全相反，只能借 manifest 形状，不能借信任模型。

### 5.9 恢复与 handoff

- Detach/reattach：进程不断（最强）。
- Server 重启：恢复 workspace/tab/pane/cwd/layout/focus；进程不保；agent 只在有 session ref 时 resume；pane 历史默认关闭（`[experimental] pane_history = true`，因为可能含密钥）【文档】。
- `session.json` 损坏：保留原始字节到 `session-backups/`，保留最近 3 份，不自动恢复；另有最多 48 份布局快照 `session-snapshots/`（≥15 分钟间隔）【文档】。
- Live handoff：升级时把 live pane 批量转交给新 server（≤64/批），保住 PTY；实验性 `--handoff`【文档】。

### 5.10 局限

- 无 ACP / 无 stdio agent 协议 / 无 MCP client（herdr 自己不接 MCP）。
- 状态本质是“终端 UI 的函数”，厂商改 TUI 就坏；靠远程 manifest 打补丁。
- 无沙箱、无审批模型：`pane.send_text` 等价于在 shell 里打字。
- 多机/SSH 是终端转发，不是分布式 agent 调度。
- 不做消息总线/子代理编排；agent 间协作靠 CLI（`agent wait` / `agent prompt`）+ skill。

---

## 6. 对 WitCode 的 5 条借鉴建议

> 标注“改 §X”均为 `data/SPEC-v2.md` 的章节。每条给出：借鉴什么 → 怎么改 → 验收。

### R1（最高优先）长期记忆作为核心子系统，而不是上下文插件

**借鉴**：Alma 证明“记忆可读、可改、可忘”是用户能理解的最小产品形态；`importance + durability + tags + access_count + 关联线程` 这组字段足够支撑 UI；`Incognito` 是必需的隐私开关；`Rebuild Embeddings` 说明 embedding 模型必须可替换。

**改 SPEC**
- **新增 §10.7「长期记忆（Memory）」**：`MemoryRecord` / `MemoryPolicy` / 检索打分 / 注入位置 / 去重与 supersede / TTL 与遗忘 / 本地嵌入。
- **§2 概念**：新增 `MemoryRecord`、`MemorySnapshot`；事件族 `memory/extracted|confirmed|superseded|forgotten|retrieved|injected|policy`，全部进 SessionLog（持久事实）。
- **§3.2 流水线**：新增“上下文组装”环节的固定钩子 `context/memory-inject`（只读投影，不可被插件放宽）；记忆写入实现为 `memory_write` 工具 / 后台任务，走 pre-execute + 审批。
- **§6**：`auto_extract` 默认 `ask`（或 `require_review: true`）；`memory` 作为新的 `Capability`（`CapabilityRule` 可 deny/ask/allow）；**记忆写入不得被任何 allow 规则静默放行**（对齐 §6 “任何模式都不自动批准清单”）。
- **§5.1**：`memory_scope?: 'user'|'project'|'local'` 升级为 `memory_policy: MemoryPolicy`（保留旧字段兼容）；未信任工作区（§3.3 workspaceTrust=pending）**不读不写 project/local 记忆**。
- **§9**：记忆库是索引，`memory/*` 日志是真源；启动时可按日志重建（类似 §9 的日志重放）。
- **§11.3**：新增 `operation: 'memory_extract' | 'memory_embed'`，默认 economy 档（对应 Alma 的 Memory Tool Model，且明确禁止 reasoning 模型做记忆操作）。
- **§14**：M4（与伙伴同期）交付最小记忆闭环：抽取→审核→召回→引用→遗忘。

**验收**
1. 任一模型可见的记忆文本，都能由 `memory/injected` + 记录版本重建；
2. 删除 workspace 时，其 project/local 记忆级联 forgotten，user 记忆不受影响；
3. Incognito 线程零读写（日志可证）；
4. 召回面板显示 memory_id/score/来源；
5. 记忆导出默认 redaction，secret 命中拒绝入库。

### R2 注意力收件箱（Attention Inbox）作为一等 UI 与契约

**借鉴**：herdr 的 `attention` 排序（blocked 4 > unseen done 3 > working 2 > seen idle 1 > unknown 0）、状态 rollup、per-client `seen`、workspace/tab mute、通知“延迟 + 状态复核”、Alma 的 2.5s done 去抖与“Today”活动流。Alma 的“选项按钮”体验值得学，但**实现必须基于结构化审批载荷**，不能学它解析屏幕。

**改 SPEC**
- **新增 §6.3「注意力与收件箱」**：
  ```ts
  interface InboxItem {
    item_id: string
    kind: 'approval' | 'question' | 'blocked' | 'done' | 'failed'
    agent_id: string; session_id: string; workspace_key?: string
    priority: 4|3|2|1|0           // 固定枚举，宿主计算
    state_change_seq: number
    unread: boolean                // per-client，由客户端上报 seen，不写会话状态
    muted: boolean                 // 继承 workspace/tab mute
    payload: ApprovalRequest | QuestionPayload | RunResult
    actions: ActionDescriptor[]    // approve/deny/answer/queue，绑定 args_hash
  }
  ```
- **§2 投影**：新增 `inbox` 事件族（`inbox/item-added|updated|removed`）与 `snapshot.inbox`；排序**只在服务端**计算，客户端不得自行重排。
- **§3.1 布局**：主视图 + 伙伴侧栏 + 子代理面板 + **收件箱列**（可折叠）；收件箱只提交 intent，不写状态。
- **§6**：
  - 通知前置条件 = `blocked` 或 `done`，且**状态在 `notify_debounce_ms`（默认 1500）内未变**；
  - `done` 需 `completion_seq` 稳定 ≥ 2.5s 才提示（吸收 Alma 的假完成教训）；
  - mute 作用域 = workspace/tab/session，持久化，不影响状态与 rollup；
  - **不做跨风险等级的 “Approve All”**；仅允许同一 `tool + args_hash 前缀 + risk_level=low` 的批量，且逐条可撤销；
  - `idle` 永不视为批准/授权（写进 §6 硬不变量，与 herdr 文档一致）。
- **§8**：子代理的 `waiting_approval` / `waiting_input` 必须映射成 InboxItem，父代理的收件箱与子代理共享同一排序。

**验收**
1. 3 个 agent 同时阻塞，收件箱顺序稳定且与 `state_change_seq` 一致；
2. 客户端 A 看过 done 不清除客户端 B 的未读；
3. 审批等待期间用户发的聊天消息进入排队（§5.1 `pending_input_delivery` / §8.3 投递点），既不能写进审批对话框，也不能代替 `approved/rejected` 决议；
4. 静音 workspace 后无桌面通知，但收件箱仍计数。

### R3 新增 `agent_runtime` 贡献点：把外部 agent 当“可声明适配的 PTY 运行时”

**借鉴**：herdr 的分层适配（进程识别→屏幕 manifest→hook 上报→OSC 7501）、状态仲裁、`agent_session` + `resume_argv`、`agent.wait` 的 occupant pinning、`agent explain` 可解释性、resume 失败保留布局。WitCode 不需要变成终端 multiplexer，但需要一个**受控的外部 agent 运行面**（Claude Code/Codex 用户已经在用）。

**改 SPEC**
- **§3.3 贡献点**：新增 `agent_runtime`，声明式描述符（数据，不含可执行代码）：
  ```ts
  interface AgentRuntimeDescriptor {
    id: string                       // 'claude-code' | 'codex' | 'pi' | ...
    detect: { process_names: string[]; env_hint?: string }
    launch: { argv: string[]; cwd: 'workspace' }
    resume: { kind: 'id' | 'path'; argv_template: string[] } | null
    state_sources: ('hook' | 'osc' | 'screen' | 'process')[]   // 有序，前者优先
    screen_manifest?: { version: string; rules: ScreenRule[]; signature?: string }
    transcript?: { adapter_id: string; format: 'jsonl'; locate: 'session_path' | 'derived' }  // 只读
    capabilities: { can_prompt: boolean; can_approve: boolean; can_resume: boolean; can_stream_transcript: boolean }
  }
  ```
- **§3.3/§3.4**：`agent_runtime` 与 `mcp_server` 同级——安装时逐项批准；**hook 安装器是写 agent 配置的可执行动作**，必须走 §3.2 流水线 + §6 审批 + 展示 diff；不接受“静默写 ~/.claude/settings.json”。
- **§2**：新增 `runtime_session` 概念：`{runtime_id, native_session_ref, resume_argv, cwd, workspace_key}`；`native_session_ref` 不暴露 path 给 UI（只给 kind/value），避免路径泄露。
- **§7**：外部 agent 的 PTY 不是沙箱；`SandboxProviderCapabilities` 必须如实标注 `enforcement: 'partial'`；写操作仍受工作区策略约束。**向 pane 发送文本 = shell 级能力**，按 `Capability='shell'` 审批，Web 端只读 MVP 禁止。
- **§9**：恢复语义——server 重启后先恢复布局，再按 `resume` 重开；session ref 失效 → 普通 shell + 保留错误，不删 pane；`agent.wait` 必须 pin occupant。
- **§14**：新增 M5.5（或 M6 前）“外部运行时（只读聊天 + 审批）”；MVP 明确不做（写入 §1.3 非目标）。

**状态仲裁（必须写进 SPEC，防止误判）**
1. `hook`/`osc` 明确上报 > `screen`；
2. `screen.visible_blocker` 可把非 blocked 提升为 blocked（看得见的审批框更可信）；
3. `skip_state_update` 的屏幕（transcript viewer / picker）不更新状态；
4. 无命中 → 已知 agent 回退 `idle` 并标注 fallback，未知 → `unknown`；
5. **`idle`/`unknown` 绝不等于“可以往 pane 里打字”**；发送前必须 `blocked` 检查；
6. 每条状态变更写 `runtime/state-changed {from,to,source,rule_id,evidence}`，支持 `explain`。

**验收**
1. 安装 Claude Code 适配后，能看到 working/blocked/idle，且 blocked 能定位到 rule_id；
2. 关闭 hook 只靠屏幕，仍能识别；两者冲突时 hook 胜；
3. server 重启后 resume 成功；伪造 session ref 失败但 pane 保留；
4. 向 blocked agent 发送文本时默认拒绝或排队并写日志，绝不自动选择审批项。

### R4 快照/事件的重同步语义（把 herdr 的 `events_lost` 规则写死）

**借鉴**：herdr `session.snapshot` + `events.subscribe` 的边界规则——快照与事件**没有共享序号**；事件只是**失效信号**，不能无条件回放到快照上；订阅落后于环形缓冲（512 条）就发 `events_lost` 并**关闭该订阅连接**，客户端重订阅 + 重新 snapshot + 串行刷新。SPEC §2 已有 `gen/rev + RFC6902 delta`，但缺“gap/lost”的显式契约。

**改 SPEC**
- **§2 投影**：
  - 增加 `resync_required {reason: 'gen_mismatch'|'events_lost'|'decode_error'}` 控制事件；
  - 明确“delta 只能在 `gen` 相同且 `base_rev` 连续时应用；任何缺口 → 丢弃本地缓存 → 请求 snapshot”；
  - 明确 snapshot 与 delta 之间**不做重放**，snapshot 是权威替换；
  - `seen/unread` 是**客户端本地状态**，不进 snapshot/delta；避免多端互相清除未读。
- **§9**：明确“事件环形缓冲不是日志”；SessionLog 仍是唯一真源；投影断流不得影响日志写入与恢复。
- **§3.5 Web 端**：WebSocket 断线重连必须走同一 resync 流程，禁止“补发缓存事件”。

**验收**
1. 人为丢弃 1 个 delta，客户端检测 `base_rev` 缺口并 resync，不出现“少一条消息”；
2. 订阅溢出触发 `events_lost`，连接关闭且不影响其他订阅者；
3. 两端同时在线，A 的已读不影响 B。

### R5 工具输出安全声明（exact / compact / passthrough）

**借鉴**：Alma 的 `outputSafetyMode`：插件工具显式声明；**未知工具默认 `exact`**（安全侧）；MCP 通过 `_meta["alma/outputSafetyMode"]` 或描述后缀声明；`passthrough` 用于二进制/截图。herdr 无此概念，但 WitCode §10.3 的 offload 正需要这个“作者声明 + 宿主默认安全”的契约，否则压缩会破坏 ID/源码/结构化输出。

**改 SPEC**
- **§5.1 ToolDeclaration** 增加：
  ```ts
  output_safety?: 'exact' | 'compact' | 'passthrough'   // 默认 exact
  ```
- **§10.3**：
  - `exact`：**禁止有损压缩/截断**；超限时只做“落盘 + 指针 + 头尾摘要”，且指针必须可 recall 原文；
  - `compact`：允许按工具类型 offload/摘要；
  - `passthrough`：完全不处理（二进制、图像、base64）；
  - **默认 exact**（第三方/MCP/未知工具），与 Alma 一致；
  - 错误/堆栈/审批凭据/用户原始指令仍按 §10.3 排除名单永不自动清除。
- **§3.3 MCP**：`tools/list` 投影时读取 `_meta["witcode/outputSafetyMode"]`（或工具描述指令）→ 映射到 `output_safety`；`annotations` 仍不映射权限；无法识别时 exact。
- **§11**：压缩节省 token 的统计要区分 `exact`（不计入“可回收”）与 `compact`。

**验收**
1. 声明 exact 的工具输出 100% 可 recall 原文；
2. 未声明工具默认 exact，压缩器不碰；
3. MCP 输出声明 compact 后可被压缩且指针可回读。

---

## 7. 差异与风险（不能照搬）

### 7.1 结构性差异

| 维度 | Alma + herdr | WitCode |
|---|---|---|
| 内核归属 | Alma 闭源 GUI；agent 内核在外部（Claude Code/Codex/pi） | 自有核心（Tauri + Rust），自己实现 loop/工具/审批/日志 |
| Agent 来源 | 终端进程 + 屏幕/hook 适配 | 自有主代理 + 子代理；外部 runtime 是新增面 |
| 状态权威 | 屏幕正则 + 上游 hook | 结构化事件 + 日志（更强） |
| 审批 | 屏幕按钮 + “Approve All” | 闭集 `ApprovalDecision` + fail-closed（更强） |
| 记忆 | 全局、弱审计 | 需分层、可回放、可遗忘 |
| 插件 | 同进程 JS，无沙箱，可 cancel 工具 | 能力表 + 授权 + 审计 + 只收紧 |
| 多端 | 自带 relay + Remote Screen | Web 只读 + 无云中继（MVP） |

### 7.2 不可照搬清单

1. **Alma 的 “Approve All”**：跨工具/跨风险批量批准，违反 §6 “任何模式都不自动批准清单”。最多做同质低风险批量。
2. **Alma 插件 `tool.willExecute` 可 `cancel`/改 `args`**：等于插件可绕过审批与沙箱；违反 §3.2/§3.4。WitCode 的 hook 只能收紧，且敏感 hook 不可放宽。
3. **全局无作用域记忆**：跨项目污染；且 embedding 外发是隐性数据出境。必须分层 + 本地嵌入选项 + redaction。
4. **屏幕解析当审批选项**：TUI 一变就错；错误的 idle 会导致往审批框打字。WitCode 有结构化 `ApprovalRequest`，不要退化。
5. **Remote Screen / 中继 / Team 共享**：引入云端与远程控制面，超出 MVP 非目标；若要做，需单独威胁模型（E2E、同意、审计、撤销）。
6. **herdr 插件信任模型**：任意 argv + 全 CLI 权限 + 无沙箱；与 §3.4 相反。
7. **远程 manifest 自动更新**：未签名规则下发；若采纳，必须签名 + 只分类 + fail-closed 到 unknown。
8. **把 `agent.wait`/`pane.send_text` 暴露给 Web 端**：终端写入 = 命令执行；Web MVP 只读。

### 7.3 风险表

| 风险 | 来源 | 缓解 |
|---|---|---|
| 外部 agent 的 TUI 变更导致状态误判 | 屏幕 manifest | 优先 hook/OSC；屏幕仅 fallback；`unknown` 不触发输入；explain + 规则版本化 |
| 误判 idle 后自动发送 prompt | herdr 文档明确警告 | 发送前检查 blocked；`idle` 不作授权；审批绑定 args_hash |
| 记忆跨项目泄露 | Alma 全局记忆 | scope + workspaceTrust 门禁 + 未信任不注入 |
| 记忆正文外发 | embedding provider | `local_only` 选项 + 首次同意 + 导出 redaction |
| 插件/hook 安装器写 agent 配置 | herdr 静默写 settings.json | 安装审批 + diff 预览 + 可卸载 + 写入审计 |
| 远程规则下发被篡改 | herdr manifest | 签名 + pin 版本 + 只分类 |
| 事件断流导致投影错乱 | 快照/事件无共享序号 | `events_lost`/`resync_required` + 串行刷新 |
| 许可 | herdr Apache-2.0；Alma 闭源 | 只重写契约，不复制 Alma 资产/文案；若复用 herdr 代码需保留 NOTICE |

### 7.4 文档/证据的坑（写笔记时已剔除的不可靠项）

- Alma `guide/threads` 的 “Sync / same account / WebSocket” 与 local-first 冲突，判为旧文档残留。
- Alma `guide/` 说 Linux “coming soon”，与下载页/herdr 页冲突。
- Alma MCP 命名 `serverName__toolName` 与 WitCode `mcp:<serverId>:<tool>` 不同，不要混用。
- herdr OSC 7501 只在源码中出现，**官方文档未记载**，属未稳定接口；若借鉴需自行定义并版本化。
- Alma 记忆的“对话结束后抽取”未定义“结束”的粒度；`temporary` 的维护/裁剪策略未公开；`Clear All` 是否级联线程未知。
- Alma 是否使用 SQLite/向量库未公开；本文不对其内部存储做断言。

---

## 附录 A 来源清单

**Alma（文档站，2026-12-06 抓取）**
- https://alma.now/llms.txt 、https://alma.now/sitemap.xml
- https://alma.now/docs/guide/ 、/guide/quick-start 、/guide/chat 、/guide/threads
- https://alma.now/docs/features/ 、/features/herdr 、/features/memory 、/features/tools 、/features/workspaces 、/features/artifacts 、/features/mcp 、/features/skills 、/features/prompts 、/features/prompt-apps 、/features/reasoning 、/features/chrome-relay
- https://alma.now/docs/settings/ 、/settings/memory 、/settings/general 、/settings/mcp 、/settings/skills 、/settings/workspace 、/settings/network 、/settings/about 、/settings/ui
- https://alma.now/docs/plugins/ 、/plugins/getting-started 、/plugins/api-reference 、/plugins/hooks-events 、/plugins/ui-api 、/plugins/examples
- https://alma.now/docs/providers/ 、/providers/custom
- 主页 https://alma.now/ ；发布页 https://github.com/yetone/alma-releases/releases（v0.4.1707，2026-12-06）
- 主页截图：`https://alma.now/assets/site/desk-herdr-light.webp`、`ios-agents-light.webp`、`ios-agent-ask-light.webp`、`desk-chat-light.webp`（本地 PNG 转换：`tmp/alma/*.png`）
- npm `alma-plugin-api@0.1.2` 类型定义（仓库 yetone/alma-plugins）

**herdr**
- https://herdr.dev/llms.txt（stable 0.9.5）、https://herdr.dev/llms-full.txt
- https://herdr.dev/docs/{agents,integrations,socket-api,add-herdr-support,concepts,plugins,session-state,persistence-remote}/
- 仓库 https://github.com/herdrdev/herdr（Apache-2.0，v0.9.5）
- 本地只读克隆：`C:\Data\work\agent\WitCode\tmp\herdr\`
  - `distribution/agent-detection/*.toml`（claude.toml / codex.toml / index.toml）
  - `src/detect/mod.rs`、`src/detect/manifest.rs`
  - `src/api/schema/agents.rs`、`src/api/schema/panes.rs`、`src/api/event_hub.rs`
  - `src/app/api_helpers.rs`（attention 优先级）
  - `src/integration/assets/claude/herdr-agent-state.sh`、`src/integration/mod.rs`
  - `src/pane/osc.rs`（OSC 7501）、`src/agent_resume.rs`

**本地缓存（便于复核）**
- `C:\Data\work\agent\WitCode\tmp\alma\_corpus.txt`（Alma 全站正文）
- `C:\Data\work\agent\WitCode\tmp\alma\herdr_full.txt`（herdr 全量文档）
- `C:\Data\work\agent\WitCode\tmp\alma\plugin_api.txt`、`hooks.txt`、`releases.txt`
- `C:\Data\work\agent\WitCode\tmp\alma\desk-herdr-light.png`、`ios-agents-light.png`、`ios-agent-ask-light.png`

## 附录 B 证据分级索引（关键断言）

| 断言 | 级别 |
|---|---|
| Alma 免费、闭源、多端 | 【文档】；Electron 为【文档措辞+推测，高置信】 |
| Alma 记忆的抽取/召回/字段/默认值/Incognito | 【文档】 |
| Alma 记忆全局、无作用域、无引用 | 【文档缺失 + 推测，高置信】 |
| Alma 的审批按钮来自屏幕解析 | 【截图 + 源码缺失 + 推测，高置信】 |
| Alma 分 `Wants approval` / `Asked you`、Needs You/Working/Settled/Later | 【截图】 |
| Alma 读 Claude/Codex/pi 的原生 transcript | 【文档】明确“read directly”；具体路径/格式【推测】 |
| Alma 是“transcript 渲染历史 + 屏幕处理未决交互”的混合模式 | 【截图 + 推测，高置信】 |
| herdr Apache-2.0、Rust、server/client、JSON-lines UDS/named pipe | 【文档+源码】 |
| herdr 四层适配、状态仲裁、blocked 保守回退、idle 非授权 | 【文档+源码】 |
| OSC 7501 | 【源码】，官方文档未记载 |
| herdr 不读 transcript、只存 session ref/resume argv | 【文档+源码】 |
| herdr 插件无沙箱、全 CLI 权限 | 【文档】 |
| 远程 manifest 自动更新且未提签名 | 【文档】 |
| Alma “Sync/账号/WebSocket” | 【文档矛盾，判为旧残留】 |

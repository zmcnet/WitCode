# WitCode 开发文档（执行版）

> 配套文件：
> - 规格书：[SPEC-v2.md](SPEC-v2.md)（数据契约与硬约束，841 行）
> - 调研索引：[RESEARCH-INDEX.md](RESEARCH-INDEX.md)
> - 启动提示词：[../AGENTS.md](../AGENTS.md)
>
> 本文件是开发执行的唯一路线图。任何偏离必须先改本文件并告知用户。

---

## 0. 文档体系

| 文件 | 作用 | 谁维护 |
|---|---|---|
| `data/SPEC-v2.md` | 架构与数据契约（唯一技术真源） | 主代理 + 用户确认 |
| `data/DEVELOPMENT-PLAN.md` | 阶段、任务、验收（本文件） | 主代理 |
| `data/STATUS.md` | 当前阶段/任务/阻塞/下一步 | 主代理每轮更新 |
| `data/decisions/NNNN-*.md` | 架构决策记录 | 主代理 |
| `data/OPEN-QUESTIONS.md` | 非阻塞问题 | 主代理 |
| `data/acceptance/Pxx/` | 每阶段验收脚本 | 子代理实现，主代理验收 |
| `data/research/*.md` | 外部调研原始笔记（只读参考） | 已完成，不再改 |
| `AGENTS.md` | 新会话启动提示词 | 用户/主代理 |

**冲突优先级**：用户最新指令 > `SPEC-v2.md` > 本文件 > 其他笔记。

---

## 1. 角色与协作模式（硬性）

### 1.1 主代理 = 调度者，不写实现代码

主代理负责：

1. 读规格与计划，确认当前阶段前置条件。
2. 把阶段拆成可并行的子任务，明确**文件所有权**。
3. 给每个子代理写任务书（模板见 §2）。
4. 审查子代理产出：diff、测试、越界、依赖、规格一致性。
5. 跑验收脚本，失败时派修复子代理。
6. 提交 git、更新 `STATUS.md`、写决策记录。
7. 向用户汇报进度、风险、需要决策的问题。

主代理**可以**：读代码、跑命令、跑测试、看 diff、提交 git、写文档。
主代理**不可以**：直接写实现代码（`crates/`、`src-tauri/`、`ui/` 下的源码）、绕过子代理自己改功能。

### 1.2 子代理 = 实现者

- 每个子代理只负责一个任务、一个文件边界。
- 任务书必须包含：背景、必读文件、任务、文件边界、验收命令、禁做项、输出格式。
- 子代理不得修改规格书、不得引入未批准依赖、不得碰其他子代理的文件。
- 子代理的临时文件放 `tmp/<phase>/<task>/`，测试资产放 `test/`。

### 1.3 并行策略

- 同时最多 3–4 个子代理；按模块拆（如 `core/events` / `core/session` / `tests`）。
- 同一文件不允许两个子代理同时写；跨模块接口先由主代理定契约（写入 `SPEC-v2.md` 或 `data/decisions/`）。
- 测试子代理与实现子代理可并行，但测试以契约为准，不追实现细节。

---

## 2. 子代理任务书模板

```
【任务】<一句话目标>
【背景】必读：data/SPEC-v2.md 第 X 节；data/DEVELOPMENT-PLAN.md 第 P 阶段
【文件边界】只允许修改：<路径列表>；禁止修改：<路径列表>
【任务清单】1... 2... 3...
【验收】运行 <命令>；期望 <结果>
【禁做】不新增依赖（除已批准）；不改 SPEC；不碰边界外文件；不执行下载代码
【输出】改了哪些文件、测试结果、未决问题、下一步建议
【临时文件】只写 tmp/<phase>/<task>/
```

---

## 3. 文件与目录约定（硬性）

```
WitCode/
├─ Cargo.toml                 # workspace
├─ crates/
│  ├─ core/                   # 事件、会话日志、流水线、审批、沙箱 trait、插件加载
│  ├─ llm/                    # 模型适配器与路由
│  ├─ tools/                  # 内置工具
│  ├─ sandbox/                # 平台沙箱 provider
│  └─ plugin-api/             # 插件作者可见的纯类型包
├─ src-tauri/                 # Tauri 壳、commands、ACL
├─ ui/                        # 桌面前端（可替换）
├─ plugins/                   # 第一方插件源码（每个插件一个目录，目录名 = plugin id）
├─ test/                   # 测试资产：fixture、演示场景、示例 Profile（不放插件）
├─ data/                      # 规格、计划、状态、决策、验收脚本、调研笔记
├─ tmp/                       # 临时文件（按阶段/任务分目录，可随时清空）
└─ AGENTS.md                  # 启动提示词
```

- **临时文件**：一律 `tmp/<phase>/<task>/`；不散落在根目录；阶段结束可清理。
- **测试资产**：一律 `test/`；示例 Profile 放 `test/profiles/`，演示脚本放 `test/demos/`，验收 fixture 放 `test/fixtures/`。
- **插件源码**：一律 `plugins/<plugin-id>/`（目录名即插件 id），不混入 `test/`；第三方插件安装位置在用户数据目录，不进仓库。
- **调研 clone**：`tmp/reference/<project>/` 只作本地只读参考，根 `.gitignore` 忽略，不入库、不随发布；其中的源码与提示词不得复制进产品。
- **文档**：一律 `data/`；不把设计文档放代码目录。
- **密钥**：禁止入库；`.env`、`*.key`、`*.pem` 进 `.gitignore`。
- **构建产物**：`target/`、`node_modules/`、`dist/`、`tmp/` 不入库。

`.gitignore` 基线：

```
/target
**/target
node_modules/
dist/
tmp/
.env
.env.*
*.key
*.pem
.DS_Store
Thumbs.db
```

---

## 4. Git 与提交约定

### 4.1 本地仓库

开工第一件事（P1）：

```bash
git init
# 写 .gitignore（见 §3）
git add .
git commit -m "chore: bootstrap WitCode workspace"
```

- 默认分支 `main`。
- **不 push**；等用户提供 Gitea 地址后再 `git remote add origin <url>` 并推送。
- 远程地址未提供前，所有工作只在本地提交。

### 4.2 提交纪律

- 每完成一个可验收的小任务提交一次；每阶段至少一个 commit。
- Conventional Commits：`feat(core): ...`、`fix(approval): ...`、`test(sandbox): ...`、`docs(plan): ...`、`chore: ...`。
- 提交前必须：`cargo fmt`、`cargo clippy`、相关测试、阶段验收脚本。
- 阶段完成打 tag：`p1-done`、`p2-done`……（本地 tag，不推送）。
- 不提交：临时文件、构建产物、密钥、大二进制、下载的仓库。

---

## 5. 提问与决策规则

### 5.1 必须立即问用户

1. 影响**架构/数据契约/安全边界**的歧义。
2. 规格书之间冲突（SPEC vs 本文件 vs 用户指令）。
3. 需要引入新依赖或外部服务。
4. 验收标准无法满足或需要降低。
5. 发现外部先例与方案冲突，需要取舍。

提问方式：给 2–3 个选项 + 推荐 + 影响说明；用 AskUserQuestion 或直接文字。

### 5.2 可以自行决定

- 代码风格、内部命名、测试组织。
- 已定契约内的实现细节。
- 不改变外部行为的重构。

### 5.3 记录

- 架构决策：`data/decisions/NNNN-<slug>.md`，模板：背景/选项/决定/后果/状态。
- 非阻塞问题：`data/OPEN-QUESTIONS.md`，继续推进，阶段结束统一问。
- 状态：`data/STATUS.md` 每轮更新（当前阶段、已完成、进行中、阻塞、下一步）。

---

## 6. 方向守卫（防止偏离）

1. **MVP = P1–P13**。P14+ 必须等用户确认后再开始。
2. **不削弱安全约束**：fail-closed、审批闭集、流水线唯一路径、`always_ask` 不可豁免——任何"先放行后补"的想法都要先问。
3. **不扩大范围**：不做移动端、不做默认插件市场、不做多机分布式、不做外部运行时（P16 前）、不复制外部提示词。
4. **不提前抽象**：P1–P4 只做能跑的最小骨架；不要为未来阶段预埋大量接口。
5. **规格变更流程**：改 `SPEC-v2.md` → 写决策记录 → 告知用户 → 再改代码。
6. **每阶段必须闭环**：验收脚本 + commit + STATUS 更新，缺一不可。

---

## 7. 阶段总览

### 7.0 开发顺序与 Web 定位（已定）

- **先桌面端**；MVP（P1–P13）只做桌面。
- **Web 端是插件**：贡献 `web_endpoint`，只读审阅 + 会话分享，消费同一套 agents/sessions 协议；不拥有会话逻辑、不发起执行。
- 桌面 UI 与 Web UI 都是只读投影 + 提交 intent：桌面 UI 经 slot 注册，Web 页面由 `web_endpoint` 插件自带。
- Web 插件在 P15 落地；如需早期演示，P13 后可做一次性只读分享页，不进主线。
- 移动端不在路线图。

| 阶段 | 所属 | 主题 | 估算 |
|---|---|---|---|
| P1 | M0 | 工程基线 | 3–5d |
| P2 | M0 | 事件总线 + 会话日志 | 1.5–2w |
| P3 | M0 | 插件系统 v0 | 1–1.5w |
| P4 | M0 | 桌面壳 + 投影 + 最小 UI | 1–1.5w |
| P5 | M1 | Loop + 终止策略 | 1–1.5w |
| P6 | M1 | 模型适配器 v1 | 1–1.5w |
| P7 | M1 | 工具集 + 文件流水线 | 2–3w |
| P8 | M1 | Engine Profile + 切换 | 1.5–2w |
| P9 | M2 | 审批契约 + UX | 2–3w |
| P10 | M2 | 沙箱 + 执行世界 | 2–3w |
| P11 | M3 | 崩溃恢复 + checkpoint | 1.5–2w |
| P12 | M3 | 压缩 + 输出安全 | 1.5–2w |
| P13 | M3 | 预算 + MVP 验收 | 1–1.5w |
| P14 | M4 | 伙伴 + 记忆 | 2–3w |
| P15 | M5 | 插件生态 + Web 只读端 | 3–4w |
| P16 | M5.5 | 外部运行时 | 2–3w |
| P17 | M6 | 插件隔离 | 4–6w |

MVP 验收点：P13 结束。

---

## 8. 阶段详细说明

> 每阶段格式：目标 / 前置 / 任务 / 交付 / 验收 / 子代理分工 / 禁做。
> 所有路径相对仓库根。

### P1 工程基线（M0，3–5d）

**目标**：可构建、可测试、可启动的空壳 + 文档体系 + 本地 git 仓库。

**前置**：无。

**任务**
1. `git init` + `.gitignore`（§3）+ `README.md`（项目一句话 + 文档入口）。
2. Cargo workspace：`core/llm/tools/sandbox/plugin-api/src-tauri`；统一 edition 与 rust-version。
3. 前端 `ui/`：React + Vite + TypeScript（先选定，后续可替换）；能构建。
4. CI：`cargo fmt --check`、`cargo clippy -D warnings`、`cargo test`、前端 `lint/build`。
5. `justfile`（或 Makefile）：`check / test / dev / accept`。
6. `data/decisions/` 模板、`data/acceptance/` 目录、`data/STATUS.md` 初始化。
7. 空 Tauri 窗口能启动。

**交付**：workspace 骨架、CI、空窗口、文档占位。

**验收**
- `just check` 全绿。
- `just dev` 打开空 Tauri 窗口。
- 首次 commit 完成；`git status` 干净。

**子代理分工**
- A：Cargo workspace + CI + justfile。边界：`Cargo.toml`、`crates/**/Cargo.toml`、CI 配置。
- B：前端 + Tauri 空窗口。边界：`ui/`、`src-tauri/`。
- C（可选）：文档占位与 README。边界：`data/decisions/`、`data/acceptance/`、`README.md`。

**禁做**：不写业务逻辑；不引入事件/日志/插件实现。

---

### P2 事件总线 + 会话日志（M0，1.5–2w）

**目标**：事件三域 + 五派发；日志写入/重放/投影 v0。

**前置**：P1。

**任务**
1. 事件 schema v1：session/turn/step/tool/approval/profile/memory/inbox 事件清单；`version` 字段；类型注册表。
2. 五派发模式：`emit/waterfall/parallel/serial/bail`；waterfall 必须 `next()`；未注册事件拒绝。
3. 会话日志：SQLite WAL（`events/sessions/snapshots/usage`）；每会话目录树；append-only jsonl；`seq` 单调；fsync 策略。
4. 重放：从日志恢复、`deriveMessages` v0（tool_call 配对、批次原子、observation 唯一）；损坏事件占位。
5. 10k 事件 fixture + 重放一致性测试。

**交付**：`crates/core/events`、`crates/core/session`、`test/fixtures/`。

**验收**
- 1 万事件重放结果确定（同输入同输出）。
- 写入中 kill，重启只丢未完成事件，不损坏已有日志。
- `deriveMessages` golden 测试通过（含配对/批次/唯一性）。

**子代理分工**
- A：事件契约与总线。边界：`crates/core/events/`。
- B：日志存储（SQLite/jsonl/目录树）。边界：`crates/core/session/`。
- C：重放与测试 fixture。边界：`crates/core/session/replay*`、`test/fixtures/`、测试。

**禁做**：不接模型；不做 UI；不做压缩。

---

### P3 插件系统 v0（M0，1–1.5w）

**目标**：插件可加载/卸载/回卷，样例插件可运行。

**前置**：P2（事件总线可用）。

**任务**
1. 清单解析：`plugin.json` + `extension` 键；两步校验（invalid/incompatible）；未知键保留。
2. 加载器：发现→校验→激活→卸载；activationEvents；贡献点注册表（tool/slot/hook 最小集）。
3. effect 作用域：注册即 effect，卸载自动回卷。
4. 样例插件：`plugins/hello`（一个工具 + 一个 slot）。
5. 装卸测试：10 次循环无残留。

**交付**：`crates/core/plugin/`、`crates/plugin-api/`、`plugins/hello/`。

**验收**
- 加载/卸载 10 次，工具、slot、监听器全部回卷。
- `engines` 不兼容判 `incompatible`，字段错误判 `invalid`。
- 未知顶层键在保存/再序列化后保留。

**子代理分工**
- A：清单解析与校验。边界：`crates/core/plugin/manifest*`。
- B：加载器与 effect 回卷。边界：`crates/core/plugin/loader*`、`plugin-api/`。
- C：样例插件与测试。边界：`plugins/hello/`、测试。

**禁做**：不做权限网关、不做市场、不做第三方 UI 网关。

---

### P4 桌面壳 + 投影 + 最小 UI（M0，1–1.5w）

**目标**：Tauri 壳、命令边界、投影通道、最小会话 UI + 收件箱骨架。

**前置**：P2/P3。

**任务**
1. Tauri commands 全部登记 `AppManifest::commands`；capability ACL；intent 通道。
2. 投影：`snapshot {gen, rev}` + `delta {gen, base_rev, patch}`；`resync_required`；原子应用。
3. UI：会话视图（消息/工具折叠）、状态面板、收件箱列骨架。
4. E2E：写日志 → 投影 → UI 渲染。

**交付**：`src-tauri/`、`ui/`、投影协议实现。

**验收**
- 未登记 command 从窗口不可调用。
- 人为丢弃一个 delta，UI 检测缺口并 resync，不丢消息。
- UI 完全由投影驱动，无第二份会话状态。

**子代理分工**
- A：Tauri 命令/ACL/投影服务端。边界：`src-tauri/`。
- B：前端投影与视图。边界：`ui/`。
- C：E2E 测试。边界：`data/acceptance/P4/`。

**禁做**：不做审批 UI、不做伙伴/子代理面板（留占位）。

---

### P5 Loop + 终止策略（M1，1–1.5w）

**目标**：默认 agent loop 可跑、输入在 step 边界、终止可解释。

**前置**：P2/P4。

**任务**
1. TurnMachine 相位与合法迁移；`pending_input` 队列；abort/pause。
2. `TerminationPolicy` 条件树；每轮评估全部叶子；`StopReason`；硬护栏；优雅收尾。
3. 场景测试：相位、输入投递、终止证据。

**交付**：`crates/core/loop/`。

**验收**
- 输入不会在工具执行中投递。
- any/all/not 条件测试通过；超预算优雅收尾。
- StopReason 带 path/evidence。

**子代理分工**
- A：状态机与输入队列。边界：`core/loop/turn_machine*`。
- B：终止策略与 StopReason。边界：`core/loop/termination*`。
- C：场景测试。边界：测试。

**禁做**：不接真实模型；不做压缩。

---

### P6 模型适配器 v1（M1，1–1.5w）

**目标**：单 provider 端到端（流式/工具/用量/重试）。

**前置**：P5。

**任务**
1. OpenAI 兼容 adapter：SSE 流式、tool calls、usage、`usage_semantics`。
2. `ModelRef`/cost；重试（抖动退避、401 刷新、429）。
3. 事件落账：`usage/recorded`。
4. mock server 测试。

**交付**：`crates/llm/`。

**验收**
- mock 流、工具调用、401、429 测试通过。
- usage 字段按声明口径记录；重试有上限。
- 适配器能力声明缺失时挂载失败。

**子代理分工**
- A：adapter/streaming。边界：`crates/llm/adapter*`。
- B：重试与 usage。边界：`crates/llm/retry*`、`usage*`。
- C：mock server 测试。边界：测试。

**禁做**：不做 failover 链（P13）；不做多 provider。

---

### P7 工具集 + 文件流水线（M1，2–3w）

**目标**：真实仓库"读→改→测"闭环。

**前置**：P6。

**任务**
1. 文件工具：read/write/edit/patch/glob/grep；`edit` 分层匹配；读前写/改 + mtime。
2. 终端工具：PTY shell、session_id 续接、输出截断。
3. 观察契约：`{status, code, summary, body, truncated, artifact_refs}` 四态。
4. 文件变更流水线：BOM/CRLF、锁、diff 预览、写后诊断、外部目录门。
5. 真实仓库场景测试 + golden 编辑测试。

**交付**：`crates/tools/`、文件流水线、场景脚本 `test/demos/read-edit-test/`。

**验收**
- 真实仓库完成读→改→跑测试→修复→通过。
- 过期 mtime 编辑被拒；BOM/CRLF 保留。
- shell 长输出被截断且可 recall。

**子代理分工**
- A：文件工具。边界：`crates/tools/fs/`。
- B：shell/PTY。边界：`crates/tools/shell/`。
- C：文件流水线（BOM/锁/diff/诊断）。边界：`crates/core/fs_pipeline/`。
- D：golden/场景测试。边界：测试与 `test/demos/`。

**禁做**：不做 MCP；不做审批规则（仅最小写意图门）。

---

### P8 Engine Profile + 切换（M1，1.5–2w）

**目标**：Profile 契约、codex 风格、提示词组装、原子切换。

**前置**：P7。

**任务**
1. `EngineProfile`/`PromptSegment` 落地；挂载期静态校验。
2. codex 风格 Profile（工具语义、终止、权限说明矩阵）。
3. Prompt 组装：稳定/动态段、项目指令消息侧注入、`rules-selected` 事件。
4. 切换：入队、下一 user message 生效、历史不重写、失败回滚。

**交付**：`crates/core/profile/`、`test/profiles/codex/`。

**验收**
- 会话中途切换，旧历史不变，新消息用新 Profile。
- 非法 Profile（缺终止工具/签名不符）拒绝挂载。
- 工具 schema 不走 system prompt；规则选择可审计。

**子代理分工**
- A：schema/校验。边界：`core/profile/schema*`。
- B：prompt 组装。边界：`core/profile/prompt*`。
- C：切换与测试。边界：`core/profile/switch*`、测试。

**禁做**：不做 zcode/dsh Profile（P15）；不做伙伴。

---

### P9 审批契约 + UX（M2，2–3w）

**目标**：审批成为宿主硬机制。

**前置**：P8。

**任务**
1. 闭集 `allowed-once/rejected/cancelled/unavailable`；六步顺序；`always_ask`；tier/优先级；headless deny；live-guard。
2. 审计对 `approval/asked|decided`；args_hash；cancelled 与 rejected 分离。
3. 审批 UI：命令/编辑/删除/MCP 卡片；diff 预览；拒绝文案；拒绝不计 mistake limit；teardown settle。
4. 绕过测试集。

**交付**：`crates/core/approval/`、UI 审批组件、`data/acceptance/P9/`。

**验收**
- 绕过用例全部失败（hook allow 不能放宽 deny/ask、参数变化失效、always_ask 不可抹）。
- 审计可回放；拒绝理由回灌正确。
- 会话切换时 pending 审批被 cancelled。

**子代理分工**
- A：审批服务与规则。边界：`core/approval/`。
- B：UI 卡片与交互。边界：`ui/approval/`。
- C：绕过测试集。边界：`data/acceptance/P9/`。

**禁做**：不做沙箱实现（P10）；不做伙伴 answerer（P14）。

---

### P10 沙箱 + 执行世界（M2，2–3w）

**目标**：Windows 沙箱 + fail-closed 执行。

**前置**：P9（审批流水线）。

**任务**
1. `SandboxProviderCapabilities`；per-call 策略；`confine(argv)`。
2. Windows：受限令牌 + 每工作区 capability SID ACL；read-only/workspace-write；reparse/junction 防护。
3. 写入意图门；外部目录审批；沙箱不可用 fail-closed。
4. 安全测试：越界写、路径逃逸、junction、能力不满足。

**交付**：`crates/sandbox/`、`core/fs_pipeline` 集成、`data/acceptance/P10/`。

**验收**
- 工作区外写入被拦截；沙箱不可用即拒绝。
- junction/reparse 逃逸测试通过。
- `enforcement: partial` 如实上报。

**子代理分工**
- A：沙箱 trait/策略/confine。边界：`crates/sandbox/`。
- B：Windows provider。边界：`crates/sandbox/windows/`。
- C：安全测试。边界：`data/acceptance/P10/`。

**禁做**：不做 Linux/macOS provider（可在 P10 后并行）；不做网络隔离承诺。

---

### P11 崩溃恢复 + checkpoint（M3，1.5–2w）

**目标**：崩溃一致、恢复不删日志、可回滚文件。

**前置**：P9/P10。

**任务**
1. write-ahead claim；未闭合 step → interrupted；`unmatched_actions`；孤儿结算；`resume(token)+sessionEpoch`。
2. checkpoint/restore/fork；`run_count`；HEAD CAS；外部编辑冲突提示。
3. kill 测试（工具执行中/写日志中/审批等待中）。

**交付**：`core/recovery/`、`core/checkpoint/`、`data/acceptance/P11/`。

**验收**
- 工具执行中 kill，重启状态一致；副作用边界 UI 明示。
- restore 只追加日志，不删除历史；外部编辑冲突被提示。
- 伪造 resume token 失败。

**子代理分工**
- A：claim/孤儿/resume。边界：`core/recovery/`。
- B：checkpoint/fork。边界：`core/checkpoint/`。
- C：kill 测试。边界：`data/acceptance/P11/`。

**禁做**：不做压缩（P12）。

---

### P12 压缩 + 输出安全（M3，1.5–2w）

**目标**：长会话可继续，关键输出不被破坏。

**前置**：P11。

**任务**
1. L0 写时 offload；L1 清旧工具结果（keep/clear_at_least）；L2 `ContextSummary`；L3 快照重建；迟滞/冷却。
2. `output_safety` 三态；exact 不压缩；指针可 recall；cache-safe 分叉。
3. 长会话测试（20 万 token）。

**交付**：`core/context/`、`core/recall/`、`data/acceptance/P12/`。

**验收**
- 20 万 token 会话压缩后继续任务；摘要可回溯。
- exact 输出 100% 可 recall；未知工具默认 exact。
- 压缩/清除写 `cache_break`，缓存影响可估。

**子代理分工**
- A：L0/L1。边界：`core/context/offload*`。
- B：L2/L3。边界：`core/context/summary*`。
- C：测试。边界：`data/acceptance/P12/`。

**禁做**：不做记忆（P14）；不做预算（P13）。

---

### P13 预算 + MVP 验收（M3，1–1.5w）

**目标**：成本可控，MVP 端到端验收。

**前置**：P12。

**任务**
1. `UsageRecord` 全量；预留-结算；50/70/100% 动作；成本分级路由；OTel 字段。
2. failover 链（最小可用）：重试耗尽按链切换。
3. MVP 验收脚本：真实仓库 + kill 恢复 + 长会话 + 预算硬顶。

**交付**：`core/budget/`、`llm/failover*`、`data/acceptance/P13/`。

**验收**
- 预算 100% 安全边界终止、子代理结算、无孤儿。
- failover 事件入日志，全链失败给候选。
- MVP 场景全绿。

**子代理分工**
- A：账本/护栏。边界：`core/budget/`。
- B：路由/failover。边界：`llm/failover*`。
- C：MVP E2E。边界：`data/acceptance/P13/`。

**禁做**：MVP 到此为止；P14+ 需用户确认。

---

### P14 伙伴 + 记忆（M4，2–3w）

**目标**：伙伴辅助决策 + 长期记忆闭环。

**前置**：P13 + 用户确认。

**任务**
1. Partner broker/panel/quorum；投影器；answerer；预算子账本。
2. 记忆：`MemoryRecord/Policy`、作用域、抽取（默认 ask）、embedding、召回、引用、supersede/forget、Incognito。
3. 记忆 UI：列表/编辑/遗忘/召回面板。

**交付**：`core/partner/`、`core/memory/`、`ui/memory/`、`data/acceptance/P14/`。

**验收**
- 咨询可审计；quorum/dissent 正确；超时顺延。
- 任一注入记忆可追溯 memory_id；删除 workspace 级联；Incognito 零读写。

**子代理分工**
- A：伙伴 broker。边界：`core/partner/`。
- B：记忆核心。边界：`core/memory/`。
- C：记忆 UI。边界：`ui/memory/`。
- D：测试。边界：`data/acceptance/P14/`。

**禁做**：不做插件市场（P15）。

---

### P15 插件生态 + Web 只读端（M5，3–4w）

**目标**：第三方可发现/安装/回卷；三份 Profile 完整；Web 只读分享。

**前置**：P14 + 用户确认。

**任务**
1. 索引源（dsh format 1 模板）+ 安装/更新/卸载/禁用；workspaceTrust。
2. 授权档位/consentRevision/审计；能力表网关。
3. zcode/dsh/codex 三份 Profile；插件 Profile restrict-only。
4. slot UI；第三方 UI 只经 plugin_call/subscribe。
5. MCP transport（stdio/HTTP）+ 工具命名空间 + 安装审批。
6. `web_endpoint` 插件：只读审阅 + 会话分享；标注执行位置。

**交付**：`core/plugin_market/`、`test/profiles/`、`ui/slots/`、`core/mcp/`、`plugins/web_endpoint/`。

**验收**
- 从本地索引安装第三方插件，权限逐项确认，卸载无残留。
- 插件 Profile 只能收紧；放宽被拒。
- MCP 工具可调用，命名冲突整批拒绝。
- Web 端只读，不能发起执行。

**子代理分工**：4–5 个，按索引/授权、Profile、slot/MCP、Web 拆分。

**禁做**：不做默认市场；不做 Web 执行。

---

### P16 外部运行时（M5.5，2–3w）

**目标**：Claude Code/Codex 等作为受控运行时接入（只读+审批）。

**前置**：P15 + 用户确认。

**任务**
1. `AgentRuntimeDescriptor`；detect/launch/resume。
2. 状态仲裁（hook/osc > screen；unknown 回退；explain）。
3. PTY 只读聊天 + 结构化审批卡片。
4. 恢复：布局→resume；ref 失效保留 pane；pin occupant。
5. 写入限制：发文本按 shell 审批，默认禁止自动发送。

**交付**：`core/agent_runtime/`、`test/runtimes/claude-code/`。

**验收**
- 识别本机 Claude Code/Codex；blocked 可定位 rule_id。
- 重启 resume；伪造 ref 失败但 pane 保留。
- 未审批不得发送文本。

**子代理分工**：A 描述符/detect；B 状态仲裁；C 聊天/审批；D 测试。

**禁做**：不做自动写入；不做远程 relay。

---

### P17 插件隔离（M6，4–6w）

**目标**：未签名插件真隔离。

**前置**：P16 + 用户确认。

**任务**
1. 独立进程（Rust host+IPC）或 WASM 贡献点。
2. 信任分档；跨进程能力校验；崩溃隔离。
3. 兼容层与迁移文档。

**交付**：`core/plugin_host/`、迁移指南。

**验收**
- 未签名插件无法触碰声明外资源；崩溃不影响会话。
- 升级/降级可回滚。

**子代理分工**：A host/IPC；B WASM；C 迁移/测试。

**禁做**：不降低宿主权限模型。

---

## 9. 验收与状态跟踪

### 9.1 每阶段 Definition of Done

1. 阶段任务全部完成，边界内文件变更。
2. `data/acceptance/Pxx/` 脚本可一键运行并全绿。
3. `just check` 全绿（fmt/clippy/test/前端）。
4. 文档同步：`SPEC-v2.md`（如需）、`STATUS.md`、决策记录。
5. git commit + tag（`pX-done`）。
6. 向用户汇报：完成/验收/风险/下一步。

### 9.2 STATUS.md 模板

```md
# WitCode 状态

- 当前阶段：P1
- 阶段状态：未开始 / 进行中 / 待验收 / 完成
- 已完成：
- 进行中：
- 阻塞：
- 下一步：
- 最后更新：YYYY-MM-DD HH:mm
```

### 9.3 阶段门禁

- 未通过当前阶段验收，不得进入下一阶段。
- 验收失败连续 2 次，主代理必须停下来问用户，而不是降低标准。

---

## 10. 开工检查清单（新会话第一件事）

1. 读 `AGENTS.md` → `SPEC-v2.md` → 本文件 → `STATUS.md`。
2. 确认 `git` 仓库是否存在；不存在则按 §4.1 初始化并首次提交。
3. 确认 `tmp/`、`test/`、`data/` 结构；缺则创建（`test/README.md`）。
4. 建 `data/STATUS.md`（模板见 §9.2）。
5. 从 `STATUS.md` 的"当前阶段"开始；若无，默认 P1。
6. 按 §1.2 写第一个子代理任务书，派活。
7. 每完成一轮：验收 → commit → 更新 STATUS → 必要时汇报用户。

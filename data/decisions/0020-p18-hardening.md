# 0020 交付后硬化契约（P18）

- 编号：0020
- 标题：meta.updated_at、插件 grants 持久化、本地 HMAC/签名标签、运行时 hook/OSC 与 transcript 持久化、真实 embedding
- 日期：2026-12-07
- 状态：已接受（用户要求补齐 P15–P17 残余）
- 决策者：主代理

## 背景

P1–P17 已完成并通过验收，但收尾时保留了 6 项非阻塞残余。P18 只补这些，不扩大产品范围。

## 决定

### 1. 会话 meta.updated_at（core/session）

- `SessionStore::append` 成功写事件后，加载 `SessionMeta`、`touch()`、原子 save；失败只警告，不让 append 失败。
- `session_list` 排序变为真正的最近活动优先。
- 测试：append 后 updated_at >= created_at 且 > 旧值；两个会话按最后 append 排序。

### 2. 插件 grants 持久化（plugin_market/installer）

- `InstalledPlugin` 增加 `grants: PluginGrants`（serde default），`installed.json` 持久化。
- Installer 新增 `set_grants(id, grants)`；宿主 `plugin_set_grants` 保存后写回记录。
- 启动时用记录中的 grants 初始化 `CapabilityGateway`；consentRevision 变化仍要求重新确认。
- 测试：设置 grants → 重开 installer/host → grants 仍生效；未授权能力仍拒绝。

### 3. 本地 HMAC 完整性 + 签名标签（plugin_market）

- 本地密钥 `<data>/plugins/signing.key`：32 字节随机，Unxi 0600，首次安装生成，不打印。
- 签名内容：canonical `plugin.json` digest + 插件目录内所有普通文件（排序路径 + sha256）→ HMAC-SHA256（手写 HMAC，复用 sha2，不新增依赖）。
- `InstalledPlugin` 增加 `signature`、`signatureAlgorithm="hmac-sha256-local"`、`signatureLabel: Option<String>`、`integrityOk: bool`。
- 安装/更新时计算签名；activate/trust/update 前校验；文件被改动 → `InvalidInstall` 且 trust 回 pending。
- Index 的 `signatureLabel`（official/verified/community）只作展示，不降低校验；无标签为 None。
- 测试：正常签名通过；改一个字节失败；key 文件权限/长度；label 透传。

### 4. 运行时 hook/OSC 信号（core/agent_runtime + runtime_host）

- 新增 Tauri 命令 `runtime_ingest_signal(runtime_id, source, status, rule_id?, evidence?)`：
  - `source` 仅 `hook|osc`；`status` 闭集；写入该 pane 的 `StateArbiter` 并广播 `runtime/state-changed`，同时写审计；
  - 未知 runtime/非法值 fail-closed。
- OSC 解析：PTY 输出中识别 `ESC ] 1337 ; witcode ; <status> ; <rule_id> BEL` 或 `ESC \` 结束；解析成功则从 transcript 行中移除控制序列并注入信号。
- 测试：OSC 三种状态/无效序列；hook 命令非法 source/status 拒绝；OSC 优先于 screen。

### 5. runtime transcript 持久化（runtime_host）

- 输出追加到 `<data>/runtimes/transcripts/<runtime_id>/<pane_id>.jsonl`：`{seq,ts,line}`；单文件上限 8MB，超出轮转为 `.1`。
- `runtime_output` 从持久化文件 + 内存 ring 合并，按 seq 去重；重启/恢复后历史仍可读；截断标记。
- 测试：写入→重开 host→读取；轮转；非法 pane 不串。

### 6. 真实 embedding（llm + memory + engine/host）

- `ProviderConfig` 增加 `embedding_model: Option<String>`（serde default），UI/设置透传。
- `crates/llm/src/embeddings.rs`：OpenAI 兼容 `POST {base_url}/v1/embeddings`，`{model,input:[...]}`，解析 `data[].embedding`；401/429/5xx 映射复用 RetryRunner；错误脱敏。
- engine `ProviderEmbedder` 实现 core `Embedder`；MemoryRuntime 启动时若配置了 embedding_model 则 `set_embedder`，put/recall 使用真实向量；调用失败回退 `HashedEmbedder` 并写 `memory/policy {fallback:"embedding_unavailable"}`（不阻断对话）。
- Anthropic 不支持 embeddings → 配置时报错/回退哈希；测试用 tiny_http mock，不联网。
- 测试：embedding 请求/响应/错误；memory recall 使用 mock 向量命中语义相近文本；fallback 事件。

### 7. UI 与验收

- 设置 Provider 表单增加“Embedding 模型（可选）”；插件卡片显示签名标签/完整性状态；运行时状态显示 Hook/OSC 来源。
- `data/acceptance/P18/accept.sh|ps1` → `P18 ACCEPTANCE PASSED`；覆盖 p18_core、p18_runtime、p18_embedding、H1–P17 回归、UI tests/build/lint、src-tauri、p4_acl。
- 手工：真实 provider 对话/审批；安装 hello 插件并重启验证 grants；运行时 hook/OSC 状态；记忆召回语义样例。

### 8. 文件归属（4 路并行）

- A：`crates/core/src/session/log.rs`、`crates/core/src/plugin_market/**`、`crates/core/src/plugin/**`（grants）、`crates/core/tests/p18_core.rs`、`tmp/p18/a/**`。
- B：`crates/core/src/agent_runtime/**`、`src-tauri/src/runtime_host.rs`、state/commands/lib/build/capabilities 必要接线、`crates/core/tests/p18_runtime.rs`、`tmp/p18/b/**`。
- C：`crates/llm/src/embeddings.rs`、`crates/core/src/settings/schema.rs`、`crates/core/src/memory/**`、`crates/engine/src/memory.rs`、`src-tauri/src/host.rs`、`crates/core/tests/p18_embedding.rs`、`tmp/p18/c/**`。
- D：`ui/src/settings/**`、`ui/src/plugins/**`、`ui/src/runtime/**`、`data/acceptance/P18/**`、`tmp/p18/d/**`。
- 禁止：跨边界修改；不新增未批准依赖；不联网下载。

## 风险

- HMAC 只防本机篡改，不等于发布者签名；签名链/公钥体系仍留后续。
- 真实 embedding 依赖 provider 支持 `/embeddings`；失败回退哈希，召回质量下降但不阻断。
- OSC 协议是本项目自定义扩展，外部 agent 需按其格式上报；hook 生产者由外部脚本调用命令。
- transcript 轮转可能丢旧行（保留 `.1`），审计不承诺无限历史。

## P18 实施记录（2026-12-07）

- 会话排序：`SessionStore::append` 成功后 touch meta（原子写+SQLite upsert；失败仅 warning）；进程内 activity clock 保证同进程严格递增；`session_list` 按最近活动排序。
- grants 持久化：`InstalledPlugin.grants`（serde default）、`PluginInstaller::set_grants`、宿主启动灌入 CapabilityGateway、`plugin_set_grants` 先持久化；重启后保留。
- 本地 HMAC：`plugin_market/signing.rs`（32B key、0600、HMAC-SHA256 手写、RFC4231 向量）；签名覆盖 canonical plugin.json + 文件哈希；`signature/signature_algorithm/signature_label/integrity_ok` 写入安装记录与视图；篡改→InvalidInstall/trust pending；index label 仅展示。
- 运行时：core OSC 解析（BEL/ST、闭集、strip）、hook/osc 信号命令、StateArbiter 注入、OSC 优先 screen；transcript 持久化 `<data>/runtimes/transcripts/<runtime>/<pane>.jsonl`（8MB 轮转、seq 去重、重启可读）。
- 真实 embedding：`llm::embeddings::OpenAiEmbeddings`（/v1/embeddings、Bearer、401/429/5xx、错误脱敏）；`ProviderConfig.embedding_model`；engine `ProviderEmbedder` 注入 MemoryRuntime；put/recall 用真实向量；失败回退 HashedEmbedder + `memory/policy` fallback 事件；Anthropic 显式警告回退。
- UI：Provider 表单 embedding 模型；插件卡片完整性/签名标签/算法；运行时 Hook/OSC 来源徽章。
- 验收：`data/acceptance/P18/accept.sh|ps1` → **P18 ACCEPTANCE PASSED**（core 669、p18_core 5、p18_runtime 7、p18_embedding 7、llm 105、engine 43、src-tauri 97、UI 244 tests + build/lint、p4_acl 3、H1–P17 回归）。
- 残余：HMAC 仅本机完整性非发布者签名；真实 embedding 依赖 provider `/embeddings`，失败回退哈希；OSC 是自定义扩展，需外部 agent 按其格式上报；transcript 轮转保留 `.1`；grants 持久化只覆盖安装记录，不改变 consent 语义。

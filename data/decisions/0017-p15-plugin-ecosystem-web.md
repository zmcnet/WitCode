# 0017 插件生态与 Web 只读端契约（P15）

- 编号：0017
- 标题：本地索引安装、workspaceTrust、consent/grants、能力网关、slot UI、MCP、三份 Profile、Web 只读分享
- 日期：2026-12-07
- 状态：已接受（P15 实施依据；用户要求继续并发开发）
- 决策者：主代理

## 背景

P1–P14 已完成。P15 把 P3 的声明式插件加载器扩展为可安装、可授权、可审计的插件生态，
并交付 Web 只读端。范围以「本地索引 + 本地安装」闭环为准；不做默认市场、不做网络下载、
不做第三方可执行代码（P17 再隔离）。

## 决定

### 1. 插件索引（`core/plugin_market`）

Index format v1（JSON，本地文件或 `file://` URL；HTTP URL 只做解析校验，下载留后续）：

```json
{
  "version": 1,
  "name": "local-dev",
  "plugins": [{
    "id": "hello",
    "name": "Hello",
    "version": "0.1.0",
    "description": "...",
    "author": "...",
    "license": "MIT",
    "tags": ["demo"],
    "engines": { "witcode": "^0.1.0" },
    "source": { "kind": "local", "path": "plugins/hello" },
    "integrity": "sha256:<hex>",       // 可选，安装时校验 plugin.json digest
    "consentRevision": 1
  }]
}
```

- `source.kind`: `local | git | npm`；`git` 必须有 40 位 hex `commit`，`npm` 必须有 `package`；
  P15 只安装 `local`（其余返回 `UnsupportedSource`，不联网）。
- 校验：version/engines 用现有 `plugin-api` 规则；index 内 id 唯一；`integrity` 格式；
  registry 白名单可选（空=允许 local）。
- Installer：`install_local(index_path, plugin_id) -> InstalledPlugin`：
  - 解析 index → 校验 → 找到插件目录 → 解析 `plugin.json` 两次校验 → declarationDigest = sha256(canonical plugin.json)；
  - 复制到 `<data>/plugins/<id>/`（拒绝覆盖已安装，除非 `update`）；
  - 写 `<data>/plugins/installed.json`：`{id, version, digest, path, enabled, trust, consentedRevision, installedAt}`；
  - `update` 要求新 digest 或版本变化；`uninstall` 删除安装目录与记录；`disable/enable` 只改记录；
  - 安装记录与插件目录必须一致，缺失/篡改 → `InvalidInstall`。
- `workspaceTrust`: `pending | trusted`，绑定 declarationDigest；pending 时不解析组件、不激活；
  `trust_plugin(id)` 写 trusted；digest 变化自动回 pending。

### 2. 授权 / consent / 审计

- `PluginGrants { sessions_read, sessions_write, sessions_full_access, notifications, ui_slots, mcp }`；
  档位链 `sessions.read ⊂ sessions.write ⊂ sessions.fullAccess`（高包含低），其余独立。
- `consentRevision`：manifest/index 声明；安装记录保存 `consentedRevision`；manifest 的 revision 更高时，
  `enable/activate` 返回 `ConsentRequired`，UI 重新确认后更新。
- 规则只能收紧：插件贡献的 approval 规则只接受 `deny|ask`；出现 `allow|bypass|yolo` → 整插件拒绝。
- 审计 `<data>/plugins/audit/<YYYY-MM-DD>.jsonl`：
  `{ts, pluginId, capability, kind, grant, outcome, durationMs, errorCode?}`；
  不写正文/路径/提示词/key；保留 30 天，启动时清理更早文件。
- 安装/授权/禁用/卸载/信任变更均写 `plugin/*` 事件（新增 kind，见 §6）。

### 3. 能力网关

```rust
pub enum CapabilityKind { Call, Subscribe }
pub struct CapabilityDef {
  pub id: String,            // e.g. "sessions.list"
  pub kind: CapabilityKind,
  pub input_schema: serde_json::Value,
  pub output_schema: serde_json::Value,
  pub grant: GrantRequirement, // sessions.read / sessions.write / sessions.fullAccess / ui_slots / mcp
  pub backend: BackendId,
}
pub struct PluginGateway { /* table, grants, audit */ }
impl PluginGateway {
  pub fn call(&self, plugin_id: &str, capability: &str, payload: Value) -> Result<Value, GatewayError>;
  pub fn subscribe(&self, plugin_id: &str, capability: &str, filter: Value) -> Result<SubscriptionId, GatewayError>;
  pub fn list_for_plugin(&self, plugin_id: &str) -> Vec<CapabilityDefView>;
}
```

- 固定流水线：查表 → 输入 schema 校验 → grant 检查 → 审计 → 分派；未知能力/未授权/校验失败一律拒绝。
- P15 内置后端（只读）：`sessions.list`、`session.summary`、`session.messages`、`slot.render`、
  `notifications.list`；**不提供 fs/shell/terminal 代理**。
- 第三方 UI 只经 `plugin_call` / `plugin_subscribe` Tauri 命令，不直接拿其它命令。
- 订阅：按能力过滤事件，返回 id；`plugin_unsubscribe(id)`；插件卸载自动退订。

### 4. Slot UI

- `slot_list(slot: Option<String>) -> Vec<SlotView>`：只返回 trusted+enabled 插件的 slot；字段
  `{id, pluginId, slot, cardinality, scope, title}`。
- `slot_render(slot_id) -> SlotContent`：内部走 `plugin_call("slot.render")`；P15 返回
  `{title, markdown, pluginId}`；不允许 HTML/脚本，前端纯文本/Markdown 安全渲染。
- UI 在右面板新增 `插件` tab：slot 卡片（title/markdown）、安装/信任/授权/禁用/卸载入口；
  未 trusted 的插件只显示 pending 状态，不渲染内容。

### 5. MCP

- `McpServerDecl { id, name, transport: Stdio{command,args,env_keys} | Http{url}, allowed_tools: Vec<String>, declaration_digest }`。
- 安装审批：`mcp_install(decl)` → 生成 pending 记录；`mcp_confirm(id, grants)` 后才可启动；
  stdio 启动必须经 `ExecutionWorld`（无 sandbox → `Unavailable`，不 spawn）；argv 来自声明，
  禁止加载时静默 spawn。
- 工具投影：`tools/list` 注册名 `mcp:<serverId>:<rawToolName>`；冲突整批拒绝并写日志；
  风险元数据由宿主赋值（P15 统一 `risk_level=Medium`、`side_effect_scope=Workspace`、`always_ask=true`），
  annotations 只展示；`_meta["witcode/outputSafetyMode"]` 映射 output_safety，无法识别时 exact。
- transport 核心：JSON-RPC 2.0；stdio 按行 framing；HTTP POST（Streamable HTTP 最小实现）。
  测试用内存 duplex transport + tiny_http mock，不依赖外部进程。
- 配置 env 只存键名与来源，不存明文；`mcp_list/mcp_remove` 命令。

### 6. 事件

新增 session 域 Emit kinds：`plugin/installed`、`plugin/updated`、`plugin/uninstalled`、
`plugin/enabled`、`plugin/disabled`、`plugin/trusted`、`plugin/consent_required`、
`plugin/audit`、`plugin/call`、`plugin/subscribe`、`mcp/installed`、`mcp/confirmed`、`mcp/removed`、
`web/share_started`、`web/share_stopped`。registry 测试计数同步。

### 7. Engine Profile 三份 + restrict-only

- `test/profiles/codex/profile.json` 已存在；新增 `test/profiles/zcode/profile.json`、
  `test/profiles/dsh/profile.json`（我们自己的 prompt/工具声明，不复制外部提示词）。
- 插件来源 Profile 必须 `restrict_only=true`：有效权限 = min(父会话, 声明)；
  任何放宽字段（allow 规则、提权 permission_mode、增加工具）→ 校验失败。
- `profile::validate` 增加 restrict-only 检查；测试覆盖。

### 8. Web 只读端

- 核心 `core/web`：`ReadOnlyShare` 使用 tiny_http，绑定 `127.0.0.1:0`（随机端口），
  生成 32 字节 token；URL `http://127.0.0.1:<port>/share/<token>/<session_id>/`。
- 只读：GET only；渲染会话消息（HTML escape，无脚本/外链）；`/api/session` 返回投影 JSON；
  不提供 intent/execute 路由；执行位置标注“本机 · 只读”。
- `web_share_start(session_id) -> {url, token, port}`、`web_share_stop()`、`web_share_status()`；
  token 校验失败 404；服务停止释放端口；同时只允许一个分享。
- 插件声明 `plugins/web_endpoint/plugin.json`（`web_endpoint` 贡献点），实际服务由核心提供；
  UI 设置/工具栏按钮开启分享并显示 URL + “只读”标记。

### 9. 测试与验收

- A：index 解析/校验、install/update/uninstall/disable、digest/trust pending、consentRevision、
  grants 档位/收紧规则、audit 无正文、gateway 查表/校验/授权/拒绝、订阅/退订。
- B：MCP JSON-RPC framing、stdio/http fake transport、tools/list 投影/命名冲突/风险元数据、
  install/confirm、env 键名、profile 三份加载、restrict-only 放宽拒绝。
- C：Tauri 命令（plugin_* / slot_* / mcp_* / web_share_*）三处 ACL、gateway 接线、web server
  只读/token/停止、审计落盘、事件。
- D：UI 插件 tab（slot 卡片、安装/信任/授权/禁用）、设置分享开关、Web 页面只读验证、
  `data/acceptance/P15/accept.sh|ps1` → `P15 ACCEPTANCE PASSED`。
- 回归：P14 acceptance、p4_acl、UI tests/build/lint、fmt/clippy。

### 10. 文件归属

- A：`crates/core/src/plugin_market/**`、`crates/core/src/plugin/`（gateway/audit/trust 扩展）、
  `crates/core/tests/p15_plugin.rs`、registry 插件事件 kind、`tmp/p15/a/**`。
- B：`crates/core/src/mcp/**`、`test/profiles/{zcode,dsh}/profile.json`、`plugins/web_endpoint/plugin.json`、
  `crates/core/tests/p15_mcp.rs`、`crates/core/tests/p15_profile.rs`、`tmp/p15/b/**`。
- C：`src-tauri/**`、`crates/core/src/web/**`、`tmp/p15/c/**`。
- D：`ui/src/plugins/**`、`ui/src/panels/SidePanel.tsx`、`ui/src/settings/**`、`data/acceptance/P15/**`、
  `tmp/p15/d/**`。
- 禁做：A/B 不碰 src-tauri/ui；C 不碰 ui；D 不改 core；不新增网络下载；不复制外部提示词。

### 11. 风险

- 本地索引安装是 P15 的闭环；git/npm 真实下载留后续，避免测试联网与“下载即执行”。
- MCP stdio 在无 sandbox 时 fail-closed（不 spawn）；Windows 上需手工验证真实 server。
- Web 只读端仅 localhost + token；不做公网分享与鉴权体系。
- 插件仍进程内受信（P17 才隔离）；审计是归因不是防恶意。

## P15 实施记录（2026-12-07）

- 插件市场：Index v1 解析/校验、local 安装/更新/卸载/禁用、declarationDigest、workspaceTrust pending/trusted、consentRevision、grants 档位链、restrict-only 规则、审计 jsonl（无正文）、CapabilityGateway（call/subscribe/查表/schema/grant/audit，只读 sessions/slot/notifications 后端）。
- MCP：JSON-RPC 2.0、stdio LineTransport、HTTP transport、initialize/tools list/call、`mcp:<server>:<tool>` 投影、allowed_tools、冲突整批拒绝、宿主风险元数据（Medium/Workspace/always_ask）、`_meta` output_safety、pending→confirm、stdio 无 sandbox 不 spawn。
- Profile：新增 zcode/dsh 两份自写 Profile；`restrict_only` 字段与父级收紧校验；`plugins/web-endpoint` 声明可加载。
- 宿主/Web：插件安装记录、gateway、slot_list/slot_render、MCP 注册、`web_share_*`；core `web` 只读分享（127.0.0.1、token、GET-only、HTML 转义、CSP、执行位置标注）。
- UI：右面板“插件”tab（安装/信任/授权/禁用/卸载/更新/slot 卡片）、设置“分享”页（启动/停止/URL复制/本机只读）。
- 事件：registry 50 → 65（plugin/mcp/web 15 kinds）。
- 验收：`data/acceptance/P15/accept.sh|ps1` → **P15 ACCEPTANCE PASSED**（core 597、p15_plugin 16、p15_mcp 11、p15_profile 15、p3_plugin 6、UI 195 tests + build/lint、src-tauri 62、p4_acl 3）。
- 残余：git/npm 源不联网下载；grants 运行时保存（A 的 installed.json 无 grants 字段，重启回落全 false）；stdio MCP 无 sandbox 不启动；插件事件写最近会话；slot.render 为 hello 静态内容。

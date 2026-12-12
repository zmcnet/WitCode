# 0003 插件系统 v0 契约（P3）

- 编号：0003
- 标题：声明式插件清单、两步校验、加载/卸载与 effect 回卷
- 日期：2026-12-07
- 状态：已接受（P3 实施依据）
- 决策者：主代理

## 背景

P3 要验证“插件可加载/卸载/回卷，样例插件可运行”，同时不提前引入权限网关、市场或第三方 UI 桥。SPEC §3.3 给出双层清单与贡献点原则，但未固定 v0 的 Rust 类型、校验顺序、effect 语义与样例插件形态。P3 四路子代理需要同一份可编译契约。

## 决定

### 1. 范围

- v0 只支持**声明式插件**：`plugin.json` 声明工具、UI slot、hook，不执行插件代码。
- 不实现：权限网关、市场、第三方 UI 调用、MCP、可执行入口（`main` 仅解析与保留）。
- 插件源码目录：`plugins/<plugin-id>/`，目录名必须等于清单 `name`。

### 2. 清单 schema v0

```json
{
  "name": "hello",
  "version": "0.1.0",
  "description": "Minimal WitCode plugin",
  "extension": {
    "engines": { "witcode": "^0.1.0" },
    "main": "main.json",
    "activationEvents": ["onStartup"],
    "grants": [],
    "contributes": {
      "tools": [{
        "id": "hello.echo",
        "name": "hello_echo",
        "description": "Echo the provided text.",
        "input_schema": { "type": "object" },
        "output_safety": "exact",
        "risk_level": "low",
        "side_effect_scope": "none"
      }],
      "ui_slots": [{
        "id": "hello.sidebar",
        "slot": "main.sidebar",
        "cardinality": "many",
        "scope": "session"
      }],
      "hooks": [{ "id": "hello.audit", "event": "session/created" }]
    }
  }
}
```

- `extension` 缺失 = 纯声明资源包，不激活（v0 允许，但 P3 样例必须带 extension）。
- `main` 只做字符串保留，不加载执行。
- `grants` 只解析保留，P15 才执行授权。
- 未知顶层键、未知 `extension` 键、未知 `contributes` 键一律**保留**在 `extra: BTreeMap<String, Value>`，重新序列化时原样写回。
- 已知字段类型错误 → `Invalid`，不做静默忽略。

### 3. 两步校验

1. **解析**：JSON 语法/类型错误 → `PluginError::Invalid { diagnostics }`。
2. **只读 engines**：读取 `extension.engines.witcode`。
   - 缺失/格式非法 → `Invalid`。
   - 与宿主版本不兼容 → `Incompatible { required, host }`。
   - 支持 `^MAJOR.MINOR.PATCH` 与精确 `MAJOR.MINOR.PATCH`；其他写法 v0 视为 `Invalid`。
3. **全量校验**（仅兼容后执行）：必填字段、id 格式、贡献点唯一性、activationEvents 白名单。

宿主版本取 `env!("CARGO_PKG_VERSION")`（当前 0.1.0）。

### 4. id 与命名

- plugin name：`^[a-z0-9][a-z0-9-]{0,63}$`，且等于目录名。
- tool id / slot id / hook id：`<plugin-name>.<local-id>`；local-id `^[a-z0-9][a-z0-9._-]*$`。
- tool name（模型可见）：`^[a-z][a-z0-9_]*$`，全局唯一。
- v0 冲突策略：任一贡献 id 重复 → 整个插件激活失败并回卷，不静默改名。

### 5. 加载器与 effect

```rust
pub struct PluginManager { /* host_version, bus, loaded, registry */ }

impl PluginManager {
  pub fn new(host_version: Version, bus: Option<Arc<EventBus>>) -> Self;
  pub fn discover(&self, plugins_root: &Path) -> Result<Vec<PluginCandidate>>;
  pub fn load(&mut self, plugin_dir: &Path) -> Result<LoadedPlugin>;
  pub fn unload(&mut self, plugin_id: &str) -> Result<()>;
  pub fn list(&self) -> Vec<PluginSummary>;
  pub fn registry(&self) -> &ContributionRegistry;
}
```

- `load` 流程：解析 → 两步校验 → 检查已加载 → `EffectScope` 暂存注册 → 全部成功后 commit；任一步失败回卷已注册 effect。
- `unload`：逆序执行 effect 回卷（tool/slot/hook 注册、bus 订阅），从 loaded 移除。
- hook v0：若传入 EventBus，按声明 event 注册一个 no-op observer，并记录 `SubscriptionId`；卸载时 unsubscribe。不执行插件代码。
- `EffectScope` 提供 `add(rollback closure)`、`rollback()`、`commit()`；activation 失败必须回卷到加载前状态。
- `ContributionRegistry` 提供 `register_tool/register_slot/register_hook`、计数查询、按 id 查询；所有注册返回可回卷 effect id。

### 6. activationEvents v0

- 支持：`onStartup`；空数组合法（等价 `onStartup`）。
- 其他值 → `Invalid`（P15 再扩展 `onCommand`/`onView` 等）。

### 7. 错误

```rust
pub enum PluginError {
  Invalid { diagnostics: Vec<String> },
  Incompatible { required: String, host: String },
  DuplicateContribution { kind: String, id: String },
  UnsupportedActivationEvent { event: String },
  NotLoaded { plugin_id: String },
  AlreadyLoaded { plugin_id: String },
  Io(std::io::Error),
  Json(serde_json::Error),
}
```

### 8. 样例插件与验收

- `plugins/hello/plugin.json`：1 个 tool（`hello.echo`）、1 个 slot（`hello.sidebar`）、1 个 hook（`hello.audit`），`engines.witcode = "^0.1.0"`。
- 10 次 load/unload：每轮结束后 registry 的 tool/slot/hook 计数为 0，bus subscriber 数回到基线。
- 负例：坏 JSON、缺 name、坏 engines、主版本不兼容、未知 activationEvent、重复 tool id。
- 未知顶层键 parse→serialize 后保留。
- 验收脚本：`data/acceptance/P3/accept.sh` 与 `accept.ps1`，打印 `P3 ACCEPTANCE PASSED`。

### 9. 文件归属

- A：`crates/plugin-api/**`、`crates/core/src/plugin/manifest.rs`、`crates/core/src/plugin/error.rs`。
- B：`crates/core/src/plugin/{mod,loader,registry,effect}.rs`、`crates/core/src/lib.rs` 的 `pub mod plugin;`。
- C：`plugins/hello/**`、`crates/core/tests/p3_plugin.rs`。
- D：`test/fixtures/plugins/**`、`data/acceptance/P3/**`。

## 后果

- 正面：P3 可并行；加载/卸载与回卷可测试；为 P15 的权限与可执行插件留出清晰扩展点。
- 负面/代价：v0 不执行插件代码，`main/grants` 只是保留字段；hook 仅 no-op 订阅，真实 hook 语义在后续阶段补。
- 后续需要关注：P15 引入 `plugin_call/plugin_subscribe` 网关时，不得绕过本决策的清单校验与 effect 回卷。

## 参考

- SPEC §3.3、§3.4
- DEVELOPMENT-PLAN P3

## P3 实施记录（2026-12-07）

- v0 只加载声明式清单；`main` 与 `grants` 仅解析保留，不执行/不授权。
- id 前缀 `<plugin-name>.` 由 manifest 校验强制执行；跨插件冲突按 **tool name（模型可见名）** 全局唯一检测，返回 `DuplicateContribution { kind: "tool_name", ... }`。
- `plugins/hello` 省略 `main`，以强调“无可执行入口”；`plugin.json` 仍声明 1 tool / 1 slot / 1 hook。
- 10 次 load/unload 验证：registry 0/0/0、EventBus subscriber 回基线、`list` 为空；重复 tool name 的第二个插件激活失败且已注册贡献原子回卷。
- 重复冲突错误里的 `id` 当前指向已注册贡献（如 `hello.echo`），不是冲突的 name；P15 做权限/命名空间时可统一为冲突名。
- 未实现：权限网关、市场、可执行插件、第三方 UI 桥。

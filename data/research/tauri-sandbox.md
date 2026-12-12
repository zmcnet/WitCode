# WitCode 工程可行性调研：Tauri 2 安全模型与 Windows 沙箱后端

> 调研日期：2026-12-06
> 输入：`C:/Data/work/agent/WitCode/data/SPEC-v2.md`
> 方法：只读调研。Tauri 2 官方文档（v2.tauri.app / docs.rs）；Microsoft Learn；Codex 仓库浅克隆（`C:/Data/work/agent/WitCode/tmp/codex-sandbox`，未执行其中任何代码）。
> 结论口径：凡官方文档未明确的，标注“工程推断”，不当作官方承诺。

---

## 0. 结论摘要

1. **Tauri 2 的 Capability/Permission/Scope 是“窗口/WebView 级、构建期生成”的粗粒度 ACL，不是插件权限系统。** 它能可靠支撑“主 UI / 第三方 UI / 远程 UI”这种少量信任档位的隔离；不能直接支撑“每个动态安装插件、每个会话一套独立 capability”的模型。后一类需求必须由 Rust 核心内的 Capability Gateway 承担。
2. **Tauri 有一个关键脚坑：app 自定义 command 默认对所有窗口/WebView 开放。** 只有用 `build.rs` 的 `AppManifest::commands` 登记后，才会进入 capability 门禁。第三方 Tauri 插件 command 默认则是关闭的。WitCode 必须把所有 app command 纳入 manifest，否则窗口级隔离形同虚设。
3. **Scope 不是内核强制的。** Tauri 只把 scope 数据注入 invoke 请求，由 command 自己校验；官方明确要求 command 作者自行保证没有 scope bypass。路径 canonicalize、junction/symlink/reparse point 防护必须写在 Rust 侧。
4. **Tauri 的动态 ACL 只能“加 capability”，不能“删 capability”。** `add_capability` 只能引用构建期已经存在的 permission/command；无法为运行时新装的插件凭空创造新的 Tauri command 权限。因此“每插件不同能力集”只能落在自建网关上，Tauri ACL 只做第一层粗门禁。
5. **Tauri 没有插件签名/验签机制。** Updater 的 minisign 签名只覆盖应用更新产物，不覆盖插件。WitCode 的“签名第三方插件”必须自建：对 `plugin.json + 包内容` 做 minisign/Ed25519 签名，索引层带 signature，安装前验签。
6. **Windows 上“三档沙箱”可以落地，但必须区分“文件系统写隔离”和“读/网络隔离”。** Codex 的 `windows-sandbox-rs` 给出了可复用的工程范式：默认无管理员权限的 **受限令牌 + 每工作区 capability SID + ACL**，可做 read-only（普通路径禁写；restricting SID 含 Logon/Everyone，world-writable 路径是例外）与 workspace-write（仅工作区可写）；但**读隔离、deny-read、网络隔离在非提权后端不可用**，只能降级或 fail-closed。
7. **AppContainer 适合做“只读/不可信代码执行 + 网络能力开关”，不适合就地 workspace-write。** AppContainer 进程是 Low IL，按 Mandatory Integrity Control，Low IL 即使 DACL 允许也不能写 Medium IL 的普通工作区文件；除非把工作区复制成 Low IL 影子目录或改 SACL 降完整性级别，后者会削弱宿主机其他进程。
8. **建议的 Windows MVP 策略：** 先交付 `windows-restricted-token`（无管理员、read-only + workspace-write、网络不强制），把 `network_isolation: none` 和 `read_isolation: none` 如实声明；`windows-elevated`（一次性 UAC，专用本地用户 + ACL + Firewall/WFP）作为可选增强；AppContainer/WSL2 作为后续 provider；Windows Sandbox 只适合 danger/一次性不可信任务；MXC 观察，不进 MVP。
9. **任何“请求了但后端做不到”的策略必须 fail-closed 或显式用户同意降级，并写 `sandbox/degraded` 事件。** 禁止把“设了代理环境变量”当作网络隔离，禁止把“只读”标签贴在没有读隔离的后端上。

---

# A. Tauri 2 安全模型

## A.1 Capability / Permission / Scope 机制

### A.1.1 三个概念的分工

| 概念 | 作用 | 声明位置 | 生效方式 |
|---|---|---|---|
| Capability | 把一组 permission 授予某组 window/webview；是 ACL 的“授权单” | `src-tauri/capabilities/*.json` 或 `.toml`，或 `tauri.conf.json > app.security.capabilities` 内联 | 构建期生成 ACL；运行时按 window/webview label 匹配 |
| Permission | 声明“允许/拒绝哪些 command”，可附带 scope | 插件 `permissions/` 或 app `src-tauri/permissions/*.toml` | 被 capability 引用后生效；permission set 可组合 |
| Scope | 某个 command 的细粒度参数约束（如路径 glob） | permission 的 `[[permission.scope.allow]]` / `deny` | Tauri 把 scope 注入 invoke 请求，**由 command 实现自行校验** |

官方原文要点：
- Capability 字段：`identifier`、`description`、`local`（默认 `true`）、`permissions`、`platforms`、`remote.urls`、`webviews`、`windows`。`windows`/`webviews` 支持 glob。
- 一个 window/webview 没有匹配任何 capability → **完全没有 IPC 访问权**。
- 一个 window 匹配多个 capability → 权限**合并**（union）；scope 的 deny 优先于 allow。
- `windows` 命中时，会作用于该 window 的**所有 webview**，不管 `webviews` 列表；`webviews` 命中时，不管 `windows` 是否命中。多 WebView 窗口建议只写 `webviews`，不写 `windows`。
- `remote.urls` 使用 URLPattern；默认只允许本地 app 内容。官方警告：Linux/Android 上 Tauri 无法区分 `<iframe>` 请求和窗口自身请求，远程能力要慎用。
- Capability 的 `platforms` 可选 `macOS`/`windows`/`linux`/`android`/`iOS`。

### A.1.2 Permission 的命名与门禁

- 插件 permission 必须带前缀：`<plugin-name>:<permission-name>`；app 自身 command 不需要前缀。
- 插件命令默认**不可被前端访问**；必须在 `permissions/` 中声明并由 capability 引用。
- app command 默认**对所有窗口/WebView 开放**，除非在 `build.rs` 用 `tauri_build::AppManifest::new().commands(&[...])` 登记。官方原文：

  > “By default, commands registered via `tauri::Builder::invoke_handler` are allowed for all windows/webviews. To restrict this, use `AppManifest::commands` in `build.rs`.”

  这是 WitCode 做窗口级隔离的**前置条件**；不登记就等于所有 WebView 都能调所有 app command。

- permission 文件支持 `[[set]]` 组合；`default` permission 在 CLI 添加插件时自动加入应用配置。
- scope 的 allow/deny 是数据；`deny` 应优先于 `allow` 由 command 校验逻辑处理。

### A.1.3 Scope 的真实边界

官方 Command Scopes 页面明确：
- scope 类型由插件/应用自定义，Tauri 只负责传递；
- command 自己实现 enforcement；
- “Command developers need to ensure that there are no scope bypasses possible. Validation logic should be audited.”

工程含义：
- `fs` 插件的 scope 只约束 `fs` 插件自己的 command；如果 WitCode 自己写 `read_file`/`write_file`，必须自己做 canonicalize + 根目录校验 + reparse point 检查。
- 任何“路径字符串以 workspace 开头”的检查都不够：`C:\ws\..\..\secret`、8.3 短名、UNC、junction、symlink、hardlink、大小写、尾随空格/点、ADS 都可能绕过。Codex 的 `path_normalization.rs`、`no_reparse_dir.rs` 是正面例子。
- Scope 不是“沙箱”。它只约束参数，不限制 command 内部实际打开的文件/进程。

### A.1.4 Runtime Authority 的实际判定顺序

据 Tauri `ipc/authority.rs` 实现（docs.rs 源码）：
1. **先查 deny**：只要某个匹配 origin 的 capability 里有 deny，命令直接拒绝；**deny 判定不看 window/webview label**。
2. 再查 allow：`allowed_commands` 中按 origin + `cmd.webviews` glob + `cmd.windows` glob 过滤。
3. 命中则返回 `ResolvedCommand` 列表，并把 scope 注入 invoke 请求；否则 `None`，command 不会被调用。
4. 权限在构建期已被扁平化为 `ResolvedCommand`；运行时不再遍历 manifest（debug 诊断除外）。

关键安全含义：
- **deny 是 origin 级全局的**：给某个窗口加一个 deny，会 deny 同一 origin（local 或同一 remote URL）下所有窗口/WebView 的该命令。做“每窗口不同权限”时，不要用 deny 做差异化；用“每个 WebView 只匹配自己的 allow capability”。
- 多个 capability 重叠会 union；没有“后注册覆盖先注册”的语义。
- scope 的 typed 值由 `ScopeManager` 缓存；allow 为空视为通过，deny 命中即失败。

### A.1.5 动态 ACL（`dynamic-acl`）

- `dynamic-acl` 是 Tauri 默认 feature 之一。
- `Manager::add_capability(impl RuntimeCapability)` 可在运行时追加 capability；`CapabilityBuilder` 支持 `window(s)`、`webview(s)`、`permission`、`permission_scoped`、`platform(s)`、`remote`、`local`。
- 限制：
  - 只能**追加**，没有 `remove_capability`/`replace_capability`；
  - 解析仍走已有 ACL 清单，**不能创造新的 command 或新的 permission**；只能引用构建期已存在的 permission；
  - 对“动态安装的第三方插件”没有帮助：第三方插件如果不在 Rust 构建期编译进来，就没有自己的 Tauri command/permission 可言。
- 结论：动态 ACL 适合“按会话/按窗口临时追加已有权限”，不适合“按插件动态授予新能力”。

### A.1.6 Tauri ACL 能力边界表

| 能力 | 是否支持 | 说明 |
|---|---|---|
| 按窗口 label 授予不同命令集 | 是 | 构建期 capability + `windows` |
| 按 WebView label 授予不同命令集 | 是 | `webviews` 字段；多 WebView 需 `unstable` |
| 无匹配 capability 时完全禁 IPC | 是 | 官方明确 |
| 多 capability 合并 | 是 | union；deny 优先 |
| 每窗口独立 deny | **否** | deny 不看 window/webview label，按 origin 全局生效 |
| 运行时新增 capability | 部分 | `add_capability`，只能引用已编译 permission |
| 运行时撤销 capability | **否** | 只能关闭 WebView/重启 |
| 为动态插件创建新 command 权限 | **否** | command 必须编译进 Rust |
| scope 由内核强制 | **否** | command 自己校验 |
| 防恶意 Rust/插件绕过 | **否** | Tauri 文档明确 capability 不防恶意 Rust 代码 |
| 防 WebView 0-day | **否** | 仍是系统 WebView 攻击面 |

---

## A.2 IPC 安全

### A.2.1 Command 边界

- 前端通过 `invoke('command', args)` 调用 Rust `#[tauri::command]`；参数/返回值 JSON 序列化；内部是 JSON-RPC 风格消息，不是共享内存/直接 FFI。
- Rust 侧注册：`tauri::Builder::invoke_handler(tauri::generate_handler![...])`。
- command 运行在 Rust 进程的完整权限下；**command 内部必须把前端输入当不可信**。
- command 可以接收 `AppHandle`、`Window`、`State`、`Channel<T>` 等；这是“能力注入”的主要方式，不要用全局可变状态绕过。
- 官方明确：消息传递比共享内存/直接函数访问安全，因为接收方可以拒绝/忽略请求；但 command 一旦执行，就是完整进程权限。

### A.2.2 Isolation Pattern

官方机制：
- `app.security.pattern = { "use": "isolation", "options": { "dir": "../dist-isolation" } }`。
- Tauri 注入一个 sandboxed iframe 中的 isolation application；所有 IPC 先经过 `window.__TAURI_ISOLATION_HOOK__`，hook 可检查/修改 payload，然后消息用 AES-GCM 加密（密钥每次 app 启动生成），再交给 Core。
- 保护目标：不受信前端依赖/供应链代码发起的恶意 IPC；可在 hook 中校验路径、Origin 等。
- 限制：
  - Windows 上 sandboxed iframe 对外部文件加载有问题；Tauri 在构建期内联脚本；**ES Modules 不能可靠加载**。isolation app 要极小、少依赖。
  - 它保护的是“前端 → Core”的调用，不保护 Core 自身漏洞、不保护恶意 Rust 插件、不保护 WebView 0-day。
  - 需要 `isolation` feature；会增加 IPC 开销（AES-GCM 通常可忽略）。
- 对 WitCode：第三方 UI 插件的 WebView 很适合加 isolation hook，用于统一的“插件调用白名单/参数 schema 校验”；但 isolation app 必须是零依赖的小脚本，且要接受 Windows 的 ES module 限制。

### A.2.3 CSP

- 配置于 `app.security.csp`；值可以是字符串或 directive 对象；**默认不设置就没有 Tauri 施加的 CSP**。
- Tauri 构建期自动把 bundled code/assets 的 nonce/hash 追加到相关 directive；本地脚本走 hash，样式/外部脚本走 nonce。
- `connect-src` 需要允许 IPC：官方示例含 `ipc: http://ipc.localhost`；asset 协议需 `asset:` / `http://asset.localhost`。
- `dangerousDisableAssetCspModification` 默认 `false`；设为 `true` 或字符串数组可关闭 Tauri 的 CSP 改写（危险）。
- 官方建议：不要加载 CDN/远程脚本；CSP 尽量收紧。
- 文档未明确 dev 模式是否应用 CSP；工程上应把 dev CSP 单独验证，不能假设生产策略在 dev 生效。

### A.2.4 Updater 签名

- Updater 必须签名，**不能禁用**；公钥放 `tauri.conf.json > plugins.updater.pubkey`（不能是文件路径），私钥用 `TAURI_SIGNING_PRIVATE_KEY` 注入构建。
- 每个更新产物生成 `.sig`；更新 manifest 的 `signature` 字段必须是 `.sig` 内容，不能是路径/URL。
- 生产模式强制 TLS；非 HTTPS 只能 `dangerousInsecureTransportProtocol: true`。
- Windows 使用 NSIS/MSI；安装时应用会自动退出；`installMode` 支持 `passive`/`basicUi`/`quiet`。
- 签名算法：`tauri-plugin-updater` 依赖 `minisign-verify`（docs.rs Cargo.toml），即 minisign 兼容签名。
- 私钥丢失 → 已安装用户无法再收到新更新。这是运维级高风险。

### A.2.5 插件签名校验

- Tauri 官方**没有**插件签名/验签机制。插件是 Cargo crate + 可选 npm 包，编译期链接；分发完整性依赖 crates.io/npm/lockfile/供应链审计。
- Tauri 的 updater 签名只覆盖**应用更新产物**，不覆盖插件。
- 因此 WitCode 规格书里的“签名第三方插件”需要自建：
  1. `plugin.json` + 包内容做规范化哈希；
  2. 用 minisign/Ed25519 对哈希签名，签名放索引条目或包内 `signature`；
  3. 安装前验签，公钥可内置或用户配置；
  4. 索引源本身要 TLS + 可选签名；`index_url` 必须 pin/白名单，防回落。
- 不要把 Tauri capability 当插件权限：capability 是应用构建期 ACL，不是插件清单里的 `permissions`。

### A.2.6 远程内容

- Capability 的 `remote.urls` 可给远程源授予命令；官方警告 Linux/Android 无法区分 iframe 请求，且远程内容获得本地系统权限风险很高。
- WitCode 的 Web 端/远程 UI 不应直接复用桌面 UI 的 capability；应单独 label + 最小命令集 + 服务端强制隔离。
- 如果必须加载远程 UI：`on_navigation` 白名单、CSP `frame-src`/`connect-src`、禁止 `withGlobalTauri`、isolation hook 校验 Origin。

---

## A.3 多窗口 / 多 WebView 的权限隔离能力

### A.3.1 能力事实

- Tauri 2 支持一个 window 内多个 WebView：`WebviewBuilder::new(label, url)` + `window.add_child(builder, position, size)`；`WebviewBuilder` 需要 `unstable` feature。
- 每个 WebView 有唯一 label；`from_config` 不允许同 label 两个 WebView。
- 每个 WebView 可独立设置 `on_navigation`、`on_new_window`、`on_permission_request`、`initialization_script(_for_all_frames)` 等。
- Windows 注意：在同步 command 或事件处理器里创建 WebView 会**死锁**；必须用 async command 或独立线程。
- Capability 的 `webviews` 字段可精确匹配 WebView label；`windows` 命中会覆盖该 window 所有 WebView。多 WebView 场景应只用 `webviews`。
- 一个 WebView 无 capability → 无 IPC。
- 多 capability 重叠 → union；deny 全局（按 origin）。

### A.3.2 能否支撑“每个会话/插件不同的能力集”？

分三层回答：

| 需求 | 可行性 | 方案 | 限制 |
|---|---|---|---|
| 少量信任档位（内置 UI / 第三方插件 UI / 远程 UI） | **可以** | 每档一个 WebView label 前缀，capability 按 `webviews` glob 授予不同命令集 | 需要构建期知道档位；`unstable`；每 WebView 内存成本 |
| 每个第三方插件一套不同 Tauri 命令权限 | **不可以直接做** | 所有插件共享一个通用 `plugin_call` 网关 command；网关内部按插件清单授权 | Tauri ACL 无法为动态插件生成新 permission |
| 每个会话一套不同能力集 | **部分可以** | 会话按信任档位映射到 WebView label；运行时 `add_capability` 追加已有权限 | 不能撤销；会话结束只能关 WebView；deny 全局；label 必须可枚举/glob |
| 插件安装后动态扩权 | **不可以** | 走 Rust 网关的 grants + 用户审批；Tauri ACL 不变 | 需要重启/重建 capability 才能改 ACL |
| 插件卸载后回收权限 | **不可以**（Tauri 层） | 关闭 WebView + 网关撤销 grant + 审计 | ACL 残留需重启清理 |

### A.3.3 推荐的 WebView 分层

| 层 | label 示例 | 内容 | Tauri capability | 说明 |
|---|---|---|---|---|
| Core UI | `main` | 内置主视图、伙伴侧栏、子代理面板 | 完整 core 命令 + 项目命令 | 只加载打包资源；严格 CSP |
| Trusted plugin UI | `plugin-builtin-<id>` | 内置插件 UI | 受限命令集（无 fs/shell 原语） | 与 core 同信任级但最小权限 |
| Third-party plugin UI | `plugin-<id>` | 用户安装的 UI 插件 | 仅 `plugin_call`/`plugin_subscribe` | 独立 WebView；`on_navigation` 白名单；CSP；isolation |
| Remote UI | `remote-<id>` | Web 端/远程审阅 | 仅只读投影命令 | `remote.urls` 精确匹配；禁止执行类命令 |

> 注意：label 是安全边界，不能用用户可控字符串直接拼 label 而不校验；窗口标题不是安全边界。

---

## A.4 前端插件（可替换 UI）与 Rust 核心的推荐通信方式

### A.4.1 先厘清“Tauri 插件”与“WitCode 前端插件”

- Tauri plugin = Cargo crate + 可选 npm 包，**编译期**通过 `Builder::plugin(...)` 链接；不是运行时动态库。官方文档没有“构建后安装 Tauri 插件”的机制。
- WitCode 的“前端本身是可替换插件”不应实现为“运行时加载 Tauri 插件”，而应实现为：
  - **UI 插件 = 在独立 WebView 中加载的 Web 资源包**（本地打包资源或用户目录中的静态资源），只通过稳定命令 ABI 与 Core 通信；
  - **Rust 侧插件 = 编译期注册的贡献点实现**（tool_registry、agent_loop、sandbox_backend 等）；第三方未编译代码只能走进程外/WASM（M6）。
- 这样“可替换 UI”与“Tauri 编译期插件”解耦，符合 §3.1 的“核心不硬编码组件”。

### A.4.2 推荐通信栈

| 场景 | 机制 | 理由 |
|---|---|---|
| UI → Core 的请求/响应 | `invoke` 单一网关 command（第三方）；内置 UI 可用类型化 command | 统一鉴权、审计、schema 校验；避免暴露大量原语 |
| Core → UI 的流式输出（token/日志/终端） | `tauri::ipc::Channel<T>` | 有序、可跨线程、适合高频；命令只 resolve 一次 |
| Core → UI 的投影增量（session delta、agent 状态） | `emit_to(label, "session:delta", payload)` | 定向到具体 WebView；避免全局广播泄露 |
| UI → Core 的批量意图 | 网关 command + `call_id` 幂等 | 与审批/日志关联 |
| 大对象 | 会话目录/artifact 引用，不塞 IPC | 避免 JSON 膨胀；权限由 Core 校验 |

官方事实：
- `Channel<T>` 的 `send` 保证顺序；前端按 index 缓冲乱序消息；适合流式。
- 事件系统**没有 capability 细粒度控制**，payload 是 JSON 字符串，不适合权限决策/大流量；全局 `emit` 会发给所有 listener，定向用 `emit_to`/`emit_filter`。
- 事件监听器在 SPA 中不会自动清理，组件卸载要 `unlisten`。

### A.4.3 推荐的网关 ABI（第三方 UI 插件）

```ts
// 唯一暴露给第三方 WebView 的命令
invoke('plugin_call', {
  plugin_id: string,          // Core 从 WebView label 绑定，不信任前端传值
  capability: string,         // 清单中的 capability id
  session_id?: string,
  call_id: string,            // 幂等/审计
  input: unknown              // 按 capability 的 input schema 校验
}) -> { ok: true, output: unknown } | { ok: false, code: string, message: string }

invoke('plugin_subscribe', {
  plugin_id: string,
  topic: string,              // 如 session:<id>:delta
  channel: Channel<unknown>   // 前端创建，Rust 侧推送
}) -> { subscription_id: string }
```

网关固定流水线：
```
查表（plugin_id × capability）
  → schema 校验
  → 授权（manifest grants × 会话策略 × 用户审批）
  → 审计（jsonl，不写正文/路径/提示词原文）
  → 分派到 Core 服务方法
```

关键点：
- `plugin_id` 必须由 Rust 从 WebView label 映射，不能信前端传的 `plugin_id`。
- 每个 capability 行有 `{id, kind: call|subscribe, input schema, output schema, backend, grant}`；加方法必须走表，不能加旁路 command。
- 网关是唯一入口；第三方 WebView 不应能 invoke `read_file`/`exec`/`fs:*`/`shell:*`。
- 审批/沙箱在网关下游的 Core 执行流水线里，不在 UI 插件里。

### A.4.4 前端插件的加载与隔离

推荐顺序：
1. **本地打包 UI**：资源随 app 发布，WebView 加载 `tauri://localhost`/自定义协议；CSP `default-src 'self'`；`assetProtocol` 仅开必要目录。
2. **用户安装 UI**：安装到 app data 下的插件目录，用自定义协议按 plugin id 提供静态资源；每个插件独立 WebView；`on_navigation` 只允许该插件 origin + IPC；禁止 `file://` 和任意远程导航。
3. **远程 UI**：仅 Web 端审阅；`remote.urls` 精确到域名/路径；只读命令；服务端再做一层隔离。

不建议：
- 用 iframe 把第三方 UI 嵌入主 WebView：Tauri 的 IPC key/`__TAURI_INTERNALS__` 可能被第三方脚本触达；官方警告不要暴露给第三方脚本/iframe。
- 用 `withGlobalTauri` 在第三方 WebView 暴露全局 `invoke`：等于把整个命令面暴露给插件。
- 用事件做权限决策：事件无 capability 控制。

### A.4.5 对 §3.1 的直接映射

| §3.1 要求 | 落地方式 |
|---|---|
| 前端只负责视图与交互 | 前端只持有投影（snapshot/delta），不写权威状态 |
| 通过 Tauri command 与 Rust 核心通信 | 内置 UI 用类型化 command；第三方 UI 用 `plugin_call` 网关 |
| Rust 核心承担文件/终端/沙箱/MCP/权限 | 全部在 Core 服务方法；UI 不直接拿 fs/shell 原语 |
| 前端是可替换插件 | UI 插件 = 独立 WebView + 静态资源包 + 网关 ABI；不是 Tauri 运行时插件 |
| 核心不硬编码组件 | slot 贡献点 + WebView label 注册表；Core 只认 label/ABI |

---

# B. Rust 在 Windows 上的沙箱后端可行性

## B.1 机制总览

| 机制 | 隔离内容 | 管理员 | 可用性 | Rust/windows-rs 支持 | 延迟/体验 | 结论 |
|---|---|---|---|---|---|---|
| 受限令牌（Restricted Token，`WRITE_RESTRICTED`） | 仅“写”访问检查受 restricting SID 约束；读不受限 | 不需要（用自己的 token） | Win XP+ | `Win32::Security::CreateRestrictedToken`；Codex 已用 | 极低 | **MVP 首选**：read-only（普通路径禁写；world-writable 例外）+ workspace-write（仅工作区可写） |
| AppContainer | 文件/注册表/网络/进程/窗口/凭证隔离；Low IL；capability SID 控制网络/文件 | 创建 per-user profile 不需要管理员；loopback 豁免需要管理员 | Win 8+ | userenv `CreateAppContainerProfile` + `SECURITY_CAPABILITIES`/`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`；windows-rs 有投影，Codex 未用 | 低-中；开发工具兼容性差 | **只读/不可信代码**可用；**就地 workspace-write 不可行**（Low IL 不能写 Medium IL 工作区） |
| Job Object | 进程树生命周期、进程数/内存/CPU 限制、kill-on-close | 不需要 | Win 8+ 支持嵌套 | `Win32::System::JobObjects` 完整 | 极低 | **生命周期/资源约束**，不是安全边界；每个命令树一个 job |
| WDAC / App Control for Business | 只控制“哪些代码可以执行”（Code Integrity allowlist） | 需要（GPO/Intune/CiTool；通常重启） | Pro/Enterprise/Education | 无直接 Rust 策略 API；调用 `CiTool.exe`/PowerShell | 部署重 | **不是沙箱**；不能限制已允许进程的文件/网络访问；不适合 per-command |
| Windows Sandbox | Hyper-V 级 VM 隔离；独立内核 | 启用功能需要管理员/重启 | Pro/Enterprise/Education；**Home 不支持** | 只能 spawn `WindowsSandbox.exe file.wsb`；无 stdout API | 启动数秒；单实例；状态不持久 | **重型**；适合 danger/一次性不可信任务，不适合交互式 agent loop |
| WSL2 | 轻量 VM + Linux 内核；distro 内可再 bwrap/Landlock | 安装 WSL 需要管理员；之后普通用户 | Win 10 2004+/11，需虚拟化 | `std::process::Command` 调 `wsl.exe`；distro 内用 bwrap/Landlock | 启动 ~百 ms 级；`/mnt/c` I/O 慢 | **可选 Linux 工具链后端**；需处理路径映射/网络/互操作 |
| MXC（Microsoft mxc-sdk） | `processcontainer`/`windows_sandbox`/`wslc`/`microvm` 等后端；文件/网络/UI 规则 | README 未说明；实验性 | Windows 11 x64/ARM64 | 官方 Rust crate `mxc-sdk`（Codex 以 git dep 引入） | 取决于后端 | **观察项**；实验性、Windows 11 only，不进 MVP |

### B.1.1 受限令牌的关键语义

Microsoft `CreateRestrictedToken` 文档：
- `DISABLE_MAX_PRIVILEGE`：除 `SeChangeNotifyPrivilege` 外禁用所有特权。
- `LUA_TOKEN`：LUA 令牌。
- `WRITE_RESTRICTED`：**restricting SIDs 只在评估写访问时参与**；读访问不受 restricting SID 约束。
- 访问检查做两次：一次用 token 的 enabled SIDs，一次用 restricting SIDs；两者都允许才授予。
- 用自己 token 的 restricted 版本调用 `CreateProcessAsUser`，调用方不需要 `SE_ASSIGNPRIMARYTOKEN_NAME`。这是“无管理员”方案的基础。

工程结论：
- 受限令牌可以精确控制“能写哪里”，但**不能控制“能读哪里”**。
- 想限制读：需要另一个安全主体（专用用户/AppContainer）或 deny-read ACE + 读访问也受约束的 token；`WRITE_RESTRICTED` 做不到。

### B.1.2 AppContainer 的关键语义

Microsoft 文档：
- AppContainer token 含 Package SID + 一个或多个 capability SID；文件/注册表/网络/进程/窗口/凭证隔离。
- 没有 network capability → 不能访问网络；`internetClient` 允许出站互联网，`privateNetworkClientServer` 允许本地/私网。
- AppContainer 进程运行在 **Low IL**；按 Mandatory Integrity Control，**Low IL 不能写 Medium IL 对象，即使 DACL 允许**。普通工作区文件默认 Medium IL。
- 启动方式：`CreateAppContainerProfile`（per-user，普通用户可创建）→ `DeriveCapabilitySidsFromName` 拿 capability SID → `STARTUPINFOEX` + `UpdateProcThreadAttribute(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES)` → `CreateProcess`。
- Loopback 默认被阻止；packaged app 之间可用 `privateNetworkClientServer` + `LoopbackAccessRules`；连接未打包的本地服务需要管理员 `CheckNetIsolation.exe LoopbackExempt -a -n=<PFN>`。

工程结论：
- AppContainer 适合“只读访问工作区 + 网络开关”的不可信代码执行：给 Package SID 加工作区**读** ACE，Low IL 保证不能写；网络按 capability 开关。
- 不适合“就地 workspace-write”：要写普通工作区，必须把工作区文件/目录的完整性级别降到 Low（影响宿主机其他进程），或复制出 Low IL 影子工作区再合并。两者都不理想。
- 开发工具兼容性差：编译器、包管理器、git 配置、用户级缓存、凭证、COM/注册表访问都可能被拒；需要大量 ACL/能力配置。MXC README 也直言“Your application will hit access issues when running in a sandbox”。

### B.1.3 Job Object 的定位

- `CreateJobObject` + `AssignProcessToJobObject`；子进程默认继承 job；`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 关闭最后一个句柄时杀整棵树；支持进程数/内存/CPU 时间等限制；Win 8+ 支持嵌套 job。
- 它**不是安全边界**：不限制文件/网络/注册表访问；只做生命周期和资源约束。
- WitCode 每个命令/PTY 会话都应挂一个 Job Object，确保超时/取消时杀干净子进程树（Codex `process.rs` 即如此）。

### B.1.4 WDAC 的定位

- App Control for Business（原 WDAC）是**代码完整性/允许列表**：决定哪些 exe/dll/脚本可以运行；不是文件系统/网络沙箱。
- 已允许的进程仍以用户完整权限运行，能读用户文件、访问网络。
- 部署需要管理员/GPO/Intune/CiTool，通常涉及重启；不适合“每条命令一个策略”的 agent 场景。
- 可以作为“禁止未签名 helper/解释器”的补充，但不能作为 WitCode 的 sandbox backend。

### B.1.5 Windows Sandbox 的定位

- Pro/Enterprise/Education 支持，Home 不支持；需要虚拟化；启用功能需要管理员/重启。
- `.wsb` 支持 `MappedFolders`（`ReadOnly=true`）、`Networking`（默认 Enable）、`LogonCommand`（单条命令）、`MemoryInMB`、vGPU、剪贴板等。
- 限制：**不能同时运行多个实例**；启动数秒；无官方“执行命令并返回 stdout”的 API；只能靠映射目录落盘结果；每次启动是干净环境，工具链需预装/映射。
- 适合 danger-full-access 的“一次性不可信代码”或高风险插件测试；不适合交互式“读→改→测”循环。

### B.1.6 WSL2 的定位

- WSL2 是轻量 VM，独立 Linux 内核；distro 有独立 PID/mount/user/cgroup namespace。
- 默认 `[automount] enabled=true`，Windows 盘挂到 `/mnt/c`；可设 `enabled=false` 禁止自动挂载。
- `[interop] enabled=false` 可禁止从 Linux 启动 Windows 进程；`appendWindowsPath=false` 去掉 Windows PATH。
- `.wslconfig` 的 `[wsl2] networkingMode=none` 可断网；`firewall=true` 让 Windows Firewall 过滤 WSL 流量。
- 安装 WSL 需要管理员+虚拟化；之后普通用户可用。
- 在 distro 内可用 bwrap/Landlock 做真正的文件/网络隔离；但：
  - 工作区在 `/mnt/c` 时 I/O 慢，Unix 权限语义与 Windows 不同；
  - 工作区在 WSL 内部时，Windows 侧工具链/IDE 访问不便；
  - 必须确保 interop 关闭，否则可逃逸到 Windows 执行；
  - WSL 不是“Windows 原生沙箱”，对 Windows 文件的保护取决于挂载配置。

### B.1.7 MXC 的定位

- Microsoft `mxc`：把 sandbox engine + backend 编译进应用；Windows 11 x64/ARM64；默认 `processcontainer`，还有 `windows_sandbox`/`wslc`/`microvm` 等；Rust crate `mxc-sdk`。
- README 明确多个 Windows 后端“experimental”；有 telemetry（默认向 Microsoft 发送 Required diagnostic data）；接入后“应用会遇到访问问题”。
- Codex 已引入 `codex-mxc-sandbox`（`mxc-sdk` git pin），但作为显式 `SandboxType::WindowsMxc`，不是默认三档。
- 结论：值得跟踪，不进 MVP；若采用，必须评估 telemetry/合规、Windows 11 限制、experimental API 稳定性。

---

## B.2 三档沙箱在 Windows 的落地矩阵

图例：**F** = full（该维度完整强制）；**P** = partial（只强制一部分/仅写或仅读）；**N** = none（不强制）；**X** = 不可用/不推荐。

| 后端 | read-only | workspace-write | danger-full-access | 读隔离 | 写隔离 | 网络隔离 | 管理员 |
|---|---|---|---|---|---|---|---|
| `windows-restricted-token` | **F**（普通路径禁写；见 B.3.1 注） | **F**（仅根可写） | 不适用（直接 spawn） | **N**（读不受限） | **F** | **N**（仅 env 代理，可绕过） | 否 |
| `windows-elevated`（专用用户 + ACL + Firewall/WFP） | **F**（含 deny-read） | **F** | 不适用 | **F**（读根 + deny-read） | **F** | **F**（offline 身份 Firewall + WFP） | 一次性 setup |
| `windows-appcontainer` | **F**（Low IL 禁写） | **X**（Low IL 不能写 Medium IL 工作区） | 不适用 | **P/F**（仅授予的读 ACE） | **F**（禁写） | **F**（capability 开关；loopback 默认阻断） | 否（loopback 豁免除外） |
| `wsl2` + bwrap/Landlock | **F**（ro bind） | **F**（rw bind） | 不适用 | **F**（distro 内） | **F** | **F**（netns/none） | 安装时 |
| `windows-sandbox` | **F**（mapped ro） | **F**（mapped rw） | 不适用 | **F**（VM） | **F**（VM） | **F**（Networking Disable） | 启用时 |
| `danger-full-access` | — | — | **N**（仅 Job Object 生命周期） | **N** | **N** | **N** | 否 |

### B.2.1 哪些只能降级

| 请求 | 现实 | 处置 |
|---|---|---|
| 无管理员下 read-only + 禁止读某些路径 | 受限令牌只能禁写，不能禁读；且 world-writable 路径可能仍可写 | 声明 `read_isolation: none`；需要 deny-read 时 fail-closed 或要求 `windows-elevated`；对 world-writable 做审计/告警 |
| 无管理员下 network deny | 受限令牌只能改 env，不能阻断 socket/DNS/ICMP | 声明 `network_isolation: none`；需要网络隔离时 fail-closed 或要求 elevated/WSL2 |
| AppContainer 就地 workspace-write | Low IL 不能写 Medium IL 工作区 | 不提供；用 shadow workspace 或 restricted-token |
| Windows Home 上的 Windows Sandbox | 不支持 | 不可用；不要作为默认 |
| WDAC 做 per-command 文件/网络隔离 | 只控代码执行 | 不作为 sandbox backend |
| 受限令牌 deny-read | `WRITE_RESTRICTED` 不约束读 | 只能用 elevated 专用用户 + deny ACE |
| 受限令牌限制子进程 | 子进程继承 token；但可 breakaway job（非安全） | Job Object 杀树 + 不授予 `BREAKAWAY_OK`；仍不是安全边界 |
| read-only 下工具需要 TEMP 写 | 受限令牌的 read-only 连 TEMP 都禁写；编译器/包管理器可能失败 | 提供只读模式专用可写 tmp 根（显式声明为 partial），或用 WSL2/容器/影子工作区；不要静默放开 TEMP |

### B.2.2 三档的推荐定义（WitCode 语义）

```ts
type SandboxMode = 'read-only' | 'workspace-write' | 'danger-full-access'

interface SandboxPolicy {
  mode: SandboxMode
  workspace_root: string                 // 规范化后的绝对路径
  additional_writable_roots?: string[]
  deny_read_paths?: string[]             // 需要读隔离后端
  deny_write_paths?: string[]            // 工作区内保护路径，如 .git/.witcode
  network: 'inherit' | 'deny' | 'allow'  // 显式，不靠 env
  degradation_policy?: 'deny' | 'ask-user' // 默认 deny
  session_id?: string
  timeout_ms?: number
  job_limits?: { max_processes?: number; max_memory_mb?: number; cpu_time_ms?: number }
}
```

- `read-only` 的语义必须是“**任何路径都不可写**”，不是“工作区不可写、TEMP 可写”。Codex 的 read-only smoketest 明确测了 CWD/TEMP/追加/删除/重命名/Python 写入。
- `workspace-write` 的语义是“**只有 workspace_root + additional_writable_roots 可写**”；工作区内可再声明 `deny_write_paths`（`.git`、`.witcode`、`.agents` 等）。
- `danger-full-access` 也必须挂 Job Object + 超时 + 审计；它只是“不做 fs/net 约束”，不是“不做生命周期约束”。

---

## B.3 Codex `windows-sandbox-rs` 拆解

代码位置：
- `C:/Data/work/agent/WitCode/tmp/codex-sandbox/codex-rs/windows-sandbox-rs/`
- 关键文件：`src/token.rs`、`src/acl.rs`、`src/spawn_prep.rs`、`src/resolved_permissions.rs`、`src/allow.rs`、`src/wfp.rs`、`src/setup.rs`、`src/desktop.rs`、`src/process.rs`、`src/deny_read_acl.rs`、`src/no_reparse_dir.rs`、`src/path_normalization.rs`
- 后端选择：`codex-rs/protocol/src/config_types.rs` 的 `WindowsSandboxLevel { Disabled, RestrictedToken, Elevated }`；`codex-rs/sandboxing/src/windows.rs`、`windows_mxc.rs`
- 权限模型：`codex-rs/protocol/src/models.rs` 的 `PermissionProfile { Managed { file_system, network }, Disabled, External { network } }`

### B.3.1 默认后端：受限令牌 + 每工作区 capability SID（无管理员）

流程（据 `token.rs`、`spawn_prep.rs`、`acl.rs`）：
1. 在 `codex_home/cap_sid` 生成/加载随机 SID（`S-1-5-21-...`），按 canonical cwd 维护 `workspace_by_cwd`，按额外可写根维护 `writable_root_by_path`。
2. 从当前进程 token 创建 restricted token：
   - flags = `DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED`
   - restricting SIDs = 每工作区/每可写根的 capability SID + logon SID + Everyone
   - `SeChangeNotifyPrivilege` 保留
   - 默认 DACL 只允许当前 logon SID，防止跨 logon 访问 IPC/进程
3. 对可写根添加 allow ACE（`FILE_GENERIC_READ|WRITE|EXECUTE`，容器/对象继承）给对应 capability SID；对保护路径添加 deny-write ACE。
4. `CreateProcessAsUserW` + `STARTUPINFOEX` + Job Object + 私有 Desktop（`CodexSandboxDesktop-*`）+ 可选 ConPTY。
5. read-only 时没有可写根 → 没有 capability SID 的 allow ACE → 普通用户/工作区路径的写入被拒；读不受 restricting SID 影响，仍可读全盘。
   - 注意：restricting SID 列表还包含 **Logon SID 和 Everyone**。若目标 ACL 显式对这些 SID 授予写（如某些 world-writable 目录/文件），read-only 仍可能写入。Codex smoketest 覆盖了 CWD/TEMP/追加/删除/重命名，但不能宣称“数学上绝对全局禁写”；WitCode 若要更强保证，应额外用专用用户/AppContainer 或审计 world-writable 路径。
6. 网络“限制”只是 `apply_no_network_to_env`：设置 `HTTP_PROXY/HTTPS_PROXY/ALL_PROXY=http://127.0.0.1:9`、`PIP_NO_INDEX`、`NPM_CONFIG_OFFLINE`、`CARGO_NET_OFFLINE`、`GIT_HTTP_PROXY`，并在 PATH 前置 `ssh/scp` 的失败 stub。**这不是网络隔离**，直接 socket/绕过代理即可联网。

能力声明（工程推断，基于代码）：
- `read_isolation: none`（读全盘）
- `write_isolation: full`（只写 allow 根）
- `network_isolation: none`
- `requires_admin_setup: false`

### B.3.2 可选后端：Elevated（专用本地用户 + ACL + Firewall/WFP）

流程（据 `setup.rs`、`identity.rs`、`wfp.rs`、`desktop.rs`）：
1. 一次性 UAC 运行 `codex-windows-sandbox-setup.exe`（`SETUP_VERSION=5`），创建 `CodexSandboxOffline` / `CodexSandboxOnline` 本地用户；密码用 DPAPI 保护；写安装记录。
2. 计算读根/写根：
   - 平台默认读根：`C:\Windows`、`C:\Program Files`、`C:\Program Files (x86)`、`C:\ProgramData`
   - 用户目录下排除敏感目录：`.ssh`、`.aws`、`.kube`、`.docker`、`.gnupg`、`.npm`、`.config`、`.terraform.d` 等
   - 工作区写根 + 额外写根；保护 `.codex`/`.agents` 等
3. 对 sandbox 用户设置 ACL：读根允许读；写根允许写；deny-read 路径加 deny ACE；缺失路径先 materialize 再加 ACE，防止沙箱内创建后读取。
4. 网络：
   - offline 身份：Windows Firewall COM 规则按用户 SID 阻断所有非 loopback 出/入站；再放行 loopback 代理端口（`proxy_ports`）/可选本地绑定；WFP 过滤器额外阻断 ICMP、DNS 53/853、SMB 139/445，防止绕过代理做 DNS/直连。用于 network deny。
   - online 身份：允许网络；用于 network allow。
5. 运行时以 sandbox 用户 token 启动进程；Job Object + 私有 Desktop；支持 PTY。
6. 支持 read-only / workspace-write / deny-read / network 隔离；需要一次管理员 setup，之后普通用户运行。

能力声明：
- `read_isolation: full`（读根 + deny-read）
- `write_isolation: full`
- `network_isolation: full`（offline 身份：Windows Firewall 非 loopback 阻断 + WFP DNS/ICMP/SMB 补充）
- `requires_admin_setup: true`

### B.3.3 MXC 后端

- `codex-rs/Cargo.toml` 引入 `mxc-sdk`（git pin `c662018...`）和本地 `codex-mxc-sandbox`。
- `SandboxType::WindowsMxc` 是显式选择；`windows_mxc.rs` 只负责把命令包装成 `codex-mxc-sandbox` 的 `create_command_args`，并探测 `is_available()`。
- 不是默认三档；实验性；Windows 11。

### B.3.4 可复用的工程经验

| 经验 | 说明 |
|---|---|
| capability SID + ACL 是 Windows 上最实用的“可写根”实现 | 不需要 AppContainer/管理员；每工作区随机 SID；写检查由内核完成 |
| `WRITE_RESTRICTED` 是核心原语 | 只约束写，不约束读；不要把它宣传成“读隔离” |
| fail-closed | 代码在无法强制读限制/deny-read 时直接 `bail!`，不会静默裸跑 |
| 路径防护必须做 | `no_reparse_dir.rs` 防 junction/symlink；`path_normalization.rs` 统一大小写/长路径；deny-read 同时加 lexical + canonical 路径 |
| 保护路径先 materialize | 缺失的 deny-read 路径先建目录再加 ACE，防止沙箱内先创建再读 |
| 私有 Desktop | 防止受限进程通过 `SendMessage`/`PostMessage` 攻击默认桌面上的非受限进程 |
| Job Object 杀树 | 超时/取消时 `TerminateJobObject`，避免子进程遗留 |
| ACL 是持久副作用 | `cap_sid` 持久化；setup 有版本/refresh/uninstall；WitCode 必须设计清理策略 |
| 提权 setup 是独立安全边界 | signed helper、DPAPI、版本化、显式 UAC；不能静默提权 |

### B.3.5 Codex 方案的局限（WitCode 不要照单全收）

1. 默认后端网络不隔离，只改 env；如果 WitCode 把“workspace-write”宣传成“安全沙箱”，会误导用户。
2. 默认后端读全盘；`deny_read_paths` 必须 elevated，MVP 若需要读保护只能 fail-closed。
3. ACL 持久化在工作区/用户目录；多会话/多工作区会累积 ACE；需要注册表和清理。
4. Elevated 创建本地用户，可能触发 EDR/AV/合规问题；企业环境未必允许。
5. `cap_sid` 文件与 ACL 的绑定是“路径 + SID”；工作区移动/重命名/复制后 ACE 可能失效或带到新位置。
6. 私有 Desktop 在无交互服务/会话 0 场景可能不可用；需要 fallback。
7. Windows Sandbox/MXC 都不是默认可用的；不要假设用户环境具备。

---

## B.4 Rust / windows-rs 支持评估

Codex 的 `windows-sandbox-rs/Cargo.toml` 使用 `windows-sys 0.59`，features 已覆盖：

```
Win32_Foundation
Win32_Security
Win32_Security_Authorization
Win32_System_Threading
Win32_System_JobObjects
Win32_System_SystemServices
Win32_System_Environment
Win32_System_Pipes
Win32_System_IO
Win32_System_Memory
Win32_System_Console
Win32_System_RemoteDesktop
Win32_Storage_FileSystem
Win32_Storage_Packaging_Appx
Win32_System_Diagnostics_ToolHelp
Win32_NetworkManagement_NetManagement
Win32_NetworkManagement_WindowsFilteringPlatform
Win32_Networking_WinSock
Win32_System_LibraryLoader
Win32_System_Com
Win32_Security_Cryptography
Win32_Security_Authentication_Identity
Win32_System_Rpc
Win32_Graphics_Gdi
Win32_System_StationsAndDesktops
Win32_UI_WindowsAndMessaging
Win32_UI_Shell
Win32_System_Registry
Win32_System_Services
```

| API 组 | windows-rs 投影 | 成熟度/备注 |
|---|---|---|
| Token/SID/ACL | `Win32::Security`（`CreateRestrictedToken`、`GetTokenInformation`、`SetTokenInformation`、`AddAccessAllowedAceEx` 等）；`Win32::Security::Authorization`（`SetEntriesInAclW`、`GetNamedSecurityInfoW`、`SetNamedSecurityInfoW`） | 成熟；Codex 大量使用 |
| 进程创建 | `Win32::System::Threading`（`CreateProcessAsUserW`、`STARTUPINFOEXW`、`UpdateProcThreadAttribute`、`InitializeProcThreadAttributeList`） | 成熟；需要 `unsafe` + 手动 handle 生命周期 |
| Job Object | `Win32::System::JobObjects`（`CreateJobObjectW`、`AssignProcessToJobObject`、`SetInformationJobObject`、`JOBOBJECT_EXTENDED_LIMIT_INFORMATION`、`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`） | 成熟；`windows` crate 文档已确认 |
| WFP | `Win32::NetworkManagement::WindowsFilteringPlatform`（`FwpmEngineOpen0`、`FwpmFilterAdd0`、`FWPM_FILTER0`、`FWPM_CONDITION_ALE_USER_ID`） | 成熟但 API 复杂；需要管理员；持久过滤器要清理 |
| Windows Firewall COM | `Win32::NetworkManagement::WindowsFirewall`（`INetFwPolicy2`、`INetFwRule3`、`NetFwPolicy2`、`NET_FW_ACTION_BLOCK`） | Codex 用它对 offline 用户做非 loopback 出入站阻断；需要管理员；规则要幂等清理 |
| 私有 Desktop | `Win32::System::StationsAndDesktops`（`CreateDesktopW`、`OpenDesktopW`、`CloseDesktop`） | 成熟；Codex 已用 |
| 重解析点/路径 | `Win32::Storage::FileSystem` + `std::fs`；`GetFinalPathNameByHandleW`、`FILE_FLAG_OPEN_REPARSE_POINT` | 需要自己封装；Codex `no_reparse_dir.rs` 可参考 |
| AppContainer | userenv：`CreateAppContainerProfile`、`DeriveAppContainerSidFromAppContainerName`；进程属性 `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`；capability SID `DeriveCapabilitySidsFromName` | windows-rs/windows-sys 有投影；Codex 未实际使用，需自行验证 feature 名称与 ABI |
| WSL2 | 无专用 API；`std::process::Command` 调 `wsl.exe` | 简单；难点在挂载/网络/路径语义 |
| Windows Sandbox | 无执行 API；spawn `WindowsSandbox.exe file.wsb` | 只能映射目录/LogonCommand；无 stdout |
| WDAC | 无 Rust 策略 API；`CiTool.exe`/PowerShell | 不适合运行时 per-command |

结论：
- **受限令牌 + ACL + Job Object + 私有 Desktop + WFP 全部有稳定的 windows-rs/windows-sys 投影**，Codex 已给出可工作的参考实现。
- AppContainer 的 userenv API 也有投影，但需要自行处理 Low IL/工作区 ACL/工具链兼容；Codex 没有现成样例。
- 所有这些都是 `unsafe` Win32 调用；WitCode 应把 unsafe 封装在 `sandbox-windows` crate 内，外部只暴露安全接口，并对 handle 生命周期、错误码、权限提升做审计。

---

## B.5 WitCode 推荐 Windows 后端策略

### B.5.1 分阶段

| 阶段 | 后端 | 模式 | 说明 |
|---|---|---|---|
| M2（MVP） | `windows-restricted-token` | read-only、workspace-write | 无管理员；写隔离完整；读/网络不隔离，如实声明 |
| M2（MVP） | `danger-full-access` | danger-full-access | 直接 spawn + Job Object + 超时 + 审计 |
| M2+ 可选 | `windows-elevated` | read-only、workspace-write + network deny/allow | 一次性 UAC setup；专用本地用户 + ACL + Firewall/WFP；企业/安全敏感场景 |
| M3+ 可选 | `wsl2` | read-only、workspace-write | 需要 WSL2；distro 内 bwrap/Landlock；适合 Linux 工具链 |
| M3+ 可选 | `windows-appcontainer` | read-only（+ 网络开关） | 用于不可信插件/一次性代码；不做就地 workspace-write |
| M5+ 可选 | `windows-sandbox` | danger-full-access 的一次性隔离 | 重型；不适合交互循环 |
| 观察 | `mxc` | 待评估 | Windows 11、experimental；不进 MVP |

### B.5.2 选择与降级规则

```
1. 解析 SandboxPolicy（mode/network/deny_read/deny_write）。
2. 按用户配置的后端优先级 + 平台可用性，找第一个声明支持该 mode 的后端。
3. 若后端声明 enforcement=partial：
   - 若 policy.degradation_policy = 'deny'（默认）→ SandboxUnavailableError
   - 若 'ask-user' → 明确列出丢失的保证，用户确认后运行，写 sandbox/degraded 事件
4. 若没有任何后端支持 → SandboxUnavailableError；绝不裸跑。
5. danger-full-access → 直接 spawn，但仍挂 Job Object/超时/审计，标 enforcement='none'。
```

`SandboxPolicy` 必须显式携带 `network`：
- `deny`：后端必须能真正阻断网络；受限令牌后端不支持 → fail-closed 或 elevated/WSL2。
- `allow`：后端不限制网络；仍需记录。
- `inherit`：继承宿主网络；仅 danger/受信场景。

**禁止**：
- 用 `HTTP_PROXY=http://127.0.0.1:9` 冒充网络隔离；
- 在 UI 上把 `windows-restricted-token` 标成“只读/安全沙箱”而不说明读/网络不隔离；
- 静默把 `read-only` 降级成 `workspace-write`；
- 静默忽略 `deny_read_paths`。

### B.5.3 运行期实现要点

1. **每个命令一个 token + 一个 Job Object**：不要复用 token 跨 session；Job 关闭即杀树。
2. **每工作区一个 capability SID**：持久化注册表（路径 → SID），工作区删除/移动时清理 ACE。
3. **ACL 变更最小化**：只对写根加 allow ACE；对保护路径加 deny-write；避免对用户主目录大范围改 ACL。
4. **路径规范化**：`GetFinalPathNameByHandleW` + `FILE_FLAG_OPEN_REPARSE_POINT`；拒绝 junction/symlink 逃逸；拒绝 UNC/设备路径/ADS；大小写不敏感比较。
5. **保护路径先 materialize**：`.git`、`.witcode`、`.agents`、`codex_home` 等先建再 deny-write。
6. **私有 Desktop**：受限进程用独立 desktop；避免 `SendMessage` 攻击；无交互会话时 fallback 并记录。
7. **ConPTY**：终端走 ConPTY；Job Object 绑定整个进程树；取消/超时先 `TerminateJobObject`。
8. **审计**：记录 backend、mode、enforcement、degraded_reasons、policy hash、workspace root、命令摘要；不记录正文/凭证。
9. **Setup 生命周期**：elevated 后端要有 install/refresh/uninstall、版本号、签名 helper、DPAPI 凭证、失败回滚；不能静默 UAC。
10. **测试**：read-only 写 CWD/TEMP/追加/删除/重命名；workspace-write 写内/写外；deny-read；网络 deny；junction/symlink；kill tree；ACL 清理。

---

# C. 对 v2 的修订建议

## C.1 §3.1 客户端

### C.1.1 建议替换的段落

原文：

> Rust 核心承担：**执行流水线**（§3.2）、本地文件系统、终端/进程管理、沙箱执行、MCP 客户端、权限授予（Tauri Capabilities 窗口级命令权限）。

建议改为：

> Rust 核心承担：**执行流水线**（§3.2）、本地文件系统、终端/进程管理、沙箱执行、MCP 客户端，以及**两层权限授予**：
>
> 1. **Tauri ACL 层（粗粒度）**：Capability/Permission/Scope 只按 window/WebView label 做命令门禁，用于区分“内置 UI / 第三方 UI / 远程 UI”等少量信任档位。所有 app 自定义 command 必须在 `build.rs` 的 `AppManifest::commands` 中登记，否则 Tauri 默认对所有窗口/WebView 开放；第三方 Tauri 插件 command 默认关闭。
> 2. **Core Capability Gateway 层（细粒度）**：第三方 UI 插件只能调用单一 `plugin_call`/`plugin_subscribe` 网关命令；网关按 `plugin_id × capability × session × workspace` 查表、校验 schema、检查清单 grants、走审批、再分派到 Core 服务方法。`plugin_id` 由 Core 从 WebView label 绑定，不信任前端传值。默认拒绝，审计 jsonl。
>
> Tauri ACL **不是**插件权限系统：permission/command 在构建期固化，`add_capability` 只能追加且不能撤销，不能为运行时安装的插件创造新 command 权限。插件级/会话级能力必须落在 Gateway。

### C.1.2 建议新增的段落

> **前端插件隔离**：可信内置 UI 共享 `main` WebView；第三方/未签名 UI 插件各自独立 WebView（label `plugin-<id>`，`WebviewBuilder` + `Window::add_child`，需 `unstable` feature），Capability 只按 `webviews` 精确匹配，不写 `windows`（避免命中整个窗口的所有 WebView）。每个插件 WebView 必须设置：
> - `on_navigation` 白名单（只允许本插件 origin + IPC）；
> - 严格 CSP（`default-src 'self'`，禁止远程脚本/`eval`）；
> - `assetProtocol` scope 仅限插件目录；
> - 默认禁止 `withGlobalTauri`；
> - 可选 isolation pattern（isolation app 零依赖、无 ES module，因 Windows sandboxed iframe 限制）。
>
> **IPC 约定**：命令只传意图与数据，不传原始路径/argv；路径由 Core 生成/规范化。流式输出用 `tauri::ipc::Channel<T>`（有序），投影增量用 `emit_to(label, ...)` 定向；事件系统没有 capability 细粒度控制，不得用于权限决策。前端与 Web 端都只持有投影（snapshot/delta + gen/rev），会话权威状态只在 Core。

### C.1.3 建议新增的验收项

- CI 检查：每个 `#[tauri::command]` 都出现在 `AppManifest::commands` 清单中；未登记则构建失败。
- 安全测试：无 capability 的 WebView 调用任意 command 必须失败；第三方插件 WebView 调用 `read_file`/`exec` 等原语必须失败；只能走 `plugin_call`。
- 多 capability 重叠测试：确认 union 与 deny 语义符合预期；确认 deny 是 origin 全局而非窗口局部。
- 插件 UI 导航测试：`on_navigation` 拦截非白名单 URL；CSP 拦截远程脚本。
- isolation hook 测试：非法 payload 被拒绝；合法 payload 正常通过。

## C.2 §7 沙箱契约

### C.2.1 建议替换的段落

原文：

> provider 可换：本地（Linux bwrap/Landlock、macOS Seatbelt、Windows 受限令牌）、SSH、容器。`【调研回填：各平台实现要点】`

建议改为：

> provider 可换：本地（Linux bwrap/Landlock、macOS Seatbelt、Windows 受限令牌/专用用户/AppContainer）、WSL2、SSH、容器、Windows Sandbox。每个 provider 必须声明能力矩阵，不得只声明“支持沙箱”：
>
> ```ts
> type SandboxMode = 'read-only' | 'workspace-write' | 'danger-full-access'
> type Enforcement = 'full' | 'partial' | 'none'
>
> interface SandboxProviderCapabilities {
>   backend: 'windows-restricted-token' | 'windows-elevated' | 'windows-appcontainer'
>          | 'wsl2' | 'windows-sandbox' | 'linux-bwrap' | 'macos-seatbelt'
>          | 'container' | 'ssh' | 'none'
>   modes: SandboxMode[]
>   read_isolation: 'none' | 'workspace' | 'full'
>   write_isolation: 'none' | 'workspace' | 'full'
>   network_isolation: 'none' | 'proxy-only' | 'full'
>   requires_admin_setup: boolean
>   enforcement: Enforcement
> }
> ```
>
> `confine(argv, policy, signal)` 返回：
>
> ```ts
> interface ConfinedArgv {
>   argv: string[]
>   enforcement: Enforcement
>   degraded_reasons: string[]      // 如 'network-isolation-unsupported'
>   denial_signatures: string[]
>   runner_failure_rules: string[]
> }
> ```
>
> **选择与降级**：按用户配置的后端优先级选第一个声明支持该 mode 的 provider；若 `enforcement=partial`，默认 fail-closed；只有 `degradation_policy='ask-user'` 且用户明确确认后才运行，并写 `sandbox/degraded`（含丢失的保证）。没有 provider → `SandboxUnavailableError`。`danger-full-access` 直接 spawn，但仍挂 Job Object/超时/审计，标 `enforcement='none'`。

### C.2.2 建议新增的 Windows 实现矩阵

| policy | `windows-restricted-token` | `windows-elevated` | `windows-appcontainer` | `wsl2` | `windows-sandbox` |
|---|---|---|---|---|---|
| `read-only` | full（全局禁写；读不受限） | full（含 deny-read） | full（Low IL 禁写；读 ACE） | full（ro bind） | full（mapped ro） |
| `workspace-write` | full（仅写根） | full | **不支持**（Low IL 不能写 Medium IL） | full（rw bind） | full（mapped rw） |
| `network: deny` | **none**（env-only，不可接受） | full（offline 身份 Firewall + WFP） | full（capability 关闭；loopback 阻断） | full（netns/none） | full（Networking Disable） |
| `network: allow` | inherit | full（online） | full（internetClient） | full（NAT/mirrored） | full（Enable） |
| `deny_read_paths` | **不支持** | full（deny ACE） | 部分（仅未授予读 ACE 的路径） | full（distro 内） | full（VM） |
| 管理员 | 否 | 一次性 setup | 否（loopback 豁免除外） | 安装时 | 启用时 |
| 适用 | MVP 默认 | 企业/安全敏感 | 不可信只读代码 | Linux 工具链 | danger/一次性 |

### C.2.3 建议新增的安全不变量

1. **读隔离与写隔离分开声明**：`read_isolation`/`write_isolation`/`network_isolation` 不能用一个 `sandboxed: true` 概括。
2. **网络策略显式化**：`network: 'deny'` 必须由后端真正阻断；代理环境变量不算。
3. **路径防护**：所有 provider 必须做 canonicalize + reparse point/junction/symlink/UNC/ADS 防护；不能只做字符串前缀。
4. **ACL 是持久副作用**：记录每个 workspace root 的 capability SID；session 结束/工作区删除时清理；提供 `sandbox/cleanup` 事件与失败告警。
5. **提权 setup 显式化**：一次性 UAC；signed helper；版本化；可卸载；不得后台静默提权；凭证用 DPAPI。
6. **fail-closed**：不支持的策略 → `SandboxUnavailableError`；禁止静默裸跑。
7. **审计**：每次执行记录 backend、policy hash、enforcement、degraded_reasons、workspace root、命令摘要；不记录正文/凭证。

### C.2.4 对 §15 开放问题 3 的回答

> 原问题：Windows 沙箱后端在 MVP 的降级策略（受限令牌 vs 仅 workspace-write 提示）。

建议结论：
- MVP 采用 `windows-restricted-token`：**支持 read-only（全局禁写）与 workspace-write（仅写根）**；读隔离与网络隔离声明为 `none`，不假装支持。
- 若会话策略要求 `network: deny` 或 `deny_read_paths`，且未配置 `windows-elevated`/`wsl2`，则 **fail-closed**（`SandboxUnavailableError`），由 UI 提示用户启用 elevated/WSL2 或显式接受降级。
- `windows-elevated` 作为 M2+ 可选增强，不阻塞 MVP；企业环境可通过配置启用。
- 不把 AppContainer 用于 workspace-write；不把 Windows Sandbox 用于交互循环；MXC 观察。

---

# D. 风险清单

| # | 风险 | 影响 | 可能性 | 缓解 |
|---|---|---|---|---|
| R1 | Tauri app command 未登记 `AppManifest::commands`，所有 WebView 可调所有命令 | 窗口级隔离失效；插件可触达 fs/shell 原语 | 高 | CI 强制登记；启动时自检；第三方 WebView 只允许 `plugin_call` |
| R2 | 把 Tauri Capability 当插件权限系统 | 动态插件无法真正限权；用户误以为已隔离 | 高 | 明确两层模型；插件权限走 Rust Gateway；文档/UI 标注 |
| R3 | Capability deny 是 origin 全局，按窗口 deny 会误伤 | 其他窗口命令被拒；调试困难 | 中 | 不用 deny 做窗口差异化；每 WebView 只匹配自己的 allow capability；测试覆盖 |
| R4 | 多 capability 重叠 union，导致权限比预期大 | 插件获得未预期命令 | 中 | 每个 WebView 只挂一个 capability；启动时审计匹配结果 |
| R5 | Scope 只在 command 内校验，路径绕过 | 读写越界；沙箱形同虚设 | 高 | canonicalize + reparse point 防护；统一路径服务；安全测试（`..`/junction/UNC/ADS/短名） |
| R6 | `windows-restricted-token` 被宣传成“只读安全沙箱”，但读/网络不隔离 | 用户数据泄露；供应链攻击 | 高 | 能力矩阵如实展示；UI 标注 `read_isolation:none`/`network_isolation:none`；网络 deny fail-closed |
| R7 | 受限令牌 read-only 仍可写：配置错误留下 allow ACE，或目标 ACL 对 Logon/Everyone 授予写（world-writable） | 只读失效 | 中 | read-only 不生成 capability 写 ACE；smoketest 覆盖 CWD/TEMP/追加/删除/重命名；审计 world-writable 路径；高保证场景用 elevated/AppContainer |
| R8 | AppContainer 就地 workspace-write 失败（Low IL vs Medium IL） | 读写异常；工具链不可用 | 高 | 不提供该组合；只读/影子工作区；文档说明 |
| R9 | AppContainer 开发工具兼容性差（git/npm/cargo/凭证/COM） | Agent 无法完成“读→改→测” | 高 | 仅用于不可信插件/一次性代码；为工具链配置读 ACE；提供诊断 |
| R10 | Elevated setup 创建本地用户/改 ACL/WFP，触发 EDR/AV/合规 | 部署失败；企业拒装 | 中 | 可选后端；signed helper；安装说明；提供 uninstall；不静默提权 |
| R11 | WFP 持久过滤器清理失败 | 网络被误阻断；残留策略 | 中 | 版本化 provider/sublayer；setup 事务；uninstall；启动时 reconcile |
| R12 | ACL ACE 累积/残留；工作区移动后失效 | 权限泄漏或功能异常 | 中 | capability SID 注册表；session 清理；工作区移动检测；定期 audit |
| R13 | 路径重解析点/junction/symlink 逃逸 | 沙箱越界读写 | 高 | `FILE_FLAG_OPEN_REPARSE_POINT` + final path；拒绝 reparse；Codex `no_reparse_dir.rs` 参考 |
| R14 | Job Object 被当成安全边界 | 误以为能限制文件/网络 | 中 | 文档明确“仅生命周期/资源”；安全边界靠 token/ACL/WFP |
| R15 | Windows Sandbox 单实例/无 stdout/启动慢 | 无法用于交互循环；结果回传困难 | 高 | 只用于 danger/一次性；mapped folder 落盘；UI 说明延迟 |
| R16 | WSL2 未安装/虚拟化关闭；`/mnt/c` 性能差；interop 逃逸 | 后端不可用或越界 | 中 | 启动探测；禁用 automount/interop；workspace 放 distro 内；文档说明 |
| R17 | WDAC 被误当沙箱 | 已允许进程仍可读用户文件/联网 | 中 | 明确不作为 backend；仅作代码完整性补充 |
| R18 | Tauri 无插件签名；第三方插件供应链不可信 | 恶意插件进入 | 高 | 自建 minisign 签名 + 索引签名 + 安装审批；M6 进程外/WASM |
| R19 | Updater 私钥丢失/泄露 | 无法更新或恶意更新 | 中 | 离线保管/HSM；备份；轮换预案；CI 权限最小化 |
| R20 | CSP 未配置/远程脚本/`withGlobalTauri` | XSS 直接调 command | 高 | 生产 CSP；禁止远程脚本；第三方 WebView 不开 `withGlobalTauri`；isolation |
| R21 | isolation pattern 在 Windows 的 ES module/iframe 限制 | hook 不生效/加载失败 | 中 | isolation app 零依赖、内联脚本；构建期验证；不依赖 ES module |
| R22 | 多 WebView `unstable` + Windows 同步创建死锁 | UI 卡死 | 中 | async command/独立线程创建；启动时预创建；错误处理 |
| R23 | 事件系统无 capability 控制，插件监听全局事件 | 会话数据泄露 | 中 | 用 `emit_to`/`emit_filter` 定向；敏感数据只走 Channel；审计 |
| R24 | 插件 `plugin_id` 信任前端传值 | 插件冒充/越权 | 高 | Core 从 WebView label 绑定；网关不接受前端 `plugin_id`；签名/清单校验 |
| R25 | MXC experimental/telemetry/Windows 11 only | 不稳定/合规问题 | 中 | 不进 MVP；采用前评估 telemetry 关闭与支持矩阵 |

---

# E. 参考来源

## Tauri 2

- Capabilities: https://v2.tauri.app/security/capabilities/
- Permissions: https://v2.tauri.app/security/permissions/
- Command Scopes: https://v2.tauri.app/security/scope/
- Runtime Authority: https://v2.tauri.app/security/runtime-authority/
- Capability reference: https://v2.tauri.app/reference/acl/capability/
- Capabilities for different windows/platforms: https://v2.tauri.app/learn/security/capabilities-for-windows-and-platforms/
- IPC overview: https://v2.tauri.app/concept/inter-process-communication/
- Isolation pattern: https://v2.tauri.app/concept/inter-process-communication/isolation/
- CSP: https://v2.tauri.app/security/csp/
- Config reference: https://v2.tauri.app/reference/config/
- Plugin development: https://v2.tauri.app/develop/plugins/
- Calling frontend (events/channels): https://v2.tauri.app/develop/calling-frontend/
- Updater: https://v2.tauri.app/plugin/updater/
- RuntimeAuthority source: https://docs.rs/tauri/2.13.0/src/tauri/ipc/authority.rs.html
- `Manager::add_capability`: https://docs.rs/tauri/latest/tauri/trait.Manager.html
- `CapabilityBuilder`: https://docs.rs/tauri/latest/tauri/ipc/struct.CapabilityBuilder.html
- `Channel`: https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html
- `WebviewBuilder`: https://docs.rs/tauri/latest/tauri/webview/struct.WebviewBuilder.html
- Tauri features (`dynamic-acl`): https://docs.rs/crate/tauri/latest/features
- updater minisign dependency: https://docs.rs/crate/tauri-plugin-updater/latest/source/Cargo.toml

## Microsoft Windows

- AppContainer isolation: https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation
- Launch an AppContainer: https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer
- CreateAppContainerProfile: https://learn.microsoft.com/en-us/windows/win32/api/userenv/nf-userenv-createappcontainerprofile
- CreateRestrictedToken: https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-createrestrictedtoken
- Mandatory Integrity Control: https://learn.microsoft.com/en-us/windows/win32/secauthz/mandatory-integrity-control
- Job Objects: https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects
- App Control for Business: https://learn.microsoft.com/en-us/windows/security/application-security/application-control/app-control-for-business/appcontrol
- Windows Sandbox: https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/
- Windows Sandbox .wsb: https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-configure-using-wsb-file
- WSL about: https://learn.microsoft.com/en-us/windows/wsl/about
- WSL config: https://learn.microsoft.com/en-us/windows/wsl/wsl-config
- IPC / loopback: https://learn.microsoft.com/en-us/windows/apps/develop/communication/interprocess-communication
- MXC: https://github.com/microsoft/mxc

## Codex（只读浅克隆）

- 仓库根：`C:/Data/work/agent/WitCode/tmp/codex-sandbox`
- 沙箱 crate：`C:/Data/work/agent/WitCode/tmp/codex-sandbox/codex-rs/windows-sandbox-rs/`
- 关键实现：
  - `src/token.rs`：`CreateRestrictedToken` / capability SID / WRITE_RESTRICTED
  - `src/acl.rs`：allow/deny ACE、`SetEntriesInAclW`
  - `src/spawn_prep.rs`：legacy token 与 ACL 规则
  - `src/resolved_permissions.rs`：token mode / 权限解析
  - `src/allow.rs`：可写根/保护路径
  - `src/wfp.rs`：WFP 过滤器
  - `src/setup.rs`：elevated setup / 专用用户 / ACL / WFP / DPAPI
  - `src/desktop.rs`：私有 Desktop
  - `src/process.rs`：`CreateProcessAsUserW` + Job Object
  - `src/deny_read_acl.rs`：deny-read ACE
  - `src/no_reparse_dir.rs`、`src/path_normalization.rs`：重解析点/路径防护
- 后端选择：`codex-rs/sandboxing/src/windows.rs`、`codex-rs/sandboxing/src/windows_mxc.rs`
- 权限模型：`codex-rs/protocol/src/models.rs`、`codex-rs/protocol/src/permissions.rs`
- 依赖/features：`codex-rs/windows-sandbox-rs/Cargo.toml`

---

## 附：调研中未能从官方文档确认、需实现时验证的点

1. Tauri `devCsp` 是否存在及 dev 模式 CSP 的具体行为（官方 Config 页面未明确）。
2. `add_capability` 对“未知 permission identifier”的具体错误行为（源码显示解析进已有 ACL；建议实现时以小型 PoC 验证）。
3. AppContainer 的 userenv API 在 `windows`/`windows-sys` 中的精确 feature 名称与模块路径（Codex 未使用；建议用 `windows-sys` + 最小 PoC 验证 `CreateAppContainerProfile`/`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`）。
4. WSL2 内 bwrap/Landlock 在目标发行版/内核上的可用性（受 AppArmor/用户命名空间配置影响）。
5. MXC 的许可/telemetry/企业合规细节（README 仅说明默认发送 Required diagnostic data；需法务/安全评审）。

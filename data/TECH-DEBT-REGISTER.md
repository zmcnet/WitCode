# WitCode 技术债登记表（深度体检）

- 体检日期：2026-12-12
- 项目根：`C:\dev\WitCode\WitCode`
- 体检性质：初始体检为**只读登记**；后续“修复执行”轮已修改少量文件，见文末 `J. 本轮修复记录`。
- 关联文档：[接手剖析笔记](HANDOVER-DEEP-DIVE.md)、[状态](STATUS.md)、[规格真源](SPEC-v2.md)

## 严重度定义

| 等级 | 含义 |
|---|---|
| S | 阻塞接手/交付，必须先解决 |
| A | 高风险，会在真实使用、验收或发布中造成明显问题 |
| B | 中风险，影响维护效率、可复现性或局部体验 |
| C | 低风险，清理型债务 |

## 体检结论摘要

WitCode **不是传统意义上的烂尾屎山**：它有清晰的规格、决策记录、阶段验收、事件契约和大量测试。  
但它有典型的“成熟工程隐性债务”：

1. **事实源漂移**：文档说 P19 完成、git commit/tag 已做，但当前工作区无 git，P19 静态契约检查当前失败。
2. **交付链未闭环**：CI 只跑 `just check`，不打包、不上传产物；`ui/dist` 未进 Tauri resources，安装包内 Web 分享可能回退 legacy HTML。
3. **主链路接线不完整**：core/llm 里有很多成熟能力，但 Engine 当前没接 streaming、ProfileManager、routing/failover、复杂终止策略、L2/L3。
4. **工具链不可复现**：当前机器没有 git/cargo/rustc/just/bash；rust stable 浮动，双 Cargo 工程双 lockfile。
5. **历史 flake 有实证**：P19 曾因 `runtime_host` 状态仲裁断言失败，后续通过；`p7_shell` 有机器挂起后长超时记录。

---

## A. 文档与事实源债务

### TD-DOC-001 — `AGENTS.md` 工作目录硬编码过期路径（A）

- 证据：`AGENTS.md:3`、`AGENTS.md:92-109` 写 `C:\Data\work\agent\WitCode`；实际项目根是 `C:\dev\WitCode\WitCode`。
- 影响：新会话、新代理或自动化脚本可能进入错误目录；项目启动提示词本身失真。
- 建议：改为相对路径或从 README 推导，去掉机器上不具备可移植性的绝对路径。
- 是否阻塞接手：否，但会误导新代理。

### TD-DOC-002 — README / DEVELOPMENT-PLAN 与当前阶段严重漂移（A）

- 证据：
  - `README.md:11` 称 `DEVELOPMENT-PLAN.md` 描述“17 个阶段”；
  - `data/DEVELOPMENT-PLAN.md` 主体也停在 P17；
  - `data/STATUS.md:3` 当前阶段已是 P19；
  - README 仓库结构未列 `crates/engine`、H1/H2、P18/P19。
- 影响：接手者会低估系统范围，误以为 engine/Web UI/插件隔离等不在当前架构内。
- 建议：README 更新到 P19 现状；DEVELOPMENT-PLAN 保留历史计划但增加 P18/P19/H1/H2 指向 STATUS/decisions。
- 是否阻塞接手：否，但会降低接手效率。

### TD-DOC-003 — git 规则、OPEN-QUESTIONS 与实际状态互相矛盾（S）

- 证据：
  - `AGENTS.md:46` 写“开工第一件事：创建本地 git 仓库，不 push”；
  - `data/DEVELOPMENT-PLAN.md:136` 同样写“不 push”；
  - `data/OPEN-QUESTIONS.md:8` 记录 Gitea remote 已提供且可推送；
  - 当前 `C:\dev\WitCode\WitCode` **没有 `.git` 目录**。
- 影响：
  - 无法审计 P19 之后的任何改动；
  - 无法 diff / rollback / tag；
  - STATUS 中“每阶段 commit/tag”的声明在当前工作区无法核验。
- 建议：按用户最新指令明确 remote 策略；先 `git init -b main` 做基线提交，再决定是否配置 Gitea remote。
- 是否阻塞接手：**是**。

### TD-DOC-004 — 架构决策记录中的 Rust 版本描述自相矛盾（B）

- 证据：`data/decisions/0001-p1-baseline-stack.md:24` 仍写 `rust-version = 1.80`；`:35` 又补充根升到 1.88、src-tauri 1.92；`rust-toolchain.toml:2` 是 `channel = "stable"`，并非“固定版本”。
- 影响：误导 MSRV 判断；stable 升级时构建不可复现。
- 建议：统一写成“历史 1.80，当前根 workspace 1.88，Tauri 壳 1.92，工具链跟踪 stable 通道”；更好是固定具体 toolchain 版本。
- 是否阻塞接手：否。

### TD-DOC-005 — `ui/README.md` 仍称 P1 空壳（B）

- 证据：`ui/README.md:3` 仍写 “P1 工程基线前端空壳”；实际 `ui/src` 已有桌面工作台、7 tab 右面板、22 设置分页、web 只读客户端、313+ UI 测试。
- 影响：前端接手者会严重误判代码规模与结构。
- 建议：更新 UI README，说明双入口 `index.html` / `web.html`、Vitest、Vite 多页构建、mock/tauri 双 transport。
- 是否阻塞接手：否。

### TD-DOC-006 — P19 “完成”与打包态 Web 分享缺口并存（A）

- 证据：
  - `data/STATUS.md:212,219` 记录打包后 core 无 dist 会回退旧 HTML，需要 Tauri resource 配置或 `WITCODE_WEB_DIST`；
  - `src-tauri/tauri.conf.json` 的 bundle 段没有 `resources`；
  - `data/decisions/0021-p19-zcode-dsh-ui-parity.md` 标记 P19 通过但未把打包态列为阻塞。
- 影响：安装包里“分享管理”可能打开 legacy 回退页面，而不是 P19 验收过的 dsh 风格只读客户端。
- 建议：把 P19 状态拆成“开发态通过 / 打包态未验证”；发布前补 resources 或启动期设置 dist 路径。
- 是否阻塞交付：**是**。

---

## B. 工具链与工程配置债务

### TD-TOOL-001 — 当前机器缺少核心开发工具链（S）

- 证据：当前 PowerShell 中 `git`、`cargo`、`rustc`、`rustup`、`just`、`bash` 均不可用；常见安装路径未发现 Rust；只找到 Node.js 22.23.4（`.workbuddy` 目录）。
- 影响：无法本机复跑 `just check`、Rust 测试、Tauri 窗口、打包与完整 P19 验收。
- 建议：恢复 Rust ≥1.92、Node 22、Git、just、Git Bash/MSYS、MSVC BuildTools、WebView2，刷新 PATH 后再建立绿色基线。
- 是否阻塞接手：**是**。

### TD-TOOL-002 — Rust 版本声明不稳定且双 MSRV（A）

- 证据：
  - `rust-toolchain.toml:2` 为 `channel = "stable"`；
  - 根 `Cargo.toml:11` 为 `rust-version = 1.88`；
  - `src-tauri/Cargo.toml:6` 为 `rust-version = 1.92`；
  - 历史构建指纹显示曾使用 `rustc 1.100.1`，但来自另一用户环境。
- 影响：stable 升级可能导致不可复现构建；两套 MSRV 增加维护负担。
- 建议：固定已验证 toolchain 版本；CI 与本地使用同一版本；至少明确“根 workspace 最低 1.88，Tauri 壳最低 1.92”。
- 是否阻塞接手：否，但阻塞可复现发布。

### TD-TOOL-003 — 双 Cargo 工程 / 双 lockfile（A）

- 证据：
  - 根 `Cargo.toml` 包含 `crates/*` 并 `exclude = ["src-tauri"]`；
  - `src-tauri/Cargo.toml:30-31` 自声明独立 `[workspace]`；
  - 存在根 `Cargo.lock` 与 `src-tauri/Cargo.lock`；
  - `justfile:13,33,36` 分别跑 workspace 与 src-tauri 检查。
- 影响：只跑 `cargo test --workspace` 会漏掉 Tauri 壳；历史 P19 失败正是 src-tauri tests。
- 建议：文档/CI 强制两条命令都跑；可考虑合并 workspace，但 Tauri 独立构建需谨慎；至少在 CI 命令加 `--locked`。
- 是否阻塞接手：否。

### TD-TOOL-004 — `justfile` 强依赖 bash，`just accept` 指向旧阶段（B）

- 证据：`justfile:1` 为 `set shell := ["bash", "-uc"]`；`justfile:47` `accept` 指向 `data/acceptance/P1/accept.sh`。
- 影响：无 Git Bash 的 Windows 环境无法跑 just；默认验收仍停在 P1，与 STATUS 当前 P19 不一致。
- 建议：提供 PowerShell recipe 或明确前置 Git Bash；`accept` 默认读 STATUS 当前阶段或接受阶段参数。
- 是否阻塞接手：否。

### TD-TOOL-005 — npm lock 指向第三方镜像（C）

- 证据：根 `package-lock.json` 与 `ui/package-lock.json` 大量 `resolved: https://registry.npmmirror.com/...`。
- 影响：供应链与可复现性依赖镜像可用性；CI 在不同网络环境下可能失败。
- 建议：统一官方 registry 或可信公司镜像，校验 integrity。
- 是否阻塞接手：否。

---

## C. CI / 构建 / 交付债务

### TD-DELIVERY-001 — CI 只检查不构建、不上传产物（A）

- 证据：
  - `.github/workflows/ci.yml` 与 `.gitea/workflows/ci.yml` 终点都是 `just check`；
  - 无 `tauri build` / `just build`；
  - 无 `actions/upload-artifact`；
  - 无 sign / release / updater。
- 影响：CI 绿不证明可安装、可分发；P1–P19 “完成”无法转化为可交付版本。
- 建议：增加 `build` job，至少在 Windows 跑 `just build` 并上传 artifact；发布流程另行设计签名与 release 草稿。
- 是否阻塞交付：**是**。

### TD-DELIVERY-002 — Gitea Actions runner 状态未知（A）

- 证据：`.gitea/workflows/ci.yml:1-2` 注释说明需要 Gitea Actions runner；`data/OPEN-QUESTIONS.md:9` 未勾选确认。
- 影响：私有主仓库的 CI 可能从未实际运行。
- 建议：确认 runner，并把结论写回 OPEN-QUESTIONS / STATUS。
- 是否阻塞交付：对 Gitea 主流程是。

### TD-DELIVERY-003 — `bundle.targets = "all"` 但无安装包产物（A，本地 NSIS 已闭环）

- 证据：
  - `src-tauri/tauri.conf.json:34` `"targets": "all"`；
  - 仓库内无 `.msi/.exe/.dmg/.deb/AppImage`；
  - `bundle` 段无 updater/signing 配置。
- 影响：`all` 可能要求多平台工具链；仓库内仍无分发产物；无签名不利于组织分发。
- 建议：MVP 先显式 `nsis`/`msi`，跑通一次并留校验和；再逐步扩展平台。
- 是否阻塞交付：**部分**。Windows NSIS 本地已跑通，但产物未签名、MSI 与 CI 未实跑。
- 2026-12-13 实测更新：在 Git Bash 中设置 `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY=http://192.168.20.90:7890` 后运行 `npm run tauri build -- --bundles nsis` 退出码 0，生成 `src-tauri/target/release/bundle/nsis/WitCode_0.1.0_x64-setup.exe`，6,100,637 字节，SHA-256 `02CB9CD8CFF8935F8900D3AE4BD16CF1D456FB516F443A3F62F0C24E1451E2B4`。原 `timeout: global` 确认为 Tauri 下载 NSIS 3.13 zip 的境外网络超时，与业务代码无关。复现说明见 `deploy/build-nsis-windows.md`。首轮曾因运行中的 `witcode.exe` 占用文件导致 `LNK1104`，结束进程后通过。CI 尚未实跑。

### TD-DELIVERY-004 — Web dist 未纳入 Tauri resources（A）

- 证据：
  - `src-tauri/tauri.conf.json:6-11` 只有 `frontendDist: "../ui/dist"`；
  - `bundle` 段无 `resources`；
  - `STATUS.md:212,219` 明确记录打包后回退风险。
- 影响：安装包内 Web 分享可能加载不到 `ui/dist/web.html` 和 assets，回退 legacy 静态页面。
- 建议：把 `../ui/dist/web.html` 和 `../ui/dist/assets/**` 纳入 resources，或启动期设置 `WITCODE_WEB_DIST`；P19 验收增加“打包态分享页”检查。
- 是否阻塞交付：**是**。

### TD-DELIVERY-005 — `start-witcode.bat` 是开发脚本且硬编码 cargo 路径（B）

- 证据：`start-witcode.bat:10` 硬编码 `%USERPROFILE%\.cargo\bin`；`:53` 只运行 `npm run tauri dev`。
- 影响：不同 Rust 安装位置不可用；不产出安装包，不能作为发布入口。
- 建议：动态探测 cargo；另提供 release 启动/安装说明。
- 是否阻塞交付：否。

### TD-DELIVERY-006 — capabilities 一次授予 70+ 权限（C）

- 证据：`src-tauri/capabilities/default.json:6-77` 一次性授予大量 `allow-*`，包括 plugin install/update/trust、secrets set key、runtime launch、web share start 等；`window.json` 本身是最小权限。
- 影响：虽然 `p4_acl` 守三处一致，但发布态权限面大，不符合最小权限收敛。
- 建议：按窗口/模式拆分 capabilities；发布前审查高权限命令是否应默认开启。
- 是否阻塞交付：否，但建议发布前处理。

---

## D. 验收与质量信号债务

### TD-QA-001 — P19 UI contract check 当前失败（A）

- 证据：`data/acceptance/P19/check-ui-contracts.mjs:272-277` 要求 `ui/src/settings/settings.css` 含 `@media (max-width: 760px)`；当前该文件只有 `:1573` reduced-motion、`:1595` 1023px、`:1719` 640px；本机执行脚本输出：
  ```text
  [P19] UI contract check failed (1) in WitCode:
    - settings motion/theme: missing "@media (max-width: 760px)"
  ```
- 影响：P19 静态门禁当前不能通过；`STATUS.md:158-159` 的 `P19 ACCEPTANCE PASSED` 与当前源码不一致。
- 建议：补 760px 断点或同步修正契约与视觉清单；随后重跑 contract check 和完整 `P19/accept.ps1`。
- 是否阻塞接手：否，但阻塞“当前代码=P19 绿色”的声明。

### TD-QA-002 — P19 曾因 runtime_host 状态仲裁断言失败（A）

- 证据：`tmp/p19/main/accept.log:2098-2129`：
  ```text
  runtime_host::tests::launch_output_state_send_and_close_round_trip
  assertion left == right failed
    left: Some("process")
   right: Some("screen")
  [P19] FAIL: src-tauri tests (serial)
  P19 ACCEPTANCE FAILED (1)
  ```
  `tmp/p19/main2/accept.log:2110-2126` 同项后续通过并输出 `P19 ACCEPTANCE PASSED`。
- 影响：状态仲裁测试存在时序竞态；验收结果不稳定。
- 建议：改为确定性注入或等待 screen source；CI 记录重试次数；不要把偶发通过视为稳定。
- 是否阻塞接手：否，但阻塞稳定发布门禁。

### TD-QA-003 — `p7_shell timeout` 历史环境级 flake（B）

- 证据：`data/STATUS.md:215` 记录 `crates/tools/tests/p7_shell.rs::timeout_returns_without_killing_the_session` 在机器挂起后曾报 elapsed 6576s，隔离重跑 3.86s 通过。
- 影响：CI 在休眠/高负载机器上随机失败。
- 建议：测试与环境状态解耦、加明确超时上限，CI 标注 flake 历史。
- 是否阻塞接手：否。

### TD-QA-004 — 验收脚本依赖环境变量规避代理和 MSYS 路径问题（B）

- 证据：`data/acceptance/P19/accept.sh:20-28` 设置 `MSYS_NO_PATHCONV=1`、`MSYS2_ARG_CONV_EXCL='*'`、`NO_PROXY=127.0.0.1,localhost,::1`；`accept.ps1:23-24` 同样设置 NO_PROXY。
- 影响：回环测试依赖全局环境规避；CI 未显式设置时行为可能不同。
- 建议：CI 固化这些环境变量；测试内部显式 bypass，而不是依赖开发者机器配置。
- 是否阻塞接手：否。

### TD-QA-005 — P19 人工视觉清单全部未勾选（B）

- 证据：`data/acceptance/P19/visual-checklist.md:19-63` 所有 A1–F4 为 `[ ]`；失败记录表 `:76-78` 空白；但 `STATUS.md:145,168` 声称 H2 手工视觉通过、全仓 `just check` 退出 0。
- 影响：P19 人工验收没有留痕；“完成”结论主要来自自动化结构检查，不是像素/手感验收。
- 建议：按清单补截图与结果，或明确标记“未执行”，不要留给后来者猜。
- 是否阻塞交付：是，若要对外宣称 UI 对齐完成。

### TD-QA-006 — 日志路径多份且脚本打印路径与历史证据不一致（C）

- 证据：`accept.ps1:19,28-30` 与 `accept.sh` 打印 `tmp/p19/g/accept/accept.log`；历史失败/成功证据在 `tmp/p19/main/accept.log`、`tmp/p19/main2/accept.log`。
- 影响：排障时找不到历史证据；STATUS 引用路径不统一。
- 建议：统一日志目录，归档历史日志，STATUS 引用准确路径。
- 是否阻塞接手：否。

---

## E. 主链路与架构接线债务

> 本节是概览；代码级证据已在 F.3 的 `TD-CODE-007` 中核实并展开。

### TD-ARCH-001 — Engine 未使用真实流式调用（B）

- 证据：`crates/engine/src/engine.rs` 的 turn loop 调用 adapter `complete()`，未调用 `stream()`；`crates/llm` 有完整 SSE 实现。
- 影响：UI 的流式呈现来自事件投影，不是真实 token stream；用户感知和模型能力预期可能不一致。
- 建议：明确产品是否要求真实 streaming；若要求，作为独立接线阶段处理，不要只在 UI 层“假装流式”。
- 是否阻塞接手：否。

### TD-ARCH-002 — ProfileManager / routing / termination 条件树未接入 Engine（B）

- 证据：
  - Engine 接收静态 `system_prompt: String`；
  - usage record 中 `profile_id="default"`、`profile_version="1"` 硬编码；
  - `llm::routing/failover` 未进入 H1 turn loop；
  - `core::agent_loop::termination` 条件树未替代当前 `max_steps`/预算终止。
- 影响：SPEC/core 中成熟能力在主执行链上未生效；后续开发容易误判。
- 建议：在 README/STATUS 明确当前限制；若要启用，设计独立接线阶段并补集成测试。
- 是否阻塞接手：否。

### TD-ARCH-003 — Engine 审批 hooks 为空、外部写 gate 为 None（B）

- 证据：Engine `ApprovalService.evaluate(..., &[])`；`Engine::tool_context` 中 `external_write_gate = None`。
- 影响：hooks 能力不在主链生效；工作区外写入默认拒绝。这是安全默认，但产品语义需明确。
- 建议：作为安全设计记录，不要无意中放宽；若支持 hooks/外部写，需走审批和审计闭环。
- 是否阻塞接手：否。

### TD-ARCH-004 — SQLite 写失败只 warning（B）

- 证据：`SessionStore::append` 以事件文件为真源，SQLite 是索引；SQLite 写失败产生 warning 但不失败 append。
- 影响：长期忽略 warning 会让 session list 和索引滞后。
- 建议：把 warning 纳入监控或测试断言，定期 `rebuild_index`。
- 是否阻塞接手：否。

---

## F. Rust 静态债务扫描结果

### F.1 巨型模块与“老顽固”候选

扫描口径：生产 `.rs` 文件，`crates/**` 与 `src-tauri/src/**`；测试目录与 `#[cfg(test)]` 区块单独标注。行数最大的生产文件：

| 文件 | 行数 | 债务判断 |
|---|---:|---|
| `src-tauri/src/runtime_host.rs` | 3713 | **最明显老顽固**：PTY、状态仲裁、审批、存储、transcript、ring buffer、resume、detection、事件发射与测试混在一个文件 |
| `crates/core/src/session/log.rs` | 1903 | 事件持久化核心，职责重但契约复杂，属于可理解的高复杂文件 |
| `src-tauri/src/commands.rs` | 1846 | Tauri 命令集中地，薄包装多，但文件过大 |
| `src-tauri/src/state.rs` | 1813 | DesktopState + 大量运行态方法/测试混放 |
| `src-tauri/src/host.rs` | 1769 | 宿主编排、provider/engine/伙伴等集中 |
| `crates/llm/src/anthropic.rs` | 1843 | Anthropic adapter + SSE state machine，复杂度高 |
| `crates/core/src/budget/guard.rs` | 1675 | 预算多层聚合/预留/结算，契约密集 |
| `crates/core/src/approval/service.rs` | 1504 | 审批 waterfall、超时、审计，契约密集 |
| `crates/core/src/agent_loop/termination.rs` | 1515 | 完整终止条件树，但主链路未接 |
| `crates/engine/src/engine.rs` | 1384 | turn loop 主战场，含超大 `drive_turn` |
| `src-tauri/src/plugin_host/host_manager.rs` | 1320 | 插件 host 生命周期、调用、审计 |
| `crates/core/src/plugin_market/installer.rs` | 1297 | 插件安装、完整性、信任、激活 |
| `crates/core/src/partner/projection.rs` | 1241 | 伙伴上下文投影与预算渲染 |
| `crates/core/src/plugin/gateway/mod.rs` | 1064 | 能力网关闭表、schema、grant、审计、backend |

### TD-CODE-001 — `Engine::drive_turn` 是典型上帝函数（A）

- 证据：`crates/engine/src/engine.rs:280–745`，约 465 行（函数体约 459 行）。
- 单一函数承担：turn 启动/取消检查、事件读取、记忆注入、上下文投影与 L1、预算预估/降级/停止、`adapter.complete()`、usage 计量与账本、审批、工具执行、L0 offload、事件写入、多种终止分支。
- 影响：这是全项目最关键的主链路，任何改动都容易引入回归；测试只能靠集成场景兜底，局部推理成本高。
- 建议：按阶段拆成 `prepare_turn_context`、`model_step`、`usage_settlement`、`tool_batch`、`termination_decision` 等内部阶段，保持事件顺序不变并有 golden test 守护。
- 是否阻塞接手：否，但它是后续改主链路的最高风险点。

### TD-CODE-002 — `runtime_host.rs` 单文件承载过多职责（A）

- 证据：`src-tauri/src/runtime_host.rs` 共 3713 行；其中 `RuntimeHost::spawn` 约 191 行（`2052–2243`），集中处理审批、程序解析、环境变量、PTY、会话元数据与多阶段事件。
- 影响：外部运行时是当前最容易出现状态竞态的子系统，历史 P19 失败也在这里。
- 建议：至少拆为 `descriptor/detect`、`pty_session`、`state_arbiter`、`transcript_store`、`approval_gate`、`event_emitter`；保留公开面不变，先加 characterization tests。
- 是否阻塞接手：否，但应列为主链路之外的第一重构优先级。

### TD-CODE-003 — 其他长函数/高扇出函数（B）

代表性位置：

- `src-tauri/src/host.rs:984` `DesktopHost::consult_partners`，约 140 行。
- `src-tauri/src/plugin_host/host_manager.rs:702` `PluginHostManager::start`，约 152 行；`:906` `call`，约 88 行。
- `crates/core/src/plugin_market/installer.rs:279` `install_local`，约 133 行；`:300` `install_from_index`，约 113 行；`:845` `activate_into`，约 96 行。
- `crates/core/src/plugin_host/host.rs:257` `PluginHost::begin_start`，约 109 行。
- `crates/core/src/plugin/gateway/mod.rs:398` `CapabilityGateway::call`，约 154 行。
- `crates/core/src/checkpoint/mod.rs:446` `CheckpointManager::try_restore`，约 188 行。
- `crates/core/src/approval/service.rs:212` `ApprovalService::evaluate`，约 119 行。
- `crates/sandbox/src/windows/exec.rs:96` `execute_confined_with_provider`，约 129 行；`:225` 流式版本约 124 行；`:585` `spawn_appcontainer` 约 94 行。

影响：这些函数大多在安全/权限/进程边界上，职责多、分支多，出问题通常是高风险问题。  
建议：不为了“行数好看”机械拆分；按“可独立测试的决策点”拆，并补边界测试。

### F.2 危险调用与 unsafe

### TD-CODE-004 — 生产代码危险调用极少，但有几处顶层 panic（B）

- 证据：排除测试与 `#[cfg(test)]` 后，`crates/**` 生产代码未发现 `.unwrap()`/`.expect()`/`panic!`/`todo!`/`unimplemented!` 命中；`src-tauri/src/**` 生产代码仅 1 处直接 `expect`。
- 值得关注：
  - `src-tauri/src/lib.rs:754`：Tauri 应用启动失败时 panic，顶层 fail-fast，无用户友好降级。
  - `crates/core/src/web/share.rs:510`：OS RNG 失败直接 panic；安全 token 不可预测性优先，但会终止调用线程。
  - `crates/core/src/web/share.rs:521`：`ShareContent` 序列化失败 panic。
  - `crates/core/src/plugin/manifest.rs:28`：编译期 `CARGO_PKG_VERSION` 格式不满足即启动 panic。
  - `crates/core/src/plugin/registry.rs:60`：`Effect::into_rollback` 被重复消费时 panic。
  - `src-tauri/src/runtime_host.rs:1011`：静态正则编译失败 panic。
  - `crates/core/src/agent_runtime/session.rs:300`：`expect("entry was checked above")` 依赖上游不变量。
- 影响：整体质量好于预期，但这些 panic 都在启动/安全/插件/运行时边界，失败时用户只能看到崩溃或线程退出。
- 建议：保留 fail-fast 的安全语义（如 RNG/token），但补明确错误提示、日志与恢复路径；内部不变量用类型或状态编码减少 `expect`。
- 是否阻塞接手：否。

### TD-CODE-005 — Windows sandbox FFI 的 unsafe 集中且复杂（A）

- 证据：`unsafe` 全部集中在 `crates/sandbox/src/windows/`：
  - `handle.rs:38,44`：`unsafe impl Send` / `CloseHandle`，依赖 HANDLE 只关闭一次。
  - `sid.rs:81,106,111,175,181,187,189,200,204,206,238,251,253`：裸 SID 指针、Win32 字符串/token 信息转换、`LocalFree` 配对。
  - `acl.rs:298,304,307`：DACL/ACE 指针强转与 `EqualSid`。
  - `exec.rs:383,560,618,624,703`：`File::from_raw_handle`、零初始化 `PROCESS_INFORMATION`、proc thread attribute list、`WaitForSingleObject`。
- 缓解：相关代码有 `// SAFETY` 说明；hook/answerer 的 panic 有 `catch_unwind(AssertUnwindSafe(...))` 保护（`approval/evaluate.rs:229`、`approval/service.rs:469`），测试中故意 panic 是在验证 fail-closed。
- 影响：这是全项目最需要“专家复核”的区域；一旦生命周期/长度/对齐假设错误，可能越权或崩溃。
- 建议：发布前做一次 Windows 安全专项 review；把 HANDLE/SID/ACL 封装成更强的 RAII 类型，减少裸指针暴露面；确保 P10 安全测试在目标 Windows 版本实跑。
- 是否阻塞交付：是，若对外宣称沙箱安全。

### F.3 生产 TODO 与主链路未接线

### TD-CODE-006 — Rust 生产代码没有 TODO/FIXME/HACK/XXX（正面结论）

- 证据：`crates/**` 与 `src-tauri/src/**` 生产 `.rs` 未发现 TODO/FIXME/HACK/XXX。
- 唯一命中：`crates/llm/tests/p6_mock.rs:2,455` 的 `TODO(A)`，是测试文件注释；代码看起来已匹配当前 Config 签名，但注释过期。
- 结论：这不是“散落 TODO 的屎山”，债务主要是结构与接线，不是未完成标记。

### TD-CODE-007 — Engine 未接线项均已核实为“已知技术债”，不是隐藏 stub（A）

- 证据：
  - `engine.rs:201` `run_turn` 只取 slot、调用 `drive_turn` 并做记忆抽取，没有 profile/hooks/termination/failover 调用。
  - `engine.rs:280–745` 是完整同步回合循环，`engine.rs:444` 调用 `adapter.complete(request)`，并非空壳；但确实不调用 `stream()`。
  - `engine.rs:634` 调用 `approval.evaluate(&request, &ApprovalContext::interactive(), &[])`，hooks 为空。
  - `engine.rs:827–828` 硬编码 `profile_id="default"`、`profile_version="1"`；`:848` 硬编码 `failover_from=None`；`:861` 设置 `external_write_gate=None`。
  - `engine.rs:444–450` adapter 出错即 `turn/aborted {reason:"model_error"}`，无 failover/切模型。
  - `engine.rs:64–77` 自定义 `TurnTermination`，未引用 `TerminationPolicy`；完整条件树在 `core/agent_loop/termination.rs:551 evaluate`，但生产未调用。
  - `engine/config.rs:20–48` `EngineConfig` 字段没有 profile/hooks/termination policy/failover chain/external write gate，宿主无法传入。
  - `src-tauri/src/host.rs:683–698` 构造 `EngineConfig` 时传 `ApprovalPolicy::default()`、`sandbox: None`、静态 `system_prompt`。
  - `src-tauri/src/state.rs:560–564` 是实际 `engine.run_turn` 启动点。
  - `crates/llm/src/failover.rs:175` `FailoverRouter`、`crates/llm/src/routing.rs:181` `route_decision` 仅存在于自身模块与测试，Engine/宿主未调用。
- 影响：SPEC/core/llm 中成熟能力在主执行链上未生效。后续开发者若只看 SPEC 或 core 模块，会误判产品行为。
- 建议：作为独立“主链路接线”阶段处理；在接线前，README/STATUS 必须明确当前限制。
- 是否阻塞接手：否，但阻塞“SPEC 全量生效”的宣称。

---

## G. 前端静态债务扫描结果

### G.1 巨型组件与模块

扫描口径：`ui/src/**` 的 `.ts/.tsx/.css`，包含空行。前端代码没有发现 `any`、`@ts-ignore`、`dangerouslySetInnerHTML` 或生产代码非空断言；问题集中在“巨型面板 + mock/真实双轨漂移”。

| 文件 | 行数 | 债务判断 |
|---|---:|---|
| `ui/src/settings/settings.css` | 1765 | 最大 CSS，且当前缺 760px 断点导致 P19 契约失败 |
| `ui/src/web/web.css` | 1623 | 只读 Web 端样式体量大，响应式分支多 |
| `ui/src/chat/chat.css` | 1360 | 对话时间线、工具卡、动效、响应式集中 |
| `ui/src/styles.css` | 1351 | 全局 token/shell/响应式集中 |
| `ui/src/settings/SettingsPanel.tsx` | 1289 | **典型上帝组件**：TABS 元数据、5 个 API、20 个 state、5 个 effect、provider CRUD、secrets、12 个设置页渲染分支都在一个文件 |
| `ui/src/panels/panels.css` | 1096 | 右面板样式集中 |
| `ui/src/runtime/RuntimePanel.tsx` | 1093 | 描述符、会话、启动表单、状态轮询、输出、pin/resume/close、转写渲染集中 |
| `ui/src/memory/MemoryPanel.tsx` | 1080 | 列表、分组、候选、新增/编辑/遗忘、召回、incognito 集中 |
| `ui/src/runtime/types.ts` | 1054 | runtime 全链路类型归一化与推断 |
| `ui/src/plugins/types.ts` | 775 | 插件/installed/grant/host/slot 全链路类型归一化 |
| `ui/src/plugins/api.ts` | 716 | Tauri 实现与完整 mock 实现同文件 |
| `ui/src/plugins/PluginPanel.tsx` | 739 | 安装、信任、授权、启停、更新、slot 渲染集中 |
| `ui/src/lib/sessionManager.ts` | 534 | 会话状态机、open/subscribe/intent、resync、usage、列表、持久化、React hook |
| `ui/src/lib/projection.ts` | 447 | snapshot/delta/resync 客户端，契约核心，复杂度可理解 |
| `ui/src/lib/mockTransport.ts` | 365 | mock 会话、消息、usage、timer、intent 分支 |

### TD-FE-001 — `SettingsPanel.tsx` 是前端上帝组件（A）

- 证据：
  - `ui/src/settings/SettingsPanel.tsx:276-487`：`TABS` 元数据；
  - `:549-555`：5 个 API 初始化；
  - `:556-576`：约 20 个 state；
  - `:588-645`：5 个 effect；
  - `:685-761`：provider / pricing CRUD；
  - `:764-832`：`persist` 校验、保存、错误展示；
  - `:876-966`：secrets 操作；
  - `:1150-1283`：12 个设置页渲染分支。
- 影响：设置是用户配置 provider、密钥、记忆、插件、分享的核心入口；任何改动都容易跨页污染状态，测试主要靠组件级 mock。
- 建议：先把 section 拆成独立组件，state 下沉到 section 或 `useSettingsPanel` hook；抽出 `persist` 为可单测的纯校验/提交层；保留现有 UI 契约 anchor。
- 是否阻塞接手：否，但它是前端第二大改动风险点。

### TD-FE-002 — `RuntimePanel` / `MemoryPanel` / `PluginPanel` 都是巨型业务面板（B）

- 证据：
  - `RuntimePanel.tsx:186` 入口，1093 行；
  - `MemoryPanel.tsx:96` 入口，1080 行；
  - `PluginPanel.tsx:39` 入口，739 行；
  - `IsolationPanel.tsx:97` 入口，534 行；
  - `PartnerPanel.tsx:54` 入口，498 行。
- 影响：这些面板覆盖 P14–P18 的核心用户能力，但真实交互文档仍标注部分未人工体验；大而全组件让 bug 定位困难。
- 建议：按“数据加载 / 列表 / 单项操作 / 表单 / 状态展示”拆分；不要先大重构，优先补真实交互端到端测试并边测边拆。
- 是否阻塞接手：否。

### TD-FE-003 — `plugins/api.ts` 与 `runtime/api.ts` 把真实和 mock 混在同一文件（B）

- 证据：
  - `ui/src/plugins/api.ts:96` Tauri 实现，`:487` mock 实现；
  - `ui/src/runtime/api.ts:119` Tauri 实现，`:260` mock 状态机；
  - `ui/src/memory/api.ts:39` Tauri 包装，`:237` memory mock；
  - `ui/src/partner/api.ts:151` mock consult；
  - `ui/src/settings/mcpApi.ts:88-123` mock MCP list/remove。
- 影响：mock 代码体量与真实代码同一个数量级，容易在修改真实 API 时忘记同步 mock，也可能误把 mock 行为当成产品语义。
- 建议：把 mock 拆到 `ui/src/lib/mocks/` 或在构建期隔离；给 mock/真实 api 跑同一组 contract tests，至少覆盖返回形状与拒绝语义。
- 是否阻塞接手：否。

### G.2 mock 与真实 Tauri API 的行为漂移

### TD-FE-004 — mock 模式会掩盖真实持久化、审批、密钥与网络问题（A）

- 证据：
  - `mockTransport.ts:281-364`：会话、消息、usage、timer 全在内存，刷新即消失；echo `:176-192` 不是真实模型输出；usage `:319-321,183-185` 是本地估算。
  - `settings/api.ts:80-127`：mock secrets 固定 initialized/unlocked，initialize/unlock/lock 是 no-op，`setApiKey` 只改 Set，`testProvider` 不联网直接成功。
  - `plugins/api.ts:490-704`：mock index/install/trust/grants/host 全是内存伪造；真实路径涉及文件完整性、信任、consent、沙箱可用性。
  - `runtime/api.ts:203-394`：mock descriptor 硬编码，launch 永远成功，output 自动造假日志，sendText 永远 rejected。
  - `partner/api.ts:151-219`：mock consult 所有 envelope 都是 ok，`majority/all` quorum 没真正算；历史只存在局部变量。
  - `memory/api.ts:237-380`：mock add/confirm/reject/forget/recall/incognito 都只改本地数组或 no-op。
  - `settings/share.ts:161-196`：mock start 只生成随机 URL/token，不启动 HTTP 服务；Web 端 `web/api.ts:52-83` 没有 mock fallback，直接 fetch 真实路由。
- 影响：纯 `vite dev` 下很多功能“看起来能用”，但真实 Tauri 路径才有持久化、审批、密钥、网络和安全门禁。用户验收必须走 `just dev` / 安装包，而不是 mock。
- 建议：在 UI 上明确显示“Mock 模式”标识；把“mock 与真实差异清单”写进 README；关键流程的验收脚本必须强制 Tauri 环境。
- 是否阻塞接手：否，但阻塞“mock 截图当产品验收”的做法。

### TD-FE-005 — 真实 Channel 订阅没有有效 detach（B）

- 证据：`ui/src/lib/tauri.ts:35-46` 的 `subscribe` 返回 detach 只是 `channel.onmessage = () => {}`；源码注释说明 Tauri 没有 unsubscribe command，宿主侧 channel 不从注册表移除，只随窗口销毁。mock detach (`mockTransport.ts:299-302`) 会真正删除 listener 并停止 demo timer。
- 影响：频繁切换会话时，宿主侧 Channel 注册表可能持续增长；前端只是不再处理消息，并非真正退订。
- 建议：新增 `projection_unsubscribe` 或在宿主侧按 session/channel id 显式移除；至少加计数与上限保护。
- 是否阻塞接手：否。

### TD-FE-006 — `hasTauriRuntime()` 检测失败会静默落入 mock（A）

- 证据：`ui/src/lib/tauri.ts:19-21` 只检查 `'__TAURI_INTERNALS__' in window`。
- 影响：若 packaged 窗口、WebView 注入时机或 Tauri 版本导致该对象缺失，应用会静默进入 mock，用户以为在用桌面应用，实际所有写入只在前端内存。
- 建议：生产构建禁用静默 mock fallback，或显示强提示并要求显式 query param/flag；启动自检失败应报错而不是降级到 mock。
- 是否阻塞交付：是，若对外发布桌面应用。

### TD-FE-007 — 后端已注册但 UI 未调用的 real capability（A）

- 证据：
  - `mcp_install` / `mcp_confirm`：2026-12-13 已补 UI 安装/确认入口（`McpServersSection.tsx` 表单、`mcpApi.ts` 的 install/confirm），本项关闭；真实 Tauri 链路仍待人工体验。
  - `secrets_status`、`memory_set_policy`、`plugin_grants_set`、`plugin_call`、`plugin_subscribe`：扫描结果显示 UI 无直接调用；其中部分由 settings_save 或 gateway 间接覆盖，但用户入口不完整。
  - `runtime/api.ts:44-63` 的 `invokeFirst` fallback 别名 `runtime_list_descriptors`、`runtime_pane_list`、`runtime_list_sessions`、`runtime_set_pinned`、`runtime_resume_session` 在 `generate_handler!` 中未注册；当前因 canonical 命令存在而不触发，fallback 永远不会生效。
- 影响：真实能力存在但用户无法操作；某些 fallback 是死代码，且错误识别依赖中英文字符串文本。
- 建议：补 memory incognito 初始状态读取；删除无效 fallback 别名，改为结构化命令能力探测。
- 是否阻塞交付：memory incognito 初始状态与其余入口按产品范围决定；MCP 安装/确认本项已关闭。

### G.3 代码异味检查结果（正面结论）

### TD-FE-008 — 前端生产代码未发现常见危险模式（正面结论）

- 证据：
  - 未发现 `TODO` / `FIXME` / `HACK` / `XXX`；唯一命中是测试夹具字符串 `ui/src/partner/PartnerPanel.test.tsx:123` 的 `TODO: confirm scope`。
  - 未发现 `: any`、`as any`、`<any>`、`any[]`；匹配到的是业务枚举 `'any'`（如 `partner/types.ts:28`）。
  - 未发现 `@ts-ignore`。
  - 未发现 `dangerouslySetInnerHTML`。
  - 非空断言 `!` 只在测试中出现：`ChatView.test.tsx:315`、`turns.test.ts:63`、`WebShell.test.tsx:92,104,108,120`。
- 结论：前端不是“typeless/any 满天飞”的屎山；类型化和静态质量显著好于典型快速堆砌项目。
- 建议：保持 ESLint/TS strict 门禁；新增 mock 与面板代码时继续禁止 `any` 和 DOM 注入。

### G.4 用户可见但未实现的入口

### TD-FE-009 — 设置页有 10 个明确的“尚未实现”入口（B）

- 证据：`ui/src/settings/PlaceholderSection.tsx:10` 标题为“该能力尚未实现”；`SettingsPanel.tsx:1210-1279` 渲染：
  - 浏览器控制、电脑控制、远程设备、子智能体、技能、命令、钩子、数据同步、Worktrees、归档管理。
- 影响：用户能看到入口但点进去是占位，容易误以为产品已支持这些能力。
- 建议：若近期不做，可在设置导航中折叠到“实验/规划中”分组，或明确 beta/coming soon 标识；若要交付，需按用户全局规则补齐前台/后台/设置/反馈闭环。
- 是否阻塞接手：否，但阻塞“全功能完整”的宣称。

---

## H. 修复优先级路线

> 这里是体检建议，不代表本轮已执行修复。本轮严格只登记，不改业务实现。

### 第一优先级：恢复基线与可信门禁（S）

1. 恢复工具链：Git、Rust ≥1.92、Node 22、just、Git Bash/MSYS、MSVC BuildTools、WebView2。
2. `git init -b main` + 基线提交；明确 Gitea remote 策略，统一 AGENTS/PLAN/OPEN-QUESTIONS 口径。
3. 跑 `just check`、`P19/accept.ps1`、`node data/acceptance/P19/check-ui-contracts.mjs`，把当前真实状态记录下来。

### 第二优先级：修当前确定失败和交付阻塞（A）

1. 修 P19 UI contract 失败：`ui/src/settings/settings.css` 增加 760px 断点或同步调整契约/视觉清单。
2. 修 `runtime_host` 历史 flaky：把状态仲裁改为确定性注入或等待 screen source。
3. 补 Tauri resource / `WITCODE_WEB_DIST`，让安装包内 Web 分享使用真实 `ui/dist/web.html`。
4. CI 增加 Windows build job 与 artifact upload；确认 Gitea runner。
5. 生产构建禁止静默 mock fallback，或至少显著提示 mock 模式。

### 第三优先级：主链路与能力接线澄清（A/B）

1. 明确产品是否要求真实 streaming、Engine Profile 生效、自动 failover、复杂 termination 条件树、L2/L3 上下文压缩和 hooks 注入。
2. 若要求：按“Engine 接线阶段”拆任务，补 EngineConfig 字段、宿主注入、集成测试与 SPEC 状态标注。
3. 若不要求：在 README/STATUS 明确当前限制，避免把 core 实现误当产品能力。

### 第四优先级：结构性重构（B/C，长期）

1. `Engine::drive_turn`：按阶段拆分，事件顺序 golden test 保护。
2. `runtime_host.rs`、`SettingsPanel.tsx`、Runtime/Memory/Plugin 面板：用 characterization tests 护航后渐进拆分。
3. Windows sandbox FFI：发布前专项安全 review，强化 RAII 封装。
4. mock/真实 API 分层，增加契约测试；删除无效 runtime alias fallback。
5. 清理文档漂移、过期注释、日志路径和占位入口呈现方式。

---

## I. 体检最终判断

这个项目**不是传统屎山**。它没有大量 `any`、TODO、`unwrap`、`panic!`、`dangerouslySetInnerHTML`，也没有无契约乱写；相反，它的核心契约、fail-closed 语义、测试和文档都远超一般项目。

它真正的问题是：

1. **巨型关键模块**：`runtime_host.rs`、`Engine::drive_turn`、`SettingsPanel.tsx` 是三个最明显的“老顽固”。
2. **mock 与真实行为分裂**：mock 让用户路径看起来完整，真实 Tauri 路径才有密钥、网络、审批、持久化和安全门禁。
3. **实现存在但主链路未接**：Profile、streaming、failover、termination、hooks、L2/L3 等属于已知接线债。
4. **交付链没闭环**：无 git 基线、工具链不可复现、CI 不打包、Web dist 未进 resources。
5. **当前状态有回退**：P19 contract check 当前失败，历史验收日志有 flake。

一句话：**代码质量整体不烂，但“完成状态”和“当前可交付状态”之间有明显落差；这次体检的价值就是把落差登记出来，并按优先级清掉。**

---

## J. 本轮修复记录（修复执行阶段）

本轮按体检优先级先处理“确定失败、低风险、静态可核验”的债务；未执行的代码不宣称通过。

### J.1 已完成的文件修改

| 债务项 | 修改文件 | 内容 | 验证状态 |
|---|---|---|---|
| TD-QA-001 / P19 UI 契约回退 | `ui/src/settings/settings.css` | 在 1023px 与 640px 断点之间新增真实的 `@media (max-width: 760px)` 规则：收紧 settings shell 侧栏宽度、按钮尺寸、搜索浮层宽度、内容区 padding。 | **已实测通过**：P19 contract `EXIT=0`，输出 `[P19] UI contract check passed` |
| TD-DOC-001 | `AGENTS.md` | 将启动提示词中的过期绝对路径 `C:\Data\work\agent\WitCode` 改为“本项目根目录（例如当前机器上的 `C:\dev\WitCode\WitCode`）”；目录树首行改为 `<项目根>/`。 | 静态修改完成 |
| TD-DOC-002 | `README.md` | 文档入口补 `HANDOVER-DEEP-DIVE.md`、`TECH-DEBT-REGISTER.md`；DEVELOPMENT-PLAN 说明改为 P1–P17 原始计划；仓库结构补 `crates/engine` 与 `web.html`；说明 `just accept` 当前指向 P19 的最新门禁。 | 静态修改完成 |
| TD-DOC-005 | `ui/README.md` | 从“P1 空壳”更新为当前桌面 + Web 双入口、状态真源、mock/真实传输说明和完整 npm 脚本。 | 静态修改完成 |
| TD-TOOL-004 | `justfile` | `accept` recipe 从 `data/acceptance/P1/accept.sh` 改为 `data/acceptance/P19/accept.sh`。 | 静态修改完成 |
| TD-DELIVERY-004 | `src-tauri/tauri.conf.json` | `bundle.resources` 增加映射：`../ui/dist/web.html` 与 `../ui/dist/assets` 复制到 `resources/ui/dist/`，匹配 `core::web::assets` 已有的资源发现路径。 | 静态配置完成；打包态未验证 |
| TD-DELIVERY-001 / TD-DELIVERY-002 | `.github/workflows/ci.yml`、`.gitea/workflows/ci.yml` | 两处 CI 在 `check` 后新增 `build` job，运行 `npm run tauri build` 并上传 Windows/Linux bundle artifacts。 | 静态配置完成；CI runner 未实跑 |
| TD-TOOL-002 | `package.json`、`ui/package.json` | 两个 npm 包新增 `engines.node >=20.19.0`，把 README 中的 Node 最低版本要求写入包元数据。 | 静态配置完成 |
| TD-DOC-004 / 过期注释 | `crates/core/src/lib.rs`、`crates/core/Cargo.toml` | 清理 “P1 placeholder / 不包含业务逻辑” 过期说明，改为描述当前 core 真实职责。 | 静态修改完成 |

### J.2 验证结果（已实际执行）

通过 preview/Node 启动的本地验证脚本 `tmp/verify/run.mjs` 已实际执行以下五项，结果均为 `EXIT=0`：

| 验证项 | 结果 | 关键输出 |
|---|---|---|
| `node data/acceptance/P19/check-ui-contracts.mjs` | 通过 | `[P19] UI contract check passed` |
| `npm --prefix ui run test -- --run` | 通过 | `Test Files 35 passed (35)`，`Tests 327 passed (327)` |
| `npm --prefix ui run typecheck` | 通过 | 无错误输出 |
| `npm --prefix ui run lint` | 通过 | 无错误输出 |
| `npm --prefix ui run build` | 通过 | `135 modules transformed`，生成 `dist/index.html`、`dist/web.html`、`dist/assets/*` |

验证环境说明：本机是 **pwsh7**，不是 PowerShell 5.1。当前故障不在脚本版本，而在主会话执行工具/hook 解析不到 `pwsh.exe`；因此本轮验证通过 Node/preview 启动器绕开 shell 执行链完成。

### J.3 当前未能完成的工作

- git 基线已完成：项目根已用 PortableGit 执行 `git init -b main`，首次提交 `f9074fc chore: apply hardening fixes from deep audit`；本轮 STATUS/登记表同步包含在后续 commit。
- 2026-12-13 更新：Rust/Tauri 工具链已可用，`npm run tauri build -- --bundles nsis` 经代理实测成功并产出安装包（详见 TD-DELIVERY-003 与 `deploy/build-nsis-windows.md`）；`just check`、`P19/accept.ps1` 本轮未执行。
- 打包态 Web 分享页仍未验证：Tauri resources 静态配置存在，但没有在安装包内实测 `web.html` 加载。
- CI runner 未实跑：GitHub Actions 与 Gitea Actions 均只完成了配置修改。

### J.4 下一步最小闭环

1. Rust/Tauri 工具链就绪后跑 `just check`、`P19/accept.ps1`、`npm run tauri build`。
2. 恢复 Rust/Tauri 工具链后跑 `just check`、`P19/accept.ps1`、`npm run tauri build`。
3. 若打包态分享页通过，关闭 TD-DELIVERY-004；若 CI runner 实跑通过，关闭 TD-DELIVERY-002；若 Rust 全量通过，更新 STATUS 与登记表。

# 0007 工具集与文件流水线契约（P7）

- 编号：0007
- 标题：工具观察契约、读写/编辑/补丁、glob/grep、PTY shell、文件变更流水线
- 日期：2026-12-07
- 状态：已接受（P7 实施依据）
- 决策者：主代理

## 背景

P7 要真实仓库“读→改→测”闭环。SPEC §3.2/§5.2 要求统一观察契约与文件变更流水线；P9 才接审批、P10 才接沙箱，所以 P7 只做最小写意图门与外部路径拒绝，不实现审批 UI/沙箱。

## 决定

### 1. 依赖

- `crates/tools`：serde/serde_json/thiserror、globset、walkdir、ignore、regex、similar、portable-pty、sha2。
- `crates/core`：sha2、similar、fs2（已有）、tempfile（dev）。
- 根 workspace 统一版本；不引入 async。

### 2. 工具观察契约

```rust
pub enum ToolStatus { Ok, Error, Truncated, Empty }

pub struct ToolResult {
  pub status: ToolStatus,
  pub code: Option<String>,
  pub summary: String,
  pub body: Option<String>,
  pub truncated: bool,
  pub artifact_refs: Vec<String>,
}

pub struct ToolSpec {
  pub name: String,
  pub description: String,
  pub input_schema: serde_json::Value,
  pub output_safety: OutputSafety,       // Exact | Compact | Passthrough
  pub risk_level: RiskLevel,
  pub side_effect_scope: SideEffectScope,
  pub read_only: bool,
  pub destructive: bool,
  pub always_ask: bool,
}

pub struct ToolContext {
  pub workspace_root: PathBuf,
  pub session_id: String,
  pub file_state: Arc<Mutex<FileState>>,
  pub pipeline: Arc<FilePipeline>,
  pub shell: Arc<ShellManager>,
  pub artifacts_dir: PathBuf,
}

pub trait Tool: Send + Sync {
  fn spec(&self) -> &ToolSpec;
  fn execute(&self, ctx: &mut ToolContext, args: serde_json::Value) -> ToolResult;
}
```

- 工具只产出 body/summary，不自拼角色消息；宿主按 Profile 模板渲染。
- `exact` 工具（read_file/shell）不得有损压缩；超限只做头尾 + 指针。

### 3. 文件版本与读前写

```rust
pub struct FileVersion { pub mtime_ms: i64, pub size: u64, pub sha256: String }
pub struct FileState { /* path -> FileVersion + read_seq */ }
```

- `read_file` 记录 `(path, version, seq)`；`write_file`/`edit`/`patch` 对已存在文件要求：本会话读过、当前版本 `==` 最近读取版本；否则 `ToolError::StaleRead { path, expected, actual }`，要求重读。
- 新建文件不要求读；覆盖已存在文件必须先读。
- 外部修改（mtime/size/hash 任一变化）即视为过期；不做“mtime 相同就放行”。

### 4. 文件流水线

```rust
pub struct FilePipeline { workspace_root: PathBuf }
pub struct FileSnapshot { pub text: String, pub version: FileVersion, pub bom: bool, pub eol: Eol }
pub struct WriteRequest { pub path: PathBuf, pub new_text: String, pub expected: Option<FileVersion>, pub create: bool, pub preserve_bom: bool, pub preserve_eol: bool }
pub struct WriteOutcome { pub diff: String, pub version: FileVersion, pub warnings: Vec<String> }
```

- 路径安全：canonicalize 后必须位于 workspace_root 内；越界 → `FsError::ExternalPath { path }`（P9 接审批，P7 默认拒绝）；symlink/junction 目标拒绝。
- 锁：`fs2` 对目标文件独占锁；读-改-写在同一锁内完成。
- 原子写：临时文件 + fsync + rename；保留原 BOM（UTF-8 BOM）与 CRLF/LF；新文件默认无 BOM、LF。
- diff：`similar::TextDiff` 生成 unified diff，写入 `WriteOutcome.diff` 供审批/UI。
- 写前记录 `WriteIntent { call_id, paths, new_bytes }`（结构体/日志），P9 审批读取；P7 不阻塞写。
- 写后诊断：`Diagnostics` trait，默认 no-op；P10/P12 可接格式化/语法检查；P7 返回空 warnings。
- 失败不得留下半写文件；rename 失败清理临时文件。

### 5. 文件工具

- `read_file { path, offset?, limit? }`：1-based 行；默认最多 2000 行；返回带行号文本（`N| ...`）；超限 `truncated=true` + `artifact_refs`（原文落会话 artifacts）。
- `write_file { path, content }`：新建或全量覆盖；遵守 §3/§4。
- `edit { path, old_string, new_string, replace_all? }`：分层匹配
  1. 精确匹配；
  2. 排版归一：智能引号/破折号/空白归一后匹配（返回 `corrected=true` 要求模型复核）；
  3. 行尾空白归一。
  - 未命中：返回 `EditFailure { closest_line, new_string_already_exists, hint }`，不做大范围重写。
  - 唯一性：除非 `replace_all`，old_string 必须唯一；不唯一报错。
- `patch { edits: [{path, old_string, new_string, replace_all?}] }`：先全量校验（存在/已读/版本/唯一），全部通过后按路径排序顺序写入；中途失败返回 `applied_paths` + 失败项，不静默部分成功。P8 的 V4A parser 复用本 applier。
- `glob { pattern, base?, max_results? }`：`ignore` walker（尊重 .gitignore + 默认排除 .git/target/node_modules/dist/tmp），globset 匹配，结果按路径排序，默认上限 1000。
- `grep { pattern, path?, glob?, context_lines?, max_results? }`：regex + ignore walker；输出 `path:line:text`，context 行用 `-` 前缀；默认上限 200；二进制文件跳过；结果排序确定。

### 6. PTY shell

```rust
pub struct ShellManager { /* sessions */ }
pub struct ShellSession { pub id: String, /* master, child, ring, artifact */ }
pub struct ShellChunk { pub session_id: String, pub text: String, pub truncated: bool, pub total_bytes: u64, pub artifact_ref: Option<String>, pub exit_code: Option<i32> }
```

- `portable-pty`（Windows ConPTY / Unix PTY）；默认 shell：Windows `pwsh`（回退 `cmd`），Unix `$SHELL`/bash。
- `shell_exec { command, session_id?, timeout_ms? }`：新会话或复用；写入命令 + 换行；读取直到超时/空闲；返回输出。
- `write_stdin { session_id, data }`；`shell_kill { session_id }`；`shell_recall { session_id, offset, len }`。
- 输出：内存环形缓冲 1MB；保留头 8KB + 尾 8KB + 总字节；完整输出写 `<session>/artifacts/shell-<session>-<n>.log`，`artifact_ref` 指向；recall 从 artifact 读任意区间。
- 环境：继承必要变量；不注入密钥；cwd=workspace_root；命令超时默认 120s，`timeout_ms` 可调。
- 退出码/信号：进程结束返回 exit_code；超时不杀会话（P10 沙箱再定），返回 `Timeout` 状态。
- P7 不做命令审批/沙箱；P9/P10 在工具流水线外层接入。

### 7. 注册与流水线集成

- `ToolRegistry` 注册内置工具；工具执行统一返回 `ToolResult`，不 panic。
- P7 最小写意图门：外部路径拒绝、读前写检查、文件锁；审批/沙箱留 P9/P10。
- 工具不直接 `std::process::Command` 写文件；写必须经 `FilePipeline`。

### 8. 测试与验收

- Golden edit：精确/归一/行尾空白三层、唯一性失败、closest line、new_string 已存在、replace_all。
- 读前写：未读拒绝、mtime 变化拒绝、重读后成功。
- BOM/CRLF 保留；外部路径拒绝；原子写失败不留半文件。
- glob/grep：gitignore、排序、上限、二进制跳过。
- shell：长输出截断 + recall、session 续接、write_stdin、超时。
- 真实仓库 demo：`test/demos/read-edit-test/` 在临时 git 仓库完成读→改→跑测试→修复→通过。
- 验收脚本 `data/acceptance/P7/accept.sh|ps1` → `P7 ACCEPTANCE PASSED`。

### 9. 文件归属

- A：`crates/tools/src/{lib,types,fs/*}.rs`、`crates/tools/Cargo.toml`、根 `Cargo.toml`（依赖）、`tmp/p7/fs/**`。
- B：`crates/tools/src/shell/*.rs`、`tmp/p7/shell/**`（A 在 lib.rs 声明 `pub mod shell;`）。
- C：`crates/core/src/fs_pipeline/**`、`crates/core/src/lib.rs` 一行、`crates/core/Cargo.toml`、`tmp/p7/pipeline/**`。
- D：`crates/tools/tests/p7_*.rs`、`test/fixtures/edits/**`、`test/demos/read-edit-test/**`、`data/acceptance/P7/**`。

## 后果

- 正面：真实读写/编辑/终端闭环；观察契约与文件流水线为 P9/P10 复用；编辑分层匹配降低模型失败率。
- 负面/代价：PTY 依赖增加；P7 无审批/沙箱，只做最小门；patch 不做跨文件事务回滚（P11 checkpoint 补）。
- 后续需要关注：P9 必须在写前读取 WriteIntent 并接审批；P10 沙箱必须在 shell spawn 外层；P8 V4A 复用 patch applier。

## 参考

- SPEC §3.2、§5.2、§7、§10.3
- DEVELOPMENT-PLAN P7

## P7 实施记录（2026-12-07）

- workspace MSRV 从 1.80 提升到 1.88（sha2 0.11 / digest / similar 要求）；src-tauri 仍为 1.92。
- `fs_pipeline`：已存在文件写入必须传 `expected`（最近读取版本），否则 `StaleRead`；`read()` 返回去 BOM、CRLF→LF 的文本，`version` 哈希原始字节；写入保留 BOM/EOL；`try_lock_exclusive` 竞争立即 `Locked`；symlink 与 Windows junction 一律拒绝（OneDrive 云占位也会被保守拒绝）。
- `WriteIntent` 未实现：`WriteRequest` 无 call_id，P9 审批接入时在 pipeline 外记录/读取；决策 §4 的写意图门留 P9。
- `edit` 三层匹配：exact → 排版归一（引号/破折号/空白）→ 行尾空白；未命中返回 closest_line/new_string_already_exists；`patch` 先全量校验再写，失败返回 applied_paths，无跨文件回滚（P11 checkpoint 补）。
- `shell`：portable-pty（Windows ConPTY），`try_lock`/全局测试锁串行化 shell 测试；1MB ring + 完整输出 artifact + `shell_recall`；超时返回 Timeout 但不杀会话。
- P7 测试中 PowerShell 输出未零填充导致断言失败，已改为 `'{0:D5}' -f $_` 生成稳定标记。
- 残余风险：TOCTOU/reparse 保守拒绝、Windows rename 竞争/杀毒 sharing violation 无重试、无目录 fsync、绝对路径大小写误报。

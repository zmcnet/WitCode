# 0011 崩溃恢复与 checkpoint 契约（P11）

- 编号：0011
- 标题：write-ahead claim、未闭合 step/tool 结算、resume token/epoch、shadow git checkpoint/restore/fork
- 日期：2026-12-07
- 状态：已接受（P11 实施依据）
- 决策者：主代理

## 背景

P2 的日志已具备崩溃恢复基础（事件文件真源、seq watermark），但“进程在 turn/工具中途崩溃后如何结算、如何续跑、如何回滚工具写入”尚未定义。P11 补齐 claim、孤儿结算、resume token、checkpoint/restore/fork；P11 不删除历史日志，restore 是追加事件 + 文件恢复。

## 决定

### 1. Turn claim（write-ahead）

```rust
pub struct TurnClaim {
  pub claim_id: String,
  pub session_id: String,
  pub turn_id: String,
  pub run_count: u64,
  pub started_at: String,
  pub state: ClaimState, // Open | Released
}
```

- turn 开始前写 `claims/claim-<turn_id>.json`（原子写）；正常结束删除/标记 Released；崩溃后文件仍为 Open。
- claim 与 `turn/started` 事件同时写入（先 claim 后事件，或同事务；以事件日志为准，claim 用于发现孤儿）。
- `RecoveryManager::recover(store) -> Vec<RecoveryReport>`：
  - 扫描 sessions 的 Open claim；
  - 追加 `session/resumed { from_seq, epoch }`（epoch+1）；
  - 未闭合 `step/started` → `step/interrupted { reason }`；
  - 有 `tool/intent`/`tool/call` 无 `tool/result` → 追加合成 `tool/result { status:"error", code:"interrupted", body:"tool result missing (interrupted)" }`，并记录 `unmatched_actions`；
  - 未闭合 turn → `turn/aborted { reason:"recovered" }`；
  - claim 标记 Released；
  - 幂等：第二次 recover 不重复追加。
- `RecoveryReport { session_id, epoch, resumed_from_seq, interrupted_steps, orphaned_calls, synthesized_results }`。
- 孤儿结算状态必须是显式枚举（canceled/failed/truncated/refused/abandoned/interrupted），P11 统一用 `interrupted`，不把“没有结果”留给模型猜。

### 2. resume token 与 sessionEpoch

```rust
pub struct ResumeTicket { pub session_id: String, pub epoch: u64, pub token: String }
pub fn issue_resume_token(store, session_id) -> Result<ResumeTicket, RecoveryError>;
pub fn resume_with_token(store, session_id, epoch, token) -> Result<ResumeOutcome, RecoveryError>;
```

- token 为随机 32 字节（hex/base64url），只在 issue 时返回；存储只存 sha256(token) 于 meta/claims，**不写日志**。
- `sessionEpoch` 存 meta，每次 recover/resume +1；旧 epoch 的 token 失效。
- 伪造/过期 token → `RecoveryError::InvalidToken`；不得创建新会话掩盖失败。
- 恢复后注入 reconciliation：`session/resumed` + 未完成 step/tool 的结算事件；`continuation` 指令由宿主在下一 turn 注入（P11 只产出报告/事件）。

### 3. checkpoint / restore / fork

```rust
pub struct CheckpointManager { /* store_root, workspace_root, shadow_git_dir */ }
pub struct Checkpoint { pub id: String, pub session_id: String, pub run_count: u64, pub commit: String, pub base_head: Option<String>, pub manifest: Vec<PathBuf>, pub created_at: String }
pub enum RestoreOutcome { Restored { checkpoint_id, files }, Conflict { conflicts: Vec<PathConflict> }, Rejected { reason } }
```

- 每会话一个 shadow git 仓库：`<data>/checkpoints/<session_id>/`（`git --git-dir=... --work-tree=workspace`），清洗 `GIT_DIR/GIT_WORK_TREE/GIT_INDEX_FILE` 等环境变量。
- `checkpoint(run_count, manifest)`：
  - 记录 `base_head = workspace HEAD`（无 repo 为 None）；
  - 只对 manifest 中工具写入的文件 `git add -f --`，commit；
  - 返回 Checkpoint（manifest + commit + base_head）。
- `restore(checkpoint_id)`：
  - 校验当前 workspace HEAD == checkpoint.base_head（CAS）；不一致 → `Conflict { reason: head_moved }`；
  - 校验每个 manifest 文件当前 hash 与 checkpoint 中 hash：外部编辑 → `Conflict { files }`，默认不改文件；
  - 通过后 `git checkout <commit> -- <paths>`；追加 `checkpoint/restored { checkpoint_id, files, conflicts }`；**不删除历史**；
  - 恢复后新上下文段从该点派生（宿主/投影处理）。
- `fork(session_id, seq)`：创建新 session，复制 `seq` 之前事件（新 seq 重排），文件不动；返回新 session id；原会话不变。
- `run_count` 来自 P2 turn 事件，作为 checkpoint/压缩对齐键。
- 嵌套 git 仓库/用户 home 目录禁用热保存（避免把外部仓库纳入 checkpoint）。
- checkpoint 失败不得影响工具写入本身；错误以报告形式返回。

### 4. 崩溃/恢复测试

- kill 在工具执行中：重启 recover → step interrupted、孤儿 tool result 合成、turn aborted。
- kill 在写日志中：P2 seq watermark/事件文件恢复 + claim 结算。
- kill 在审批等待中：pending approval 不复活；恢复报告标注 `approval_waiting_lost`（P11 不重建 answerer）。
- restore：外部编辑冲突、HEAD 移动冲突、成功恢复、历史不删除。
- fork：新会话事件前缀一致、文件不变。
- 伪造/过期 resume token 失败。
- 验收脚本 `data/acceptance/P11/accept.sh|ps1` → `P11 ACCEPTANCE PASSED`。

### 5. UI/投影

- P11 可选：projection state 增加 `recovery: Option<{ interrupted: bool, epoch, note }>`，UI 展示“上次运行中断，已恢复”横幅；不阻断 P11 核心验收。
- 副作用边界在恢复报告与 UI 文案中明示：bash/MCP/外部命令的副作用不可回滚。

### 6. 文件归属

- A：`crates/core/src/recovery/**`、`crates/core/src/events/registry.rs`（如需新 kind）、`crates/core/src/session/meta.rs`（epoch/token hash 字段）、`tmp/p11/recovery/**`。
- B：`crates/core/src/checkpoint/**`、`crates/core/src/session/meta.rs`（如需 run_count）、`tmp/p11/checkpoint/**`。
- C：`crates/core/tests/p11_recovery.rs`、`p11_checkpoint.rs`、`data/acceptance/P11/**`。
- D：`crates/core/src/projection/**` recovery 字段 + UI 横幅（可选）、`tmp/p11/ui/**`。

## 后果

- 正面：崩溃后状态可解释、可续跑、可回滚工具写入；历史永不删除。
- 负面/代价：shadow git 有磁盘开销；restore 不能回滚 bash/MCP 副作用；P11 不自动重建审批等待。
- 后续需要关注：P12 压缩必须与 checkpoint/run_count 对齐；P13 预算与恢复联动。

## 参考

- SPEC §9、§5.1、§10
- DEVELOPMENT-PLAN P11

## P11 实施记录（2026-12-07）

- recovery：claim 文件 `claims/claim-<turn_id>.json` 原子写；recover 顺序 session/resumed → step/interrupted → 合成 tool/result(code=interrupted, body="tool result missing (interrupted)") → turn/aborted(recovered)；epoch+1、清 token hash、释放 claim；第二次 recover 无 open claim 返回空。
- SessionMeta 新增 `session_epoch`/`resume_token_hash`（serde default）；sqlite row_to_meta 两行默认值为批准的边界例外（SQLite 不存 recovery 字段）。
- resume token：两个 UUIDv4 拼 32 字节转 64 hex；只存 sha256；Debug 脱敏；不落日志；伪造/旧 epoch/重放失败。
- RecoveryReport 扩展 `unmatched_actions/aborted_turns/approval_waiting_lost`；`message/tool` 也视为已闭合，避免重复合成。
- checkpoint：每会话 bare shadow git；用 plumbing（hash-object/update-index/write-tree/commit-tree/update-ref）而非 `git add`，避免 clean/eol filter 改字节；manifest 只含存在的普通文件，越界/symlink/嵌套 git/home 跳过并记 skipped；workspace 是 home 时拒绝。
- restore：默认严格拒绝外部编辑/删除；新增 `RestoreOptions { force }`，force 只放宽编辑/缺失，HEAD CAS/symlink/目录仍拒绝；成功追加 `checkpoint/restored`（status/head_moved/forced/overridden），历史不删；失败用内存备份回滚已写文件。
- fork：复制 seq 前事件、新 id/seq 重排，文件与原会话不变。
- projection 增加可选 `recovery: {interrupted, epoch, note}`；UI RecoveryBanner 可本地关闭、不回写；无恢复时 JSON 形状与 P4 一致。
- 验收：recovery 18、p11_recovery 5、checkpoint 12、p11_checkpoint 4；UI 57；P11 acceptance PASSED。
- 残余：审计追加失败非致命；无删除 tombstone；checkpoint 不覆盖 bash/MCP 副作用；epoch/token 仅 meta.json 权威；“epoch 已写 claim 未释放”崩溃重试会多一条 resumed 并 +1（不重复结算）。

#!/usr/bin/env bash
# P11 崩溃恢复 + checkpoint 验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p11/accept/。
#
# 验收项（data/decisions/0011-p11-recovery-contract.md §1–§4）：
# - core/recovery 与 core/checkpoint 公共 surface 存在；
# - write-ahead claim、孤儿结算、resume token/epoch、checkpoint/restore/fork 测试通过；
# - p11_recovery / p11_checkpoint 集成测试通过；
# - fmt / clippy / workspace test 全绿。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p11/accept"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P11] %s\n' "$label"
    if ! "$@"; then
        printf '[P11] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P11] checking required P11 paths\n'
missing=()
for required in \
    "crates/core/src/recovery" \
    "crates/core/src/checkpoint" \
    "crates/core/tests/p11_recovery.rs" \
    "crates/core/tests/p11_checkpoint.rs"
do
    if [ ! -e "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P11] FAILED: missing required P11 paths:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf '[P11] checking recovery module surface\n'
recovery_failures=()
for expected in \
    "TurnClaim" \
    "ClaimState" \
    "RecoveryManager" \
    "RecoveryReport" \
    "ResumeTicket" \
    "ResumeOutcome" \
    "issue_resume_token" \
    "resume_with_token"
do
    if ! grep -RqsF "$expected" crates/core/src/recovery; then
        recovery_failures+=("$expected")
    fi
done
if [ "${#recovery_failures[@]}" -ne 0 ]; then
    printf '[P11] FAILED: recovery module missing expected symbols:\n' >&2
    printf '  - %s\n' "${recovery_failures[@]}" >&2
    exit 1
fi

printf '[P11] checking checkpoint module surface\n'
checkpoint_failures=()
for expected in \
    "CheckpointManager" \
    "Checkpoint" \
    "RestoreOutcome" \
    "PathConflict"
do
    if ! grep -RqsF "$expected" crates/core/src/checkpoint; then
        checkpoint_failures+=("$expected")
    fi
done
if [ "${#checkpoint_failures[@]}" -ne 0 ]; then
    printf '[P11] FAILED: checkpoint module missing expected symbols:\n' >&2
    printf '  - %s\n' "${checkpoint_failures[@]}" >&2
    exit 1
fi

printf '[P11] checking recovery and checkpoint are exported and wired\n'
if ! grep -RqsF "pub mod recovery" crates/core/src/lib.rs; then
    printf '[P11] FAILED: lib.rs does not export recovery module\n' >&2
    exit 1
fi
if ! grep -RqsF "pub mod checkpoint" crates/core/src/lib.rs; then
    printf '[P11] FAILED: lib.rs does not export checkpoint module\n' >&2
    exit 1
fi
if ! grep -RqsF "checkpoint/restored" crates/core/src; then
    printf '[P11] FAILED: checkpoint/restored event kind is not emitted anywhere\n' >&2
    exit 1
fi
if ! grep -RqsF "session/resumed" crates/core/src/recovery; then
    printf '[P11] FAILED: recovery does not append session/resumed\n' >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-core --test p11_recovery --test p11_checkpoint" \
    cargo test -p witcode-core --test p11_recovery --test p11_checkpoint

printf 'P11 ACCEPTANCE PASSED\n'

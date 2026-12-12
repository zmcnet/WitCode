#!/usr/bin/env bash
# P12 压缩 + 输出安全验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p12/accept/。
#
# 验收项（data/decisions/0012-p12-context-contract.md §1–§9）：
# - core/context 与 core/recall 公共 surface 存在（policy/L0/L1/L2/L3/artifact/recall）；
# - context/* 事件 kind 已注册并可被 Event::new_session 接受；
# - p12_context / p12_recall / p12_long_session 集成测试通过；
# - 20 万 token 长会话压缩后小于窗口、exact 输出可逐字节 recall、cache_break 有估算；
# - fmt / clippy / workspace test 全绿。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p12/accept"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P12] %s\n' "$label"
    if ! "$@"; then
        printf '[P12] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P12] checking required P12 paths\n'
missing=()
for required in \
    "crates/core/src/context" \
    "crates/core/src/recall" \
    "crates/core/tests/p12_context.rs" \
    "crates/core/tests/p12_recall.rs" \
    "crates/core/tests/p12_long_session.rs"
do
    if [ ! -e "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P12] FAILED: missing required P12 paths:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf '[P12] checking context module surface\n'
context_failures=()
for expected in \
    "ContextPolicy" \
    "ContextState" \
    "ContextSummary" \
    "PreparedContext" \
    "Summarizer" \
    "SnapshotProvider" \
    "cache_break" \
    "hysteresis"
do
    if ! grep -RqsF "$expected" crates/core/src/context; then
        context_failures+=("$expected")
    fi
done
if [ "${#context_failures[@]}" -ne 0 ]; then
    printf '[P12] FAILED: context module missing expected symbols:\n' >&2
    printf '  - %s\n' "${context_failures[@]}" >&2
    exit 1
fi

printf '[P12] checking recall module surface\n'
recall_failures=()
for expected in \
    "ArtifactStore" \
    "ArtifactRef" \
    "parse_ref" \
    "get_range"
do
    if ! grep -RqsF "$expected" crates/core/src/recall; then
        recall_failures+=("$expected")
    fi
done
if [ "${#recall_failures[@]}" -ne 0 ]; then
    printf '[P12] FAILED: recall module missing expected symbols:\n' >&2
    printf '  - %s\n' "${recall_failures[@]}" >&2
    exit 1
fi

printf '[P12] checking context and recall are exported\n'
for module in context recall; do
    if ! grep -RqsF "pub mod $module" crates/core/src/lib.rs; then
        printf '[P12] FAILED: lib.rs does not export %s module\n' "$module" >&2
        exit 1
    fi
done

printf '[P12] checking context event kinds are registered\n'
for kind in \
    "context/offloaded" \
    "context/cleared" \
    "context/compacted" \
    "context/recalled" \
    "context/cache_break"
do
    if ! grep -RqsF "$kind" crates/core/src/events; then
        printf '[P12] FAILED: event kind is not registered: %s\n' "$kind" >&2
        exit 1
    fi
done

printf '[P12] checking output_safety three-state surface\n'
for expected in exact compact passthrough; do
    if ! grep -RqsF "$expected" crates/core/src/context; then
        printf '[P12] FAILED: output_safety state missing: %s\n' "$expected" >&2
        exit 1
    fi
done

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-core --test p12_context --test p12_recall --test p12_long_session" \
    cargo test -p witcode-core --test p12_context --test p12_recall --test p12_long_session

printf 'P12 ACCEPTANCE PASSED\n'

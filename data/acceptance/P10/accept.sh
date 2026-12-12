#!/usr/bin/env bash
# P10 沙箱 + 执行世界验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p10/security/。
#
# 验收项（data/decisions/0010-p10-sandbox-contract.md §6）：
# - 沙箱策略/能力/confine/ExecutionWorld 公共 surface 存在；
# - Windows provider（受限令牌 + capability SID ACL）模块存在；
# - 写入意图门已接入 core/tools；
# - p10_security / p10_write_gate 通过；
# - fmt / clippy / workspace test 全绿。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p10/security"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P10] %s\n' "$label"
    if ! "$@"; then
        printf '[P10] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P10] checking required P10 paths\n'
missing=()
for required in \
    "crates/sandbox/src/lib.rs" \
    "crates/sandbox/tests/p10_security.rs" \
    "crates/tools/tests/p10_write_gate.rs"
do
    if [ ! -e "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P10] FAILED: missing required P10 paths:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf '[P10] checking sandbox module surface\n'
sandbox_failures=()
for expected in \
    "SandboxMode" \
    "SandboxPolicy" \
    "SandboxProviderCapabilities" \
    "SandboxProvider" \
    "ConfinedArgv" \
    "SandboxError" \
    "ExecutionWorld" \
    "ExecOutcome"
do
    if ! grep -RqsF "$expected" crates/sandbox/src; then
        sandbox_failures+=("$expected")
    fi
done
if [ "${#sandbox_failures[@]}" -ne 0 ]; then
    printf '[P10] FAILED: sandbox module missing expected symbols:\n' >&2
    printf '  - %s\n' "${sandbox_failures[@]}" >&2
    exit 1
fi

printf '[P10] checking Windows provider and write-intent gate\n'
if [ ! -d "crates/sandbox/src/windows" ] &&
    ! grep -RqsF "cfg(windows)" crates/sandbox/src; then
    printf '[P10] FAILED: Windows sandbox provider module is missing\n' >&2
    exit 1
fi
if ! grep -RqsF "WriteIntent" crates/core/src; then
    printf '[P10] FAILED: core fs_pipeline has no WriteIntent gate\n' >&2
    exit 1
fi
if ! grep -RqsF "ExecutionWorld" crates/tools/src; then
    printf '[P10] FAILED: tools shell execution is not wired through ExecutionWorld\n' >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-sandbox" \
    cargo test -p witcode-sandbox
run_step "cargo test -p witcode-sandbox --test p10_security" \
    cargo test -p witcode-sandbox --test p10_security
run_step "cargo test -p witcode-tools --test p10_write_gate" \
    cargo test -p witcode-tools --test p10_write_gate

printf 'P10 ACCEPTANCE PASSED\n'

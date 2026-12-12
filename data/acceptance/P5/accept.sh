#!/usr/bin/env bash
# P5 Loop + 终止策略验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p5/edge/。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p5/edge"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P5] %s\n' "$label"
    if ! "$@"; then
        printf '[P5] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P5] checking required P5 files\n'
missing=()
for required in \
    "crates/core/src/agent_loop/mod.rs"
do
    if [ ! -f "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P5] FAILED: missing required files:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace

if [ -f "crates/core/tests/p5_loop.rs" ]; then
    run_step "cargo test -p witcode-core --test p5_loop --test p5_edge" \
        cargo test -p witcode-core --test p5_loop --test p5_edge
else
    printf '[P5] PENDING: crates/core/tests/p5_loop.rs not ready; running p5_edge only\n'
    run_step "cargo test -p witcode-core --test p5_edge" \
        cargo test -p witcode-core --test p5_edge
fi

printf 'P5 ACCEPTANCE PASSED\n'

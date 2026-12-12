#!/usr/bin/env bash
# P6 模型适配器验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p6/edge/。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p6/edge"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P6] %s\n' "$label"
    if ! "$@"; then
        printf '[P6] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P6] checking required P6 files\n'
missing=()
for required in \
    "crates/llm/src/adapter.rs"
do
    if [ ! -f "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P6] FAILED: missing required files:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace

if [ -f "crates/llm/tests/p6_mock.rs" ]; then
    run_step "cargo test -p witcode-llm --test p6_mock --test p6_edge" \
        cargo test -p witcode-llm --test p6_mock --test p6_edge
else
    printf '[P6] PENDING: crates/llm/tests/p6_mock.rs not ready; running p6_edge only\n'
    run_step "cargo test -p witcode-llm --test p6_edge" \
        cargo test -p witcode-llm --test p6_edge
fi

printf 'P6 ACCEPTANCE PASSED\n'

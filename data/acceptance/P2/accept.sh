#!/usr/bin/env bash
# P2 事件总线 + 会话日志验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价，任一步失败立即非零退出；不依赖 Node。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

run_step() {
    local label="$1"
    shift
    printf '[P2] %s\n' "$label"
    if ! "$@"; then
        printf '[P2] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-core --test p2_replay --test p2_crash" \
    cargo test -p witcode-core --test p2_replay --test p2_crash

spinner_step() {
    local label="$1"
    printf '[P2] %s\n' "$label"
}

spinner_step "checking test/fixtures required files"
missing=()
for fixture in \
    "test/fixtures/README.md" \
    "test/fixtures/generate.mjs" \
    "test/fixtures/events-golden.jsonl" \
    "test/fixtures/golden-expected.json" \
    "test/fixtures/events-corrupt.jsonl"
do
    if [ ! -f "$fixture" ]; then
        missing+=("$fixture")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P2] FAILED: missing fixture files:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf 'P2 ACCEPTANCE PASSED\n'

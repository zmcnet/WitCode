#!/usr/bin/env bash
# P3 插件系统 v0 验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

run_step() {
    local label="$1"
    shift
    printf '[P3] %s\n' "$label"
    if ! "$@"; then
        printf '[P3] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace

if [ -f "crates/core/tests/p3_plugin.rs" ]; then
    run_step "cargo test -p witcode-core --test p3_plugin --test p3_negative" \
        cargo test -p witcode-core --test p3_plugin --test p3_negative
else
    printf '[P3] p3_plugin integration test not present (P3-C pending); running p3_negative only\n'
    run_step "cargo test -p witcode-core --test p3_negative" \
        cargo test -p witcode-core --test p3_negative
fi

printf '[P3] checking required plugin and fixture files\n'
missing=()
for required in \
    "plugins/hello/plugin.json" \
    "test/fixtures/plugins/unknown-keys/plugin.json"
do
    if [ ! -f "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P3] FAILED: missing required files:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf 'P3 ACCEPTANCE PASSED\n'

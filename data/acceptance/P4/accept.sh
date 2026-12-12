#!/usr/bin/env bash
# P4 桌面壳 + 投影 + 最小 UI 验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 窗口冒烟（window_smoke.ps1）是可选脚本，默认不在本脚本中调用。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

run_step() {
    local label="$1"
    shift
    printf '[P4] %s\n' "$label"
    if ! "$@"; then
        printf '[P4] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-core --test p4_e2e --test p4_acl" \
    cargo test -p witcode-core --test p4_e2e --test p4_acl

if [ ! -d "ui/node_modules" ]; then
    run_step "npm --prefix ui ci" npm --prefix ui ci
fi
run_step "npm --prefix ui run test" npm --prefix ui run test
run_step "npm --prefix ui run lint" npm --prefix ui run lint
run_step "npm --prefix ui run typecheck" npm --prefix ui run typecheck
run_step "npm --prefix ui run build" npm --prefix ui run build

printf '[P4] checking required P4 files\n'
missing=()
for required in \
    "crates/core/src/projection/mod.rs" \
    "crates/core/tests/p4_e2e.rs" \
    "crates/core/tests/p4_acl.rs" \
    "src-tauri/src/lib.rs" \
    "src-tauri/build.rs" \
    "src-tauri/capabilities/default.json" \
    "ui/src/lib/projection.ts" \
    "ui/package.json"
do
    if [ ! -f "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P4] FAILED: missing required files:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf 'P4 ACCEPTANCE PASSED\n'

#!/usr/bin/env bash
# P1 工程基线验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价，任一步失败立即非零退出。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

run_step() {
    local label="$1"
    shift
    printf '[P1] %s\n' "$label"
    if ! "$@"; then
        printf '[P1] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_step "cargo fmt --all -- --check" cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" cargo test --workspace
run_step "cargo fmt --manifest-path src-tauri/Cargo.toml -- --check" cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
run_step "cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings" cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
run_step "cargo check --manifest-path src-tauri/Cargo.toml" cargo check --manifest-path src-tauri/Cargo.toml

if [ ! -d ui/node_modules ]; then
    run_step "npm --prefix ui ci" npm --prefix ui ci
fi
run_step "npm --prefix ui run lint" npm --prefix ui run lint
run_step "npm --prefix ui run build" npm --prefix ui run build

printf 'P1 ACCEPTANCE PASSED\n'

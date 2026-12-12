#!/usr/bin/env bash
# P9 审批契约 + UX 验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p9/bypass/。
#
# 说明：P9 由 A/B/C/D 四路并行开发。核心审批模块（A/B）与 UI 卡片（C）
# 未全部落地时，可设 P9_ALLOW_PARTIAL=1 只跑已就绪部分；脚本会打印
# PARTIAL，不能当作最终验收通过。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p9/bypass"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P9] %s\n' "$label"
    if ! "$@"; then
        printf '[P9] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P9] checking required P9 paths\n'
missing=()
for required in \
    "crates/core/src/approval/mod.rs" \
    "crates/core/tests/p9_bypass.rs"
do
    if [ ! -e "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P9] FAILED: missing required core paths:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf '[P9] checking approval closed-set surface\n'
approval_failures=()
for expected in \
    "ApprovalOutcome" \
    "ApprovalDecision" \
    "ApprovalRequest" \
    "ApprovalPolicy" \
    "always_ask" \
    "args_hash"
do
    if ! grep -RqsF "$expected" crates/core/src/approval; then
        approval_failures+=("$expected")
    fi
done
if [ "${#approval_failures[@]}" -ne 0 ]; then
    printf '[P9] FAILED: approval module missing expected symbols:\n' >&2
    printf '  - %s\n' "${approval_failures[@]}" >&2
    exit 1
fi

partial=0
if [ ! -e "ui/src/approval" ] || [ ! -f "ui/src/lib/approvalIntent.ts" ]; then
    if [ "${P9_ALLOW_PARTIAL:-}" = "1" ]; then
        printf '[P9] WAITING: UI approval components (owner C) not present\n'
        partial=1
    else
        printf '[P9] FAILED: missing required UI paths: ui/src/approval, ui/src/lib/approvalIntent.ts\n' >&2
        printf '[P9] hint: set P9_ALLOW_PARTIAL=1 to run core checks while C is in flight\n' >&2
        exit 1
    fi
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-core --test p9_bypass" \
    cargo test -p witcode-core --test p9_bypass

if [ "$partial" -eq 0 ]; then
    if [ ! -d "ui/node_modules" ]; then
        run_step "npm --prefix ui ci" npm --prefix ui ci
    fi
    run_step "npm --prefix ui run test" npm --prefix ui run test
    run_step "npm --prefix ui run lint" npm --prefix ui run lint
    run_step "npm --prefix ui run typecheck" npm --prefix ui run typecheck
    run_step "npm --prefix ui run build" npm --prefix ui run build
else
    printf '[P9] SKIPPED: UI test/lint/typecheck/build (owner C, waiting)\n'
fi

if [ "$partial" -eq 1 ]; then
    printf '[P9] WAITING: UI approval components are not ready (owner C)\n'
    printf 'P9 PARTIAL PASSED (core only)\n'
else
    printf 'P9 ACCEPTANCE PASSED\n'
fi

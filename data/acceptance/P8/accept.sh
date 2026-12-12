#!/usr/bin/env bash
# P8 Engine Profile + 切换验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p8/codex/。
#
# 说明：P8 由 A/B/C/D 四路并行开发。D 的集成交付先落地 p8_profile；
# C 的 p8_switch 尚未就绪时，可用 P8_ALLOW_PARTIAL=1 只跑 p8_profile 并
# 输出等待项（退出码 0，但打印 PARTIAL，不能当作最终验收通过）。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p8/codex"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P8] %s\n' "$label"
    if ! "$@"; then
        printf '[P8] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P8] checking required P8 paths\n'
missing=()
for required in \
    "crates/core/src/profile" \
    "crates/core/tests/p8_profile.rs" \
    "test/profiles/codex/profile.json"
do
    if [ ! -e "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P8] FAILED: missing required paths:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi
if [ ! -f "crates/core/tests/p8_switch.rs" ]; then
    if [ "${P8_ALLOW_PARTIAL:-}" = "1" ]; then
        printf '[P8] WAITING: crates/core/tests/p8_switch.rs (owner C) not present\n'
        partial=1
    else
        printf '[P8] FAILED: missing required path: crates/core/tests/p8_switch.rs\n' >&2
        printf '[P8] hint: set P8_ALLOW_PARTIAL=1 to run p8_profile only while C is in flight\n' >&2
        exit 1
    fi
else
    partial=0
fi

printf '[P8] checking codex profile fixture\n'
profile="test/profiles/codex/profile.json"
profile_failures=()
for expected in \
    '"id": "codex"' \
    '"source": "built-in"' \
    '"system_prompt_segments"' \
    '"tool_declarations"' \
    '"injection_target": "meta_user"' \
    '"max_rounds": "infinite"' \
    '"mode": "on-request"' \
    '"exec_command"' \
    '"write_stdin"' \
    '"apply_patch"' \
    '"update_plan"' \
    '"view_image"' \
    '"request_permissions"' \
    '"no_tool_calls"'
do
    if ! grep -qF "$expected" "$profile"; then
        profile_failures+=("$expected")
    fi
done
if [ "${#profile_failures[@]}" -ne 0 ]; then
    printf '[P8] FAILED: codex profile missing expected entries:\n' >&2
    printf '  - %s\n' "${profile_failures[@]}" >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-core --test p8_profile" \
    cargo test -p witcode-core --test p8_profile
if [ "$partial" -eq 0 ]; then
    run_step "cargo test -p witcode-core --test p8_switch" \
        cargo test -p witcode-core --test p8_switch
else
    printf '[P8] SKIPPED: p8_switch (owner C, waiting)\n'
fi

if [ "$partial" -eq 1 ]; then
    printf '[P8] WAITING: p8_switch integration test is not ready (owner C)\n'
    printf 'P8 PARTIAL PASSED (p8_profile only)\n'
else
    printf 'P8 ACCEPTANCE PASSED\n'
fi

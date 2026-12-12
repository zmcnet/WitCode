#!/usr/bin/env bash
# H1 可用性硬化验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/h1/d/accept/。
#
# 验收项（data/decisions/0014-h1-usability-hardening.md §7）：
# - settings / secrets / Anthropic adapter / engine 必需文件存在；
# - fmt / clippy / workspace tests 全绿；
# - h1_anthropic / h1_settings / h1_secrets / h1_engine 定向集成测试；
# - UI vitest 与生产构建；
# - src-tauri 独立 crate 的 cargo check。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/h1/d/accept"
mkdir -p "$TMP_DIR"

if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
fi

run_step() {
    local label="$1"
    shift
    printf '[H1] %s\n' "$label"
    if ! "$@"; then
        printf '[H1] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[H1] %s\n' "$label"
    if ! ( cd ui && "$@" ); then
        printf '[H1] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

require_paths() {
    local missing=()
    local required
    for required in "$@"; do
        if [ ! -e "$required" ]; then
            missing+=("$required")
        fi
    done
    if [ "${#missing[@]}" -ne 0 ]; then
        printf '[H1] FAILED: missing required paths:\n' >&2
        printf '  - %s\n' "${missing[@]}" >&2
        exit 1
    fi
}

printf '[H1] checking required H1 paths\n'
require_paths \
    "data/decisions/0014-h1-usability-hardening.md" \
    "crates/llm/src/anthropic.rs" \
    "crates/core/src/settings" \
    "crates/core/src/secrets" \
    "crates/engine/src" \
    "crates/llm/tests/h1_anthropic.rs" \
    "crates/core/tests/h1_settings.rs" \
    "crates/core/tests/h1_secrets.rs" \
    "crates/engine/tests/h1_engine.rs" \
    "ui/src/settings" \
    "src-tauri/src/lib.rs"

printf '[H1] checking H1 module exports\n'
if ! grep -RqsF "pub mod anthropic" crates/llm/src/lib.rs; then
    printf '[H1] FAILED: crates/llm/src/lib.rs does not export the anthropic module\n' >&2
    exit 1
fi
if ! grep -RqsF "pub mod settings" crates/core/src/lib.rs; then
    printf '[H1] FAILED: crates/core/src/lib.rs does not export the settings module\n' >&2
    exit 1
fi
if ! grep -RqsF "pub mod secrets" crates/core/src/lib.rs; then
    printf '[H1] FAILED: crates/core/src/lib.rs does not export the secrets module\n' >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "H1 Anthropic adapter integration (complete/SSE/tool_use/errors)" \
    cargo test -p witcode-llm --test h1_anthropic
run_step "H1 settings store integration" \
    cargo test -p witcode-core --test h1_settings
run_step "H1 encrypted secrets integration" \
    cargo test -p witcode-core --test h1_secrets
run_step "H1 engine in-process E2E (approval/cancel/budget/max_steps)" \
    cargo test -p witcode-engine --test h1_engine
run_ui_step "UI unit tests (vitest run)" \
    npm test
run_ui_step "UI production build (tsc + vite build)" \
    npm run build
run_step "src-tauri cargo check" \
    cargo check --manifest-path src-tauri/Cargo.toml

printf 'H1 ACCEPTANCE PASSED\n'

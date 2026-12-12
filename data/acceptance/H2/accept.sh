#!/usr/bin/env bash
# H2 UI 重构验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/h2/d/accept/accept.log。
#
# 验收项（data/decisions/0015-h2-ui-redesign-contract.md §7）：
# - H2 关键路径存在（决策记录、三栏外壳、设置分页、宿主查询命令、H2 集成测试）；
# - fmt / clippy / workspace tests 全绿；
# - H1 定向集成测试回归；
# - UI vitest、typecheck 与生产构建；
# - src-tauri 独立 crate 的测试；
# - p4_acl（新增窗口/会话命令后 ACL 三处一致）。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/h2/d/accept"
mkdir -p "$TMP_DIR"
LOG="$TMP_DIR/accept.log"
: >"$LOG"

# Stream every step into the log while keeping the console output.
exec > >(tee -a "$LOG") 2>&1

if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
fi

run_step() {
    local label="$1"
    shift
    printf '[H2] %s\n' "$label"
    if ! "$@"; then
        printf '[H2] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[H2] %s\n' "$label"
    if ! ( cd ui && "$@" ); then
        printf '[H2] FAILED: %s\n' "$label" >&2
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
        printf '[H2] FAILED: missing required paths:\n' >&2
        printf '  - %s\n' "${missing[@]}" >&2
        exit 1
    fi
}

require_contains() {
    local label="$1"
    local path="$2"
    local needle="$3"
    if ! grep -qF -- "$needle" "$path"; then
        printf '[H2] FAILED: %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        exit 1
    fi
}

printf '[H2] checking required H2 paths\n'
require_paths \
    "data/decisions/0015-h2-ui-redesign-contract.md" \
    "ui/src/app-shell/types.ts" \
    "ui/src/app-shell/appShell.test.tsx" \
    "ui/src/chat" \
    "ui/src/panels" \
    "ui/src/settings/SettingsPanel.tsx" \
    "ui/src/settings/SettingsPanel.test.tsx" \
    "ui/src/lib/theme.ts" \
    "src-tauri/src/state.rs" \
    "src-tauri/src/lib.rs" \
    "src-tauri/capabilities/window.json" \
    "crates/core/tests/p4_acl.rs"

printf '[H2] checking H2 contracts\n'
require_contains "session summaries" "ui/src/app-shell/types.ts" "export interface SessionSummary"
require_contains "session usage" "ui/src/app-shell/types.ts" "export interface SessionUsage"
require_contains "host session list command" "src-tauri/src/lib.rs" "session_list"
require_contains "host session usage command" "src-tauri/src/lib.rs" "session_usage"
require_contains "frameless window" "src-tauri/tauri.conf.json" '"decorations": false'
require_contains "window capability" "src-tauri/capabilities/window.json" '"core:window:'
require_contains "paged settings nav" "ui/src/settings/SettingsPanel.tsx" "settings-nav"

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "H1 Anthropic adapter integration (regression)" \
    cargo test -p witcode-llm --test h1_anthropic
run_step "H1 settings store integration (regression)" \
    cargo test -p witcode-core --test h1_settings
run_step "H1 encrypted secrets integration (regression)" \
    cargo test -p witcode-core --test h1_secrets
run_step "H1 engine in-process E2E (regression)" \
    cargo test -p witcode-engine --test h1_engine
run_ui_step "UI unit tests (vitest run)" \
    npm test
run_ui_step "UI typecheck (tsc --noEmit)" \
    npm run typecheck
run_ui_step "UI production build (tsc + vite build)" \
    npm run build
run_step "src-tauri tests (session_list/session_usage/commands)" \
    cargo test --manifest-path src-tauri/Cargo.toml
run_step "p4_acl (command ACL consistency)" \
    cargo test -p witcode-core --test p4_acl

printf 'H2 ACCEPTANCE PASSED\n'

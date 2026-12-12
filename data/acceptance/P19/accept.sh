#!/usr/bin/env bash
# P19 acceptance: ZCode desktop UI parity + dsh-style read-only Web client.
# Git Bash / Linux / macOS; behaviourally equivalent to accept.ps1.
#
# Contract: data/decisions/0021-p19-zcode-dsh-ui-parity.md
# - P19 required paths and frozen structural anchors (desktop shell, chat,
#   panels, settings, Web client, core/web asset hosting);
# - core/web is asset-hosted, token-gated, read-only, and keeps the legacy
#   self-contained HTML fallback when no Vite build exists;
# - UI unit tests, typecheck, production build (desktop index.html + multi-page
#   web.html), lint;
# - Rust regression: fmt/clippy/workspace, P18 targeted tests, core web unit
#   tests, src-tauri serial tests, p4_acl.
#
# Unlike the P18 runner this script keeps going after a failed step and prints
# every failure at the end, so an in-progress P19 run still reports the whole
# gate. Exit code is non-zero if any step failed.
#
# Log: tmp/p19/g/accept/accept.log
set -uo pipefail

# Git Bash rewrites path-like grep arguments; symbols/events contain slashes.
export MSYS_NO_PATHCONV=1
export MSYS2_ARG_CONV_EXCL='*'

# Loopback tests bind 127.0.0.1; keep them out of system/corporate proxies.
export NO_PROXY="127.0.0.1,localhost,::1"
export no_proxy="$NO_PROXY"

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p19/g/accept"
mkdir -p "$TMP_DIR"
LOG="$TMP_DIR/accept.log"
: >"$LOG"

exec > >(tee -a "$LOG") 2>&1

if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
fi

FAILED_STEPS=()

step_failed() {
    FAILED_STEPS+=("$1")
    printf '[P19] FAIL: %s\n' "$1" >&2
}

run_step() {
    local label="$1"
    shift
    printf '[P19] %s\n' "$label"
    if "$@"; then
        printf '[P19] PASS: %s\n' "$label"
    else
        step_failed "$label"
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[P19] %s\n' "$label"
    if ( cd ui && "$@" ); then
        printf '[P19] PASS: %s\n' "$label"
    else
        step_failed "$label"
    fi
}

require_paths() {
    local missing=0
    local required
    for required in "$@"; do
        if [ ! -e "$required" ]; then
            printf '[P19] missing required path: %s\n' "$required" >&2
            step_failed "missing path: $required"
            missing=1
        fi
    done
    [ "$missing" -eq 0 ]
}

require_symbols() {
    local label="$1"
    local root="$2"
    shift 2
    local failures=()
    local expected
    for expected in "$@"; do
        if ! grep -RqsF -- "$expected" "$root"; then
            failures+=("$expected")
        fi
    done
    if [ "${#failures[@]}" -ne 0 ]; then
        printf '[P19] %s missing symbols:\n' "$label" >&2
        printf '  - %s\n' "${failures[@]}" >&2
        step_failed "$label"
        return 1
    fi
}

require_contains() {
    local label="$1"
    local path="$2"
    local needle="$3"
    if ! grep -qF -- "$needle" "$path"; then
        printf '[P19] %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        step_failed "$label"
        return 1
    fi
}

require_nonempty_file() {
    local label="$1"
    local path="$2"
    if [ ! -s "$path" ]; then
        printf '[P19] %s: %s is missing or empty\n' "$label" "$path" >&2
        step_failed "$label"
        return 1
    fi
}

require_glob_count() {
    local label="$1"
    local dir="$2"
    local pattern="$3"
    local minimum="$4"
    local count=0
    if [ -d "$dir" ]; then
        count=$(find "$dir" -maxdepth 1 -type f -name "$pattern" | wc -l | tr -d ' ')
    fi
    if [ "$count" -lt "$minimum" ]; then
        printf '[P19] %s: %s/%s has %s file(s), need >= %s\n' \
            "$label" "$dir" "$pattern" "$count" "$minimum" >&2
        step_failed "$label"
        return 1
    fi
}

require_web_tests() {
    local count=0
    if [ -d "ui/src/web" ]; then
        count=$(find ui/src/web -type f \( -name '*.test.ts' -o -name '*.test.tsx' \) \
            | wc -l | tr -d ' ')
    fi
    if [ "$count" -lt 1 ]; then
        printf '[P19] web client tests: ui/src/web has no *.test.ts(x) files\n' >&2
        step_failed "web client tests"
        return 1
    fi
}

printf '[P19] acceptance started; log: %s\n' "$LOG"

printf '[P19] checking required P19 paths\n'
require_paths \
    "data/decisions/0021-p19-zcode-dsh-ui-parity.md" \
    "data/acceptance/P19/accept.sh" \
    "data/acceptance/P19/accept.ps1" \
    "data/acceptance/P19/visual-checklist.md" \
    "data/acceptance/P19/check-ui-contracts.mjs" \
    "ui/src/design" \
    "ui/src/styles.css" \
    "ui/src/lib/theme.ts" \
    "ui/src/app-shell/AppShell.tsx" \
    "ui/src/app-shell/TopBar.tsx" \
    "ui/src/app-shell/Sidebar.tsx" \
    "ui/src/app-shell/StatusBar.tsx" \
    "ui/src/app-shell/shellLayout.ts" \
    "ui/src/chat/ChatView.tsx" \
    "ui/src/chat/Composer.tsx" \
    "ui/src/chat/MessageItem.tsx" \
    "ui/src/chat/ToolCard.tsx" \
    "ui/src/chat/ToolGroup.tsx" \
    "ui/src/chat/TurnGroup.tsx" \
    "ui/src/chat/TurnNavigator.tsx" \
    "ui/src/chat/chat.css" \
    "ui/src/panels/SidePanel.tsx" \
    "ui/src/panels/panels.css" \
    "ui/src/settings/SettingsPanel.tsx" \
    "ui/src/settings/settings.css" \
    "ui/web.html" \
    "ui/src/web" \
    "ui/vite.config.ts" \
    "crates/core/src/web/mod.rs" \
    "crates/core/src/web/assets.rs" \
    "crates/core/src/web/page.rs" \
    "crates/core/src/web/share.rs"

printf '[P19] checking ZCode/dsh parity decision contract\n'
require_symbols "P19 decision" "data/decisions/0021-p19-zcode-dsh-ui-parity.md" \
    "ZCode" \
    "dsh" \
    "只读" \
    "prefers-reduced-motion" \
    "P19"

printf '[P19] checking desktop shell/chat/panel/settings anchors\n'
run_step "UI contract guard (check-ui-contracts.mjs)" \
    node data/acceptance/P19/check-ui-contracts.mjs

printf '[P19] checking read-only Web assets and routes\n'
require_symbols "core web asset hosting" "crates/core/src/web" \
    "ShareAssets" \
    "WEB_INDEX_FILE" \
    '"web.html"' \
    "read_asset"
require_symbols "core web SPA serving" "crates/core/src/web" \
    "SPA_CSP" \
    "script-src 'self'" \
    "connect-src 'self'" \
    "Route::Asset" \
    "index_html"
require_symbols "core web legacy fallback" "crates/core/src/web" \
    "LEGACY_CSP" \
    "render_session_html"
require_contains "core web exports assets module" \
    "crates/core/src/web/mod.rs" "mod assets;"
require_symbols "core web read-only route tests" "crates/core/src/web" \
    "wrong_token_session_and_routes_are_404" \
    "spa_asset_traversal_and_unknown_files_are_404" \
    "non_get_methods_are_405" \
    "legacy_share_is_used_when_no_build_is_available"
require_symbols "web client read-only payload" "ui/src/web" \
    "/api/session" \
    "只读" \
    "本机" \
    "executionLocation"
require_contains "web entry loads the client module" \
    "ui/web.html" "src/web/main.tsx"

printf '[P19] checking Rust formatting, lints and workspace tests\n'
run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace

printf '[P19] checking P18 regression targets\n'
run_step "P18 core hardening (regression)" \
    cargo test -p witcode-core --test p18_core
run_step "P18 runtime signal/transcript (regression)" \
    cargo test -p witcode-core --test p18_runtime
run_step "P18 embeddings (regression)" \
    cargo test -p witcode-core --test p18_embedding

printf '[P19] checking core web unit tests\n'
run_step "core/web asset/token/SPA tests" \
    cargo test -p witcode-core --lib web::

printf '[P19] checking UI tests, typecheck, build and lint\n'
require_web_tests
run_ui_step "UI unit tests (vitest run)" \
    npm test
run_ui_step "UI typecheck (tsc --noEmit)" \
    npm run typecheck
run_ui_step "UI production build (desktop + web.html)" \
    npm run build
run_ui_step "UI lint (eslint)" \
    npm run lint

printf '[P19] checking built Web artifact\n'
require_nonempty_file "desktop build entry" "ui/dist/index.html"
require_nonempty_file "multi-page Web build entry" "ui/dist/web.html"
require_contains "web build rewrites module assets" \
    "ui/dist/web.html" "assets/"
require_glob_count "web build JavaScript assets" "ui/dist/assets" "*.js" 1
require_glob_count "web build stylesheet assets" "ui/dist/assets" "*.css" 1
if grep -qF "src/web/main.tsx" "ui/dist/web.html"; then
    printf '[P19] web build still references the source entry\n' >&2
    step_failed "web build rewrites module assets"
fi
# The real-build integration test is ignored by default because it requires a
# fresh `ui/dist`; the acceptance script builds first and then opts in.
run_step "core/web serves the real Vite build" \
    cargo test -p witcode-core --lib \
    web::share::tests::real_vite_build_is_served_with_its_hashed_assets \
    -- --ignored --exact

printf '[P19] checking src-tauri and command ACL\n'
# Serial execution: runtime host and P15 loopback tests share process/port state.
run_step "src-tauri tests (serial)" \
    cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1
run_step "p4_acl (command ACL consistency)" \
    cargo test -p witcode-core --test p4_acl

printf '\n'
if [ "${#FAILED_STEPS[@]}" -ne 0 ]; then
    printf 'P19 ACCEPTANCE FAILED (%d):\n' "${#FAILED_STEPS[@]}"
    printf '  - %s\n' "${FAILED_STEPS[@]}"
    printf 'Log: %s\n' "$LOG"
    exit 1
fi

printf 'P19 ACCEPTANCE PASSED\n'
printf 'Log: %s\n' "$LOG"

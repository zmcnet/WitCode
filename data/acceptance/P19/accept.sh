#!/usr/bin/env bash
# P19 acceptance: ZCode upstream desktop UI + Rust/Tauri adapter.
# Git Bash / Linux / macOS; behaviourally equivalent to accept.ps1.
#
# Contract: data/decisions/0024-zcode-rust-baseline.md (supersedes 0021's
# hand-written facsimile). The upstream ZCode UI lives in `ui/src`, the Tauri
# adapter in `ui/app`, and Rust remains the event-log/projection/approval core.
#
# - UI unit tests, typecheck, production build (single ZCode desktop entry);
# - UI contract guard: upstream provenance, Tauri service adapter, v4
#   conversation/streaming/approval anchors, WitCode settings section, command
#   ACL and window permissions, and removed facsimile paths;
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
    "data/decisions/0024-zcode-rust-baseline.md" \
    "data/acceptance/P19/accept.sh" \
    "data/acceptance/P19/accept.ps1" \
    "data/acceptance/P19/check-ui-contracts.mjs" \
    "ui/src/Root.tsx" \
    "ui/src/styles.css" \
    "ui/src/index.ts" \
    "ui/vendor/zcode/README.md" \
    "ui/vendor/zcode/LICENSE" \
    "ui/vendor/zcode/shared/package.json" \
    "ui/vendor/zcode/services/package.json" \
    "ui/app/main.tsx" \
    "ui/app/platform.ts" \
    "ui/app/services/accessor.ts" \
    "ui/app/services/mapping.ts" \
    "ui/app/agent/service.ts" \
    "ui/app/agent/snapshot.ts" \
    "ui/app/agent/rows.ts" \
    "ui/app/agent/approval.ts" \
    "ui/app/settings/WitCodeSettingsSection.tsx" \
    "ui/vite.config.ts" \
    "crates/core/src/web/mod.rs" \
    "crates/core/src/web/assets.rs" \
    "crates/core/src/web/page.rs" \
    "crates/core/src/web/share.rs"

printf '[P19] checking ZCode upstream baseline decision contract\n'
require_symbols "P19 decision" "data/decisions/0024-zcode-rust-baseline.md" \
    "ZCode" \
    "Rust" \
    "IServiceAccessor" \
    "IPlatformService" \
    "0024"

printf '[P19] checking ZCode upstream + Tauri adapter anchors\n'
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

printf '[P19] checking UI tests, typecheck and build\n'
run_ui_step "UI unit tests (vitest run)" \
    npm test
run_ui_step "UI typecheck (tsc --noEmit)" \
    npm run typecheck
run_ui_step "UI production build (ZCode desktop UI)" \
    npm run build

printf '[P19] checking built desktop artifact\n'
require_nonempty_file "desktop build entry" "ui/dist/index.html"
require_glob_count "desktop build JavaScript assets" "ui/dist/assets" "*.js" 1
require_glob_count "desktop build stylesheet assets" "ui/dist/assets" "*.css" 1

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

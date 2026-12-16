#!/usr/bin/env bash
# P20 acceptance: S1 streaming output (desktop handoff §5, route B).
#
# Contract: data/decisions/0022-p20-streaming-output.md
# - the engine streams through a non-persistent `StreamSink` when the adapter
#   reports `streaming` and the host attaches a sink;
# - the final `message/assistant` is still written exactly once and the log
#   never contains per-token events;
# - the desktop host forwards deltas on `witcode://stream-delta` /
#   `witcode://stream-end` without adding Tauri commands;
# - the ZCode v4 adapter keeps the streaming tail in memory only and clears it
#   when the projected message, a stream end, a status change, a session switch
#   or a resync arrives;
# - the ZCode WitCode settings section exposes `streaming_enabled` (default on).
#
# Git Bash / Linux / macOS. Log: tmp/p20/accept/accept.log
set -uo pipefail

export MSYS_NO_PATHCONV=1
export MSYS2_ARG_CONV_EXCL='*'
export NO_PROXY="127.0.0.1,localhost,::1"
export no_proxy="$NO_PROXY"

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p20/accept"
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
    printf '[P20] FAIL: %s\n' "$1" >&2
}

run_step() {
    local label="$1"
    shift
    printf '[P20] %s\n' "$label"
    if "$@"; then
        printf '[P20] PASS: %s\n' "$label"
    else
        step_failed "$label"
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[P20] %s\n' "$label"
    if ( cd ui && "$@" ); then
        printf '[P20] PASS: %s\n' "$label"
    else
        step_failed "$label"
    fi
}

require_paths() {
    local missing=0
    local required
    for required in "$@"; do
        if [ ! -e "$required" ]; then
            printf '[P20] missing required path: %s\n' "$required" >&2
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
        printf '[P20] %s missing symbols:\n' "$label" >&2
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
        printf '[P20] %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        step_failed "$label"
        return 1
    fi
}

printf '[P20] acceptance started; log: %s\n' "$LOG"

printf '[P20] checking required P20 paths\n'
require_paths \
    "data/decisions/0022-p20-streaming-output.md" \
    "data/decisions/0024-zcode-rust-baseline.md" \
    "data/acceptance/P20/accept.sh" \
    "crates/engine/src/stream.rs" \
    "crates/engine/tests/p20_stream.rs" \
    "crates/engine/tests/p20_stream_adapter.rs" \
    "ui/app/agent/streamTail.ts" \
    "ui/app/agent/service.ts" \
    "ui/app/services/mapping.ts" \
    "ui/app/settings/WitCodeSettingsSection.tsx"

printf '[P20] checking decision contract\n'
require_symbols "P20 decision" "data/decisions/0022-p20-streaming-output.md" \
    "StreamSink" \
    "witcode://stream-delta" \
    "witcode://stream-end" \
    "不进日志" \
    "P20"

printf '[P20] checking engine streaming anchors\n'
require_symbols "engine stream sink" "crates/engine/src" \
    "pub trait StreamSink" \
    "on_text_delta" \
    "on_tool_args_delta" \
    "on_stream_end"
require_symbols "engine config" "crates/engine/src/config.rs" \
    "stream_sink"
require_symbols "engine uses adapter stream" "crates/engine/src/engine.rs" \
    ".stream(request" \
    "StreamEvent::TextDelta" \
    "StreamEvent::ToolCallDelta"

printf '[P20] checking host forwarding without new commands\n'
require_symbols "host stream events" "src-tauri/src/host.rs" \
    "witcode://stream-delta" \
    "witcode://stream-end" \
    "StreamSink"
if grep -qF "stream_subscribe" src-tauri/src/lib.rs; then
    printf '[P20] unexpected new Tauri command for streaming\n' >&2
    step_failed "no new streaming command"
fi

printf '[P20] checking ZCode adapter streaming tail\n'
require_symbols "v4 streaming tail" "ui/app/agent" \
    "witcode://stream-delta" \
    "witcode://stream-end" \
    "streaming"
require_symbols "v4 frame model" "ui/app/agent" \
    "assistantText"
require_symbols "settings mapping" "ui/app/services/mapping.ts" \
    "streaming_enabled"
require_contains "WitCode settings toggle" \
    "ui/app/settings/WitCodeSettingsSection.tsx" "witcode-streaming-toggle"
require_symbols "settings schema" "crates/core/src/settings/schema.rs" \
    "streaming_enabled"

printf '[P20] checking Rust formatting, lints and workspace tests\n'
run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace

printf '[P20] checking P20 streaming engine tests\n'
run_step "p20_stream (engine streaming contract)" \
    cargo test -p witcode-engine --test p20_stream
run_step "p20_stream_adapter (real adapter SSE end-to-end)" \
    cargo test -p witcode-engine --test p20_stream_adapter

printf '[P20] checking P19 regression anchors\n'
run_step "P19 core web unit tests (regression)" \
    cargo test -p witcode-core --lib web::
run_step "P19 UI contract guard (regression)" \
    node data/acceptance/P19/check-ui-contracts.mjs

printf '[P20] checking UI tests, typecheck and build\n'
run_ui_step "UI unit tests (vitest run)" \
    npm test
run_ui_step "UI typecheck (tsc --noEmit)" \
    npm run typecheck
run_ui_step "UI production build (ZCode desktop UI)" \
    npm run build

printf '[P20] checking src-tauri and command ACL\n'
run_step "src-tauri tests (serial)" \
    cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1
run_step "p4_acl (command ACL consistency)" \
    cargo test -p witcode-core --test p4_acl

printf '\n'
if [ "${#FAILED_STEPS[@]}" -ne 0 ]; then
    printf 'P20 ACCEPTANCE FAILED (%d):\n' "${#FAILED_STEPS[@]}"
    printf '  - %s\n' "${FAILED_STEPS[@]}"
    printf 'Log: %s\n' "$LOG"
    exit 1
fi

printf 'P20 ACCEPTANCE PASSED\n'
printf 'Log: %s\n' "$LOG"

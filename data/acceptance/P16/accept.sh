#!/usr/bin/env bash
# P16 外部运行时验收脚本（Git Bash / Linux / macOS），与 accept.ps1 行为等价。
# 任一步失败立即非零退出；不依赖当前工作目录；日志写 tmp/p16/d/accept/accept.log。
#
# 验收项（data/decisions/0018-p16-external-runtime.md §7-D）：
# - P16 关键路径与公共 surface（agent_runtime / runtime_host / runtime UI /
#   test/runtimes 三份描述符与 mock agent）；
# - runtime/* 事件 kind 已注册；
# - 描述符契约结构校验（id/argv/cwd/resume 模板/state_sources/screen rules）；
# - mock agent 状态与 resume 协议冒烟；
# - fmt / clippy / workspace tests 全绿；
# - p16_runtime / p16_integration 定向测试；
# - P15 插件生态回归；
# - UI vitest、typecheck、生产构建与 lint；
# - src-tauri 测试；p4_acl（新增命令后 ACL 三处一致）。
set -euo pipefail

# Git Bash rewrites path-like grep arguments; event kinds and symbols contain
# slashes (runtime/state-changed), so disable MSYS argument conversion.
export MSYS_NO_PATHCONV=1
export MSYS2_ARG_CONV_EXCL='*'

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p16/d/accept"
mkdir -p "$TMP_DIR"
LOG="$TMP_DIR/accept.log"
: >"$LOG"

exec > >(tee -a "$LOG") 2>&1

if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
fi

run_step() {
    local label="$1"
    shift
    printf '[P16] %s\n' "$label"
    if ! "$@"; then
        printf '[P16] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[P16] %s\n' "$label"
    if ! ( cd ui && "$@" ); then
        printf '[P16] FAILED: %s\n' "$label" >&2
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
        printf '[P16] FAILED: missing required paths:\n' >&2
        printf '  - %s\n' "${missing[@]}" >&2
        exit 1
    fi
}

require_symbols() {
    local label="$1"
    local root="$2"
    shift 2
    local failures=()
    local expected
    for expected in "$@"; do
        if ! grep -RqsF "$expected" "$root"; then
            failures+=("$expected")
        fi
    done
    if [ "${#failures[@]}" -ne 0 ]; then
        printf '[P16] FAILED: %s missing expected symbols:\n' "$label" >&2
        printf '  - %s\n' "${failures[@]}" >&2
        exit 1
    fi
}

require_contains() {
    local label="$1"
    local path="$2"
    local needle="$3"
    if ! grep -qF -- "$needle" "$path"; then
        printf '[P16] FAILED: %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        exit 1
    fi
}

printf '[P16] checking required P16 paths\n'
require_paths \
    "data/decisions/0018-p16-external-runtime.md" \
    "data/acceptance/P16/accept.sh" \
    "data/acceptance/P16/accept.ps1" \
    "data/acceptance/P16/check-descriptors.mjs" \
    "crates/core/src/agent_runtime" \
    "crates/core/tests/p16_runtime.rs" \
    "crates/core/tests/p16_integration.rs" \
    "test/runtimes/README.md" \
    "test/runtimes/claude-code/descriptor.json" \
    "test/runtimes/codex/descriptor.json" \
    "test/runtimes/generic/descriptor.json" \
    "test/runtimes/mock-agent.ps1" \
    "test/runtimes/mock-agent.cmd" \
    "src-tauri/src/runtime_host.rs" \
    "src-tauri/src/lib.rs" \
    "ui/src/runtime" \
    "ui/src/panels/SidePanel.tsx"

printf '[P16] checking agent_runtime core surface\n'
require_symbols "agent runtime" "crates/core/src/agent_runtime" \
    "AgentRuntimeDescriptor" \
    "DetectSpec" \
    "LaunchSpec" \
    "ResumeSpec" \
    "StateSource" \
    "StateSignal" \
    "RuntimeDecision" \
    "RuntimeStatus" \
    "explain"
if ! grep -qF "pub mod agent_runtime" crates/core/src/lib.rs; then
    printf '[P16] FAILED: lib.rs does not export the agent_runtime module\n' >&2
    exit 1
fi
require_contains "resume placeholder" \
    "crates/core/src/agent_runtime/descriptor.rs" "{session_ref}"

printf '[P16] checking runtime fixtures are self-authored and contract-shaped\n'
node data/acceptance/P16/check-descriptors.mjs .
if grep -Rqis "anthropic\.com\|openai\.com\|You are Claude\|You are Codex" test/runtimes; then
    printf '[P16] FAILED: fixtures must not copy external prompts or endpoints\n' >&2
    exit 1
fi
if ! grep -qF '{session_ref}' test/runtimes/claude-code/descriptor.json \
    || ! grep -qF '{session_ref}' test/runtimes/codex/descriptor.json \
    || ! grep -qF '{session_ref}' test/runtimes/generic/descriptor.json; then
    printf '[P16] FAILED: every resume template must include {session_ref}\n' >&2
    exit 1
fi

printf '[P16] checking mock agent state/resume protocol\n'
MOCK_IN="$TMP_DIR/mock-in.txt"
printf 'hello\nexit\n' >"$MOCK_IN"
if command -v powershell >/dev/null 2>&1 || command -v pwsh >/dev/null 2>&1; then
    PS_BIN="powershell"
    command -v pwsh >/dev/null 2>&1 && PS_BIN="pwsh"
    MOCK_OUT="$("$PS_BIN" -NoProfile -ExecutionPolicy Bypass \
        -File test/runtimes/mock-agent.ps1 --resume mock-ref-1 <"$MOCK_IN")"
    for expected in \
        "[resume] session_ref=mock-ref-1" \
        "[state] working" \
        "[echo] hello" \
        "[state] blocked" \
        "[state] idle"
    do
        if ! grep -qF -- "$expected" <<<"$MOCK_OUT"; then
            printf '[P16] FAILED: mock agent output missing "%s"\n' "$expected" >&2
            printf '%s\n' "$MOCK_OUT" >&2
            exit 1
        fi
    done
    MOCK_BAD="$("$PS_BIN" -NoProfile -ExecutionPolicy Bypass \
        -File test/runtimes/mock-agent.ps1 --resume forged-session <"$MOCK_IN")"
    if ! grep -qF "[resume] unavailable session_ref=forged-session" <<<"$MOCK_BAD"; then
        printf '[P16] FAILED: mock agent did not report a forged resume ref\n' >&2
        exit 1
    fi
else
    printf '[P16] warning: powershell/pwsh not found; skipping mock agent smoke\n'
fi

printf '[P16] checking runtime event kinds are registered\n'
for kind in \
    "runtime/started" \
    "runtime/exited" \
    "runtime/state-changed" \
    "runtime/output" \
    "runtime/send_blocked" \
    "runtime/resumed" \
    "runtime/resume_unavailable"
do
    if ! grep -RqsF "$kind" crates/core/src/events; then
        printf '[P16] FAILED: event kind is not registered: %s\n' "$kind" >&2
        exit 1
    fi
done

printf '[P16] checking Tauri commands\n'
for command in \
    "runtime_descriptors" \
    "runtime_detect" \
    "runtime_launch" \
    "runtime_send_text" \
    "runtime_output" \
    "runtime_close" \
    "runtime_state" \
    "runtime_sessions" \
    "runtime_resume" \
    "runtime_pin"
do
    if ! grep -RqsF "$command" src-tauri/src; then
        printf '[P16] FAILED: Tauri command is not wired: %s\n' "$command" >&2
        exit 1
    fi
done

printf '[P16] checking UI contracts\n'
require_contains "runtime tab" "ui/src/panels/SidePanel.tsx" "RuntimePanel"
for command in \
    "runtime_descriptors" \
    "runtime_launch" \
    "runtime_send_text" \
    "runtime_output" \
    "runtime_close" \
    "runtime_state" \
    "runtime_resume" \
    "runtime_pin"
do
    if ! grep -RqsF "$command" ui/src/runtime; then
        printf '[P16] FAILED: UI runtime API does not call %s\n' "$command" >&2
        exit 1
    fi
done
require_symbols "runtime UI read-only label" "ui/src/runtime" "只读"
require_symbols "runtime UI approval gate" "ui/src/runtime" "审批"

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "P16 descriptor/arbitration integration" \
    cargo test -p witcode-core --test p16_runtime
run_step "P16 fixture integration" \
    cargo test -p witcode-core --test p16_integration
run_step "P15 plugin integration (regression)" \
    cargo test -p witcode-core --test p15_plugin
run_step "P15 MCP integration (regression)" \
    cargo test -p witcode-core --test p15_mcp
run_step "P15 profile integration (regression)" \
    cargo test -p witcode-core --test p15_profile
# Serial execution: runtime host and P15 loopback tests share process/port state.
run_step "src-tauri tests (runtime/plugin/slot/mcp/share commands)" \
    cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1
run_ui_step "UI unit tests (vitest run)" \
    npm test
run_ui_step "UI typecheck (tsc --noEmit)" \
    npm run typecheck
run_ui_step "UI production build (tsc + vite build)" \
    npm run build
run_ui_step "UI lint (eslint)" \
    npm run lint
run_step "p4_acl (command ACL consistency)" \
    cargo test -p witcode-core --test p4_acl

printf 'P16 ACCEPTANCE PASSED\n'

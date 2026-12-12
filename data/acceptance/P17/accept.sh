#!/usr/bin/env bash
# P17 插件隔离验收脚本（Git Bash / Linux / macOS），与 accept.ps1 行为等价。
# 任一步失败立即非零退出；不依赖当前工作目录；日志写 tmp/p17/d/accept/accept.log。
#
# 验收项（data/decisions/0019-p17-plugin-isolation.md §8-D）：
# - P17 关键路径与公共 surface（core plugin_host / Tauri 命令 / UI 隔离区 /
#   test/plugins/echo-host fixture / data/PLUGIN-ISOLATION.md）；
# - plugin/host_* 事件 kind 已注册；
# - echo-host 清单契约与 JSON-RPC 协议冒烟（initialize/call/subscribe/严格 schema/crash）；
# - fmt / clippy / workspace tests 全绿；
# - p17_host / p17_integration 定向测试；
# - P15 插件生态与 P16 外部运行时回归；
# - UI vitest、typecheck、生产构建与 lint；
# - src-tauri 测试；p4_acl（新增命令后 ACL 三处一致）。
set -euo pipefail

# Git Bash rewrites path-like grep arguments; event kinds and symbols contain
# slashes (plugin/host_started), so disable MSYS argument conversion.
export MSYS_NO_PATHCONV=1
export MSYS2_ARG_CONV_EXCL='*'

# P15/P17 local mock servers bind 127.0.0.1. Keep loopback out of any system
# or corporate proxy so the MCP HTTP/web-share tests exercise the local socket.
export NO_PROXY="127.0.0.1,localhost,::1"
export no_proxy="$NO_PROXY"

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p17/d/accept"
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
    printf '[P17] %s\n' "$label"
    if ! "$@"; then
        printf '[P17] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[P17] %s\n' "$label"
    if ! ( cd ui && "$@" ); then
        printf '[P17] FAILED: %s\n' "$label" >&2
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
        printf '[P17] FAILED: missing required paths:\n' >&2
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
        printf '[P17] FAILED: %s missing expected symbols:\n' "$label" >&2
        printf '  - %s\n' "${failures[@]}" >&2
        exit 1
    fi
}

require_contains() {
    local label="$1"
    local path="$2"
    local needle="$3"
    if ! grep -qF -- "$needle" "$path"; then
        printf '[P17] FAILED: %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        exit 1
    fi
}

printf '[P17] checking required P17 paths\n'
require_paths \
    "data/decisions/0019-p17-plugin-isolation.md" \
    "data/PLUGIN-ISOLATION.md" \
    "data/acceptance/P17/accept.sh" \
    "data/acceptance/P17/accept.ps1" \
    "data/acceptance/P17/check-echo-host.mjs" \
    "test/plugins/echo-host/plugin.json" \
    "test/plugins/echo-host/host.mjs" \
    "test/plugins/echo-host/README.md" \
    "crates/core/src/plugin_host" \
    "crates/core/tests/p17_host.rs" \
    "crates/core/tests/p17_integration.rs" \
    "src-tauri/src/plugin_host.rs" \
    "src-tauri/src/lib.rs" \
    "ui/src/plugins" \
    "ui/src/panels/SidePanel.tsx"

printf '[P17] checking core plugin_host surface\n'
require_symbols "core plugin host" "crates/core/src/plugin_host" \
    "PluginHost" \
    "HostState" \
    "Crashed" \
    "Unavailable" \
    "PluginTrustTier" \
    "DeclarativeInProcess" \
    "ExecutableSandboxed" \
    "Transport" \
    "InvalidProtocol" \
    "Timeout" \
    "initialize" \
    "capability/call" \
    "capability/subscribe" \
    "shutdown"
if ! grep -qF "pub mod plugin_host" crates/core/src/lib.rs; then
    printf '[P17] FAILED: lib.rs does not export the plugin_host module\n' >&2
    exit 1
fi
require_contains "sandbox fail-closed error" \
    "crates/core/src/plugin_host/mod.rs" "Unavailable"
require_contains "single-instance restart path" \
    "crates/core/src/plugin_host/host.rs" "restart"

printf '[P17] checking plugin/host_* event kinds are registered\n'
for kind in \
    "plugin/host_started" \
    "plugin/host_crashed" \
    "plugin/host_stopped" \
    "plugin/host_unavailable" \
    "plugin/host_message"
do
    if ! grep -RqsF "$kind" crates/core/src/events; then
        printf '[P17] FAILED: event kind is not registered: %s\n' "$kind" >&2
        exit 1
    fi
done

printf '[P17] checking Tauri commands\n'
for command in \
    "plugin_host_status" \
    "plugin_host_start" \
    "plugin_host_stop" \
    "plugin_host_restart" \
    "plugin_host_call"
do
    if ! grep -RqsF "$command" src-tauri/src; then
        printf '[P17] FAILED: Tauri command is not wired: %s\n' "$command" >&2
        exit 1
    fi
done

printf '[P17] checking UI isolation contracts\n'
require_contains "plugin panel" "ui/src/panels/SidePanel.tsx" "PluginPanel"
for command in \
    "plugin_host_status" \
    "plugin_host_start" \
    "plugin_host_stop" \
    "plugin_host_restart" \
    "plugin_host_call"
do
    if ! grep -RqsF "$command" ui/src/plugins; then
        printf '[P17] FAILED: UI plugin isolation API does not call %s\n' "$command" >&2
        exit 1
    fi
done
require_symbols "plugin isolation UI" "ui/src/plugins" \
    "隔离" \
    "崩溃"
require_symbols "plugin isolation UI state labels" "ui/src/plugins" \
    "HostState" \
    "ExecutableSandboxed" \
    "DeclarativeInProcess"

printf '[P17] checking echo-host manifest and JSON-RPC protocol\n'
node data/acceptance/P17/check-echo-host.mjs .

printf '[P17] checking migration guide covers mandatory topics\n'
for needle in \
    "extension.main" \
    "capability/call" \
    "capability/subscribe" \
    "shutdown" \
    "沙箱" \
    "崩溃" \
    "签名只是" \
    "fs/shell" \
    "Unavailable"
do
    if ! grep -qF -- "$needle" data/PLUGIN-ISOLATION.md; then
        printf '[P17] FAILED: docs are missing topic "%s"\n' "$needle" >&2
        exit 1
    fi
done
if grep -qin "签名.*验证\|发布者信任链" data/PLUGIN-ISOLATION.md \
    && ! grep -qF "不做签名验证" data/PLUGIN-ISOLATION.md; then
    printf '[P17] FAILED: docs must state that signatures are labels, not verification\n' >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "P17 host protocol integration" \
    cargo test -p witcode-core --test p17_host
run_step "P17 fixture integration" \
    cargo test -p witcode-core --test p17_integration
run_step "P15 plugin integration (regression)" \
    cargo test -p witcode-core --test p15_plugin
run_step "P15 MCP integration (regression)" \
    cargo test -p witcode-core --test p15_mcp
run_step "P15 profile integration (regression)" \
    cargo test -p witcode-core --test p15_profile
run_step "P16 runtime integration (regression)" \
    cargo test -p witcode-core --test p16_runtime
run_step "P16 fixture integration (regression)" \
    cargo test -p witcode-core --test p16_integration
# Serial execution: runtime host and P15 loopback tests share process/port state.
run_step "src-tauri tests (plugin host/isolation commands)" \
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

printf 'P17 ACCEPTANCE PASSED\n'

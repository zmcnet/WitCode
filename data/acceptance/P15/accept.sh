#!/usr/bin/env bash
# P15 插件生态 + Web 只读端验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/p15/d/accept/accept.log。
#
# 验收项（data/decisions/0017-p15-plugin-ecosystem-web.md §9）：
# - P15 关键路径与公共 surface（plugin_market / gateway / audit / trust /
#   mcp / web / 三份 Profile / web_endpoint / Tauri / UI）；
# - plugin/*、mcp/*、web/* 事件 kind 已注册；
# - fmt / clippy / workspace tests 全绿；
# - p15_plugin / p15_mcp / p15_profile 定向集成测试；
# - P14 partner/memory 与 H1 定向回归、engine、src-tauri 独立 crate；
# - UI vitest、typecheck、生产构建与 lint；
# - p4_acl（新增命令后 ACL 三处一致）。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p15/d/accept"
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
    printf '[P15] %s\n' "$label"
    if ! "$@"; then
        printf '[P15] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[P15] %s\n' "$label"
    if ! ( cd ui && "$@" ); then
        printf '[P15] FAILED: %s\n' "$label" >&2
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
        printf '[P15] FAILED: missing required paths:\n' >&2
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
        printf '[P15] FAILED: %s missing expected symbols:\n' "$label" >&2
        printf '  - %s\n' "${failures[@]}" >&2
        exit 1
    fi
}

require_contains() {
    local label="$1"
    local path="$2"
    local needle="$3"
    if ! grep -qF -- "$needle" "$path"; then
        printf '[P15] FAILED: %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        exit 1
    fi
}

printf '[P15] checking required P15 paths\n'
require_paths \
    "data/decisions/0017-p15-plugin-ecosystem-web.md" \
    "crates/core/src/plugin_market" \
    "crates/core/src/plugin/gateway" \
    "crates/core/src/plugin/audit.rs" \
    "crates/core/src/plugin/grants.rs" \
    "crates/core/src/plugin/trust.rs" \
    "crates/core/src/mcp" \
    "crates/core/src/web" \
    "crates/core/tests/p15_plugin.rs" \
    "crates/core/tests/p15_mcp.rs" \
    "crates/core/tests/p15_profile.rs" \
    "test/profiles/codex/profile.json" \
    "test/profiles/zcode/profile.json" \
    "test/profiles/dsh/profile.json" \
    "plugins/web-endpoint/plugin.json" \
    "src-tauri/src/lib.rs" \
    "src-tauri/src/plugin_host.rs" \
    "ui/src/plugins/PluginPanel.tsx" \
    "ui/src/plugins/PluginPanel.test.tsx" \
    "ui/src/plugins/InstallForm.tsx" \
    "ui/src/plugins/GrantDialog.tsx" \
    "ui/src/plugins/Slots.tsx" \
    "ui/src/plugins/api.ts" \
    "ui/src/plugins/types.ts" \
    "ui/src/panels/SidePanel.tsx" \
    "ui/src/panels/SidePanel.test.tsx" \
    "ui/src/settings/ShareSection.tsx" \
    "ui/src/settings/ShareSection.test.tsx" \
    "ui/src/settings/share.ts" \
    "ui/src/settings/SettingsPanel.tsx" \
    "data/acceptance/P15/accept.sh" \
    "data/acceptance/P15/accept.ps1"

printf '[P15] checking plugin market core surface\n'
require_symbols "plugin market" "crates/core/src/plugin_market" \
    "PluginInstaller" \
    "InstalledPlugin" \
    "IndexPlugin" \
    "install_from_index" \
    "trust_plugin" \
    "uninstall" \
    "consent"
if ! grep -qF "pub mod plugin_market" crates/core/src/lib.rs; then
    printf '[P15] FAILED: lib.rs does not export the plugin_market module\n' >&2
    exit 1
fi

printf '[P15] checking capability gateway / audit / grants / trust\n'
require_symbols "plugin gateway" "crates/core/src/plugin/gateway" \
    "CapabilityGateway" \
    "CapabilityKind" \
    "CapabilityDef" \
    "ReadOnlyHost" \
    "slot_render"
require_symbols "plugin audit" "crates/core/src/plugin/audit.rs" \
    "PluginAuditLog"
require_symbols "plugin grants" "crates/core/src/plugin/grants.rs" \
    "PluginGrants" \
    "sessions_full_access" \
    "notifications" \
    "ui_slots" \
    "mcp"
require_symbols "plugin trust" "crates/core/src/plugin/trust.rs" \
    "WorkspaceTrust" \
    "Pending" \
    "Trusted"

printf '[P15] checking MCP core surface\n'
require_symbols "mcp core" "crates/core/src/mcp" \
    "McpServerDecl" \
    "McpTransportDecl" \
    "McpInstallRegistry" \
    "McpClient" \
    "McpTool" \
    "allowed_tools" \
    "declaration_digest" \
    "env_keys"
if ! grep -qF "pub mod mcp" crates/core/src/lib.rs; then
    printf '[P15] FAILED: lib.rs does not export the mcp module\n' >&2
    exit 1
fi

printf '[P15] checking read-only web share core surface\n'
require_symbols "web core" "crates/core/src/web" \
    "ReadOnlyShare" \
    "ShareInfo" \
    "ShareStatus" \
    "ShareContent" \
    "execution_location" \
    "/api/session"
if ! grep -qF "pub mod web" crates/core/src/lib.rs; then
    printf '[P15] FAILED: lib.rs does not export the web module\n' >&2
    exit 1
fi

printf '[P15] checking restrict-only profile validation\n'
require_contains "restrict-only schema" \
    "crates/core/src/profile/schema.rs" "restrict_only"
require_contains "restrict-only validation" \
    "crates/core/src/profile/validate.rs" "restrict_only"

printf '[P15] checking plugin/mcp/web event kinds are registered\n'
for kind in \
    "plugin/installed" \
    "plugin/updated" \
    "plugin/uninstalled" \
    "plugin/enabled" \
    "plugin/disabled" \
    "plugin/trusted" \
    "plugin/consent_required" \
    "plugin/audit" \
    "plugin/call" \
    "plugin/subscribe" \
    "mcp/installed" \
    "mcp/confirmed" \
    "mcp/removed" \
    "web/share_started" \
    "web/share_stopped"
do
    if ! grep -RqsF "$kind" crates/core/src/events; then
        printf '[P15] FAILED: event kind is not registered: %s\n' "$kind" >&2
        exit 1
    fi
done

printf '[P15] checking Tauri commands\n'
for command in \
    "plugin_index_list" \
    "plugin_install" \
    "plugin_list" \
    "plugin_trust" \
    "plugin_set_grants" \
    "plugin_enable" \
    "plugin_disable" \
    "plugin_uninstall" \
    "plugin_update" \
    "slot_list" \
    "slot_render" \
    "plugin_call" \
    "plugin_subscribe" \
    "plugin_unsubscribe" \
    "mcp_install" \
    "mcp_confirm" \
    "mcp_list" \
    "mcp_remove" \
    "web_share_start" \
    "web_share_stop" \
    "web_share_status"
do
    if ! grep -RqsF "$command" src-tauri/src; then
        printf '[P15] FAILED: Tauri command is not wired: %s\n' "$command" >&2
        exit 1
    fi
done

printf '[P15] checking UI contracts\n'
require_contains "plugin tab" "ui/src/panels/SidePanel.tsx" "PluginPanel"
require_contains "plugin install command" "ui/src/plugins/api.ts" "plugin_install"
require_contains "plugin index command" "ui/src/plugins/api.ts" "plugin_index_list"
require_contains "plugin list command" "ui/src/plugins/api.ts" "plugin_list"
require_contains "plugin trust command" "ui/src/plugins/api.ts" "plugin_trust"
require_contains "plugin grants command" "ui/src/plugins/api.ts" "plugin_set_grants"
require_contains "slot list command" "ui/src/plugins/api.ts" "slot_list"
require_contains "slot render command" "ui/src/plugins/api.ts" "slot_render"
require_contains "grant dialog" "ui/src/plugins/GrantDialog.tsx" "sessionsFullAccess"
require_contains "safe markdown slot renderer" "ui/src/plugins/Slots.tsx" "MarkdownText"
require_contains "web share start command" "ui/src/settings/share.ts" "web_share_start"
require_contains "web share stop command" "ui/src/settings/share.ts" "web_share_stop"
require_contains "web share status command" "ui/src/settings/share.ts" "web_share_status"
require_contains "web share settings page" "ui/src/settings/SettingsPanel.tsx" "ShareSection"
require_contains "local read-only label" "ui/src/settings/ShareSection.tsx" "本机"
require_contains "read-only label" "ui/src/settings/ShareSection.tsx" "只读"
require_contains "web endpoint plugin" "plugins/web-endpoint/plugin.json" "web_endpoint"

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "P15 plugin integration" \
    cargo test -p witcode-core --test p15_plugin
run_step "P15 MCP integration" \
    cargo test -p witcode-core --test p15_mcp
run_step "P15 profile integration" \
    cargo test -p witcode-core --test p15_profile
run_step "P14 partner integration (regression)" \
    cargo test -p witcode-core --test p14_partner
run_step "P14 memory integration (regression)" \
    cargo test -p witcode-core --test p14_memory
run_step "H1 Anthropic adapter integration (regression)" \
    cargo test -p witcode-llm --test h1_anthropic
run_step "H1 settings store integration (regression)" \
    cargo test -p witcode-core --test h1_settings
run_step "H1 encrypted secrets integration (regression)" \
    cargo test -p witcode-core --test h1_secrets
run_step "H1 engine in-process E2E (regression)" \
    cargo test -p witcode-engine --test h1_engine
run_step "engine tests (plugin/profile wiring)" \
    cargo test -p witcode-engine
# Serial execution: the P15 MCP HTTP mock and share server bind loopback
# ports, and the parallel test runner occasionally races localhost startup.
run_step "src-tauri tests (plugin/slot/mcp/share commands)" \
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

printf 'P15 ACCEPTANCE PASSED\n'

#!/usr/bin/env bash
# P18 交付后硬化验收脚本（Git Bash / Linux / macOS），与 accept.ps1 行为等价。
# 任一步失败立即非零退出；不依赖当前工作目录；日志写 tmp/p18/d/accept/accept.log。
#
# 验收项（data/decisions/0020-p18-hardening.md §1–§7、§8-D）：
# - P18 关键路径与公开契约（session meta.updated_at / 插件 grants 持久化 /
#   本地 HMAC 签名标签 / runtime hook+OSC 与 transcript 持久化 / 真实 embedding /
#   UI 设置与来源徽章 / 本验收脚本）；
# - P18 核心回归：workspace tests + p18_core / p18_runtime / p18_embedding；
# - H1–P17 定向回归：h1_settings/h1_secrets、p12_recall、p14_memory、
#   p15_plugin/p15_mcp/p15_profile、p16_runtime/p16_integration、
#   p17_host/p17_integration；
# - UI vitest、typecheck、生产构建与 lint；
# - src-tauri 测试（串行）；p4_acl（命令 ACL 三处一致）。
set -euo pipefail

# Git Bash rewrites path-like grep arguments; symbols/events contain slashes.
export MSYS_NO_PATHCONV=1
export MSYS2_ARG_CONV_EXCL='*'

# P18 mock embedding/loopback tests bind 127.0.0.1. Keep loopback out of any
# system or corporate proxy so local sockets are exercised directly.
export NO_PROXY="127.0.0.1,localhost,::1"
export no_proxy="$NO_PROXY"

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p18/d/accept"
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
    printf '[P18] %s\n' "$label"
    if ! "$@"; then
        printf '[P18] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[P18] %s\n' "$label"
    if ! ( cd ui && "$@" ); then
        printf '[P18] FAILED: %s\n' "$label" >&2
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
        printf '[P18] FAILED: missing required paths:\n' >&2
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
        printf '[P18] FAILED: %s missing expected symbols:\n' "$label" >&2
        printf '  - %s\n' "${failures[@]}" >&2
        exit 1
    fi
}

require_contains() {
    local label="$1"
    local path="$2"
    local needle="$3"
    if ! grep -qF -- "$needle" "$path"; then
        printf '[P18] FAILED: %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        exit 1
    fi
}

printf '[P18] checking required P18 paths\n'
require_paths \
    "data/decisions/0020-p18-hardening.md" \
    "data/acceptance/P18/accept.sh" \
    "data/acceptance/P18/accept.ps1" \
    "crates/core/tests/p18_core.rs" \
    "crates/core/tests/p18_runtime.rs" \
    "crates/core/tests/p18_embedding.rs" \
    "crates/llm/src/embeddings.rs" \
    "crates/core/src/session/log.rs" \
    "crates/core/src/plugin_market/installer.rs" \
    "crates/core/src/settings/schema.rs" \
    "crates/engine/src/memory.rs" \
    "src-tauri/src/runtime_host.rs" \
    "src-tauri/src/lib.rs" \
    "ui/src/settings/types.ts" \
    "ui/src/settings/ProvidersSection.tsx" \
    "ui/src/plugins/types.ts" \
    "ui/src/plugins/PluginPanel.tsx" \
    "ui/src/plugins/GrantDialog.tsx" \
    "ui/src/runtime/types.ts" \
    "ui/src/runtime/RuntimePanel.tsx"

printf '[P18] checking session meta.updated_at hardening\n'
require_symbols "session append touch" "crates/core/src/session/log.rs" \
    "updated_at" \
    "touch"

printf '[P18] checking plugin grants persistence and local HMAC signatures\n'
require_symbols "plugin market hardening" "crates/core/src/plugin_market" \
    "grants" \
    "set_grants" \
    "signature" \
    "signature_algorithm" \
    "signature_label" \
    "integrity_ok" \
    "hmac-sha256-local" \
    "signing.key"
require_contains "installed record keeps grants" \
    "crates/core/src/plugin_market/installer.rs" "grants"
require_contains "installed record keeps signature label" \
    "crates/core/src/plugin_market/installer.rs" "signature_label"

printf '[P18] checking real embedding contract\n'
require_contains "provider embedding model field" \
    "crates/core/src/settings/schema.rs" "embedding_model"
require_contains "openai-compatible embeddings endpoint" \
    "crates/llm/src/embeddings.rs" "/v1/embeddings"
require_symbols "memory runtime embedder wiring" "crates/engine/src/memory.rs" \
    "set_embedder" \
    "embedding_unavailable"
if ! grep -qF "pub mod embeddings" crates/llm/src/lib.rs; then
    printf '[P18] FAILED: llm lib.rs does not export the embeddings module\n' >&2
    exit 1
fi

printf '[P18] checking runtime hook/OSC signals and transcript persistence\n'
require_symbols "runtime signal sources" "crates/core/src/agent_runtime" \
    "Hook" \
    "Osc"
require_symbols "Tauri runtime signal command" "src-tauri/src" \
    "runtime_ingest_signal"
require_symbols "runtime transcript persistence" "src-tauri/src/runtime_host.rs" \
    "transcripts" \
    "rotate" \
    "seq"
require_symbols "OSC escape prefix" "crates/core/src/agent_runtime" "1337"

printf '[P18] checking UI P18 contracts\n'
require_contains "settings type carries embedding model" \
    "ui/src/settings/types.ts" "embedding_model"
require_contains "provider form exposes embedding model" \
    "ui/src/settings/ProvidersSection.tsx" "Embedding 模型（可选）"
require_symbols "plugin signature/integrity UI" "ui/src/plugins" \
    "signatureLabel" \
    "signatureAlgorithm" \
    "integrityOk" \
    "完整性失败" \
    "重启后保留"
require_symbols "runtime source labels" "ui/src/runtime" \
    "hook: 'Hook'" \
    "osc: 'OSC'" \
    "runtime-status-source-hook" \
    "runtime-status-source-osc"

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "P18 core hardening tests" \
    cargo test -p witcode-core --test p18_core
run_step "P18 runtime signal/transcript tests" \
    cargo test -p witcode-core --test p18_runtime
run_step "P18 embedding tests" \
    cargo test -p witcode-core --test p18_embedding
run_step "H1 settings (regression)" \
    cargo test -p witcode-core --test h1_settings
run_step "H1 secrets (regression)" \
    cargo test -p witcode-core --test h1_secrets
run_step "P12 recall (regression)" \
    cargo test -p witcode-core --test p12_recall
run_step "P14 memory (regression)" \
    cargo test -p witcode-core --test p14_memory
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
run_step "P17 host protocol integration (regression)" \
    cargo test -p witcode-core --test p17_host
run_step "P17 fixture integration (regression)" \
    cargo test -p witcode-core --test p17_integration
# Serial execution: runtime host and P15 loopback tests share process/port state.
run_step "src-tauri tests (runtime/plugin signal commands)" \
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

printf 'P18 ACCEPTANCE PASSED\n'

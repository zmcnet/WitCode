#!/usr/bin/env bash
# P14 伙伴 + 记忆验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/p14/d/accept/accept.log。
#
# 验收项（data/decisions/0016-p14-partner-memory-contract.md §5）：
# - P14 关键路径与公共 surface（partner/memory core、engine、tools、Tauri、UI）；
# - partner/consulted 与 memory/* 事件 kind 已注册；
# - fmt / clippy / workspace tests 全绿；
# - p14_partner / p14_memory 定向集成测试；
# - H1 定向回归、engine、src-tauri 独立 crate；
# - UI vitest、typecheck、生产构建与 lint；
# - p4_acl（新增命令后 ACL 三处一致）。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p14/d/accept"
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
    printf '[P14] %s\n' "$label"
    if ! "$@"; then
        printf '[P14] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

run_ui_step() {
    local label="$1"
    shift
    printf '[P14] %s\n' "$label"
    if ! ( cd ui && "$@" ); then
        printf '[P14] FAILED: %s\n' "$label" >&2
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
        printf '[P14] FAILED: missing required paths:\n' >&2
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
        printf '[P14] FAILED: %s missing expected symbols:\n' "$label" >&2
        printf '  - %s\n' "${failures[@]}" >&2
        exit 1
    fi
}

require_contains() {
    local label="$1"
    local path="$2"
    local needle="$3"
    if ! grep -qF -- "$needle" "$path"; then
        printf '[P14] FAILED: %s (%s) does not contain "%s"\n' \
            "$label" "$path" "$needle" >&2
        exit 1
    fi
}

printf '[P14] checking required P14 paths\n'
require_paths \
    "data/decisions/0016-p14-partner-memory-contract.md" \
    "crates/core/src/partner" \
    "crates/core/src/memory" \
    "crates/core/tests/p14_partner.rs" \
    "crates/core/tests/p14_memory.rs" \
    "crates/engine/src/memory.rs" \
    "crates/engine/src/partner.rs" \
    "crates/tools/src/memory.rs" \
    "src-tauri/src/lib.rs" \
    "ui/src/partner/PartnerPanel.tsx" \
    "ui/src/partner/PartnerPanel.test.tsx" \
    "ui/src/partner/api.ts" \
    "ui/src/memory/MemoryPanel.tsx" \
    "ui/src/memory/MemoryPanel.test.tsx" \
    "ui/src/memory/api.ts" \
    "ui/src/panels/SidePanel.tsx" \
    "ui/src/panels/SidePanel.test.tsx" \
    "ui/src/settings/GeneralSection.tsx" \
    "ui/src/settings/GeneralSection.test.tsx" \
    "ui/src/settings/types.ts" \
    "data/acceptance/P14/accept.sh" \
    "data/acceptance/P14/accept.ps1"

printf '[P14] checking partner core surface\n'
require_symbols "partner core" "crates/core/src/partner" \
    "PartnerBroker" \
    "PartnerRegistry" \
    "evaluate_quorum" \
    "validate_result" \
    "ProjectionBudget" \
    "ConsultEnvelope" \
    "PartnerConsultResult"
if ! grep -qF "pub mod partner" crates/core/src/lib.rs; then
    printf '[P14] FAILED: lib.rs does not export the partner module\n' >&2
    exit 1
fi

printf '[P14] checking memory core surface\n'
require_symbols "memory core" "crates/core/src/memory" \
    "MemoryStore" \
    "MemoryPolicy" \
    "MemoryCandidate" \
    "MemoryRecord" \
    "HashedEmbedder" \
    "build_injection" \
    "forget_scope" \
    "supersede"
if ! grep -qF "pub mod memory" crates/core/src/lib.rs; then
    printf '[P14] FAILED: lib.rs does not export the memory module\n' >&2
    exit 1
fi

printf '[P14] checking engine/tools integration\n'
require_symbols "engine memory runtime" "crates/engine/src/memory.rs" \
    "MemoryRuntime"
require_symbols "engine partner caller" "crates/engine/src/partner.rs" \
    "PartnerCaller"
require_symbols "memory tool" "crates/tools/src/memory.rs" \
    "memory_write"

printf '[P14] checking partner/memory event kinds are registered\n'
for kind in \
    "partner/consulted" \
    "memory/extracted" \
    "memory/confirmed" \
    "memory/superseded" \
    "memory/forgotten" \
    "memory/retrieved" \
    "memory/injected" \
    "memory/policy"
do
    if ! grep -RqsF "$kind" crates/core/src/events; then
        printf '[P14] FAILED: event kind is not registered: %s\n' "$kind" >&2
        exit 1
    fi
done

printf '[P14] checking Tauri commands\n'
for command in \
    "partner_list" \
    "partner_consult" \
    "partner_panels" \
    "memory_list" \
    "memory_candidates" \
    "memory_add" \
    "memory_confirm" \
    "memory_reject" \
    "memory_forget" \
    "memory_forget_scope" \
    "memory_recall" \
    "memory_set_policy" \
    "memory_set_incognito"
do
    if ! grep -RqsF "$command" src-tauri/src; then
        printf '[P14] FAILED: Tauri command is not wired: %s\n' "$command" >&2
        exit 1
    fi
done

printf '[P14] checking UI contracts\n'
require_contains "partner tab" "ui/src/panels/SidePanel.tsx" "PartnerPanel"
require_contains "memory tab" "ui/src/panels/SidePanel.tsx" "MemoryPanel"
require_contains "partner consult command" "ui/src/partner/api.ts" "partner_consult"
require_contains "partner history command" "ui/src/partner/api.ts" "partner_panels"
require_contains "memory incognito command" "ui/src/memory/api.ts" "memory_set_incognito"
require_contains "memory policy settings field" "ui/src/settings/types.ts" "memory_policy"
require_contains "memory policy form" "ui/src/settings/GeneralSection.tsx" "settings-memory-extract"
require_contains "memory policy in Rust settings" \
    "crates/core/src/settings/schema.rs" "memory_policy"

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "P14 partner integration" \
    cargo test -p witcode-core --test p14_partner
run_step "P14 memory integration" \
    cargo test -p witcode-core --test p14_memory
run_step "H1 Anthropic adapter integration (regression)" \
    cargo test -p witcode-llm --test h1_anthropic
run_step "H1 settings store integration (regression)" \
    cargo test -p witcode-core --test h1_settings
run_step "H1 encrypted secrets integration (regression)" \
    cargo test -p witcode-core --test h1_secrets
run_step "H1 engine in-process E2E (regression)" \
    cargo test -p witcode-engine --test h1_engine
run_step "engine tests (memory/partner wiring)" \
    cargo test -p witcode-engine
run_step "src-tauri tests (partner/memory commands)" \
    cargo test --manifest-path src-tauri/Cargo.toml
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

printf 'P14 ACCEPTANCE PASSED\n'

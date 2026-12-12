#!/usr/bin/env bash
# P13 预算 + MVP 端到端验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p13/e2e/。
#
# 验收项（data/decisions/0013-p13-budget-contract.md §6、SPEC §14 M3）：
# - core/budget 公共 surface（UsageRecord/账本/预留/50-70-100 阶梯/OTel）；
# - budget/model 事件 kind 已注册；
# - 真实仓库 read→edit→test→fix→pass（P7 demo）；
# - mvp_e2e：预算硬顶、Profile 切换、审批绕过、崩溃恢复、压缩 recall、Windows 沙箱；
# - p13_budget / p13_failover、P11/P12 关键测试、P8/P9 回归；
# - fmt / clippy / workspace test 全绿。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p13/e2e/accept"
mkdir -p "$TMP_DIR"

if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
fi

run_step() {
    local label="$1"
    shift
    printf '[P13] %s\n' "$label"
    if ! "$@"; then
        printf '[P13] FAILED: %s\n' "$label" >&2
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
        printf '[P13] FAILED: missing required paths:\n' >&2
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
        printf '[P13] FAILED: %s missing expected symbols:\n' "$label" >&2
        printf '  - %s\n' "${failures[@]}" >&2
        exit 1
    fi
}

printf '[P13] checking required P13 paths\n'
require_paths \
    "crates/core/src/budget" \
    "crates/core/tests/mvp_e2e.rs" \
    "crates/core/tests/p13_budget.rs" \
    "crates/core/tests/p13_failover.rs" \
    "crates/core/tests/p11_recovery.rs" \
    "crates/core/tests/p11_checkpoint.rs" \
    "crates/core/tests/p12_context.rs" \
    "crates/core/tests/p12_recall.rs" \
    "crates/core/tests/p12_long_session.rs" \
    "crates/sandbox/tests/p10_security.rs" \
    "test/profiles/codex/profile.json" \
    "test/demos/read-edit-test/run.sh"

printf '[P13] checking budget module surface\n'
require_symbols "budget module" "crates/core/src/budget" \
    "BudgetGuard" \
    "BudgetLimits" \
    "BudgetAction" \
    "BudgetEstimate" \
    "Reservation" \
    "ReservationStatus" \
    "UsageLedger" \
    "MemoryUsageLedger" \
    "UsageRecord" \
    "SpanAttributes"
if ! grep -RqsF "pub mod budget" crates/core/src/lib.rs; then
    printf '[P13] FAILED: lib.rs does not export the budget module\n' >&2
    exit 1
fi

printf '[P13] checking budget/model event kinds are registered\n'
for kind in \
    "budget/reserved" \
    "budget/released" \
    "budget/settled" \
    "budget/exhausted" \
    "budget/action" \
    "model/downgraded" \
    "model/failover"
do
    if ! grep -RqsF "$kind" crates/core/src/events; then
        printf '[P13] FAILED: event kind is not registered: %s\n' "$kind" >&2
        exit 1
    fi
done

printf '[P13] checking codex Profile fixture\n'
if ! grep -qsF '"codex"' test/profiles/codex/profile.json; then
    printf '[P13] FAILED: codex profile fixture is missing its id\n' >&2
    exit 1
fi
for expected in "\"tool_declarations\"" "\"loop_policy\"" "\"approval_policy\""; do
    if ! grep -qsF "$expected" test/profiles/codex/profile.json; then
        printf '[P13] FAILED: codex profile fixture missing %s\n' "$expected" >&2
        exit 1
    fi
done

printf '[P13] checking sandbox surface and conditional Windows provider\n'
require_symbols "sandbox crate" "crates/sandbox/src" \
    "SandboxPolicy" \
    "SandboxProvider" \
    "ExecutionWorld" \
    "SandboxError::Unavailable"
if [ ! -d "crates/sandbox/src/windows" ]; then
    printf '[P13] FAILED: Windows sandbox provider module is missing\n' >&2
    exit 1
fi
if ! grep -RqsF "WindowsSandboxProvider" crates/sandbox/src/windows; then
    printf '[P13] FAILED: WindowsSandboxProvider is missing\n' >&2
    exit 1
fi

printf '[P13] checking mvp_e2e scenario coverage\n'
require_symbols "mvp_e2e" "crates/core/tests/mvp_e2e.rs" \
    "budget_hard_cap_moves_allow_notify_degrade_stop" \
    "subagent_reservations_settle_release_and_never_orphan" \
    "codex_profile_loads_and_switches_on_next_user_message" \
    "always_ask_and_deny_rules_cannot_be_bypassed" \
    "open_claim_is_recovered_and_orphans_are_settled_once" \
    "small_context_prepare_offloads_and_recalls_exactly" \
    "windows_workspace_write_denies_outside_write_or_reports_unavailable"

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "P7 real-repository read/edit/test demo" \
    bash test/demos/read-edit-test/run.sh
run_step "MVP in-process E2E (budget/profile/approval/recovery/compaction/sandbox)" \
    cargo test -p witcode-core --test mvp_e2e
run_step "P13 budget ladder and failover chain" \
    cargo test -p witcode-core --test p13_budget --test p13_failover
run_step "P11 crash recovery and checkpoint" \
    cargo test -p witcode-core --test p11_recovery --test p11_checkpoint
run_step "P12 context compaction, recall and long session" \
    cargo test -p witcode-core --test p12_context --test p12_recall --test p12_long_session
run_step "P8 Profile load/switch and P9 approval bypass regressions" \
    cargo test -p witcode-core --test p8_profile --test p8_switch --test p9_bypass
run_step "P10 Windows sandbox security (conditional, fail-closed)" \
    cargo test -p witcode-sandbox --test p10_security

printf 'MVP ACCEPTANCE PASSED\n'

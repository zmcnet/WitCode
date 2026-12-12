# P13 预算 + MVP 端到端验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p13/e2e/。
#
# 验收项（data/decisions/0013-p13-budget-contract.md §6、SPEC §14 M3）：
# - core/budget 公共 surface（UsageRecord/账本/预留/50-70-100 阶梯/OTel）；
# - budget/model 事件 kind 已注册；
# - 真实仓库 read→edit→test→fix→pass（P7 demo）；
# - mvp_e2e：预算硬顶、Profile 切换、审批绕过、崩溃恢复、压缩 recall、Windows 沙箱；
# - p13_budget / p13_failover、P11/P12 关键测试、P8/P9 回归；
# - fmt / clippy / workspace test 全绿。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p13/e2e/accept"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $CargoBin = Join-Path $HOME ".cargo/bin"
    if (Test-Path -LiteralPath (Join-Path $CargoBin "cargo.exe")) {
        $env:PATH = "$CargoBin;$env:PATH"
    }
}

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P13] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P13] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

function Get-TreeText {
    param([Parameter(Mandatory = $true)][string]$Path)
    $source = Get-ChildItem -LiteralPath $Path -Recurse -File |
        ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
    return ($source -join "`n")
}

function Assert-Paths {
    param([string[]]$Required)
    $Missing = @()
    foreach ($Path in $Required) {
        if (-not (Test-Path -LiteralPath $Path)) {
            $Missing += $Path
        }
    }
    if ($Missing.Count -ne 0) {
        Write-Host "[P13] FAILED: missing required paths:" -ForegroundColor Red
        foreach ($Path in $Missing) {
            Write-Host "  - $Path" -ForegroundColor Red
        }
        exit 1
    }
}

function Assert-Symbols {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Text,
        [string[]]$Expected
    )
    $Failures = @()
    foreach ($Symbol in $Expected) {
        if (-not $Text.Contains($Symbol)) {
            $Failures += $Symbol
        }
    }
    if ($Failures.Count -ne 0) {
        Write-Host "[P13] FAILED: $Label missing expected symbols:" -ForegroundColor Red
        foreach ($Symbol in $Failures) {
            Write-Host "  - $Symbol" -ForegroundColor Red
        }
        exit 1
    }
}

Write-Host "[P13] checking required P13 paths"
Assert-Paths @(
    "crates/core/src/budget",
    "crates/core/tests/mvp_e2e.rs",
    "crates/core/tests/p13_budget.rs",
    "crates/core/tests/p13_failover.rs",
    "crates/core/tests/p11_recovery.rs",
    "crates/core/tests/p11_checkpoint.rs",
    "crates/core/tests/p12_context.rs",
    "crates/core/tests/p12_recall.rs",
    "crates/core/tests/p12_long_session.rs",
    "crates/sandbox/tests/p10_security.rs",
    "test/profiles/codex/profile.json",
    "test/demos/read-edit-test/run.ps1"
)

Write-Host "[P13] checking budget module surface"
$BudgetRaw = Get-TreeText "crates/core/src/budget"
Assert-Symbols "budget module" $BudgetRaw @(
    "BudgetGuard",
    "BudgetLimits",
    "BudgetAction",
    "BudgetEstimate",
    "Reservation",
    "ReservationStatus",
    "UsageLedger",
    "MemoryUsageLedger",
    "UsageRecord",
    "SpanAttributes"
)
$CoreLibRaw = Get-Content -LiteralPath "crates/core/src/lib.rs" -Raw
if (-not $CoreLibRaw.Contains("pub mod budget")) {
    Write-Host "[P13] FAILED: lib.rs does not export the budget module" -ForegroundColor Red
    exit 1
}

Write-Host "[P13] checking budget/model event kinds are registered"
$EventsRaw = Get-TreeText "crates/core/src/events"
foreach ($Kind in @(
        "budget/reserved",
        "budget/released",
        "budget/settled",
        "budget/exhausted",
        "budget/action",
        "model/downgraded",
        "model/failover"
    )) {
    if (-not $EventsRaw.Contains($Kind)) {
        Write-Host "[P13] FAILED: event kind is not registered: $Kind" -ForegroundColor Red
        exit 1
    }
}

Write-Host "[P13] checking codex Profile fixture"
$ProfileRaw = Get-Content -LiteralPath "test/profiles/codex/profile.json" -Raw
if (-not $ProfileRaw.Contains('"codex"')) {
    Write-Host "[P13] FAILED: codex profile fixture is missing its id" -ForegroundColor Red
    exit 1
}
foreach ($Expected in @('"tool_declarations"', '"loop_policy"', '"approval_policy"')) {
    if (-not $ProfileRaw.Contains($Expected)) {
        Write-Host "[P13] FAILED: codex profile fixture missing $Expected" -ForegroundColor Red
        exit 1
    }
}

Write-Host "[P13] checking sandbox surface and conditional Windows provider"
$SandboxRaw = Get-TreeText "crates/sandbox/src"
Assert-Symbols "sandbox crate" $SandboxRaw @(
    "SandboxPolicy",
    "SandboxProvider",
    "ExecutionWorld",
    "SandboxError::Unavailable"
)
if (-not (Test-Path -LiteralPath "crates/sandbox/src/windows")) {
    Write-Host "[P13] FAILED: Windows sandbox provider module is missing" -ForegroundColor Red
    exit 1
}
if (-not $SandboxRaw.Contains("WindowsSandboxProvider")) {
    Write-Host "[P13] FAILED: WindowsSandboxProvider is missing" -ForegroundColor Red
    exit 1
}

Write-Host "[P13] checking mvp_e2e scenario coverage"
$MvpRaw = Get-Content -LiteralPath "crates/core/tests/mvp_e2e.rs" -Raw
Assert-Symbols "mvp_e2e" $MvpRaw @(
    "budget_hard_cap_moves_allow_notify_degrade_stop",
    "subagent_reservations_settle_release_and_never_orphan",
    "codex_profile_loads_and_switches_on_next_user_message",
    "always_ask_and_deny_rules_cannot_be_bypassed",
    "open_claim_is_recovered_and_orphans_are_settled_once",
    "small_context_prepare_offloads_and_recalls_exactly",
    "windows_workspace_write_denies_outside_write_or_reports_unavailable"
)

Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
Invoke-Step "P7 real-repository read/edit/test demo" "powershell" @(
    "-NoProfile",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    "test/demos/read-edit-test/run.ps1"
)
Invoke-Step "MVP in-process E2E (budget/profile/approval/recovery/compaction/sandbox)" "cargo" @(
    "test", "-p", "witcode-core", "--test", "mvp_e2e"
)
Invoke-Step "P13 budget ladder and failover chain" "cargo" @(
    "test", "-p", "witcode-core", "--test", "p13_budget", "--test", "p13_failover"
)
Invoke-Step "P11 crash recovery and checkpoint" "cargo" @(
    "test", "-p", "witcode-core", "--test", "p11_recovery", "--test", "p11_checkpoint"
)
Invoke-Step "P12 context compaction, recall and long session" "cargo" @(
    "test", "-p", "witcode-core", "--test", "p12_context", "--test", "p12_recall", "--test", "p12_long_session"
)
Invoke-Step "P8 Profile load/switch and P9 approval bypass regressions" "cargo" @(
    "test", "-p", "witcode-core", "--test", "p8_profile", "--test", "p8_switch", "--test", "p9_bypass"
)
Invoke-Step "P10 Windows sandbox security (conditional, fail-closed)" "cargo" @(
    "test", "-p", "witcode-sandbox", "--test", "p10_security"
)

Write-Host "MVP ACCEPTANCE PASSED"

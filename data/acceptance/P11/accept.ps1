# P11 崩溃恢复 + checkpoint 验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p11/accept/。
#
# 验收项（data/decisions/0011-p11-recovery-contract.md §1–§4）：
# - core/recovery 与 core/checkpoint 公共 surface 存在；
# - write-ahead claim、孤儿结算、resume token/epoch、checkpoint/restore/fork 测试通过；
# - p11_recovery / p11_checkpoint 集成测试通过；
# - fmt / clippy / workspace test 全绿。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p11/accept"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P11] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P11] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Write-Host "[P11] checking required P11 paths"
$RequiredPaths = @(
    "crates/core/src/recovery",
    "crates/core/src/checkpoint",
    "crates/core/tests/p11_recovery.rs",
    "crates/core/tests/p11_checkpoint.rs"
)
$Missing = @()
foreach ($Required in $RequiredPaths) {
    if (-not (Test-Path -LiteralPath $Required)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P11] FAILED: missing required P11 paths:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P11] checking recovery module surface"
$RecoverySource = Get-ChildItem -LiteralPath "crates/core/src/recovery" -Recurse -File |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
$RecoveryRaw = $RecoverySource -join "`n"
$RecoverySymbols = @(
    "TurnClaim",
    "ClaimState",
    "RecoveryManager",
    "RecoveryReport",
    "ResumeTicket",
    "ResumeOutcome",
    "issue_resume_token",
    "resume_with_token"
)
$RecoveryFailures = @()
foreach ($Expected in $RecoverySymbols) {
    if (-not $RecoveryRaw.Contains($Expected)) {
        $RecoveryFailures += $Expected
    }
}
if ($RecoveryFailures.Count -ne 0) {
    Write-Host "[P11] FAILED: recovery module missing expected symbols:" -ForegroundColor Red
    foreach ($Expected in $RecoveryFailures) {
        Write-Host "  - $Expected" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P11] checking checkpoint module surface"
$CheckpointSource = Get-ChildItem -LiteralPath "crates/core/src/checkpoint" -Recurse -File |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
$CheckpointRaw = $CheckpointSource -join "`n"
$CheckpointSymbols = @(
    "CheckpointManager",
    "Checkpoint",
    "RestoreOutcome",
    "PathConflict"
)
$CheckpointFailures = @()
foreach ($Expected in $CheckpointSymbols) {
    if (-not $CheckpointRaw.Contains($Expected)) {
        $CheckpointFailures += $Expected
    }
}
if ($CheckpointFailures.Count -ne 0) {
    Write-Host "[P11] FAILED: checkpoint module missing expected symbols:" -ForegroundColor Red
    foreach ($Expected in $CheckpointFailures) {
        Write-Host "  - $Expected" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P11] checking recovery and checkpoint are exported and wired"
$CoreSource = Get-ChildItem -LiteralPath "crates/core/src" -Recurse -File |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
$CoreRaw = $CoreSource -join "`n"
if (-not $CoreRaw.Contains("pub mod recovery")) {
    Write-Host "[P11] FAILED: lib.rs does not export recovery module" -ForegroundColor Red
    exit 1
}
if (-not $CoreRaw.Contains("pub mod checkpoint")) {
    Write-Host "[P11] FAILED: lib.rs does not export checkpoint module" -ForegroundColor Red
    exit 1
}
if (-not $CoreRaw.Contains("checkpoint/restored")) {
    Write-Host "[P11] FAILED: checkpoint/restored event kind is not emitted anywhere" -ForegroundColor Red
    exit 1
}
if (-not $RecoveryRaw.Contains("session/resumed")) {
    Write-Host "[P11] FAILED: recovery does not append session/resumed" -ForegroundColor Red
    exit 1
}

Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
Invoke-Step "cargo test -p witcode-core --test p11_recovery --test p11_checkpoint" "cargo" @("test", "-p", "witcode-core", "--test", "p11_recovery", "--test", "p11_checkpoint")

Write-Host "P11 ACCEPTANCE PASSED"

# P9 审批契约 + UX 验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p9/bypass/。
#
# 说明：P9 由 A/B/C/D 四路并行开发。核心审批模块（A/B）与 UI 卡片（C）
# 未全部落地时，可设 $env:P9_ALLOW_PARTIAL=1 只跑已就绪部分；脚本会打印
# PARTIAL，不能当作最终验收通过。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p9/bypass"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P9] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P9] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Write-Host "[P9] checking required P9 paths"
$RequiredPaths = @(
    "crates/core/src/approval/mod.rs",
    "crates/core/tests/p9_bypass.rs"
)
$Missing = @()
foreach ($Required in $RequiredPaths) {
    if (-not (Test-Path -LiteralPath $Required)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P9] FAILED: missing required core paths:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P9] checking approval closed-set surface"
$ApprovalSource = Get-ChildItem -LiteralPath "crates/core/src/approval" -Recurse -File |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
$ApprovalRaw = $ApprovalSource -join "`n"
$ExpectedSymbols = @(
    "ApprovalOutcome",
    "ApprovalDecision",
    "ApprovalRequest",
    "ApprovalPolicy",
    "always_ask",
    "args_hash"
)
$ApprovalFailures = @()
foreach ($Expected in $ExpectedSymbols) {
    if (-not $ApprovalRaw.Contains($Expected)) {
        $ApprovalFailures += $Expected
    }
}
if ($ApprovalFailures.Count -ne 0) {
    Write-Host "[P9] FAILED: approval module missing expected symbols:" -ForegroundColor Red
    foreach ($Expected in $ApprovalFailures) {
        Write-Host "  - $Expected" -ForegroundColor Red
    }
    exit 1
}

$Partial = $false
if (-not (Test-Path -LiteralPath "ui/src/approval") -or
    -not (Test-Path -LiteralPath "ui/src/lib/approvalIntent.ts" -PathType Leaf)) {
    if ($env:P9_ALLOW_PARTIAL -eq "1") {
        Write-Host "[P9] WAITING: UI approval components (owner C) not present"
        $Partial = $true
    } else {
        Write-Host "[P9] FAILED: missing required UI paths: ui/src/approval, ui/src/lib/approvalIntent.ts" -ForegroundColor Red
        Write-Host "[P9] hint: set `$env:P9_ALLOW_PARTIAL=1 to run core checks while C is in flight" -ForegroundColor Red
        exit 1
    }
}

Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
Invoke-Step "cargo test -p witcode-core --test p9_bypass" "cargo" @("test", "-p", "witcode-core", "--test", "p9_bypass")

if (-not $Partial) {
    if (-not (Test-Path -LiteralPath "ui/node_modules" -PathType Container)) {
        Invoke-Step "npm --prefix ui ci" "npm" @("--prefix", "ui", "ci")
    }
    Invoke-Step "npm --prefix ui run test" "npm" @("--prefix", "ui", "run", "test")
    Invoke-Step "npm --prefix ui run lint" "npm" @("--prefix", "ui", "run", "lint")
    Invoke-Step "npm --prefix ui run typecheck" "npm" @("--prefix", "ui", "run", "typecheck")
    Invoke-Step "npm --prefix ui run build" "npm" @("--prefix", "ui", "run", "build")
} else {
    Write-Host "[P9] SKIPPED: UI test/lint/typecheck/build (owner C, waiting)"
}

if ($Partial) {
    Write-Host "[P9] WAITING: UI approval components are not ready (owner C)"
    Write-Host "P9 PARTIAL PASSED (core only)"
} else {
    Write-Host "P9 ACCEPTANCE PASSED"
}

# P8 Engine Profile + 切换验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p8/codex/。
#
# 说明：P8 由 A/B/C/D 四路并行开发。D 的集成交付先落地 p8_profile；
# C 的 p8_switch 尚未就绪时，可用 $env:P8_ALLOW_PARTIAL=1 只跑 p8_profile
# 并输出等待项（退出码 0，但打印 PARTIAL，不能当作最终验收通过）。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p8/codex"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P8] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P8] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Write-Host "[P8] checking required P8 paths"
$RequiredPaths = @(
    "crates/core/src/profile",
    "crates/core/tests/p8_profile.rs",
    "test/profiles/codex/profile.json"
)
$Missing = @()
foreach ($Required in $RequiredPaths) {
    if (-not (Test-Path -LiteralPath $Required)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P8] FAILED: missing required paths:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}
$Partial = $false
if (-not (Test-Path -LiteralPath "crates/core/tests/p8_switch.rs" -PathType Leaf)) {
    if ($env:P8_ALLOW_PARTIAL -eq "1") {
        Write-Host "[P8] WAITING: crates/core/tests/p8_switch.rs (owner C) not present"
        $Partial = $true
    } else {
        Write-Host "[P8] FAILED: missing required path: crates/core/tests/p8_switch.rs" -ForegroundColor Red
        Write-Host "[P8] hint: set `$env:P8_ALLOW_PARTIAL=1 to run p8_profile only while C is in flight" -ForegroundColor Red
        exit 1
    }
}

Write-Host "[P8] checking codex profile fixture"
$Profile = "test/profiles/codex/profile.json"
$ExpectedEntries = @(
    '"id": "codex"',
    '"source": "built-in"',
    '"system_prompt_segments"',
    '"tool_declarations"',
    '"injection_target": "meta_user"',
    '"max_rounds": "infinite"',
    '"mode": "on-request"',
    '"exec_command"',
    '"write_stdin"',
    '"apply_patch"',
    '"update_plan"',
    '"view_image"',
    '"request_permissions"',
    '"no_tool_calls"'
)
$ProfileFailures = @()
$ProfileRaw = Get-Content -LiteralPath $Profile -Raw
foreach ($Expected in $ExpectedEntries) {
    if (-not $ProfileRaw.Contains($Expected)) {
        $ProfileFailures += $Expected
    }
}
if ($ProfileFailures.Count -ne 0) {
    Write-Host "[P8] FAILED: codex profile missing expected entries:" -ForegroundColor Red
    foreach ($Expected in $ProfileFailures) {
        Write-Host "  - $Expected" -ForegroundColor Red
    }
    exit 1
}

Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
Invoke-Step "cargo test -p witcode-core --test p8_profile" "cargo" @("test", "-p", "witcode-core", "--test", "p8_profile")
if (-not $Partial) {
    Invoke-Step "cargo test -p witcode-core --test p8_switch" "cargo" @("test", "-p", "witcode-core", "--test", "p8_switch")
} else {
    Write-Host "[P8] SKIPPED: p8_switch (owner C, waiting)"
}

if ($Partial) {
    Write-Host "[P8] WAITING: p8_switch integration test is not ready (owner C)"
    Write-Host "P8 PARTIAL PASSED (p8_profile only)"
} else {
    Write-Host "P8 ACCEPTANCE PASSED"
}

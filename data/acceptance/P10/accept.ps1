# P10 沙箱 + 执行世界验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p10/security/。
#
# 验收项（data/decisions/0010-p10-sandbox-contract.md §6）：
# - 沙箱策略/能力/confine/ExecutionWorld 公共 surface 存在；
# - Windows provider（受限令牌 + capability SID ACL）模块存在；
# - 写入意图门已接入 core/tools；
# - p10_security / p10_write_gate 通过；
# - fmt / clippy / workspace test 全绿。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p10/security"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P10] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P10] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Write-Host "[P10] checking required P10 paths"
$RequiredPaths = @(
    "crates/sandbox/src/lib.rs",
    "crates/sandbox/tests/p10_security.rs",
    "crates/tools/tests/p10_write_gate.rs"
)
$Missing = @()
foreach ($Required in $RequiredPaths) {
    if (-not (Test-Path -LiteralPath $Required)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P10] FAILED: missing required P10 paths:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P10] checking sandbox module surface"
$SandboxSource = Get-ChildItem -LiteralPath "crates/sandbox/src" -Recurse -File |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
$SandboxRaw = $SandboxSource -join "`n"
$ExpectedSymbols = @(
    "SandboxMode",
    "SandboxPolicy",
    "SandboxProviderCapabilities",
    "SandboxProvider",
    "ConfinedArgv",
    "SandboxError",
    "ExecutionWorld",
    "ExecOutcome"
)
$SandboxFailures = @()
foreach ($Expected in $ExpectedSymbols) {
    if (-not $SandboxRaw.Contains($Expected)) {
        $SandboxFailures += $Expected
    }
}
if ($SandboxFailures.Count -ne 0) {
    Write-Host "[P10] FAILED: sandbox module missing expected symbols:" -ForegroundColor Red
    foreach ($Expected in $SandboxFailures) {
        Write-Host "  - $Expected" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P10] checking Windows provider and write-intent gate"
$WindowsProvider = (Test-Path -LiteralPath "crates/sandbox/src/windows" -PathType Container) -or
    ($SandboxRaw.Contains("cfg(windows)"))
if (-not $WindowsProvider) {
    Write-Host "[P10] FAILED: Windows sandbox provider module is missing" -ForegroundColor Red
    exit 1
}
$CoreSource = Get-ChildItem -LiteralPath "crates/core/src" -Recurse -File |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
if (-not (($CoreSource -join "`n").Contains("WriteIntent"))) {
    Write-Host "[P10] FAILED: core fs_pipeline has no WriteIntent gate" -ForegroundColor Red
    exit 1
}
$ToolsSource = Get-ChildItem -LiteralPath "crates/tools/src" -Recurse -File |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
if (-not (($ToolsSource -join "`n").Contains("ExecutionWorld"))) {
    Write-Host "[P10] FAILED: tools shell execution is not wired through ExecutionWorld" -ForegroundColor Red
    exit 1
}

Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
Invoke-Step "cargo test -p witcode-sandbox" "cargo" @("test", "-p", "witcode-sandbox")
Invoke-Step "cargo test -p witcode-sandbox --test p10_security" "cargo" @("test", "-p", "witcode-sandbox", "--test", "p10_security")
Invoke-Step "cargo test -p witcode-tools --test p10_write_gate" "cargo" @("test", "-p", "witcode-tools", "--test", "p10_write_gate")

Write-Host "P10 ACCEPTANCE PASSED"

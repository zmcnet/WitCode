# P5 Loop + 终止策略验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p5/edge/。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p5/edge"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P5] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P5] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Write-Host "[P5] checking required P5 files"
$RequiredFiles = @(
    "crates/core/src/agent_loop/mod.rs"
)
$Missing = @()
foreach ($Required in $RequiredFiles) {
    if (-not (Test-Path -LiteralPath $Required -PathType Leaf)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P5] FAILED: missing required files:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Invoke-Step -Label "cargo fmt --all -- --check" -Command "cargo" -Arguments @("fmt", "--all", "--", "--check")
Invoke-Step -Label "cargo clippy --workspace --all-targets -- -D warnings" -Command "cargo" -Arguments @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step -Label "cargo test --workspace" -Command "cargo" -Arguments @("test", "--workspace")

if (Test-Path -LiteralPath "crates/core/tests/p5_loop.rs" -PathType Leaf) {
    Invoke-Step -Label "cargo test -p witcode-core --test p5_loop --test p5_edge" -Command "cargo" -Arguments @("test", "-p", "witcode-core", "--test", "p5_loop", "--test", "p5_edge")
}
else {
    Write-Host "[P5] PENDING: crates/core/tests/p5_loop.rs not ready; running p5_edge only"
    Invoke-Step -Label "cargo test -p witcode-core --test p5_edge" -Command "cargo" -Arguments @("test", "-p", "witcode-core", "--test", "p5_edge")
}

Write-Host "P5 ACCEPTANCE PASSED"

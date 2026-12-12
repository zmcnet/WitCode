# P3 插件系统 v0 验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P3] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P3] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Invoke-Step -Label "cargo fmt --all -- --check" -Command "cargo" -Arguments @("fmt", "--all", "--", "--check")
Invoke-Step -Label "cargo clippy --workspace --all-targets -- -D warnings" -Command "cargo" -Arguments @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step -Label "cargo test --workspace" -Command "cargo" -Arguments @("test", "--workspace")

if (Test-Path -LiteralPath "crates/core/tests/p3_plugin.rs" -PathType Leaf) {
    Invoke-Step -Label "cargo test -p witcode-core --test p3_plugin --test p3_negative" -Command "cargo" -Arguments @("test", "-p", "witcode-core", "--test", "p3_plugin", "--test", "p3_negative")
}
else {
    Write-Host "[P3] p3_plugin integration test not present (P3-C pending); running p3_negative only"
    Invoke-Step -Label "cargo test -p witcode-core --test p3_negative" -Command "cargo" -Arguments @("test", "-p", "witcode-core", "--test", "p3_negative")
}

Write-Host "[P3] checking required plugin and fixture files"
$RequiredFiles = @(
    "plugins/hello/plugin.json",
    "test/fixtures/plugins/unknown-keys/plugin.json"
)
$Missing = @()
foreach ($Required in $RequiredFiles) {
    if (-not (Test-Path -LiteralPath $Required -PathType Leaf)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P3] FAILED: missing required files:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Write-Host "P3 ACCEPTANCE PASSED"

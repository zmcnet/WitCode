# P4 桌面壳 + 投影 + 最小 UI 验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 窗口冒烟（window_smoke.ps1）是可选脚本，默认不在本脚本中调用。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P4] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P4] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Invoke-Step -Label "cargo fmt --all -- --check" -Command "cargo" -Arguments @("fmt", "--all", "--", "--check")
Invoke-Step -Label "cargo clippy --workspace --all-targets -- -D warnings" -Command "cargo" -Arguments @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step -Label "cargo test --workspace" -Command "cargo" -Arguments @("test", "--workspace")
Invoke-Step -Label "cargo test -p witcode-core --test p4_e2e --test p4_acl" -Command "cargo" -Arguments @("test", "-p", "witcode-core", "--test", "p4_e2e", "--test", "p4_acl")

if (-not (Test-Path -LiteralPath "ui/node_modules" -PathType Container)) {
    Invoke-Step -Label "npm --prefix ui ci" -Command "npm" -Arguments @("--prefix", "ui", "ci")
}
Invoke-Step -Label "npm --prefix ui run test" -Command "npm" -Arguments @("--prefix", "ui", "run", "test")
Invoke-Step -Label "npm --prefix ui run lint" -Command "npm" -Arguments @("--prefix", "ui", "run", "lint")
Invoke-Step -Label "npm --prefix ui run typecheck" -Command "npm" -Arguments @("--prefix", "ui", "run", "typecheck")
Invoke-Step -Label "npm --prefix ui run build" -Command "npm" -Arguments @("--prefix", "ui", "run", "build")

Write-Host "[P4] checking required P4 files"
$RequiredFiles = @(
    "crates/core/src/projection/mod.rs",
    "crates/core/tests/p4_e2e.rs",
    "crates/core/tests/p4_acl.rs",
    "src-tauri/src/lib.rs",
    "src-tauri/build.rs",
    "src-tauri/capabilities/default.json",
    "ui/src/lib/projection.ts",
    "ui/package.json"
)
$Missing = @()
foreach ($Required in $RequiredFiles) {
    if (-not (Test-Path -LiteralPath $Required -PathType Leaf)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P4] FAILED: missing required files:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Write-Host "P4 ACCEPTANCE PASSED"

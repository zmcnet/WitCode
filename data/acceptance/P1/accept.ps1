# P1 工程基线验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P1] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P1] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Invoke-Step -Label "cargo fmt --all -- --check" -Command "cargo" -Arguments @("fmt", "--all", "--", "--check")
Invoke-Step -Label "cargo clippy --workspace --all-targets -- -D warnings" -Command "cargo" -Arguments @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step -Label "cargo test --workspace" -Command "cargo" -Arguments @("test", "--workspace")
Invoke-Step -Label "cargo fmt --manifest-path src-tauri/Cargo.toml -- --check" -Command "cargo" -Arguments @("fmt", "--manifest-path", "src-tauri/Cargo.toml", "--", "--check")
Invoke-Step -Label "cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings" -Command "cargo" -Arguments @("clippy", "--manifest-path", "src-tauri/Cargo.toml", "--all-targets", "--", "-D", "warnings")
Invoke-Step -Label "cargo check --manifest-path src-tauri/Cargo.toml" -Command "cargo" -Arguments @("check", "--manifest-path", "src-tauri/Cargo.toml")

if (-not (Test-Path -LiteralPath "ui/node_modules")) {
    Invoke-Step -Label "npm --prefix ui ci" -Command "npm" -Arguments @("--prefix", "ui", "ci")
}
Invoke-Step -Label "npm --prefix ui run lint" -Command "npm" -Arguments @("--prefix", "ui", "run", "lint")
Invoke-Step -Label "npm --prefix ui run build" -Command "npm" -Arguments @("--prefix", "ui", "run", "build")

Write-Host "P1 ACCEPTANCE PASSED"

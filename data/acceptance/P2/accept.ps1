# P2 事件总线 + 会话日志验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖 Node。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P2] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P2] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Invoke-Step -Label "cargo fmt --all -- --check" -Command "cargo" -Arguments @("fmt", "--all", "--", "--check")
Invoke-Step -Label "cargo clippy --workspace --all-targets -- -D warnings" -Command "cargo" -Arguments @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step -Label "cargo test --workspace" -Command "cargo" -Arguments @("test", "--workspace")
Invoke-Step -Label "cargo test -p witcode-core --test p2_replay --test p2_crash" -Command "cargo" -Arguments @("test", "-p", "witcode-core", "--test", "p2_replay", "--test", "p2_crash")

Write-Host "[P2] checking test/fixtures required files"
$RequiredFixtures = @(
    "test/fixtures/README.md",
    "test/fixtures/generate.mjs",
    "test/fixtures/events-golden.jsonl",
    "test/fixtures/golden-expected.json",
    "test/fixtures/events-corrupt.jsonl"
)
$Missing = @()
foreach ($Fixture in $RequiredFixtures) {
    if (-not (Test-Path -LiteralPath $Fixture -PathType Leaf)) {
        $Missing += $Fixture
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P2] FAILED: missing fixture files:" -ForegroundColor Red
    foreach ($Fixture in $Missing) {
        Write-Host "  - $Fixture" -ForegroundColor Red
    }
    exit 1
}

Write-Host "P2 ACCEPTANCE PASSED"

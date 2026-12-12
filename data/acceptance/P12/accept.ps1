# P12 压缩 + 输出安全验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p12/accept/。
#
# 验收项（data/decisions/0012-p12-context-contract.md §1–§9）：
# - core/context 与 core/recall 公共 surface 存在（policy/L0/L1/L2/L3/artifact/recall）；
# - context/* 事件 kind 已注册；
# - p12_context / p12_recall / p12_long_session 集成测试通过；
# - 20 万 token 长会话压缩后小于窗口、exact 输出可逐字节 recall、cache_break 有估算；
# - fmt / clippy / workspace test 全绿。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p12/accept"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P12] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P12] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

function Get-TreeText {
    param([Parameter(Mandatory = $true)][string]$Path)
    $source = Get-ChildItem -LiteralPath $Path -Recurse -File |
        ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
    return ($source -join "`n")
}

Write-Host "[P12] checking required P12 paths"
$RequiredPaths = @(
    "crates/core/src/context",
    "crates/core/src/recall",
    "crates/core/tests/p12_context.rs",
    "crates/core/tests/p12_recall.rs",
    "crates/core/tests/p12_long_session.rs"
)
$Missing = @()
foreach ($Required in $RequiredPaths) {
    if (-not (Test-Path -LiteralPath $Required)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P12] FAILED: missing required P12 paths:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P12] checking context module surface"
$ContextRaw = Get-TreeText "crates/core/src/context"
$ContextSymbols = @(
    "ContextPolicy",
    "ContextState",
    "ContextSummary",
    "PreparedContext",
    "Summarizer",
    "SnapshotProvider",
    "cache_break",
    "hysteresis"
)
$ContextFailures = @()
foreach ($Expected in $ContextSymbols) {
    if (-not $ContextRaw.Contains($Expected)) {
        $ContextFailures += $Expected
    }
}
if ($ContextFailures.Count -ne 0) {
    Write-Host "[P12] FAILED: context module missing expected symbols:" -ForegroundColor Red
    foreach ($Expected in $ContextFailures) {
        Write-Host "  - $Expected" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P12] checking recall module surface"
$RecallRaw = Get-TreeText "crates/core/src/recall"
$RecallSymbols = @(
    "ArtifactStore",
    "ArtifactRef",
    "parse_ref",
    "get_range"
)
$RecallFailures = @()
foreach ($Expected in $RecallSymbols) {
    if (-not $RecallRaw.Contains($Expected)) {
        $RecallFailures += $Expected
    }
}
if ($RecallFailures.Count -ne 0) {
    Write-Host "[P12] FAILED: recall module missing expected symbols:" -ForegroundColor Red
    foreach ($Expected in $RecallFailures) {
        Write-Host "  - $Expected" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P12] checking context and recall are exported"
$LibRaw = Get-Content -LiteralPath "crates/core/src/lib.rs" -Raw
foreach ($Module in @("context", "recall")) {
    if (-not $LibRaw.Contains("pub mod $Module")) {
        Write-Host "[P12] FAILED: lib.rs does not export $Module module" -ForegroundColor Red
        exit 1
    }
}

Write-Host "[P12] checking context event kinds are registered"
$EventsRaw = Get-TreeText "crates/core/src/events"
foreach ($Kind in @("context/offloaded", "context/cleared", "context/compacted", "context/recalled", "context/cache_break")) {
    if (-not $EventsRaw.Contains($Kind)) {
        Write-Host "[P12] FAILED: event kind is not registered: $Kind" -ForegroundColor Red
        exit 1
    }
}

Write-Host "[P12] checking output_safety three-state surface"
foreach ($State in @("exact", "compact", "passthrough")) {
    if (-not $ContextRaw.Contains($State)) {
        Write-Host "[P12] FAILED: output_safety state missing: $State" -ForegroundColor Red
        exit 1
    }
}

Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
Invoke-Step "cargo test -p witcode-core --test p12_context --test p12_recall --test p12_long_session" "cargo" @("test", "-p", "witcode-core", "--test", "p12_context", "--test", "p12_recall", "--test", "p12_long_session")

Write-Host "P12 ACCEPTANCE PASSED"

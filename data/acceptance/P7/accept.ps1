# P7 工具集 + 文件流水线验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p7/accept/。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p7/accept"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P7] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[P7] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Write-Host "[P7] checking required P7 paths"
$RequiredPaths = @(
    "crates/tools/src/fs",
    "crates/tools/src/shell",
    "crates/core/src/fs_pipeline",
    "crates/tools/tests/p7_fs.rs",
    "crates/tools/tests/p7_shell.rs",
    "test/demos/read-edit-test/run.sh",
    "test/fixtures/edits/README.md"
)
$Missing = @()
foreach ($Required in $RequiredPaths) {
    if (-not (Test-Path -LiteralPath $Required)) {
        $Missing += $Required
    }
}
if ($Missing.Count -ne 0) {
    Write-Host "[P7] FAILED: missing required paths:" -ForegroundColor Red
    foreach ($Required in $Missing) {
        Write-Host "  - $Required" -ForegroundColor Red
    }
    exit 1
}

Write-Host "[P7] checking golden edit fixtures"
$GoldenCases = @(
    "exact-basic",
    "exact-multiline",
    "normalized-smart-quotes",
    "normalized-dash",
    "trailing-whitespace",
    "ambiguous",
    "new-string-exists",
    "closest-line",
    "replace-all"
)
$FixtureFailures = @()
foreach ($CaseName in $GoldenCases) {
    $CaseDir = "test/fixtures/edits/cases/$CaseName"
    foreach ($FileName in @("case.json", "input.txt", "old.txt", "new.txt")) {
        $Path = Join-Path $CaseDir $FileName
        if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
            $FixtureFailures += $Path
        }
    }
    $CaseJson = Join-Path $CaseDir "case.json"
    if (Test-Path -LiteralPath $CaseJson -PathType Leaf) {
        $Raw = Get-Content -LiteralPath $CaseJson -Raw
        if ($Raw -match '"mode"\s*:\s*"ok"') {
            $Expected = Join-Path $CaseDir "expected.txt"
            if (-not (Test-Path -LiteralPath $Expected -PathType Leaf)) {
                $FixtureFailures += $Expected
            }
        }
    }
}
if ($FixtureFailures.Count -ne 0) {
    Write-Host "[P7] FAILED: incomplete golden fixtures:" -ForegroundColor Red
    foreach ($Failure in $FixtureFailures) {
        Write-Host "  - $Failure" -ForegroundColor Red
    }
    exit 1
}

Invoke-Step -Label "cargo fmt --all -- --check" -Command "cargo" -Arguments @("fmt", "--all", "--", "--check")
Invoke-Step -Label "cargo clippy --workspace --all-targets -- -D warnings" -Command "cargo" -Arguments @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step -Label "cargo test --workspace" -Command "cargo" -Arguments @("test", "--workspace")
Invoke-Step -Label "cargo test -p witcode-tools" -Command "cargo" -Arguments @("test", "-p", "witcode-tools")
Invoke-Step -Label "read-edit-test demo" -Command "powershell.exe" -Arguments @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "test/demos/read-edit-test/run.ps1")

Write-Host "P7 ACCEPTANCE PASSED"

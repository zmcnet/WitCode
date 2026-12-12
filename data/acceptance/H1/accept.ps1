# H1 可用性硬化验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/h1/d/accept/。
#
# 验收项（data/decisions/0014-h1-usability-hardening.md §7）：
# - settings / secrets / Anthropic adapter / engine 必需文件存在；
# - fmt / clippy / workspace tests 全绿；
# - h1_anthropic / h1_settings / h1_secrets / h1_engine 定向集成测试；
# - UI vitest 与生产构建；
# - src-tauri 独立 crate 的 cargo check。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/h1/d/accept"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $CargoBin = Join-Path $HOME ".cargo/bin"
    if (Test-Path -LiteralPath (Join-Path $CargoBin "cargo.exe")) {
        $env:PATH = "$CargoBin;$env:PATH"
    }
}

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[H1] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[H1] FAILED: $Label" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

function Invoke-UiStep {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string[]]$Arguments
    )

    Write-Host "[H1] $Label"
    Push-Location "ui"
    try {
        if (Get-Command npm.cmd -ErrorAction SilentlyContinue) {
            & npm.cmd @Arguments
        } else {
            & npm @Arguments
        }
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[H1] FAILED: $Label" -ForegroundColor Red
            exit $LASTEXITCODE
        }
    } finally {
        Pop-Location
    }
}

function Assert-Paths {
    param([string[]]$Required)
    $Missing = @()
    foreach ($Path in $Required) {
        if (-not (Test-Path -LiteralPath $Path)) {
            $Missing += $Path
        }
    }
    if ($Missing.Count -ne 0) {
        Write-Host "[H1] FAILED: missing required paths:" -ForegroundColor Red
        foreach ($Path in $Missing) {
            Write-Host "  - $Path" -ForegroundColor Red
        }
        exit 1
    }
}

function Assert-Contains {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Expected
    )

    $Raw = Get-Content -LiteralPath $Path -Raw
    if (-not $Raw.Contains($Expected)) {
        Write-Host "[H1] FAILED: $Label is missing `"$Expected`"" -ForegroundColor Red
        exit 1
    }
}

Write-Host "[H1] checking required H1 paths"
Assert-Paths @(
    "data/decisions/0014-h1-usability-hardening.md",
    "crates/llm/src/anthropic.rs",
    "crates/core/src/settings",
    "crates/core/src/secrets",
    "crates/engine/src",
    "crates/llm/tests/h1_anthropic.rs",
    "crates/core/tests/h1_settings.rs",
    "crates/core/tests/h1_secrets.rs",
    "crates/engine/tests/h1_engine.rs",
    "ui/src/settings",
    "src-tauri/src/lib.rs"
)

Write-Host "[H1] checking H1 module exports"
Assert-Contains "llm lib.rs" "crates/llm/src/lib.rs" "pub mod anthropic"
Assert-Contains "core lib.rs settings" "crates/core/src/lib.rs" "pub mod settings"
Assert-Contains "core lib.rs secrets" "crates/core/src/lib.rs" "pub mod secrets"

Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
Invoke-Step "H1 Anthropic adapter integration (complete/SSE/tool_use/errors)" "cargo" @(
    "test", "-p", "witcode-llm", "--test", "h1_anthropic"
)
Invoke-Step "H1 settings store integration" "cargo" @(
    "test", "-p", "witcode-core", "--test", "h1_settings"
)
Invoke-Step "H1 encrypted secrets integration" "cargo" @(
    "test", "-p", "witcode-core", "--test", "h1_secrets"
)
Invoke-Step "H1 engine in-process E2E (approval/cancel/budget/max_steps)" "cargo" @(
    "test", "-p", "witcode-engine", "--test", "h1_engine"
)
Invoke-UiStep "UI unit tests (vitest run)" @("test")
Invoke-UiStep "UI production build (tsc + vite build)" @("run", "build")
Invoke-Step "src-tauri cargo check" "cargo" @("check", "--manifest-path", "src-tauri/Cargo.toml")

Write-Host "H1 ACCEPTANCE PASSED"

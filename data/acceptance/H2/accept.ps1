# H2 UI 重构验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/h2/d/accept/accept.log（Start-Transcript）。
#
# 验收项（data/decisions/0015-h2-ui-redesign-contract.md §7）：
# - H2 关键路径存在（决策记录、三栏外壳、设置分页、宿主查询命令、H2 集成测试）；
# - fmt / clippy / workspace tests 全绿；
# - H1 定向集成测试回归；
# - UI vitest、typecheck 与生产构建；
# - src-tauri 独立 crate 的测试；
# - p4_acl（新增窗口/会话命令后 ACL 三处一致）。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/h2/d/accept"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null
$LogPath = Join-Path $TmpDir "accept.log"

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

    Write-Host "[H2] $Label"
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "step failed: $Label (exit $LASTEXITCODE)"
    }
}

function Invoke-UiStep {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string[]]$Arguments
    )

    Write-Host "[H2] $Label"
    Push-Location "ui"
    try {
        if (Get-Command npm.cmd -ErrorAction SilentlyContinue) {
            & npm.cmd @Arguments
        } else {
            & npm @Arguments
        }
        if ($LASTEXITCODE -ne 0) {
            throw "step failed: $Label (exit $LASTEXITCODE)"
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
        $Message = "[H2] FAILED: missing required paths:`n  - " + ($Missing -join "`n  - ")
        throw $Message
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
        throw "$Label ($Path) does not contain `"$Expected`""
    }
}

$Failed = $false
try {
    try {
        Start-Transcript -Path $LogPath -Force | Out-Null
    } catch {
        Write-Host "[H2] warning: could not start transcript: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "[H2] checking required H2 paths"
    Assert-Paths @(
        "data/decisions/0015-h2-ui-redesign-contract.md",
        "ui/src/app-shell/types.ts",
        "ui/src/app-shell/appShell.test.tsx",
        "ui/src/chat",
        "ui/src/panels",
        "ui/src/settings/SettingsPanel.tsx",
        "ui/src/settings/SettingsPanel.test.tsx",
        "ui/src/lib/theme.ts",
        "src-tauri/src/state.rs",
        "src-tauri/src/lib.rs",
        "src-tauri/capabilities/window.json",
        "crates/core/tests/p4_acl.rs"
    )

    Write-Host "[H2] checking H2 contracts"
    Assert-Contains "session summaries" "ui/src/app-shell/types.ts" "export interface SessionSummary"
    Assert-Contains "session usage" "ui/src/app-shell/types.ts" "export interface SessionUsage"
    Assert-Contains "host session list command" "src-tauri/src/lib.rs" "session_list"
    Assert-Contains "host session usage command" "src-tauri/src/lib.rs" "session_usage"
    Assert-Contains "frameless window" "src-tauri/tauri.conf.json" '"decorations": false'
    Assert-Contains "window capability" "src-tauri/capabilities/window.json" '"core:window:'
    Assert-Contains "paged settings nav" "ui/src/settings/SettingsPanel.tsx" "settings-nav"

    Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
    Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings")
    Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
    Invoke-Step "H1 Anthropic adapter integration (regression)" "cargo" @(
        "test", "-p", "witcode-llm", "--test", "h1_anthropic"
    )
    Invoke-Step "H1 settings store integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "h1_settings"
    )
    Invoke-Step "H1 encrypted secrets integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "h1_secrets"
    )
    Invoke-Step "H1 engine in-process E2E (regression)" "cargo" @(
        "test", "-p", "witcode-engine", "--test", "h1_engine"
    )
    Invoke-UiStep "UI unit tests (vitest run)" @("test")
    Invoke-UiStep "UI typecheck (tsc --noEmit)" @("run", "typecheck")
    Invoke-UiStep "UI production build (tsc + vite build)" @("run", "build")
    Invoke-Step "src-tauri tests (session_list/session_usage/commands)" "cargo" @(
        "test", "--manifest-path", "src-tauri/Cargo.toml"
    )
    Invoke-Step "p4_acl (command ACL consistency)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p4_acl"
    )

    Write-Host "H2 ACCEPTANCE PASSED"
} catch {
    Write-Host "[H2] FAILED: $($_.Exception.Message)" -ForegroundColor Red
    $Failed = $true
} finally {
    try {
        Stop-Transcript | Out-Null
    } catch {
        # Transcript was not running.
    }
}

if ($Failed) {
    exit 1
}

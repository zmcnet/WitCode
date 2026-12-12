# P17 插件隔离验收脚本（Windows PowerShell），与 accept.sh 行为等价。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/p17/d/accept/accept.log（Start-Transcript）。
#
# 验收项（data/decisions/0019-p17-plugin-isolation.md §8-D）：
# - P17 关键路径与公共 surface（core plugin_host / Tauri 命令 / UI 隔离区 /
#   test/plugins/echo-host fixture / data/PLUGIN-ISOLATION.md）；
# - plugin/host_* 事件 kind 已注册；
# - echo-host 清单契约与 JSON-RPC 协议冒烟（initialize/call/subscribe/严格 schema/crash）；
# - fmt / clippy / workspace tests 全绿；
# - p17_host / p17_integration 定向测试；
# - P15 插件生态与 P16 外部运行时回归；
# - UI vitest、typecheck、生产构建与 lint；
# - src-tauri 测试；p4_acl（新增命令后 ACL 三处一致）。
$ErrorActionPreference = "Stop"

# P15/P17 local mock servers bind 127.0.0.1. Keep loopback out of any system
# or corporate proxy so the MCP HTTP/web-share tests exercise the local socket.
$env:NO_PROXY = "127.0.0.1,localhost,::1"
$env:no_proxy = $env:NO_PROXY

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p17/d/accept"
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

    Write-Host "[P17] $Label"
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

    Write-Host "[P17] $Label"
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
        $Message = "[P17] FAILED: missing required paths:`n  - " + ($Missing -join "`n  - ")
        throw $Message
    }
}

function Get-TreeText {
    param([Parameter(Mandatory = $true)][string]$Path)

    if (Test-Path -LiteralPath $Path -PathType Leaf) {
        return Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    }
    $Source = Get-ChildItem -LiteralPath $Path -Recurse -File |
        ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw -Encoding UTF8 }
    return ($Source -join "`n")
}

function Assert-Symbols {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Root,
        [string[]]$Symbols = @()
    )

    $Text = Get-TreeText $Root
    $Missing = @()
    foreach ($Symbol in $Symbols) {
        if (-not $Text.Contains($Symbol)) {
            $Missing += $Symbol
        }
    }
    if ($Missing.Count -ne 0) {
        $Message = "[P17] FAILED: $Label missing expected symbols:`n  - " + ($Missing -join "`n  - ")
        throw $Message
    }
}

function Assert-Contains {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Expected
    )

    $Raw = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    if (-not $Raw.Contains($Expected)) {
        throw "$Label ($Path) does not contain `"$Expected`""
    }
}

$Failed = $false
try {
    try {
        Start-Transcript -Path $LogPath -Force | Out-Null
    } catch {
        Write-Host "[P17] warning: could not start transcript: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "[P17] checking required P17 paths"
    Assert-Paths @(
        "data/decisions/0019-p17-plugin-isolation.md",
        "data/PLUGIN-ISOLATION.md",
        "data/acceptance/P17/accept.sh",
        "data/acceptance/P17/accept.ps1",
        "data/acceptance/P17/check-echo-host.mjs",
        "test/plugins/echo-host/plugin.json",
        "test/plugins/echo-host/host.mjs",
        "test/plugins/echo-host/README.md",
        "crates/core/src/plugin_host",
        "crates/core/tests/p17_host.rs",
        "crates/core/tests/p17_integration.rs",
        "src-tauri/src/plugin_host.rs",
        "src-tauri/src/lib.rs",
        "ui/src/plugins",
        "ui/src/panels/SidePanel.tsx"
    )

    Write-Host "[P17] checking core plugin_host surface"
    Assert-Symbols "core plugin host" "crates/core/src/plugin_host" @(
        "PluginHost",
        "HostState",
        "Crashed",
        "Unavailable",
        "PluginTrustTier",
        "DeclarativeInProcess",
        "ExecutableSandboxed",
        "Transport",
        "InvalidProtocol",
        "Timeout",
        "initialize",
        "capability/call",
        "capability/subscribe",
        "shutdown"
    )
    Assert-Contains "plugin_host module export" "crates/core/src/lib.rs" "pub mod plugin_host"
    Assert-Contains "sandbox fail-closed error" "crates/core/src/plugin_host/mod.rs" "Unavailable"
    Assert-Contains "single-instance restart path" "crates/core/src/plugin_host/host.rs" "restart"

    Write-Host "[P17] checking plugin/host_* event kinds are registered"
    $EventText = Get-TreeText "crates/core/src/events"
    foreach ($Kind in @(
        "plugin/host_started",
        "plugin/host_crashed",
        "plugin/host_stopped",
        "plugin/host_unavailable",
        "plugin/host_message"
    )) {
        if (-not $EventText.Contains($Kind)) {
            throw "[P17] FAILED: event kind is not registered: $Kind"
        }
    }

    Write-Host "[P17] checking Tauri commands"
    $TauriText = Get-TreeText "src-tauri/src"
    foreach ($CommandName in @(
        "plugin_host_status",
        "plugin_host_start",
        "plugin_host_stop",
        "plugin_host_restart",
        "plugin_host_call"
    )) {
        if (-not $TauriText.Contains($CommandName)) {
            throw "[P17] FAILED: Tauri command is not wired: $CommandName"
        }
    }

    Write-Host "[P17] checking UI isolation contracts"
    Assert-Contains "plugin panel" "ui/src/panels/SidePanel.tsx" "PluginPanel"
    $UiPluginText = Get-TreeText "ui/src/plugins"
    foreach ($CommandName in @(
        "plugin_host_status",
        "plugin_host_start",
        "plugin_host_stop",
        "plugin_host_restart",
        "plugin_host_call"
    )) {
        if (-not $UiPluginText.Contains($CommandName)) {
            throw "[P17] FAILED: UI plugin isolation API does not call $CommandName"
        }
    }
    foreach ($Symbol in @("隔离", "崩溃", "HostState", "ExecutableSandboxed", "DeclarativeInProcess")) {
        if (-not $UiPluginText.Contains($Symbol)) {
            throw "[P17] FAILED: UI isolation panel is missing `"$Symbol`""
        }
    }

    Write-Host "[P17] checking echo-host manifest and JSON-RPC protocol"
    if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
        throw "node is required to validate the echo-host fixture"
    }
    & node "data/acceptance/P17/check-echo-host.mjs" "."
    if ($LASTEXITCODE -ne 0) {
        throw "echo-host contract/protocol validation failed"
    }

    Write-Host "[P17] checking migration guide covers mandatory topics"
    $DocText = Get-Content -LiteralPath "data/PLUGIN-ISOLATION.md" -Raw -Encoding UTF8
    foreach ($Needle in @(
        "extension.main",
        "capability/call",
        "capability/subscribe",
        "shutdown",
        "沙箱",
        "崩溃",
        "签名只是",
        "fs/shell",
        "Unavailable",
        "不做签名验证"
    )) {
        if (-not $DocText.Contains($Needle)) {
            throw "[P17] FAILED: docs are missing topic `"$Needle`""
        }
    }

    Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
    Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @(
        "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"
    )
    Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
    Invoke-Step "P17 host protocol integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p17_host"
    )
    Invoke-Step "P17 fixture integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p17_integration"
    )
    Invoke-Step "P15 plugin integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p15_plugin"
    )
    Invoke-Step "P15 MCP integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p15_mcp"
    )
    Invoke-Step "P15 profile integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p15_profile"
    )
    Invoke-Step "P16 runtime integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p16_runtime"
    )
    Invoke-Step "P16 fixture integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p16_integration"
    )
    # Serial execution: runtime host and P15 loopback tests share process/port state.
    Invoke-Step "src-tauri tests (plugin host/isolation commands)" "cargo" @(
        "test", "--manifest-path", "src-tauri/Cargo.toml", "--", "--test-threads=1"
    )
    Invoke-UiStep "UI unit tests (vitest run)" @("test")
    Invoke-UiStep "UI typecheck (tsc --noEmit)" @("run", "typecheck")
    Invoke-UiStep "UI production build (tsc + vite build)" @("run", "build")
    Invoke-UiStep "UI lint (eslint)" @("run", "lint")
    Invoke-Step "p4_acl (command ACL consistency)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p4_acl"
    )

    Write-Host "P17 ACCEPTANCE PASSED"
} catch {
    $Message = $_.Exception.Message
    if (-not $Message.StartsWith("[P17]")) {
        $Message = "[P17] FAILED: $Message"
    }
    Write-Host $Message -ForegroundColor Red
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

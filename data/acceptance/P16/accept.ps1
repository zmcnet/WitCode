# P16 外部运行时验收脚本（Windows PowerShell），与 accept.sh 行为等价。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/p16/d/accept/accept.log（Start-Transcript）。
#
# 验收项（data/decisions/0018-p16-external-runtime.md §7-D）：
# - P16 关键路径与公共 surface（agent_runtime / runtime_host / runtime UI /
#   test/runtimes 三份描述符与 mock agent）；
# - runtime/* 事件 kind 已注册；
# - 描述符契约结构校验（id/argv/cwd/resume 模板/state_sources/screen rules）；
# - mock agent 状态与 resume 协议冒烟；
# - fmt / clippy / workspace tests 全绿；
# - p16_runtime / p16_integration 定向测试；
# - P15 插件生态回归；
# - UI vitest、typecheck、生产构建与 lint；
# - src-tauri 测试；p4_acl（新增命令后 ACL 三处一致）。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p16/d/accept"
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

    Write-Host "[P16] $Label"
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

    Write-Host "[P16] $Label"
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
        $Message = "[P16] FAILED: missing required paths:`n  - " + ($Missing -join "`n  - ")
        throw $Message
    }
}

function Get-TreeText {
    param([Parameter(Mandatory = $true)][string]$Path)

    if (Test-Path -LiteralPath $Path -PathType Leaf) {
        return Get-Content -LiteralPath $Path -Raw
    }
    $Source = Get-ChildItem -LiteralPath $Path -Recurse -File |
        ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }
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
        $Message = "[P16] FAILED: $Label missing expected symbols:`n  - " + ($Missing -join "`n  - ")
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
        Write-Host "[P16] warning: could not start transcript: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "[P16] checking required P16 paths"
    Assert-Paths @(
        "data/decisions/0018-p16-external-runtime.md",
        "data/acceptance/P16/accept.sh",
        "data/acceptance/P16/accept.ps1",
        "data/acceptance/P16/check-descriptors.mjs",
        "crates/core/src/agent_runtime",
        "crates/core/tests/p16_runtime.rs",
        "crates/core/tests/p16_integration.rs",
        "test/runtimes/README.md",
        "test/runtimes/claude-code/descriptor.json",
        "test/runtimes/codex/descriptor.json",
        "test/runtimes/generic/descriptor.json",
        "test/runtimes/mock-agent.ps1",
        "test/runtimes/mock-agent.cmd",
        "src-tauri/src/runtime_host.rs",
        "src-tauri/src/lib.rs",
        "ui/src/runtime",
        "ui/src/panels/SidePanel.tsx"
    )

    Write-Host "[P16] checking agent_runtime core surface"
    Assert-Symbols "agent runtime" "crates/core/src/agent_runtime" @(
        "AgentRuntimeDescriptor",
        "DetectSpec",
        "LaunchSpec",
        "ResumeSpec",
        "StateSource",
        "StateSignal",
        "RuntimeDecision",
        "RuntimeStatus",
        "explain"
    )
    Assert-Contains "agent_runtime module export" "crates/core/src/lib.rs" "pub mod agent_runtime"
    Assert-Contains "resume placeholder" "crates/core/src/agent_runtime/descriptor.rs" "{session_ref}"

    Write-Host "[P16] checking runtime fixtures are self-authored and contract-shaped"
    if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
        throw "node is required to validate descriptor fixtures"
    }
    & node "data/acceptance/P16/check-descriptors.mjs" "."
    if ($LASTEXITCODE -ne 0) {
        throw "descriptor validation failed"
    }
    $Forbidden = Get-ChildItem -LiteralPath "test/runtimes" -Recurse -File |
        Select-String -Pattern "anthropic\.com|openai\.com|You are Claude|You are Codex"
    if ($Forbidden) {
        throw "fixtures must not copy external prompts or endpoints"
    }
    foreach ($Descriptor in @(
        "test/runtimes/claude-code/descriptor.json",
        "test/runtimes/codex/descriptor.json",
        "test/runtimes/generic/descriptor.json"
    )) {
        Assert-Contains "resume template" $Descriptor "{session_ref}"
    }

    Write-Host "[P16] checking mock agent state/resume protocol"
    $MockIn = Join-Path $TmpDir "mock-in.txt"
    Set-Content -LiteralPath $MockIn -Value @("hello", "exit") -Encoding ascii
    $PsCommand = Get-Command powershell -ErrorAction SilentlyContinue
    if (-not $PsCommand) {
        $PsCommand = Get-Command pwsh -ErrorAction SilentlyContinue
    }
    if ($PsCommand) {
        $MockOut = Join-Path $TmpDir "mock-out.txt"
        $MockErr = Join-Path $TmpDir "mock-err.txt"
        $MockBadOut = Join-Path $TmpDir "mock-bad-out.txt"
        $MockBadErr = Join-Path $TmpDir "mock-bad-err.txt"

        $Run = Start-Process -FilePath $PsCommand.Source -ArgumentList @(
            "-NoProfile", "-ExecutionPolicy", "Bypass",
            "-File", "test/runtimes/mock-agent.ps1", "--resume", "mock-ref-1"
        ) -RedirectStandardInput $MockIn -RedirectStandardOutput $MockOut `
            -RedirectStandardError $MockErr -NoNewWindow -Wait -PassThru
        if ($Run.ExitCode -ne 0) {
            throw "mock agent exited with $($Run.ExitCode): $(Get-Content -LiteralPath $MockErr -Raw)"
        }
        $MockText = Get-Content -LiteralPath $MockOut -Raw
        foreach ($Expected in @(
            "[resume] session_ref=mock-ref-1",
            "[state] working",
            "[echo] hello",
            "[state] blocked",
            "[state] idle"
        )) {
            if (-not $MockText.Contains($Expected)) {
                throw "mock agent output missing `"$Expected`""
            }
        }

        $RunBad = Start-Process -FilePath $PsCommand.Source -ArgumentList @(
            "-NoProfile", "-ExecutionPolicy", "Bypass",
            "-File", "test/runtimes/mock-agent.ps1", "--resume", "forged-session"
        ) -RedirectStandardInput $MockIn -RedirectStandardOutput $MockBadOut `
            -RedirectStandardError $MockBadErr -NoNewWindow -Wait -PassThru
        if ($RunBad.ExitCode -ne 0) {
            throw "mock agent (forged ref) exited with $($RunBad.ExitCode)"
        }
        $MockBadText = Get-Content -LiteralPath $MockBadOut -Raw
        if (-not $MockBadText.Contains("[resume] unavailable session_ref=forged-session")) {
            throw "mock agent did not report a forged resume ref"
        }
    } else {
        Write-Host "[P16] warning: powershell/pwsh not found; skipping mock agent smoke"
    }

    Write-Host "[P16] checking runtime event kinds are registered"
    $EventText = Get-TreeText "crates/core/src/events"
    foreach ($Kind in @(
        "runtime/started",
        "runtime/exited",
        "runtime/state-changed",
        "runtime/output",
        "runtime/send_blocked",
        "runtime/resumed",
        "runtime/resume_unavailable"
    )) {
        if (-not $EventText.Contains($Kind)) {
            throw "[P16] FAILED: event kind is not registered: $Kind"
        }
    }

    Write-Host "[P16] checking Tauri commands"
    $TauriText = Get-TreeText "src-tauri/src"
    foreach ($CommandName in @(
        "runtime_descriptors",
        "runtime_detect",
        "runtime_launch",
        "runtime_send_text",
        "runtime_output",
        "runtime_close",
        "runtime_state",
        "runtime_sessions",
        "runtime_resume",
        "runtime_pin"
    )) {
        if (-not $TauriText.Contains($CommandName)) {
            throw "[P16] FAILED: Tauri command is not wired: $CommandName"
        }
    }

    Write-Host "[P16] checking UI contracts"
    Assert-Contains "runtime tab" "ui/src/panels/SidePanel.tsx" "RuntimePanel"
    $UiRuntimeText = Get-TreeText "ui/src/runtime"
    foreach ($CommandName in @(
        "runtime_descriptors",
        "runtime_launch",
        "runtime_send_text",
        "runtime_output",
        "runtime_close",
        "runtime_state",
        "runtime_resume",
        "runtime_pin"
    )) {
        if (-not $UiRuntimeText.Contains($CommandName)) {
            throw "[P16] FAILED: UI runtime API does not call $CommandName"
        }
    }
    if (-not $UiRuntimeText.Contains("只读")) {
        throw "[P16] FAILED: runtime UI is missing the read-only label"
    }
    if (-not $UiRuntimeText.Contains("审批")) {
        throw "[P16] FAILED: runtime UI is missing the approval gate label"
    }

    Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
    Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @(
        "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"
    )
    Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
    Invoke-Step "P16 descriptor/arbitration integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p16_runtime"
    )
    Invoke-Step "P16 fixture integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p16_integration"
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
    # Serial execution: runtime host and P15 loopback tests share process/port state.
    Invoke-Step "src-tauri tests (runtime/plugin/slot/mcp/share commands)" "cargo" @(
        "test", "--manifest-path", "src-tauri/Cargo.toml", "--", "--test-threads=1"
    )
    Invoke-UiStep "UI unit tests (vitest run)" @("test")
    Invoke-UiStep "UI typecheck (tsc --noEmit)" @("run", "typecheck")
    Invoke-UiStep "UI production build (tsc + vite build)" @("run", "build")
    Invoke-UiStep "UI lint (eslint)" @("run", "lint")
    Invoke-Step "p4_acl (command ACL consistency)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p4_acl"
    )

    Write-Host "P16 ACCEPTANCE PASSED"
} catch {
    Write-Host "[P16] FAILED: $($_.Exception.Message)" -ForegroundColor Red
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

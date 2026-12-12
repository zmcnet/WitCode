# P4 可选窗口冒烟脚本（Windows PowerShell）。
#
# 启动 `npm run tauri dev`，轮询等待：
#   1. 进程 witcode 出现且 MainWindowTitle 为 WitCode；
#   2. http://localhost:5173 返回 200。
# 两者都满足即视为通过，随后只终止本脚本启动的进程树；超时则失败并同样清理。
#
# 本脚本不被 accept.sh / accept.ps1 默认调用，由主代理手动执行。
# 不会终止启动前已存在的 witcode 进程。
param(
    [int]$TimeoutSeconds = 300,
    [int]$PollIntervalSeconds = 2
)

$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$LogDir = Join-Path $env:TEMP "witcode-p4-window-smoke"
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
$StdOutLog = Join-Path $LogDir "tauri-dev.out.log"
$StdErrLog = Join-Path $LogDir "tauri-dev.err.log"

# Record pre-existing witcode processes so cleanup never touches them.
$ExistingWitcodeIds = @(
    Get-Process -Name "witcode" -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty Id
)
$LaunchedAt = Get-Date

function Stop-StartedProcesses {
    param([int]$RootPid)

    # Kill the npm/cargo/tauri tree started by this script.
    & taskkill.exe /PID $RootPid /T /F *> $null

    # If the desktop process was re-parented/detached, kill only witcode
    # processes that appeared after this script started.
    foreach ($Process in @(Get-Process -Name "witcode" -ErrorAction SilentlyContinue)) {
        if ($ExistingWitcodeIds -contains $Process.Id) {
            continue
        }
        try {
            if ($Process.StartTime -lt $LaunchedAt.AddSeconds(-2)) {
                continue
            }
        }
        catch {
            # If start time is unavailable, leave the process alone.
            continue
        }
        & taskkill.exe /PID $Process.Id /T /F *> $null
    }
}

Write-Host "[P4] starting npm run tauri dev (logs: $LogDir)"
$RootProcess = Start-Process -FilePath "npm.cmd" `
    -ArgumentList @("run", "tauri", "dev") `
    -RedirectStandardOutput $StdOutLog `
    -RedirectStandardError $StdErrLog `
    -PassThru `
    -WindowStyle Hidden

$Deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$WindowReady = $false
$HttpReady = $false
$LastReport = Get-Date

try {
    while ((Get-Date) -lt $Deadline) {
        if (-not $WindowReady) {
            $Window = Get-Process -Name "witcode" -ErrorAction SilentlyContinue |
                Where-Object { $_.MainWindowTitle -eq "WitCode" } |
                Select-Object -First 1
            $WindowReady = $null -ne $Window
        }

        if (-not $HttpReady) {
            try {
                $Response = Invoke-WebRequest -Uri "http://localhost:5173" `
                    -UseBasicParsing -TimeoutSec 2
                $HttpReady = $Response.StatusCode -eq 200
            }
            catch {
                $HttpReady = $false
            }
        }

        if ($WindowReady -and $HttpReady) {
            Write-Host "[P4] window smoke PASSED: MainWindowTitle=WitCode, http://localhost:5173=200"
            exit 0
        }

        if (((Get-Date) - $LastReport).TotalSeconds -ge 30) {
            Write-Host "[P4] waiting: window=$WindowReady http=$HttpReady"
            $LastReport = Get-Date
        }

        if ($RootProcess.HasExited) {
            Write-Host "[P4] FAILED: npm run tauri dev exited early (code $($RootProcess.ExitCode)); see $StdErrLog" -ForegroundColor Red
            exit 1
        }

        Start-Sleep -Seconds $PollIntervalSeconds
    }

    Write-Host "[P4] FAILED: window smoke timed out after ${TimeoutSeconds}s (window=$WindowReady http=$HttpReady)" -ForegroundColor Red
    exit 1
}
finally {
    Write-Host "[P4] cleaning up started process tree"
    Stop-StartedProcesses -RootPid $RootProcess.Id
}

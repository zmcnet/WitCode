# P14 伙伴 + 记忆验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/p14/d/accept/accept.log（Start-Transcript）。
#
# 验收项（data/decisions/0016-p14-partner-memory-contract.md §5）：
# - P14 关键路径与公共 surface（partner/memory core、engine、tools、Tauri、UI）；
# - partner/consulted 与 memory/* 事件 kind 已注册；
# - fmt / clippy / workspace tests 全绿；
# - p14_partner / p14_memory 定向集成测试；
# - H1 定向回归、engine、src-tauri 独立 crate；
# - UI vitest、typecheck、生产构建与 lint；
# - p4_acl（新增命令后 ACL 三处一致）。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p14/d/accept"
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

    Write-Host "[P14] $Label"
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

    Write-Host "[P14] $Label"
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
        $Message = "[P14] FAILED: missing required paths:`n  - " + ($Missing -join "`n  - ")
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
        $Message = "[P14] FAILED: $Label missing expected symbols:`n  - " + ($Missing -join "`n  - ")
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
        Write-Host "[P14] warning: could not start transcript: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "[P14] checking required P14 paths"
    Assert-Paths @(
        "data/decisions/0016-p14-partner-memory-contract.md",
        "crates/core/src/partner",
        "crates/core/src/memory",
        "crates/core/tests/p14_partner.rs",
        "crates/core/tests/p14_memory.rs",
        "crates/engine/src/memory.rs",
        "crates/engine/src/partner.rs",
        "crates/tools/src/memory.rs",
        "src-tauri/src/lib.rs",
        "ui/src/partner/PartnerPanel.tsx",
        "ui/src/partner/PartnerPanel.test.tsx",
        "ui/src/partner/api.ts",
        "ui/src/memory/MemoryPanel.tsx",
        "ui/src/memory/MemoryPanel.test.tsx",
        "ui/src/memory/api.ts",
        "ui/src/panels/SidePanel.tsx",
        "ui/src/panels/SidePanel.test.tsx",
        "ui/src/settings/GeneralSection.tsx",
        "ui/src/settings/GeneralSection.test.tsx",
        "ui/src/settings/types.ts",
        "data/acceptance/P14/accept.sh",
        "data/acceptance/P14/accept.ps1"
    )

    Write-Host "[P14] checking partner core surface"
    Assert-Symbols "partner core" "crates/core/src/partner" @(
        "PartnerBroker",
        "PartnerRegistry",
        "evaluate_quorum",
        "validate_result",
        "ProjectionBudget",
        "ConsultEnvelope",
        "PartnerConsultResult"
    )
    Assert-Contains "partner module export" "crates/core/src/lib.rs" "pub mod partner"

    Write-Host "[P14] checking memory core surface"
    Assert-Symbols "memory core" "crates/core/src/memory" @(
        "MemoryStore",
        "MemoryPolicy",
        "MemoryCandidate",
        "MemoryRecord",
        "HashedEmbedder",
        "build_injection",
        "forget_scope",
        "supersede"
    )
    Assert-Contains "memory module export" "crates/core/src/lib.rs" "pub mod memory"

    Write-Host "[P14] checking engine/tools integration"
    Assert-Symbols "engine memory runtime" "crates/engine/src/memory.rs" @(
        "MemoryRuntime"
    )
    Assert-Symbols "engine partner caller" "crates/engine/src/partner.rs" @(
        "PartnerCaller"
    )
    Assert-Symbols "memory tool" "crates/tools/src/memory.rs" @(
        "memory_write"
    )

    Write-Host "[P14] checking partner/memory event kinds are registered"
    $EventText = Get-TreeText "crates/core/src/events"
    foreach ($Kind in @(
        "partner/consulted",
        "memory/extracted",
        "memory/confirmed",
        "memory/superseded",
        "memory/forgotten",
        "memory/retrieved",
        "memory/injected",
        "memory/policy"
    )) {
        if (-not $EventText.Contains($Kind)) {
            throw "[P14] FAILED: event kind is not registered: $Kind"
        }
    }

    Write-Host "[P14] checking Tauri commands"
    $TauriText = Get-TreeText "src-tauri/src"
    foreach ($CommandName in @(
        "partner_list",
        "partner_consult",
        "partner_panels",
        "memory_list",
        "memory_candidates",
        "memory_add",
        "memory_confirm",
        "memory_reject",
        "memory_forget",
        "memory_forget_scope",
        "memory_recall",
        "memory_set_policy",
        "memory_set_incognito"
    )) {
        if (-not $TauriText.Contains($CommandName)) {
            throw "[P14] FAILED: Tauri command is not wired: $CommandName"
        }
    }

    Write-Host "[P14] checking UI contracts"
    Assert-Contains "partner tab" "ui/src/panels/SidePanel.tsx" "PartnerPanel"
    Assert-Contains "memory tab" "ui/src/panels/SidePanel.tsx" "MemoryPanel"
    Assert-Contains "partner consult command" "ui/src/partner/api.ts" "partner_consult"
    Assert-Contains "partner history command" "ui/src/partner/api.ts" "partner_panels"
    Assert-Contains "memory incognito command" "ui/src/memory/api.ts" "memory_set_incognito"
    Assert-Contains "memory policy settings field" "ui/src/settings/types.ts" "memory_policy"
    Assert-Contains "memory policy form" "ui/src/settings/GeneralSection.tsx" "settings-memory-extract"
    Assert-Contains "memory policy in Rust settings" "crates/core/src/settings/schema.rs" "memory_policy"

    Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
    Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @(
        "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"
    )
    Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
    Invoke-Step "P14 partner integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p14_partner"
    )
    Invoke-Step "P14 memory integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p14_memory"
    )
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
    Invoke-Step "engine tests (memory/partner wiring)" "cargo" @(
        "test", "-p", "witcode-engine"
    )
    Invoke-Step "src-tauri tests (partner/memory commands)" "cargo" @(
        "test", "--manifest-path", "src-tauri/Cargo.toml"
    )
    Invoke-UiStep "UI unit tests (vitest run)" @("test")
    Invoke-UiStep "UI typecheck (tsc --noEmit)" @("run", "typecheck")
    Invoke-UiStep "UI production build (tsc + vite build)" @("run", "build")
    Invoke-UiStep "UI lint (eslint)" @("run", "lint")
    Invoke-Step "p4_acl (command ACL consistency)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p4_acl"
    )

    Write-Host "P14 ACCEPTANCE PASSED"
} catch {
    Write-Host "[P14] FAILED: $($_.Exception.Message)" -ForegroundColor Red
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

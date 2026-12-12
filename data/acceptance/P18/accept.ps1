# P18 交付后硬化验收脚本（Windows PowerShell），与 accept.sh 行为等价。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/p18/d/accept/accept.log（Start-Transcript）。
#
# 验收项（data/decisions/0020-p18-hardening.md §1–§7、§8-D）：
# - P18 关键路径与公开契约（session meta.updated_at / 插件 grants 持久化 /
#   本地 HMAC 签名标签 / runtime hook+OSC 与 transcript 持久化 / 真实 embedding /
#   UI 设置与来源徽章 / 本验收脚本）；
# - P18 核心回归：workspace tests + p18_core / p18_runtime / p18_embedding；
# - H1–P17 定向回归：h1_settings/h1_secrets、p12_recall、p14_memory、
#   p15_plugin/p15_mcp/p15_profile、p16_runtime/p16_integration、
#   p17_host/p17_integration；
# - UI vitest、typecheck、生产构建与 lint；
# - src-tauri 测试（串行）；p4_acl（命令 ACL 三处一致）。
$ErrorActionPreference = "Stop"

# P18 mock embedding/loopback tests bind 127.0.0.1. Keep loopback out of any
# system or corporate proxy so local sockets are exercised directly.
$env:NO_PROXY = "127.0.0.1,localhost,::1"
$env:no_proxy = $env:NO_PROXY

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p18/d/accept"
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

    Write-Host "[P18] $Label"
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

    Write-Host "[P18] $Label"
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
        $Message = "[P18] FAILED: missing required paths:`n  - " + ($Missing -join "`n  - ")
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
        $Message = "[P18] FAILED: $Label missing expected symbols:`n  - " + ($Missing -join "`n  - ")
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
        Write-Host "[P18] warning: could not start transcript: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "[P18] checking required P18 paths"
    Assert-Paths @(
        "data/decisions/0020-p18-hardening.md",
        "data/acceptance/P18/accept.sh",
        "data/acceptance/P18/accept.ps1",
        "crates/core/tests/p18_core.rs",
        "crates/core/tests/p18_runtime.rs",
        "crates/core/tests/p18_embedding.rs",
        "crates/llm/src/embeddings.rs",
        "crates/core/src/session/log.rs",
        "crates/core/src/plugin_market/installer.rs",
        "crates/core/src/settings/schema.rs",
        "crates/engine/src/memory.rs",
        "src-tauri/src/runtime_host.rs",
        "src-tauri/src/lib.rs",
        "ui/src/settings/types.ts",
        "ui/src/settings/ProvidersSection.tsx",
        "ui/src/plugins/types.ts",
        "ui/src/plugins/PluginPanel.tsx",
        "ui/src/plugins/GrantDialog.tsx",
        "ui/src/runtime/types.ts",
        "ui/src/runtime/RuntimePanel.tsx"
    )

    Write-Host "[P18] checking session meta.updated_at hardening"
    Assert-Symbols "session append touch" "crates/core/src/session/log.rs" @(
        "updated_at",
        "touch"
    )

    Write-Host "[P18] checking plugin grants persistence and local HMAC signatures"
    Assert-Symbols "plugin market hardening" "crates/core/src/plugin_market" @(
        "grants",
        "set_grants",
        "signature",
        "signature_algorithm",
        "signature_label",
        "integrity_ok",
        "hmac-sha256-local",
        "signing.key"
    )
    Assert-Contains "installed record keeps grants" "crates/core/src/plugin_market/installer.rs" "grants"
    Assert-Contains "installed record keeps signature label" "crates/core/src/plugin_market/installer.rs" "signature_label"

    Write-Host "[P18] checking real embedding contract"
    Assert-Contains "provider embedding model field" "crates/core/src/settings/schema.rs" "embedding_model"
    Assert-Contains "openai-compatible embeddings endpoint" "crates/llm/src/embeddings.rs" "/v1/embeddings"
    Assert-Symbols "memory runtime embedder wiring" "crates/engine/src/memory.rs" @(
        "set_embedder",
        "embedding_unavailable"
    )
    Assert-Contains "llm embeddings module export" "crates/llm/src/lib.rs" "pub mod embeddings"

    Write-Host "[P18] checking runtime hook/OSC signals and transcript persistence"
    Assert-Symbols "runtime signal sources" "crates/core/src/agent_runtime" @(
        "Hook",
        "Osc"
    )
    Assert-Symbols "Tauri runtime signal command" "src-tauri/src" @(
        "runtime_ingest_signal"
    )
    Assert-Symbols "runtime transcript persistence" "src-tauri/src/runtime_host.rs" @(
        "transcripts",
        "rotate",
        "seq"
    )
    Assert-Symbols "OSC escape prefix" "crates/core/src/agent_runtime" @(
        "1337"
    )

    Write-Host "[P18] checking UI P18 contracts"
    Assert-Contains "settings type carries embedding model" "ui/src/settings/types.ts" "embedding_model"
    Assert-Contains "provider form exposes embedding model" "ui/src/settings/ProvidersSection.tsx" "Embedding 模型（可选）"
    Assert-Symbols "plugin signature/integrity UI" "ui/src/plugins" @(
        "signatureLabel",
        "signatureAlgorithm",
        "integrityOk",
        "完整性失败",
        "重启后保留"
    )
    Assert-Symbols "runtime source labels" "ui/src/runtime" @(
        "hook: 'Hook'",
        "osc: 'OSC'",
        "runtime-status-source-hook",
        "runtime-status-source-osc"
    )

    Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
    Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @(
        "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"
    )
    Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
    Invoke-Step "P18 core hardening tests" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p18_core"
    )
    Invoke-Step "P18 runtime signal/transcript tests" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p18_runtime"
    )
    Invoke-Step "P18 embedding tests" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p18_embedding"
    )
    Invoke-Step "H1 settings (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "h1_settings"
    )
    Invoke-Step "H1 secrets (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "h1_secrets"
    )
    Invoke-Step "P12 recall (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p12_recall"
    )
    Invoke-Step "P14 memory (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p14_memory"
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
    Invoke-Step "P17 host protocol integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p17_host"
    )
    Invoke-Step "P17 fixture integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p17_integration"
    )
    # Serial execution: runtime host and P15 loopback tests share process/port state.
    Invoke-Step "src-tauri tests (runtime/plugin signal commands)" "cargo" @(
        "test", "--manifest-path", "src-tauri/Cargo.toml", "--", "--test-threads=1"
    )
    Invoke-UiStep "UI unit tests (vitest run)" @("test")
    Invoke-UiStep "UI typecheck (tsc --noEmit)" @("run", "typecheck")
    Invoke-UiStep "UI production build (tsc + vite build)" @("run", "build")
    Invoke-UiStep "UI lint (eslint)" @("run", "lint")
    Invoke-Step "p4_acl (command ACL consistency)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p4_acl"
    )

    Write-Host "P18 ACCEPTANCE PASSED"
} catch {
    $Message = $_.Exception.Message
    if (-not $Message.StartsWith("[P18]")) {
        $Message = "[P18] FAILED: $Message"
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

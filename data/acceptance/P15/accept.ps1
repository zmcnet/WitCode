# P15 插件生态 + Web 只读端验收脚本（Windows PowerShell，行为与 accept.sh 等价）。
# 全程使用原生命令，不调用 bash；任一步失败立即非零退出；不依赖当前工作目录。
# 日志统一写 tmp/p15/d/accept/accept.log（Start-Transcript）。
#
# 验收项（data/decisions/0017-p15-plugin-ecosystem-web.md §9）：
# - P15 关键路径与公共 surface（plugin_market / gateway / audit / trust /
#   mcp / web / 三份 Profile / web_endpoint / Tauri / UI）；
# - plugin/*、mcp/*、web/* 事件 kind 已注册；
# - fmt / clippy / workspace tests 全绿；
# - p15_plugin / p15_mcp / p15_profile 定向集成测试；
# - P14 partner/memory 与 H1 定向回归、engine、src-tauri 独立 crate；
# - UI vitest、typecheck、生产构建与 lint；
# - p4_acl（新增命令后 ACL 三处一致）。
$ErrorActionPreference = "Stop"

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p15/d/accept"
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

    Write-Host "[P15] $Label"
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

    Write-Host "[P15] $Label"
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
        $Message = "[P15] FAILED: missing required paths:`n  - " + ($Missing -join "`n  - ")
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
        $Message = "[P15] FAILED: $Label missing expected symbols:`n  - " + ($Missing -join "`n  - ")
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
        Write-Host "[P15] warning: could not start transcript: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "[P15] checking required P15 paths"
    Assert-Paths @(
        "data/decisions/0017-p15-plugin-ecosystem-web.md",
        "crates/core/src/plugin_market",
        "crates/core/src/plugin/gateway",
        "crates/core/src/plugin/audit.rs",
        "crates/core/src/plugin/grants.rs",
        "crates/core/src/plugin/trust.rs",
        "crates/core/src/mcp",
        "crates/core/src/web",
        "crates/core/tests/p15_plugin.rs",
        "crates/core/tests/p15_mcp.rs",
        "crates/core/tests/p15_profile.rs",
        "test/profiles/codex/profile.json",
        "test/profiles/zcode/profile.json",
        "test/profiles/dsh/profile.json",
        "plugins/web-endpoint/plugin.json",
        "src-tauri/src/lib.rs",
        "src-tauri/src/plugin_host.rs",
        "ui/src/plugins/PluginPanel.tsx",
        "ui/src/plugins/PluginPanel.test.tsx",
        "ui/src/plugins/InstallForm.tsx",
        "ui/src/plugins/GrantDialog.tsx",
        "ui/src/plugins/Slots.tsx",
        "ui/src/plugins/api.ts",
        "ui/src/plugins/types.ts",
        "ui/src/panels/SidePanel.tsx",
        "ui/src/panels/SidePanel.test.tsx",
        "ui/src/settings/ShareSection.tsx",
        "ui/src/settings/ShareSection.test.tsx",
        "ui/src/settings/share.ts",
        "ui/src/settings/SettingsPanel.tsx",
        "data/acceptance/P15/accept.sh",
        "data/acceptance/P15/accept.ps1"
    )

    Write-Host "[P15] checking plugin market core surface"
    Assert-Symbols "plugin market" "crates/core/src/plugin_market" @(
        "PluginInstaller",
        "InstalledPlugin",
        "IndexPlugin",
        "install_from_index",
        "trust_plugin",
        "uninstall",
        "consent"
    )
    Assert-Contains "plugin_market module export" "crates/core/src/lib.rs" "pub mod plugin_market"

    Write-Host "[P15] checking capability gateway / audit / grants / trust"
    Assert-Symbols "plugin gateway" "crates/core/src/plugin/gateway" @(
        "CapabilityGateway",
        "CapabilityKind",
        "CapabilityDef",
        "ReadOnlyHost",
        "slot_render"
    )
    Assert-Symbols "plugin audit" "crates/core/src/plugin/audit.rs" @(
        "PluginAuditLog"
    )
    Assert-Symbols "plugin grants" "crates/core/src/plugin/grants.rs" @(
        "PluginGrants",
        "sessions_full_access",
        "notifications",
        "ui_slots",
        "mcp"
    )
    Assert-Symbols "plugin trust" "crates/core/src/plugin/trust.rs" @(
        "WorkspaceTrust",
        "Pending",
        "Trusted"
    )

    Write-Host "[P15] checking MCP core surface"
    Assert-Symbols "mcp core" "crates/core/src/mcp" @(
        "McpServerDecl",
        "McpTransportDecl",
        "McpInstallRegistry",
        "McpClient",
        "McpTool",
        "allowed_tools",
        "declaration_digest",
        "env_keys"
    )
    Assert-Contains "mcp module export" "crates/core/src/lib.rs" "pub mod mcp"

    Write-Host "[P15] checking read-only web share core surface"
    Assert-Symbols "web core" "crates/core/src/web" @(
        "ReadOnlyShare",
        "ShareInfo",
        "ShareStatus",
        "ShareContent",
        "execution_location",
        "/api/session"
    )
    Assert-Contains "web module export" "crates/core/src/lib.rs" "pub mod web"

    Write-Host "[P15] checking restrict-only profile validation"
    Assert-Contains "restrict-only schema" "crates/core/src/profile/schema.rs" "restrict_only"
    Assert-Contains "restrict-only validation" "crates/core/src/profile/validate.rs" "restrict_only"

    Write-Host "[P15] checking plugin/mcp/web event kinds are registered"
    $EventText = Get-TreeText "crates/core/src/events"
    foreach ($Kind in @(
        "plugin/installed",
        "plugin/updated",
        "plugin/uninstalled",
        "plugin/enabled",
        "plugin/disabled",
        "plugin/trusted",
        "plugin/consent_required",
        "plugin/audit",
        "plugin/call",
        "plugin/subscribe",
        "mcp/installed",
        "mcp/confirmed",
        "mcp/removed",
        "web/share_started",
        "web/share_stopped"
    )) {
        if (-not $EventText.Contains($Kind)) {
            throw "[P15] FAILED: event kind is not registered: $Kind"
        }
    }

    Write-Host "[P15] checking Tauri commands"
    $TauriText = Get-TreeText "src-tauri/src"
    foreach ($CommandName in @(
        "plugin_index_list",
        "plugin_install",
        "plugin_list",
        "plugin_trust",
        "plugin_set_grants",
        "plugin_enable",
        "plugin_disable",
        "plugin_uninstall",
        "plugin_update",
        "slot_list",
        "slot_render",
        "plugin_call",
        "plugin_subscribe",
        "plugin_unsubscribe",
        "mcp_install",
        "mcp_confirm",
        "mcp_list",
        "mcp_remove",
        "web_share_start",
        "web_share_stop",
        "web_share_status"
    )) {
        if (-not $TauriText.Contains($CommandName)) {
            throw "[P15] FAILED: Tauri command is not wired: $CommandName"
        }
    }

    Write-Host "[P15] checking UI contracts"
    Assert-Contains "plugin tab" "ui/src/panels/SidePanel.tsx" "PluginPanel"
    Assert-Contains "plugin install command" "ui/src/plugins/api.ts" "plugin_install"
    Assert-Contains "plugin index command" "ui/src/plugins/api.ts" "plugin_index_list"
    Assert-Contains "plugin list command" "ui/src/plugins/api.ts" "plugin_list"
    Assert-Contains "plugin trust command" "ui/src/plugins/api.ts" "plugin_trust"
    Assert-Contains "plugin grants command" "ui/src/plugins/api.ts" "plugin_set_grants"
    Assert-Contains "slot list command" "ui/src/plugins/api.ts" "slot_list"
    Assert-Contains "slot render command" "ui/src/plugins/api.ts" "slot_render"
    Assert-Contains "grant dialog" "ui/src/plugins/GrantDialog.tsx" "sessionsFullAccess"
    Assert-Contains "safe markdown slot renderer" "ui/src/plugins/Slots.tsx" "MarkdownText"
    Assert-Contains "web share start command" "ui/src/settings/share.ts" "web_share_start"
    Assert-Contains "web share stop command" "ui/src/settings/share.ts" "web_share_stop"
    Assert-Contains "web share status command" "ui/src/settings/share.ts" "web_share_status"
    Assert-Contains "web share settings page" "ui/src/settings/SettingsPanel.tsx" "ShareSection"
    Assert-Contains "local read-only label" "ui/src/settings/ShareSection.tsx" "本机"
    Assert-Contains "read-only label" "ui/src/settings/ShareSection.tsx" "只读"
    Assert-Contains "web endpoint plugin" "plugins/web-endpoint/plugin.json" "web_endpoint"

    Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
    Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @(
        "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"
    )
    Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")
    Invoke-Step "P15 plugin integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p15_plugin"
    )
    Invoke-Step "P15 MCP integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p15_mcp"
    )
    Invoke-Step "P15 profile integration" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p15_profile"
    )
    Invoke-Step "P14 partner integration (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p14_partner"
    )
    Invoke-Step "P14 memory integration (regression)" "cargo" @(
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
    Invoke-Step "engine tests (plugin/profile wiring)" "cargo" @(
        "test", "-p", "witcode-engine"
    )
    # Serial execution: the P15 MCP HTTP mock and share server bind loopback
    # ports, and the parallel test runner occasionally races localhost startup.
    Invoke-Step "src-tauri tests (plugin/slot/mcp/share commands)" "cargo" @(
        "test", "--manifest-path", "src-tauri/Cargo.toml", "--", "--test-threads=1"
    )
    Invoke-UiStep "UI unit tests (vitest run)" @("test")
    Invoke-UiStep "UI typecheck (tsc --noEmit)" @("run", "typecheck")
    Invoke-UiStep "UI production build (tsc + vite build)" @("run", "build")
    Invoke-UiStep "UI lint (eslint)" @("run", "lint")
    Invoke-Step "p4_acl (command ACL consistency)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p4_acl"
    )

    Write-Host "P15 ACCEPTANCE PASSED"
} catch {
    Write-Host "[P15] FAILED: $($_.Exception.Message)" -ForegroundColor Red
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

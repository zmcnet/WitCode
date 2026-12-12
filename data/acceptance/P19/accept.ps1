# P19 acceptance: ZCode desktop UI parity + dsh-style read-only Web client.
# Windows PowerShell equivalent of accept.sh; native commands only, no bash.
#
# Contract: data/decisions/0021-p19-zcode-dsh-ui-parity.md
# - P19 required paths and frozen structural anchors (desktop shell, chat,
#   panels, settings, Web client, core/web asset hosting);
# - core/web is asset-hosted, token-gated, read-only, and keeps the legacy
#   self-contained HTML fallback when no Vite build exists;
# - UI unit tests, typecheck, production build (desktop index.html + multi-page
#   web.html), lint;
# - Rust regression: fmt/clippy/workspace, P18 targeted tests, core web unit
#   tests, src-tauri serial tests, p4_acl.
#
# The runner keeps going after a failed step and prints every failure at the
# end, so an in-progress P19 run still reports the whole gate. It exits non-zero
# if any step failed. This file stays ASCII-only for Windows PowerShell 5.1;
# Unicode UI strings are checked by check-ui-contracts.mjs (UTF-8 source).
#
# Log: tmp/p19/g/accept/accept.log
$ErrorActionPreference = "Stop"

# Loopback tests bind 127.0.0.1; keep them out of system/corporate proxies.
$env:NO_PROXY = "127.0.0.1,localhost,::1"
$env:no_proxy = $env:NO_PROXY

Set-Location (Resolve-Path (Join-Path $PSScriptRoot "../../.."))

$TmpDir = "tmp/p19/g/accept"
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null
$LogPath = Join-Path $TmpDir "accept.log"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $CargoBin = Join-Path $HOME ".cargo/bin"
    if (Test-Path -LiteralPath (Join-Path $CargoBin "cargo.exe")) {
        $env:PATH = "$CargoBin;$env:PATH"
    }
}

$script:Failures = New-Object System.Collections.Generic.List[string]

function Add-Failure {
    param([Parameter(Mandatory = $true)][string]$Label)
    $script:Failures.Add($Label)
    Write-Host "[P19] FAIL: $Label" -ForegroundColor Red
}

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Command,
        [string[]]$Arguments = @()
    )

    Write-Host "[P19] $Label"
    try {
        & $Command @Arguments
        $ExitCode = $LASTEXITCODE
    } catch {
        Write-Host "[P19] $($_.Exception.Message)" -ForegroundColor Red
        Add-Failure $Label
        return
    }
    if ($ExitCode -ne 0) {
        Add-Failure $Label
    } else {
        Write-Host "[P19] PASS: $Label"
    }
}

function Invoke-UiStep {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string[]]$Arguments
    )

    Write-Host "[P19] $Label"
    Push-Location "ui"
    try {
        if (Get-Command npm.cmd -ErrorAction SilentlyContinue) {
            & npm.cmd @Arguments
        } else {
            & npm @Arguments
        }
        $ExitCode = $LASTEXITCODE
    } catch {
        Write-Host "[P19] $($_.Exception.Message)" -ForegroundColor Red
        Pop-Location
        Add-Failure $Label
        return
    } finally {
        Pop-Location
    }
    if ($ExitCode -ne 0) {
        Add-Failure $Label
    } else {
        Write-Host "[P19] PASS: $Label"
    }
}

function Assert-Paths {
    param([string[]]$Required)
    foreach ($Path in $Required) {
        if (-not (Test-Path -LiteralPath $Path)) {
            Write-Host "[P19] missing required path: $Path" -ForegroundColor Red
            Add-Failure "missing path: $Path"
        }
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
        Write-Host "[P19] $Label missing symbols:" -ForegroundColor Red
        foreach ($Symbol in $Missing) {
            Write-Host "  - $Symbol" -ForegroundColor Red
        }
        Add-Failure $Label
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
        Write-Host "[P19] $Label ($Path) does not contain `"$Expected`"" -ForegroundColor Red
        Add-Failure $Label
    }
}

function Assert-NonEmptyFile {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Path
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        Write-Host "[P19] ${Label}: $Path is missing" -ForegroundColor Red
        Add-Failure $Label
        return
    }
    if ((Get-Item -LiteralPath $Path).Length -le 0) {
        Write-Host "[P19] ${Label}: $Path is empty" -ForegroundColor Red
        Add-Failure $Label
    }
}

function Assert-GlobCount {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Directory,
        [Parameter(Mandatory = $true)][string]$Pattern,
        [Parameter(Mandatory = $true)][int]$Minimum
    )

    $Count = 0
    if (Test-Path -LiteralPath $Directory -PathType Container) {
        $Count = @(Get-ChildItem -LiteralPath $Directory -File -Filter $Pattern).Count
    }
    if ($Count -lt $Minimum) {
        Write-Host "[P19] ${Label}: $Directory/$Pattern has $Count file(s), need >= $Minimum" -ForegroundColor Red
        Add-Failure $Label
    }
}

function Assert-WebTests {
    $Count = 0
    if (Test-Path -LiteralPath "ui/src/web" -PathType Container) {
        $Count = @(Get-ChildItem -LiteralPath "ui/src/web" -Recurse -File |
            Where-Object { $_.Name -match '\.test\.(ts|tsx)$' }).Count
    }
    if ($Count -lt 1) {
        Write-Host "[P19] web client tests: ui/src/web has no *.test.ts(x) files" -ForegroundColor Red
        Add-Failure "web client tests"
    }
}

$ReadOnly = [string]([char]0x53EA) + [string]([char]0x8BFB)
$script:TranscriptStarted = $false

try {
    try {
        Start-Transcript -Path $LogPath -Force | Out-Null
        $script:TranscriptStarted = $true
    } catch {
        Write-Host "[P19] warning: could not start transcript: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "[P19] acceptance started; log: $LogPath"

    Write-Host "[P19] checking required P19 paths"
    Assert-Paths @(
        "data/decisions/0021-p19-zcode-dsh-ui-parity.md",
        "data/acceptance/P19/accept.sh",
        "data/acceptance/P19/accept.ps1",
        "data/acceptance/P19/visual-checklist.md",
        "data/acceptance/P19/check-ui-contracts.mjs",
        "ui/src/design",
        "ui/src/styles.css",
        "ui/src/lib/theme.ts",
        "ui/src/app-shell/AppShell.tsx",
        "ui/src/app-shell/TopBar.tsx",
        "ui/src/app-shell/Sidebar.tsx",
        "ui/src/app-shell/StatusBar.tsx",
        "ui/src/app-shell/shellLayout.ts",
        "ui/src/chat/ChatView.tsx",
        "ui/src/chat/Composer.tsx",
        "ui/src/chat/MessageItem.tsx",
        "ui/src/chat/ToolCard.tsx",
        "ui/src/chat/ToolGroup.tsx",
        "ui/src/chat/TurnGroup.tsx",
        "ui/src/chat/TurnNavigator.tsx",
        "ui/src/chat/chat.css",
        "ui/src/panels/SidePanel.tsx",
        "ui/src/panels/panels.css",
        "ui/src/settings/SettingsPanel.tsx",
        "ui/src/settings/settings.css",
        "ui/web.html",
        "ui/src/web",
        "ui/vite.config.ts",
        "crates/core/src/web/mod.rs",
        "crates/core/src/web/assets.rs",
        "crates/core/src/web/page.rs",
        "crates/core/src/web/share.rs"
    )

    Write-Host "[P19] checking ZCode/dsh parity decision contract"
    Assert-Symbols "P19 decision" "data/decisions/0021-p19-zcode-dsh-ui-parity.md" @(
        "ZCode",
        "dsh",
        $ReadOnly,
        "prefers-reduced-motion",
        "P19"
    )

    Write-Host "[P19] checking desktop shell/chat/panel/settings anchors"
    Invoke-Step "UI contract guard (check-ui-contracts.mjs)" "node" @(
        "data/acceptance/P19/check-ui-contracts.mjs"
    )

    Write-Host "[P19] checking read-only Web assets and routes"
    Assert-Symbols "core web asset hosting" "crates/core/src/web" @(
        "ShareAssets",
        "WEB_INDEX_FILE",
        '"web.html"',
        "read_asset"
    )
    Assert-Symbols "core web SPA serving" "crates/core/src/web" @(
        "SPA_CSP",
        "script-src 'self'",
        "connect-src 'self'",
        "Route::Asset",
        "index_html"
    )
    Assert-Symbols "core web legacy fallback" "crates/core/src/web" @(
        "LEGACY_CSP",
        "render_session_html"
    )
    Assert-Contains "core web exports assets module" "crates/core/src/web/mod.rs" "mod assets;"
    Assert-Symbols "core web read-only route tests" "crates/core/src/web" @(
        "wrong_token_session_and_routes_are_404",
        "spa_asset_traversal_and_unknown_files_are_404",
        "non_get_methods_are_405",
        "legacy_share_is_used_when_no_build_is_available"
    )
    Assert-Symbols "web client read-only payload" "ui/src/web" @(
        "/api/session",
        $ReadOnly,
        [string]([char]0x672C) + [string]([char]0x673A),
        "executionLocation"
    )
    Assert-Contains "web entry loads the client module" "ui/web.html" "src/web/main.tsx"

    Write-Host "[P19] checking Rust formatting, lints and workspace tests"
    Invoke-Step "cargo fmt --all -- --check" "cargo" @("fmt", "--all", "--", "--check")
    Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" "cargo" @(
        "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"
    )
    Invoke-Step "cargo test --workspace" "cargo" @("test", "--workspace")

    Write-Host "[P19] checking P18 regression targets"
    Invoke-Step "P18 core hardening (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p18_core"
    )
    Invoke-Step "P18 runtime signal/transcript (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p18_runtime"
    )
    Invoke-Step "P18 embeddings (regression)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p18_embedding"
    )

    Write-Host "[P19] checking core web unit tests"
    Invoke-Step "core/web asset/token/SPA tests" "cargo" @(
        "test", "-p", "witcode-core", "--lib", "web::"
    )

    Write-Host "[P19] checking UI tests, typecheck, build and lint"
    Assert-WebTests
    Invoke-UiStep "UI unit tests (vitest run)" @("test")
    Invoke-UiStep "UI typecheck (tsc --noEmit)" @("run", "typecheck")
    Invoke-UiStep "UI production build (desktop + web.html)" @("run", "build")
    Invoke-UiStep "UI lint (eslint)" @("run", "lint")

    Write-Host "[P19] checking built Web artifact"
    Assert-NonEmptyFile "desktop build entry" "ui/dist/index.html"
    Assert-NonEmptyFile "multi-page Web build entry" "ui/dist/web.html"
    Assert-Contains "web build rewrites module assets" "ui/dist/web.html" "assets/"
    Assert-GlobCount "web build JavaScript assets" "ui/dist/assets" "*.js" 1
    Assert-GlobCount "web build stylesheet assets" "ui/dist/assets" "*.css" 1
    $BuiltWeb = Get-Content -LiteralPath "ui/dist/web.html" -Raw -Encoding UTF8
    if ($BuiltWeb.Contains("src/web/main.tsx")) {
        Write-Host "[P19] web build still references the source entry" -ForegroundColor Red
        Add-Failure "web build rewrites module assets"
    }
    # The real-build integration test is ignored by default because it requires
    # a fresh `ui/dist`; the acceptance script builds first and then opts in.
    Invoke-Step "core/web serves the real Vite build" "cargo" @(
        "test", "-p", "witcode-core", "--lib",
        "web::share::tests::real_vite_build_is_served_with_its_hashed_assets",
        "--", "--ignored", "--exact"
    )

    Write-Host "[P19] checking src-tauri and command ACL"
    # Serial execution: runtime host and P15 loopback tests share process/port state.
    Invoke-Step "src-tauri tests (serial)" "cargo" @(
        "test", "--manifest-path", "src-tauri/Cargo.toml", "--", "--test-threads=1"
    )
    Invoke-Step "p4_acl (command ACL consistency)" "cargo" @(
        "test", "-p", "witcode-core", "--test", "p4_acl"
    )
} finally {
    if ($script:TranscriptStarted) {
        try {
            Stop-Transcript | Out-Null
        } catch {
            # Transcript was not running.
        }
    }
}

Write-Host ""
if ($script:Failures.Count -gt 0) {
    Write-Host ("P19 ACCEPTANCE FAILED ({0}):" -f $script:Failures.Count) -ForegroundColor Red
    foreach ($Failure in $script:Failures) {
        Write-Host ("  - " + $Failure) -ForegroundColor Red
    }
    Write-Host "Log: $LogPath"
    exit 1
}

Write-Host "P19 ACCEPTANCE PASSED"
Write-Host "Log: $LogPath"

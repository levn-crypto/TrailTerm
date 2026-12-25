# Reproducible offline Windows x64 Release + NSIS/MSI bundler (DEV-25).
[CmdletBinding()]
param(
    [string]$Version = "0.1.1",
    [switch]$SkipChecks,
    [switch]$SkipSmoke
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$DesktopDir = Join-Path $RepoRoot "apps\desktop"
$TauriDir = Join-Path $DesktopDir "src-tauri"
$TargetTriple = "x86_64-pc-windows-msvc"

$ReleasePath = [IO.Path]::GetFullPath((Join-Path $RepoRoot "target\release")) + [IO.Path]::DirectorySeparatorChar
if (Get-Process -Name "TrailTerm","agent-editor-desktop" -ErrorAction SilentlyContinue |
    Where-Object { -not $_.Path -or $_.Path.StartsWith($ReleasePath, [StringComparison]::OrdinalIgnoreCase) }) {
    throw "TrailTerm.exe is currently running. Close it before building or bundling."
}

function Import-MsvcEnv {
    $candidates = @(
        "C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat"
    )
    $vcvars = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($vcvars) {
        $envDump = cmd /c "`"$vcvars`" >nul && set"
        foreach ($line in $envDump) {
            if ($line -match '^([^=]+)=(.*)$') {
                [Environment]::SetEnvironmentVariable($matches[1], $matches[2], "Process")
            }
        }
    }
    $lockedBin = Join-Path $env:USERPROFILE ".rustup\toolchains\1.95.0-$TargetTriple\bin"
    if (Test-Path $lockedBin) {
        $env:PATH = "$lockedBin;$env:PATH"
    }
}

Import-MsvcEnv

function Invoke-Step([string]$Label, [scriptblock]$Action) {
    Write-Host "=== $Label ===" -ForegroundColor Cyan
    & $Action
    if ($LASTEXITCODE -ne 0) {
        throw "Step failed ($LASTEXITCODE): $Label"
    }
}

Push-Location $DesktopDir
try {
    if (-not $SkipChecks) {
        Invoke-Step "Frontend typecheck" { npm run typecheck }
        Invoke-Step "Frontend unit tests" { npm run test:unit }
    }
    Invoke-Step "Frontend production build" { npm run build }
} finally {
    Pop-Location
}

Push-Location $RepoRoot
try {
    if (-not $SkipChecks) {
        Invoke-Step "Rust clippy (locked/offline)" {
            cargo clippy --workspace --all-targets --locked --offline -- -D warnings
        }
        Invoke-Step "Rust workspace tests (locked/offline)" {
            cargo test --workspace --locked --offline
        }
    }

    Invoke-Step "Assemble desktop and proxy dependency notices" {
        python scripts/third_party.py desktop reports/desktop-licenses
    }

    Invoke-Step "Build ae-proxy release (locked/offline)" {
        cargo build -p ae-proxy --release --locked --offline
    }

    $ProxySrc = Join-Path $RepoRoot "target\release\ae-proxy.exe"
    $BinStageDir = Join-Path $TauriDir "binaries"
    New-Item -ItemType Directory -Path $BinStageDir -Force | Out-Null
    $ProxyStaged = Join-Path $BinStageDir "ae-proxy-$TargetTriple.exe"
    Copy-Item -LiteralPath $ProxySrc -Destination $ProxyStaged -Force
    $ProxyHash = (Get-FileHash -LiteralPath $ProxySrc -Algorithm SHA256).Hash.ToLowerInvariant()
    $StagedHash = (Get-FileHash -LiteralPath $ProxyStaged -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ProxyHash -cne $StagedHash) {
        throw "Staged ae-proxy SHA-256 mismatch!"
    }
    Write-Host "Staged ae-proxy -> $ProxyStaged (sha256:$ProxyHash)"
} finally {
    Pop-Location
}

Push-Location $DesktopDir
try {
    $TauriBin = Join-Path $DesktopDir "node_modules\.bin\tauri.cmd"
    if (-not (Test-Path $TauriBin)) {
        throw "Local Tauri CLI not found at $TauriBin"
    }
    Invoke-Step "Tauri bundle Windows (NSIS + MSI, locked/offline)" {
        $tauriArgs = @("build", "--config", "src-tauri/tauri.bundle.conf.json", "--bundles", "nsis,msi")
        if (-not [string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY)) {
            $tauriArgs += @("--config", '{"bundle":{"createUpdaterArtifacts":true}}')
        }
        $tauriArgs += @("--", "--locked", "--offline")
        & $TauriBin @tauriArgs
    }
} finally {
    Pop-Location
}

$ReleaseDir = Join-Path $RepoRoot "target\release"
$DesktopExe = Join-Path $ReleaseDir "TrailTerm.exe"
$ProxyExe = Join-Path $ReleaseDir "ae-proxy.exe"
$NsisExe = Get-ChildItem (Join-Path $ReleaseDir "bundle\nsis") -Filter "*.exe" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
$MsiPkg = Get-ChildItem (Join-Path $ReleaseDir "bundle\msi") -Filter "*.msi" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1

if (-not (Test-Path $DesktopExe) -or -not (Test-Path $ProxyExe)) {
    throw "Missing expected Release binaries in $ReleaseDir"
}

if (-not $SkipSmoke) {
    Invoke-Step "Smoke: ae-proxy --health" { & $ProxyExe --health | Out-String | Write-Host }
    Invoke-Step "Smoke: TrailTerm --s1-03-smoke ae-proxy.exe" {
        & $DesktopExe --s1-03-smoke $ProxyExe 2>&1 | Out-String | Write-Host
    }
}

$ReportDir = Join-Path $RepoRoot "reports\releases\v$Version"
New-Item -ItemType Directory -Path $ReportDir -Force | Out-Null

Invoke-Step "Generate offline CycloneDX SBOM & notices" {
    node (Join-Path $RepoRoot "scripts\generate-sbom.mjs") $RepoRoot $ReportDir $Version
}

$NoticeFile = Join-Path $ReportDir "THIRD-PARTY-NOTICES.txt"
$LicenseFile = Join-Path $ReportDir "LICENSE.txt"
Copy-Item -LiteralPath (Join-Path $RepoRoot "reports\desktop-licenses\THIRD-PARTY-NOTICES.txt") -Destination $NoticeFile -Force
Copy-Item -LiteralPath (Join-Path $RepoRoot "LICENSE") -Destination $LicenseFile -Force
$SourceFile = Join-Path $ReportDir "MPL-SOURCES.zip"
Copy-Item -LiteralPath (Join-Path $RepoRoot "reports\desktop-licenses\MPL-SOURCES.zip") -Destination $SourceFile -Force
$Artifacts = @($DesktopExe, $ProxyExe, $LicenseFile, $NoticeFile, $SourceFile)
$SbomFile = Join-Path $ReportDir "sbom.cdx.json"
if (Test-Path $SbomFile) { $Artifacts += $SbomFile }
if ($NsisExe) {
    $Artifacts += $NsisExe.FullName
    $NsisSig = "$($NsisExe.FullName).sig"
    if (Test-Path -LiteralPath $NsisSig) { $Artifacts += $NsisSig }
}
if ($MsiPkg) { $Artifacts += $MsiPkg.FullName }

$ChecksumLines = @()
$ArtifactRecords = @()
foreach ($art in $Artifacts) {
    $h = (Get-FileHash -LiteralPath $art -Algorithm SHA256).Hash.ToLowerInvariant()
    $info = Get-Item -LiteralPath $art
    $rel = $info.FullName.Substring($RepoRoot.Length + 1).Replace('\', '/')
    $ChecksumLines += "$h  $rel"
    $ArtifactRecords += [ordered]@{
        name = $info.Name
        path = $rel
        sizeBytes = $info.Length
        sha256 = $h
    }
}
Set-Content -LiteralPath (Join-Path $ReportDir "checksums.txt") -Value $ChecksumLines -Encoding utf8

$GitCommit = (git -C $RepoRoot rev-parse HEAD).Trim()
$GitDirty = [bool]((@(git -C $RepoRoot status --porcelain) -join "").Trim())
$CargoLockHash = (Get-FileHash -LiteralPath (Join-Path $RepoRoot "Cargo.lock") -Algorithm SHA256).Hash.ToLowerInvariant()
$NpmLockHash = (Get-FileHash -LiteralPath (Join-Path $DesktopDir "package-lock.json") -Algorithm SHA256).Hash.ToLowerInvariant()

$Manifest = [ordered]@{
    product = "TrailTerm"
    version = $Version
    distributionClass = "UNSIGNED_INTERNAL_TEST"
    signingNote = "DEV-25-10: No code-signing certificate configured; internal test candidate only."
    platform = "windows-x86_64"
    builtAtUtc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    sourceCommit = $GitCommit
    sourceDirty = $GitDirty
    toolchains = [ordered]@{
        rustc = (rustc --version).Trim()
        cargo = (cargo --version).Trim()
        node = (node --version).Trim()
        tauriCli = (& (Join-Path $DesktopDir "node_modules\.bin\tauri.cmd") --version).Trim()
    }
    lockfiles = [ordered]@{
        cargoLockSha256 = $CargoLockHash
        packageLockSha256 = $NpmLockHash
    }
    embeddedMigrations = 9
    bundledExternalClis = @()
    artifacts = $ArtifactRecords
}
$Manifest | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $ReportDir "release-manifest.json") -Encoding utf8

Write-Host ""
Write-Host "=== DEV-25 WINDOWS RELEASE BUNDLE READY ===" -ForegroundColor Green
$ChecksumLines | ForEach-Object { Write-Host "  $_" }
Write-Host "Report directory: $ReportDir"

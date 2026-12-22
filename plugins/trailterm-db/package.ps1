$ErrorActionPreference = "Stop"
$repoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$outDir = Join-Path $PSScriptRoot "dist"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

Push-Location $repoRoot
try {
  cargo build -p trailterm-db --release --locked --offline
  if ($LASTEXITCODE -ne 0) { throw "DB build failed" }
  python scripts/third_party.py trailterm-db $outDir
  if ($LASTEXITCODE -ne 0) { throw "DB notices failed" }
} finally {
  Pop-Location
}

$exe = Join-Path $repoRoot "target\release\trailterm-db.exe"
$manifest = Join-Path $PSScriptRoot "plugin.json"
$zipPath = Join-Path $outDir "trailterm-db-windows-x64.zip"
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }

Compress-Archive -Path (Join-Path $outDir "THIRD-PARTY-NOTICES.txt"), $manifest, $exe, (Join-Path $repoRoot "LICENSE") -DestinationPath $zipPath -CompressionLevel Optimal
$sha = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$sizeMb = [Math]::Round((Get-Item $zipPath).Length / 1MB, 2)
Write-Host "Built: $zipPath ($sizeMb MB)"
Write-Host "SHA256: $sha"

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$outZip = Join-Path $root "hello-split.zip"
if (Test-Path $outZip) { Remove-Item -Force $outZip }

Compress-Archive -Path `
  (Join-Path $root "LICENSE"), `
  (Join-Path $root "plugin.json"), `
  (Join-Path $root "server.mjs"), `
  (Join-Path $root "app.js"), `
  (Join-Path $root "index.html") `
  -DestinationPath $outZip -CompressionLevel Optimal

$sha = (Get-FileHash -Path $outZip -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host "Built: $outZip"
Write-Host "SHA256: $sha"

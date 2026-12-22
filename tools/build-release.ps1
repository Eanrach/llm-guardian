# Build the release executables, refresh the embedded installer payload, rebuild
# the installer so it embeds the fresh payload, and copy deliverables to dist\.
#
# Run from Windows PowerShell:
#   & "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File .\tools\build-release.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$winps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$version = '1.2.0'

function Invoke-Build([string[]]$BuildArgs) {
    & $winps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'build.ps1') @BuildArgs
    if ($LASTEXITCODE -ne 0) { throw "build.ps1 failed with exit code $LASTEXITCODE" }
}

Write-Host '==> [1/4] cargo build --release (all binaries)'
Invoke-Build @('build', '--release', '--offline')

$rel = Join-Path $root 'target\release'
$stage = Join-Path $root 'payload-stage'
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item (Join-Path $rel 'LLMGuardian.exe') $stage
Copy-Item (Join-Path $rel 'llmguardian-daemon.exe') $stage
Copy-Item (Join-Path $root 'config.production.json') (Join-Path $stage 'config.json')
Copy-Item (Join-Path $root 'ui_state.production.json') (Join-Path $stage 'ui_state.json')
Copy-Item (Join-Path $root 'README.md') $stage

Write-Host '==> [2/4] build payload.zip'
$zip = Join-Path $root 'payload.zip'
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -CompressionLevel Optimal
Write-Host "payload.zip bytes=$((Get-Item $zip).Length)"

Write-Host '==> [3/4] rebuild installer with fresh payload'
(Get-Item (Join-Path $root 'src\bin\setup.rs')).LastWriteTime = Get-Date
Invoke-Build @('build', '--release', '--offline', '--bin', 'llmguardian-setup')

Write-Host '==> [4/4] collect dist deliverables'
$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force -Path $dist | Out-Null
# Do not remove the dist directory itself (Explorer/preview can hold a handle
# on the folder); just refresh the files in place.
Get-ChildItem $dist -File -ErrorAction SilentlyContinue | ForEach-Object {
    Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue
}
$setupOut = Join-Path $dist "LLMGuardian-Setup-$version.exe"
Copy-Item (Join-Path $rel 'llmguardian-setup.exe') $setupOut
Copy-Item (Join-Path $rel 'LLMGuardian.exe') $dist
Copy-Item (Join-Path $rel 'llmguardian-daemon.exe') $dist
Copy-Item (Join-Path $root 'README.md') $dist
Copy-Item (Join-Path $root 'config.production.json') (Join-Path $dist 'config.example.json')
Copy-Item (Join-Path $root 'payload.zip') (Join-Path $dist "LLMGuardian-$version-payload.zip")

Get-ChildItem $dist | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize | Out-String | Write-Host
Write-Host "DONE: $setupOut"

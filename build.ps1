# Build helper: workspace-local CARGO_HOME plus a fully configured MSVC toolchain
# (cl.exe, link.exe, cmake, ninja) so crates with native build steps succeed.
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$CargoArgs
)

$ErrorActionPreference = 'Continue'
$proj = $PSScriptRoot
$root = Split-Path -Parent $proj
$env:CARGO_HOME = Join-Path $root '.cargo'

$vsRoot = 'C:\Program Files (x86)\Microsoft Visual Studio'
$vs = Get-ChildItem "$vsRoot\*\BuildTools" -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty FullName
if (-not $vs) { $vs = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools' }

$cmakeBin = Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin'
$ninjaBin = Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja'
foreach ($p in @($cmakeBin, $ninjaBin)) {
    if (Test-Path $p) { $env:PATH = "$p;$env:PATH" }
}

$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'
if (Test-Path $vcvars) {
    $lines = & cmd.exe /c "`"$vcvars`" >nul 2>&1 && set"
    foreach ($line in $lines) {
        if ($line -match '^([^=]+)=(.*)$') {
            $name = $matches[1]
            $value = $matches[2]
            if ($name -and $name -notmatch '^=') {
                Set-Item -Path "env:$name" -Value $value -ErrorAction SilentlyContinue
            }
        }
    }
} else {
    Write-Warning "vcvars64.bat not found under $vs"
}

Set-Location $proj
if (-not $CargoArgs -or $CargoArgs.Count -eq 0) {
    Write-Output "usage: build.ps1 <cargo args...>"
    exit 2
}
& cargo @CargoArgs
exit $LASTEXITCODE

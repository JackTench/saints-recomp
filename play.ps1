<#
.SYNOPSIS
    Runs the saints-recomp runtime with the extracted game files (Windows).
    Same as play.sh.

.DESCRIPTION
    The game directory must contain 'default.pe', the unpacked executable
    image.

    If scripts are blocked, run it as:
      powershell -ExecutionPolicy Bypass -File .\play.ps1

.PARAMETER GameDir
    The game directory. Without it, the 'extracted' directory is used (where
    build.ps1 places files).
#>
param(
    [string]$GameDir = 'extracted'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$Root = $PSScriptRoot
Set-Location $Root

function Fail([string]$Message) {
    Write-Host "error: $Message" -ForegroundColor Red
    exit 1
}

if (-not (Test-Path -LiteralPath (Join-Path $GameDir 'default.pe') -PathType Leaf)) {
    Fail "game directory does not contain 'default.pe': $GameDir"
}

# The runtime binary, as build.ps1 builds it (debug profile, runtime\ is its
# own Cargo project).
$Runtime = Join-Path $Root 'runtime\target\debug\runtime.exe'
if (-not (Test-Path -LiteralPath $Runtime -PathType Leaf)) {
    Write-Host "error: runtime not found at $Runtime" -ForegroundColor Red
    Write-Host 'Please run .\build.ps1 first to build the project.' -ForegroundColor Red
    exit 1
}

& $Runtime $GameDir
exit $LASTEXITCODE

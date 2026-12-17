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

.PARAMETER RuntimeArgs
    Options for the runtime, such as --trace-imports (see runtime.exe --help).

.EXAMPLE
    .\play.ps1 extracted --trace-imports
#>
param(
    [string]$GameDir = 'extracted',
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$RuntimeArgs = @()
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

# The runtime binary, as build.ps1 last built it (runtime\ is its own Cargo
# project): release, or with build.ps1 -Dev debug, as build\runtime-profile
# records.
$ProfileDir = 'release'
$profileFile = Join-Path $Root 'build\runtime-profile'
if (Test-Path -LiteralPath $profileFile -PathType Leaf) {
    $ProfileDir = (Get-Content -LiteralPath $profileFile -TotalCount 1).Trim()
}
$Runtime = Join-Path $Root "runtime\target\$ProfileDir\runtime.exe"
if (-not (Test-Path -LiteralPath $Runtime -PathType Leaf)) {
    Write-Host "error: runtime not found at $Runtime" -ForegroundColor Red
    Write-Host 'Please run .\build.ps1 first to build the project.' -ForegroundColor Red
    exit 1
}

& $Runtime $GameDir @RuntimeArgs
$code = $LASTEXITCODE
if ($code -ne 0) {
    # Windows ends a crashed process without a message; show its exit code
    # (an NTSTATUS such as 0xC0000005 for an access violation).
    Write-Host ("runtime exited with code {0} (0x{0:X8})" -f $code) -ForegroundColor Red
}
exit $code

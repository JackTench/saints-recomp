<#
.SYNOPSIS
    Builds and runs the asset pipeline and recompiler (Windows). Same steps as
    build.sh:
      1. build xiso-extractor, extract the disc image to extracted\
      2. build xex-unpacker, unpack extracted\default.xex to extracted\default.pe
      3. build XenonAnalyse and XenonRecomp (thirdparty\XenonRecomp) with
         clang-cl into build\
      4. recompile default.xex with recomp\config.toml into build\recomp\

.DESCRIPTION
    Needs CMake and Visual Studio 2022 or later with the "Desktop development
    with C++" workload and the "C++ Clang tools for Windows" component
    (XenonRecomp requires Clang). CMake is taken from PATH, or else from the
    copy bundled with Visual Studio.

    If scripts are blocked, run it as:
      powershell -ExecutionPolicy Bypass -File .\build.ps1

.PARAMETER Iso
    Path to the disc image. Without it, the single .iso in the repository root
    is used.
#>
param(
    [string]$Iso
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$Root = $PSScriptRoot
Set-Location $Root

$OutDir = 'extracted'

function Step([string]$Message) {
    Write-Host ''
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Fail([string]$Message) {
    Write-Host "error: $Message" -ForegroundColor Red
    exit 1
}

# Runs a native command and stops if it fails.
function Run([string]$Exe, [string[]]$Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { Fail "$(Split-Path -Leaf $Exe) failed (exit code $LASTEXITCODE)" }
}

# Visual Studio installation with the C++ tools, via vswhere.
function Find-VisualStudio {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { return $null }
    $path = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $path) { return $null }
    return $path
}

function Find-CMake([string]$VisualStudio) {
    $cmd = Get-Command cmake -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    if ($VisualStudio) {
        $bundled = Join-Path $VisualStudio 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe'
        if (Test-Path $bundled) { return $bundled }
    }
    return $null
}

# A built executable: multi-config generators (Visual Studio) put it in a
# Release\ subdirectory, single-config ones (Ninja) directly in the directory.
function Find-Built([string]$Dir, [string]$Name) {
    foreach ($candidate in @((Join-Path $Dir "Release\$Name.exe"), (Join-Path $Dir "$Name.exe"))) {
        if (Test-Path $candidate) { return $candidate }
    }
    Fail "built $Name.exe not found under $Dir"
}

# Configure (first time only) and build one project. Existing build
# directories keep the generator and toolset they were configured with.
function Build-Project([string]$Source, [string]$Build, [string[]]$ConfigureArgs) {
    if (-not (Test-Path (Join-Path $Build 'CMakeCache.txt'))) {
        Run $CMake (@('-S', $Source, '-B', $Build) + $ConfigureArgs)
    }
    Run $CMake @('--build', $Build, '--config', 'Release', '--parallel')
}

$VisualStudio = Find-VisualStudio
$CMake = Find-CMake $VisualStudio
if (-not $CMake) { Fail 'CMake not found (install it, or Visual Studio with the C++ workload)' }
if (-not $VisualStudio) { Fail 'Visual Studio with the C++ tools (Desktop development with C++) not found' }

# Locate the disc image.
if (-not $Iso) {
    $isos = @(Get-ChildItem -Path $Root -Filter '*.iso' -File)
    if ($isos.Count -ne 1) { Fail "expected exactly one .iso in $Root (found $($isos.Count)); pass the path with -Iso" }
    $Iso = $isos[0].FullName
}
if (-not (Test-Path $Iso -PathType Leaf)) { Fail "disc image not found: $Iso" }

Step 'Building xiso-extractor'
Build-Project 'tools\xiso-extractor' 'tools\xiso-extractor\build' @()
$extractor = Find-Built 'tools\xiso-extractor\build' 'xiso-extractor'

Step "Extracting $(Split-Path -Leaf $Iso) to $OutDir\"
# --force: re-runs extract over an existing output directory.
Run $extractor @('--force', $Iso, $OutDir)

Step 'Building xex-unpacker'
Build-Project 'tools\xex-unpacker' 'tools\xex-unpacker\build' @()
$unpacker = Find-Built 'tools\xex-unpacker\build' 'xex-unpacker'

Step "Unpacking $OutDir\default.xex"
Run $unpacker @('--force', "$OutDir\default.xex", "$OutDir\default.pe")

# XenonRecomp (vendored, see thirdparty\XenonRecomp\VENDORED.md) requires
# Clang: built with clang-cl through Visual Studio (-T ClangCL).
Step 'Building XenonRecomp'
$clang = Get-ChildItem -Path (Join-Path $VisualStudio 'VC\Tools\Llvm') -Filter 'clang-cl.exe' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $clang) { Fail 'clang-cl not found: install the "C++ Clang tools for Windows" Visual Studio component' }
Build-Project 'thirdparty\XenonRecomp' 'build\XenonRecomp' @('-T', 'ClangCL', '-Wno-dev')
$recomp = Find-Built 'build\XenonRecomp\XenonRecomp' 'XenonRecomp'
$analyse = Find-Built 'build\XenonRecomp\XenonAnalyse' 'XenonAnalyse'

# Unchanged output files are not rewritten, so the directory is kept between
# runs (a later build of the generated code stays incremental).
Step 'Recompiling default.xex'
New-Item -ItemType Directory -Force -Path 'build\recomp' | Out-Null
$log = 'build\recomp.log'
& $recomp 'recomp\config.toml' 'thirdparty\XenonRecomp\XenonUtils\ppc_context.h' | Out-File -FilePath $log -Encoding utf8
if ($LASTEXITCODE -ne 0) { Fail "XenonRecomp failed (exit code $LASTEXITCODE); see $log" }
$issues = @(Get-Content $log | Where-Object { $_ -and $_ -notmatch 'Recompiling functions' })
if ($issues.Count -gt 0) {
    $issues | Select-Object -First 20 | ForEach-Object { Write-Host $_ -ForegroundColor Yellow }
    Fail "XenonRecomp reported $($issues.Count) problem(s); see $log"
}
$files = @(Get-ChildItem 'build\recomp' -File).Count

Step 'Done'
Write-Host "Game files: $OutDir\"
Write-Host "Executable image: $OutDir\default.pe (load at 0x82000000)"
Write-Host "Recompiler: $analyse, $recomp"
Write-Host "Recompiled code: build\recomp\ ($files files, log in $log)"

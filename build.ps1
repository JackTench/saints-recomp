<#
.SYNOPSIS
    Builds and runs the asset pipeline and recompiler (Windows). Same steps as
    build.sh:
      1. build xiso-extractor, extract the disc image to extracted\
      2. build xex-unpacker, unpack extracted\default.xex to extracted\default.pe
      3. build shader-recomp, extract the game's shaders to extracted\shaders\,
         translate them to HLSL in build\shaders\, download DXC and compile
         the HLSL to SPIR-V in build\spirv\
      4. build XenonAnalyse and XenonRecomp (thirdparty\XenonRecomp) with
         clang-cl into build\
      5. recompile default.xex with recomp\config.toml into build\recomp\
      6. build the runtime (runtime\, Cargo), which compiles build\recomp\
         into build\runtime-native\ and links it: an optimised (release)
         build, or with -Dev Cargo's dev profile

.DESCRIPTION
    Needs CMake and Visual Studio 2022 or later with the "Desktop development
    with C++" workload and the "C++ Clang tools for Windows" component
    (XenonRecomp requires Clang). CMake is the copy bundled with Visual
    Studio ("C++ CMake tools for Windows"), or else the one on PATH. The
    runtime also needs Rust (https://rustup.rs) with the default msvc
    toolchain. SDL3, for the window, is built from source with the rest.

    DXC, which compiles the shaders, is downloaded into build\tools\. Set
    the DXC environment variable to a dxc.exe to use that one instead.

    If scripts are blocked, run it as:
      powershell -ExecutionPolicy Bypass -File .\build.ps1

.PARAMETER Iso
    Path to the disc image. Without it, the single .iso in the repository root
    is used.

.PARAMETER Dev
    Build the runtime with Cargo's dev profile (runtime\target\debug\),
    quicker to build and with debug checks, instead of release
    (runtime\target\release\). Same as build.sh --dev.
#>
param(
    [string]$Iso,
    [switch]$Dev
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$Root = $PSScriptRoot
Set-Location $Root

$OutDir = 'extracted'

# DXC (https://github.com/microsoft/DirectXShaderCompiler) compiles the
# translated shaders to SPIR-V. This release is downloaded and checked against
# its SHA-256; changing the version downloads the new one. build.sh pins the
# same release's Linux archive.
$DxcVersion = 'v1.10.2611'
$DxcUrl = "https://github.com/microsoft/DirectXShaderCompiler/releases/download/$DxcVersion/dxc_2026_11_26.zip"
$DxcSha256 = 'c3a3a2ae487b80907671eb2b141749a875fe316f50de228d1bf20eb96374f113'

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

$VsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'

# Visual Studio installations (Build Tools and previews included) that have
# all the given components, newest first, via vswhere. Only complete ones,
# which CMake can use, unless -All.
function Get-VisualStudio([string[]]$Components, [switch]$All) {
    if (-not (Test-Path $VsWhere)) { return @() }
    $query = @('-prerelease', '-products', '*', '-utf8', '-format', 'json')
    if ($All) { $query += '-all' }
    if ($Components) { $query += @('-requires') + $Components }
    $json = & $VsWhere @query | Out-String
    if ($LASTEXITCODE -ne 0 -or -not $json.Trim()) { return @() }
    # Windows PowerShell's ConvertFrom-Json emits a JSON array as one object.
    $instances = @(ConvertFrom-Json $json)
    return @($instances | Sort-Object { [version]$_.installationVersion } -Descending)
}

# The MSVC compiler, and clang-cl with its MSBuild toolset (-T ClangCL).
$MsvcComponents = @('Microsoft.VisualStudio.Component.VC.Tools.x86.x64')
$ClangComponents = $MsvcComponents + @(
    'Microsoft.VisualStudio.Component.VC.Llvm.Clang',
    'Microsoft.VisualStudio.Component.VC.Llvm.ClangToolset')

# A vswhere field, or $null when this vswhere does not report it.
function Get-Field($Object, [string]$Name) {
    $field = $Object.PSObject.Properties[$Name]
    if ($field) { return $field.Value }
    return $null
}

# CMake arguments that select an installation's Visual Studio generator. The
# version lets CMake use the installation without looking it up again.
function Get-VSGeneratorArgs($Instance) {
    $version = $Instance.installationVersion
    $major = ([version]$version).Major
    $year = @{ 16 = '2019'; 17 = '2022'; 18 = '2026' }[$major]
    if (-not $year) { Fail "unsupported Visual Studio version $version at $($Instance.installationPath)" }
    return @('-G', "Visual Studio $major $year", "-DCMAKE_GENERATOR_INSTANCE=$($Instance.installationPath),version=$version")
}

# CMake bundled with Visual Studio, which always knows that version's
# generator, or else the one on PATH.
function Find-CMake([string]$VisualStudio) {
    $bundled = Join-Path $VisualStudio 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe'
    if (Test-Path $bundled) { return $bundled }
    $cmd = Get-Command cmake -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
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

# Configure (first time only) and build one project. The configure arguments
# are recorded in the build directory; when they change (another Visual
# Studio, say), the directory is deleted and configured again, since CMake
# cannot switch generator or instance in place.
function Build-Project([string]$Source, [string]$Build, [string[]]$ConfigureArgs) {
    $configure = @('-S', $Source, '-B', $Build) + $ConfigureArgs
    $stamp = Join-Path $Build 'build-ps1-configure.txt'
    $wanted = $configure -join "`n"
    if (Test-Path $Build) {
        $recorded = if (Test-Path $stamp) { (Get-Content $stamp -Raw).TrimEnd() } else { $null }
        if ($recorded -ne $wanted) {
            Write-Host "Configuration changed: deleting $Build"
            Remove-Item -Recurse -Force $Build
        }
    }
    if (-not (Test-Path (Join-Path $Build 'CMakeCache.txt'))) {
        Run $CMake $configure
        Set-Content -Path $stamp -Value $wanted -Encoding utf8
    }
    Run $CMake @('--build', $Build, '--config', 'Release', '--parallel')
}

# Path, size and modification time of each file under the given paths, one
# per line, sorted; files whose full path is in $Exclude are left out. A
# missing path lists nothing.
# Whether a file is one of the excluded paths, or inside one.
function Test-Excluded([string]$File, [string[]]$Excluded) {
    foreach ($path in $Excluded) {
        if ($File -eq $path -or $File.StartsWith($path + '\', [StringComparison]::OrdinalIgnoreCase)) { return $true }
    }
    return $false
}

function Get-Fingerprint([string[]]$Paths, [string[]]$Exclude = @()) {
    $excluded = @($Exclude | ForEach-Object { [IO.Path]::GetFullPath((Join-Path $Root $_)) })
    $lines = foreach ($path in $Paths) {
        if (-not (Test-Path -LiteralPath $path)) { continue }
        Get-ChildItem -LiteralPath $path -File -Recurse -Force |
            Where-Object { -not (Test-Excluded $_.FullName $excluded) } |
            ForEach-Object { "$($_.FullName) $($_.Length) $($_.LastWriteTimeUtc.Ticks)" }
    }
    return (@($lines) | Sort-Object -CaseSensitive) -join "`n"
}

# Extracting, unpacking, the shader steps and recompiling are skipped when
# their inputs (disc image, default.xex, packfiles\, the shaders before them or
# recomp\, and the tools) and outputs are as the last successful run left
# them, recorded in build\stamps\. Delete a stamp to force that step.
$Stamps = Join-Path $Root 'build\stamps'

# Runs a step (the Action script block) unless its stamp matches the current
# fingerprint (from the Fingerprint script block); on success records the new
# one.
function Invoke-Stamped([string]$Name, [scriptblock]$Fingerprint, [scriptblock]$Action) {
    $stamp = Join-Path $Stamps $Name
    if ((Test-Path $stamp) -and (Get-Content $stamp -Raw).TrimEnd() -ceq (& $Fingerprint)) {
        Write-Host "Up to date, skipping (delete $stamp to force)"
        return
    }
    New-Item -ItemType Directory -Force -Path $Stamps | Out-Null
    Remove-Item -Force -ErrorAction SilentlyContinue $stamp
    & $Action
    Set-Content -Path $stamp -Value (& $Fingerprint) -Encoding utf8
}

# The dxc.exe to compile shaders with: $env:DXC if set, else the pinned
# release in build\tools\dxc-<version>\, downloaded unless already there. It
# is unpacked beside its final place and moved there whole, so an interrupted
# download is never mistaken for one. Earlier versions are deleted. The
# archive has x64, x86 and arm64 builds; this machine's is used.
function Find-Dxc {
    if ($env:DXC) {
        $cmd = Get-Command $env:DXC -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $cmd) { Fail "DXC is set to $env:DXC, which is not an executable" }
        Write-Host "Using $($cmd.Source) (from DXC)"
        return $cmd.Source
    }
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'x64' }
    $dir = "build\tools\dxc-$DxcVersion"
    $dxc = "$dir\bin\$arch\dxc.exe"
    if (Test-Path $dxc) {
        Write-Host "Using $dxc"
        return $dxc
    }
    $part = "$dir.part"
    if (Test-Path $part) { Remove-Item -Recurse -Force $part }
    New-Item -ItemType Directory -Force -Path $part | Out-Null
    $archive = "$part\dxc.zip"
    Write-Host "Downloading $DxcUrl"
    # Windows PowerShell 5.1: TLS 1.2 may be off by default, and the progress
    # bar slows the download down many times over.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $previousProgress = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'
    try {
        Invoke-WebRequest -Uri $DxcUrl -OutFile $archive -UseBasicParsing
    } catch {
        Fail "downloading DXC failed: $($_.Exception.Message)"
    } finally {
        $ProgressPreference = $previousProgress
    }
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash -ne $DxcSha256) {
        Remove-Item -Recurse -Force $part
        Fail 'the DXC download does not match its SHA-256, so it was deleted'
    }
    Expand-Archive -LiteralPath $archive -DestinationPath "$part\unpacked"
    if (-not (Test-Path "$part\unpacked\bin\$arch\dxc.exe")) { Fail "the DXC archive has no bin\$arch\dxc.exe" }
    Move-Item -LiteralPath "$part\unpacked" -Destination $dir
    Remove-Item -Recurse -Force $part
    Get-ChildItem -Path 'build\tools' -Directory -Filter 'dxc-*' |
        Where-Object { $_.Name -ne "dxc-$DxcVersion" } |
        ForEach-Object { Remove-Item -Recurse -Force $_.FullName }
    # To the console: anything left in the pipeline would be returned too.
    Run $dxc @('--version') | Out-Host
    return $dxc
}

# Everything is built with one Visual Studio installation: the newest
# complete one with the MSVC and Clang tools (XenonRecomp requires Clang).
# Checked before anything is built or extracted.
$installs = @(Get-VisualStudio $ClangComponents)
if ($installs.Count -eq 0) {
    $all = @(Get-VisualStudio @() -All)
    if ($all.Count -eq 0) { Fail 'Visual Studio not found: install it with "Desktop development with C++" and "C++ Clang tools for Windows"' }
    Write-Host 'No complete Visual Studio installation has the C++ and Clang tools. Found:'
    foreach ($inst in $all) {
        $cl = Get-ChildItem -Path (Join-Path $inst.installationPath 'VC\Tools\Llvm') -Filter 'clang-cl.exe' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
        $notes = @(if ($cl) { 'clang-cl.exe present' } else { 'no clang-cl.exe' })
        if ((Get-Field $inst 'isComplete') -eq $false) { $notes += 'INCOMPLETE: resume or repair it in the Visual Studio Installer' }
        if ((Get-Field $inst 'isRebootRequired') -eq $true) { $notes += 'REBOOT REQUIRED' }
        Write-Host "  $($inst.displayName) $($inst.installationVersion) at $($inst.installationPath): $($notes -join '; ')"
    }
    Fail 'in the Visual Studio Installer, Modify one: "Desktop development with C++" with "C++ Clang tools for Windows"'
}
$VS = $installs[0]
$VisualStudio = $VS.installationPath
$Generator = Get-VSGeneratorArgs $VS
Write-Host "Using $($VS.displayName) $($VS.installationVersion) at $VisualStudio"
$CMake = Find-CMake $VisualStudio
if (-not $CMake) { Fail 'CMake not found (install it, or Visual Studio with the C++ workload)' }
Write-Host "Using CMake at $CMake"
$Cargo = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $Cargo) { Fail 'cargo not found: install Rust from https://rustup.rs' }

# Locate the disc image.
if (-not $Iso) {
    $isos = @(Get-ChildItem -Path $Root -Filter '*.iso' -File)
    if ($isos.Count -ne 1) { Fail "expected exactly one .iso in $Root (found $($isos.Count)); pass the path with -Iso" }
    $Iso = $isos[0].FullName
}
if (-not (Test-Path $Iso -PathType Leaf)) { Fail "disc image not found: $Iso" }

Step 'Building xiso-extractor'
Build-Project 'tools\xiso-extractor' 'build\tools\xiso-extractor' $Generator
$extractor = Find-Built 'build\tools\xiso-extractor' 'xiso-extractor'

Step "Extracting $(Split-Path -Leaf $Iso) to $OutDir\"
# --force: re-runs extract over an existing output directory.
Invoke-Stamped 'extract' {
    (Get-Fingerprint @($Iso, $extractor)) + "`n" + (Get-Fingerprint @($OutDir) -Exclude @("$OutDir\default.pe", "$OutDir\shaders"))
} { Run $extractor @('--force', $Iso, $OutDir) }

Step 'Building xex-unpacker'
Build-Project 'tools\xex-unpacker' 'build\tools\xex-unpacker' $Generator
$unpacker = Find-Built 'build\tools\xex-unpacker' 'xex-unpacker'

Step "Unpacking $OutDir\default.xex"
Invoke-Stamped 'unpack' {
    Get-Fingerprint @("$OutDir\default.xex", $unpacker, "$OutDir\default.pe")
} { Run $unpacker @('--force', "$OutDir\default.xex", "$OutDir\default.pe") }

Step 'Building shader-recomp'
Build-Project 'tools\shader-recomp' 'build\tools\shader-recomp' $Generator
$shaderTool = Find-Built 'build\tools\shader-recomp' 'shader-recomp'

# Each output directory is the tool's alone: emptied first, so no shader from
# an earlier run is left behind.
Step "Extracting shaders to $OutDir\shaders\"
Invoke-Stamped 'shaders' {
    Get-Fingerprint @("$OutDir\packfiles", $shaderTool, "$OutDir\shaders")
} {
    if (Test-Path "$OutDir\shaders") { Remove-Item -Recurse -Force "$OutDir\shaders" }
    Run $shaderTool @('extract', $OutDir, "$OutDir\shaders")
}

Step 'Translating shaders to build\shaders\'
Invoke-Stamped 'hlsl' {
    Get-Fingerprint @("$OutDir\shaders", $shaderTool, 'build\shaders')
} {
    if (Test-Path 'build\shaders') { Remove-Item -Recurse -Force 'build\shaders' }
    Run $shaderTool @('hlsl', "$OutDir\shaders", 'build\shaders')
}

Step 'Getting DXC'
$dxc = Find-Dxc

Step 'Compiling shaders to build\spirv\'
Invoke-Stamped 'spirv' {
    Get-Fingerprint @('build\shaders', $shaderTool, $dxc, 'build\spirv')
} {
    if (Test-Path 'build\spirv') { Remove-Item -Recurse -Force 'build\spirv' }
    Run $shaderTool @('spirv', $dxc, 'build\shaders', 'build\spirv')
}

# XenonRecomp (vendored, see thirdparty\XenonRecomp\VENDORED.md) requires
# Clang: built with clang-cl through Visual Studio (-T ClangCL).
Step 'Building XenonRecomp'
Build-Project 'thirdparty\XenonRecomp' 'build\XenonRecomp' ($Generator + @('-T', 'ClangCL', '-Wno-dev'))
$recomp = Find-Built 'build\XenonRecomp\XenonRecomp' 'XenonRecomp'
$analyse = Find-Built 'build\XenonRecomp\XenonAnalyse' 'XenonAnalyse'

# Unchanged output files are not rewritten, so the directory is kept between
# runs (a later build of the generated code stays incremental).
Step 'Recompiling default.xex'
$log = 'build\recomp.log'
$ppcContext = 'thirdparty\XenonRecomp\XenonUtils\ppc_context.h'
Invoke-Stamped 'recomp' {
    Get-Fingerprint @("$OutDir\default.xex", 'recomp', $recomp, $ppcContext, 'build\recomp')
} {
    New-Item -ItemType Directory -Force -Path 'build\recomp' | Out-Null
    & $recomp 'recomp\config.toml' $ppcContext | Out-File -FilePath $log -Encoding utf8
    if ($LASTEXITCODE -ne 0) { Fail "XenonRecomp failed (exit code $LASTEXITCODE); see $log" }
    $issues = @(Get-Content $log | Where-Object { $_ -and $_ -notmatch 'Recompiling functions' })
    if ($issues.Count -gt 0) {
        $issues | Select-Object -First 20 | ForEach-Object { Write-Host $_ -ForegroundColor Yellow }
        Fail "XenonRecomp reported $($issues.Count) problem(s); see $log"
    }
}
$files = @(Get-ChildItem 'build\recomp' -File).Count

# runtime\build.rs finds Visual Studio the same way; CMAKE makes it use the
# CMake chosen above. The profile is for the Rust code: the recompiled C++ is
# always optimised. Cargo puts the dev profile's output in debug\.
if ($Dev) { $CargoProfile = 'dev'; $RuntimeDir = 'debug' } else { $CargoProfile = 'release'; $RuntimeDir = 'release' }
Step "Building the runtime ($CargoProfile profile)"
# Restored afterwards: run from a prompt, the script shares its environment.
$previousCMake = $env:CMAKE
$env:CMAKE = $CMake
try {
    Run $Cargo.Source @('build', '--manifest-path', 'runtime\Cargo.toml', '--profile', $CargoProfile)
} finally {
    $env:CMAKE = $previousCMake
}
# For play.ps1 and play.sh: which build to run.
Set-Content -LiteralPath 'build\runtime-profile' -Value $RuntimeDir -Encoding ascii

Step 'Done'
Write-Host "Game files: $OutDir\"
Write-Host "Executable image: $OutDir\default.pe (load at 0x82000000)"
Write-Host "Shaders: $OutDir\shaders\ ($(@(Get-ChildItem "$OutDir\shaders" -File -Recurse).Count) files), HLSL in build\shaders\ ($(@(Get-ChildItem 'build\shaders' -Filter '*.hlsl' -File).Count) files), SPIR-V in build\spirv\ ($(@(Get-ChildItem 'build\spirv' -Filter '*.spv' -File).Count) files)"
Write-Host "Recompiler: $analyse, $recomp"
Write-Host "Recompiled code: build\recomp\ ($files files, log in $log)"
Write-Host "Runtime: runtime\target\$RuntimeDir\runtime.exe ($CargoProfile profile; .\play.ps1 runs it)"

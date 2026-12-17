#!/usr/bin/env bash
# Builds and runs the asset pipeline (Linux):
#   1. build xiso-extractor, extract the disc image to extracted/
#   2. build xex-unpacker, unpack extracted/default.xex to extracted/default.pe
#   3. build shader-recomp, extract the game's shaders to extracted/shaders/,
#      translate them to HLSL in build/shaders/, download DXC and compile the
#      HLSL to SPIR-V in build/spirv/
#   4. build XenonAnalyse and XenonRecomp (thirdparty/XenonRecomp) with Clang
#      into build/
#   5. recompile default.xex with recomp/config.toml into build/recomp/
#   6. build the runtime (runtime/, Cargo), which compiles build/recomp/ into
#      build/runtime-native/ and links it: an optimised (release) build, or
#      with --dev Cargo's dev profile, quicker to build and with debug checks
#
# The tools (xiso-extractor, xex-unpacker, shader-recomp) are built into
# build/tools/, and DXC is downloaded there.
#
# build.ps1 does the same on Windows.
#
# Usage: ./build.sh [--dev] [path/to/game.iso]
# Without a path, the single .iso in the repository root is used.
#   --dev  build the runtime with Cargo's dev profile
#          (runtime/target/debug/) instead of release (runtime/target/release/)
#
# Environment:
#   DXC  a dxc executable to compile shaders with, instead of downloading the
#        pinned release (which is x86_64 only), e.g. a distribution's package
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

OUT_DIR="extracted"

# DXC (https://github.com/microsoft/DirectXShaderCompiler) compiles the
# translated shaders to SPIR-V. This release is downloaded and checked against
# its SHA-256; changing the version downloads the new one. build.ps1 pins the
# same release's Windows archive.
DXC_VERSION="v1.10.2611"
DXC_URL="https://github.com/microsoft/DirectXShaderCompiler/releases/download/$DXC_VERSION/linux_dxc_2026_11_25.x86_x64.tar.gz"
DXC_SHA256="71ee050836a94a9086dd8dfae37c7aa82e7bec55743f4601c3c38d6fb648f005"

if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then BOLD=$'\033[1;36m' RED=$'\033[1;31m' RESET=$'\033[0m'; else BOLD='' RED='' RESET=''; fi
step() { printf '\n%s==> %s%s\n' "$BOLD" "$*" "$RESET"; }
fail() { printf '%serror:%s %s\n' "$RED" "$RESET" "$*" >&2; exit 1; }

command -v cmake >/dev/null || fail "cmake is not installed"
command -v cargo >/dev/null || fail "cargo is not installed (https://rustup.rs)"
# The runtime's window links the system's SDL3.
if command -v pkg-config >/dev/null && ! pkg-config --exists sdl3; then
    fail "SDL3 is not installed (Arch: pacman -S sdl3; Debian/Ubuntu: apt install libsdl3-dev)"
fi

# Configure (first time only) and build one tool. Prefers Ninja for new build
# directories; existing ones keep the generator they were configured with.
build_tool() {
    local src="tools/$1" build="build/tools/$1"
    local generator=()
    if [[ ! -f "$build/CMakeCache.txt" ]] && command -v ninja >/dev/null; then
        generator=(-G Ninja)
    fi
    cmake -S "$src" -B "$build" "${generator[@]}" -DCMAKE_BUILD_TYPE=Release
    cmake --build "$build" --parallel
}

# XenonRecomp (vendored, see thirdparty/XenonRecomp/VENDORED.md) requires
# Clang 18+. Built out of source so build files stay out of thirdparty/.
build_xenonrecomp() {
    local src="thirdparty/XenonRecomp" build="build/XenonRecomp"
    [[ -f "$src/CMakeLists.txt" ]] || fail "$src is missing"
    command -v clang >/dev/null && command -v clang++ >/dev/null || fail "clang is not installed (XenonRecomp requires it)"
    local generator=()
    if [[ ! -f "$build/CMakeCache.txt" ]] && command -v ninja >/dev/null; then
        generator=(-G Ninja)
    fi
    cmake -S "$src" -B "$build" "${generator[@]}" -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++ -Wno-dev
    cmake --build "$build" --parallel
}

# Path, size and modification time of each file under the given paths (find
# arguments may follow), one per line, sorted. A missing path lists nothing.
fingerprint() {
    { find "$@" -type f -printf '%p %s %T@\n' 2>/dev/null || true; } | LC_ALL=C sort
}

# Extracting, unpacking, the shader steps and recompiling are skipped when
# their inputs (disc image, default.xex, packfiles/, the shaders before them or
# recomp/, and the tools) and outputs are as the last successful run left
# them, recorded in build/stamps/. Delete a stamp to force that step.
STAMPS="build/stamps"
extract_fingerprint() {
    fingerprint "$ISO" "$extractor"
    fingerprint "$OUT_DIR" ! -path "$OUT_DIR/default.pe" ! -path "$OUT_DIR/shaders/*"
}
unpack_fingerprint() {
    fingerprint "$OUT_DIR/default.xex" "$unpacker" "$OUT_DIR/default.pe"
}
shaders_fingerprint() {
    fingerprint "$OUT_DIR/packfiles" "$shader_tool" "$OUT_DIR/shaders"
}
hlsl_fingerprint() {
    fingerprint "$OUT_DIR/shaders" "$shader_tool" build/shaders
}
spirv_fingerprint() {
    fingerprint build/shaders "$shader_tool" "$dxc" build/spirv
}
recomp_fingerprint() {
    fingerprint "$OUT_DIR/default.xex" recomp "$recompiler" "$ppc_context" build/recomp
}

# Sets dxc: $DXC if given, else the pinned release in build/tools/dxc-<version>/,
# downloaded unless already there. It is unpacked beside its final place and
# moved there whole, so an interrupted download is never mistaken for one.
# Earlier versions are deleted.
find_dxc() {
    if [[ -n "${DXC:-}" ]]; then
        dxc="$(command -v "$DXC")" || fail "DXC is set to $DXC, which is not an executable"
        echo "Using $dxc (from DXC)"
        return
    fi
    local dir="build/tools/dxc-$DXC_VERSION"
    dxc="$dir/bin/dxc"
    if [[ -x "$dxc" ]]; then
        echo "Using $dxc"
        return
    fi
    [[ "$(uname -m)" == x86_64 ]] || fail "DXC's Linux release is x86_64 only; install dxc and set DXC to it"
    command -v curl >/dev/null || fail "curl is not installed (needed to download DXC)"
    command -v sha256sum >/dev/null || fail "sha256sum is not installed (needed to check DXC)"
    local part="$dir.part"
    rm -rf "$part"
    mkdir -p "$part/unpacked"
    echo "Downloading $DXC_URL"
    curl -fL --retry 3 --progress-bar -o "$part/dxc.tar.gz" "$DXC_URL" || fail "downloading DXC failed"
    if ! echo "$DXC_SHA256  $part/dxc.tar.gz" | sha256sum -c --quiet - >/dev/null 2>&1; then
        rm -rf "$part"
        fail "the DXC download does not match its SHA-256, so it was deleted"
    fi
    tar -xzf "$part/dxc.tar.gz" -C "$part/unpacked"
    [[ -x "$part/unpacked/bin/dxc" ]] || fail "the DXC archive has no bin/dxc"
    mv "$part/unpacked" "$dir"
    rm -rf "$part"
    find build/tools -maxdepth 1 -name 'dxc-*' ! -name "dxc-$DXC_VERSION" -exec rm -rf {} +
    "$dxc" --version
}

# Runs a step unless its stamp matches the current fingerprint; on success
# records the new one. Usage: run_stamped NAME FINGERPRINT-FUNCTION COMMAND...
run_stamped() {
    local stamp="$STAMPS/$1" fp="$2"
    shift 2
    if [[ -f "$stamp" && "$(cat "$stamp")" == "$($fp)" ]]; then
        echo "Up to date, skipping (delete $stamp to force)"
        return
    fi
    mkdir -p "$STAMPS"
    rm -f "$stamp"
    "$@"
    "$fp" > "$stamp"
}

# Locate the disc image.
# Options, then the disc image's path, if given.
CARGO_PROFILE="release"
paths=()
for arg in "$@"; do
    case "$arg" in
        --dev) CARGO_PROFILE="dev" ;;
        -*) fail "unknown option: $arg (usage: ./build.sh [--dev] [path/to/game.iso])" ;;
        *) paths+=("$arg") ;;
    esac
done
[[ ${#paths[@]} -le 1 ]] || fail "more than one disc image given: ${paths[*]}"
set -- ${paths[@]+"${paths[@]}"}

if [[ $# -ge 1 ]]; then
    ISO="$1"
else
    shopt -s nullglob
    isos=(./*.iso)
    shopt -u nullglob
    [[ ${#isos[@]} -eq 1 ]] || fail "expected exactly one .iso in $ROOT (found ${#isos[@]}); pass the path as an argument"
    ISO="${isos[0]}"
fi
[[ -f "$ISO" ]] || fail "disc image not found: $ISO"

step "Building xiso-extractor"
build_tool xiso-extractor

extractor="build/tools/xiso-extractor/xiso-extractor"

step "Extracting $(basename "$ISO") to $OUT_DIR/"
# --force: re-runs extract over an existing output directory.
run_stamped extract extract_fingerprint "$extractor" --force "$ISO" "$OUT_DIR"

step "Building xex-unpacker"
build_tool xex-unpacker
unpacker="build/tools/xex-unpacker/xex-unpacker"

step "Unpacking $OUT_DIR/default.xex"
run_stamped unpack unpack_fingerprint "$unpacker" --force "$OUT_DIR/default.xex" "$OUT_DIR/default.pe"

step "Building shader-recomp"
build_tool shader-recomp
shader_tool="build/tools/shader-recomp/shader-recomp"

# Each output directory is the tool's alone: emptied first, so no shader from
# an earlier run is left behind.
extract_shaders() {
    rm -rf "$OUT_DIR/shaders"
    "$shader_tool" extract "$OUT_DIR" "$OUT_DIR/shaders"
}
step "Extracting shaders to $OUT_DIR/shaders/"
run_stamped shaders shaders_fingerprint extract_shaders

translate_shaders() {
    rm -rf build/shaders
    "$shader_tool" hlsl "$OUT_DIR/shaders" build/shaders
}
step "Translating shaders to build/shaders/"
run_stamped hlsl hlsl_fingerprint translate_shaders

step "Getting DXC"
find_dxc

compile_shaders() {
    rm -rf build/spirv
    "$shader_tool" spirv "$dxc" build/shaders build/spirv
}
step "Compiling shaders to build/spirv/"
run_stamped spirv spirv_fingerprint compile_shaders

step "Building XenonRecomp"
build_xenonrecomp

# Unchanged output files are not rewritten, so the directory is kept between
# runs (a later build of the generated code stays incremental).
recompiler="build/XenonRecomp/XenonRecomp/XenonRecomp"
ppc_context="thirdparty/XenonRecomp/XenonUtils/ppc_context.h"
recompile() {
    mkdir -p build/recomp
    "$recompiler" recomp/config.toml "$ppc_context" > build/recomp.log \
        || fail "XenonRecomp failed; see build/recomp.log"
    local issues
    issues="$(grep -v 'Recompiling functions' build/recomp.log | grep -v '^$' || true)"
    if [[ -n "$issues" ]]; then
        head -20 <<< "$issues" >&2
        fail "XenonRecomp reported $(wc -l <<< "$issues") problem(s); see build/recomp.log"
    fi
}
step "Recompiling default.xex"
run_stamped recomp recomp_fingerprint recompile

# The profile is for the Rust code: the recompiled C++ is always optimised
# (see runtime/build.rs). Cargo puts the dev profile's output in debug/.
if [[ "$CARGO_PROFILE" == "dev" ]]; then RUNTIME_DIR="debug"; else RUNTIME_DIR="release"; fi
step "Building the runtime ($CARGO_PROFILE profile)"
cargo build --manifest-path runtime/Cargo.toml --profile "$CARGO_PROFILE" || fail "building the runtime failed"
# For play.sh and play.ps1: which build to run.
echo "$RUNTIME_DIR" > build/runtime-profile

step "Done"
echo "Game files: $OUT_DIR/"
echo "Executable image: $OUT_DIR/default.pe (load at 0x82000000)"
echo "Shaders: $OUT_DIR/shaders/ ($(find "$OUT_DIR/shaders" -type f | wc -l) files), HLSL in build/shaders/ ($(find build/shaders -name '*.hlsl' | wc -l) files), SPIR-V in build/spirv/ ($(find build/spirv -name '*.spv' | wc -l) files)"
echo "Recompiler: build/XenonRecomp/XenonAnalyse/XenonAnalyse, build/XenonRecomp/XenonRecomp/XenonRecomp"
echo "Recompiled code: build/recomp/ ($(find build/recomp -maxdepth 1 -type f | wc -l) files, log in build/recomp.log)"
echo "Runtime: runtime/target/$RUNTIME_DIR/runtime ($CARGO_PROFILE profile; ./play.sh runs it)"

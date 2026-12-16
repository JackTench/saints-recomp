#!/usr/bin/env bash
# Builds and runs the asset pipeline (Linux):
#   1. build xiso-extractor, extract the disc image to extracted/
#   2. build xex-unpacker, unpack extracted/default.xex to extracted/default.pe
#   3. build shader-recomp, extract the game's shaders to extracted/shaders/
#      and translate them to HLSL in build/shaders/
#   4. build XenonAnalyse and XenonRecomp (thirdparty/XenonRecomp) with Clang
#      into build/
#   5. recompile default.xex with recomp/config.toml into build/recomp/
#   6. build the runtime (runtime/, Cargo), which compiles build/recomp/ into
#      build/runtime-native/ and links it
#
# The tools (xiso-extractor, xex-unpacker, shader-recomp) are built into
# build/tools/
#
# build.ps1 does the same on Windows.
#
# Usage: ./build.sh [path/to/game.iso]
# Without an argument, the single .iso in the repository root is used.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

OUT_DIR="extracted"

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

# Extraction, unpacking, shader extraction and recompiling are skipped when
# their inputs (disc image, default.xex, packfiles/ or recomp/, and the tool)
# and outputs are as the last successful run left them, recorded in build/stamps/. Delete a stamp to force
# that step.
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
recomp_fingerprint() {
    fingerprint "$OUT_DIR/default.xex" recomp "$recompiler" "$ppc_context" build/recomp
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

# Debug profile for the Rust code; the recompiled C++ is always optimised
# (see runtime/build.rs).
step "Building the runtime"
cargo build --manifest-path runtime/Cargo.toml || fail "building the runtime failed"

step "Done"
echo "Game files: $OUT_DIR/"
echo "Executable image: $OUT_DIR/default.pe (load at 0x82000000)"
echo "Shaders: $OUT_DIR/shaders/ ($(find "$OUT_DIR/shaders" -type f | wc -l) files), HLSL in build/shaders/ ($(find build/shaders -name '*.hlsl' | wc -l) files)"
echo "Recompiler: build/XenonRecomp/XenonAnalyse/XenonAnalyse, build/XenonRecomp/XenonRecomp/XenonRecomp"
echo "Recompiled code: build/recomp/ ($(find build/recomp -maxdepth 1 -type f | wc -l) files, log in build/recomp.log)"
echo "Runtime: runtime/target/debug/runtime"

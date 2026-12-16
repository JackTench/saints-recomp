#!/usr/bin/env bash
# Creates the Ghidra project for the unpacked executable (Linux):
#   ghidra/saints-row.gpr, with extracted/default.pe imported as raw big-endian
#   PowerPC at 0x82000000, sections split out, .pdata functions and import
#   thunks set up by XenonSetup.java, then auto-analysed.
#
# Usage: thirdparty/ghidra/import.sh [--no-analysis]
# Run ./build.sh first so extracted/default.xex and extracted/default.pe exist.
# Finds Ghidra through GHIDRA_INSTALL_DIR, else /opt/ghidra (Arch's package).
# Re-running replaces the program in the project (any manual work in it is lost).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

PROJECT_DIR="ghidra"
PROJECT_NAME="saints-row"
IMAGE="extracted/default.pe"
XEX="extracted/default.xex"
UNPACKER="build/tools/xex-unpacker/xex-unpacker"
# Ghidra's PowerPC 64-bit with 32-bit pointers and AltiVec (VMX128 is not decoded).
LANGUAGE="PowerPC:BE:64:A2ALT-32addr"

fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

analysis=()
case "${1:-}" in
    "") ;;
    --no-analysis) analysis=(-noanalysis) ;;
    *) fail "unknown option: $1" ;;
esac

GHIDRA="${GHIDRA_INSTALL_DIR:-/opt/ghidra}"
HEADLESS="$GHIDRA/support/analyzeHeadless"
[[ -x "$HEADLESS" ]] || fail "Ghidra not found at $GHIDRA (install it, or set GHIDRA_INSTALL_DIR)"
[[ -f "$IMAGE" && -f "$XEX" ]] || fail "$IMAGE or $XEX missing: run ./build.sh first"
[[ -x "$UNPACKER" ]] || fail "$UNPACKER missing: run ./build.sh first"

mkdir -p "$PROJECT_DIR"
IMPORTS="$PROJECT_DIR/imports.txt"
"$UNPACKER" --info --imports --no-color --no-progress "$XEX" > "$IMPORTS"

"$HEADLESS" "$PROJECT_DIR" "$PROJECT_NAME" \
    -import "$IMAGE" -overwrite \
    -loader BinaryLoader -loader-baseAddr 0x82000000 \
    -processor "$LANGUAGE" -cspec default \
    -scriptPath "$ROOT/thirdparty/ghidra" \
    -preScript XenonSetup.java "$ROOT/$IMPORTS" \
    "${analysis[@]}"

echo
echo "Project: $PROJECT_DIR/$PROJECT_NAME.gpr (open it with ghidraRun)"

#!/usr/bin/env bash
# Runs the saints-recomp runtime with the extracted game files.
#
# Usage: ./play.sh [game-directory]
# Without an argument, the 'extracted' directory is used (where build.sh places files).
#
# The game directory must contain 'default.pe', the unpacked executable image.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

GAME_DIR="${1:-extracted}"

if [[ ! -f "$GAME_DIR/default.pe" ]]; then
    echo "error: game directory does not contain 'default.pe': $GAME_DIR" >&2
    exit 1
fi

# The runtime binary, as build.sh builds it (debug profile, runtime/ is its
# own Cargo project).
RUNTIME="$ROOT/runtime/target/debug/runtime"
if [[ ! -x "$RUNTIME" ]]; then
    echo "error: runtime not found at $RUNTIME" >&2
    echo "Please run ./build.sh first to build the project." >&2
    exit 1
fi

"$RUNTIME" "$GAME_DIR"

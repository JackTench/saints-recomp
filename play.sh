#!/usr/bin/env bash
# Runs the saints-recomp runtime with the extracted game files.
#
# Usage: ./play.sh [game-directory] [runtime options...]
# Without a directory, the 'extracted' directory is used (where build.sh places
# files). Options (such as --trace-imports) go to the runtime; see
# runtime --help.
#
# The game directory must contain 'default.pe', the unpacked executable image.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

GAME_DIR="extracted"
if [[ $# -ge 1 && "$1" != -* ]]; then
    GAME_DIR="$1"
    shift
fi

if [[ ! -f "$GAME_DIR/default.pe" ]]; then
    echo "error: game directory does not contain 'default.pe': $GAME_DIR" >&2
    exit 1
fi

# The runtime binary, as build.sh last built it (runtime/ is its own Cargo
# project): release, or with build.sh --dev debug, as build/runtime-profile
# records.
PROFILE_DIR="release"
if [[ -f build/runtime-profile ]]; then
    PROFILE_DIR="$(< build/runtime-profile)"
fi
RUNTIME="$ROOT/runtime/target/$PROFILE_DIR/runtime"
if [[ ! -x "$RUNTIME" ]]; then
    echo "error: runtime not found at $RUNTIME" >&2
    echo "Please run ./build.sh first to build the project." >&2
    exit 1
fi

"$RUNTIME" "$GAME_DIR" "$@"

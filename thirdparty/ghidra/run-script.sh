#!/usr/bin/env bash
# Runs a Ghidra script from thirdparty/ghidra headless against the project, read-only:
# nothing the script changes is saved, and no analysis runs.
#
# Usage: thirdparty/ghidra/run-script.sh <Script.java> [script arguments...]
# Examples:
#   thirdparty/ghidra/run-script.sh Decompile.java out.c 825DAB58 825E25B0
#   thirdparty/ghidra/run-script.sh FindStrings.java D3D
# The project must exist (thirdparty/ghidra/import.sh), and must not be open in
# Ghidra at the same time. The script's output (println) is printed without
# Ghidra's log prefix; the full log goes to build/ghidra-script.log.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

[[ $# -ge 1 ]] || fail "usage: $0 <Script.java> [script arguments...]"
SCRIPT="$1"
shift
[[ -f "thirdparty/ghidra/$SCRIPT" ]] || fail "no script thirdparty/ghidra/$SCRIPT"

GHIDRA="${GHIDRA_INSTALL_DIR:-/opt/ghidra}"
HEADLESS="$GHIDRA/support/analyzeHeadless"
[[ -x "$HEADLESS" ]] || fail "Ghidra not found at $GHIDRA (install it, or set GHIDRA_INSTALL_DIR)"
[[ -f ghidra/saints-row.gpr ]] || fail "no Ghidra project: run thirdparty/ghidra/import.sh first"
[[ ! -e ghidra/saints-row.lock ]] || fail "the project is open in Ghidra (ghidra/saints-row.lock): close it first"

mkdir -p build
LOG="build/ghidra-script.log"
status=0
"$HEADLESS" ghidra saints-row -process default.pe -noanalysis -readOnly \
    -scriptPath "$ROOT/thirdparty/ghidra" -postScript "$SCRIPT" "$@" > "$LOG" 2>&1 || status=$?

# println lines look like "INFO  Script.java> text (GhidraScript)".
sed -n "s/^.*${SCRIPT}> \(.*\) (GhidraScript) *$/\1/p" "$LOG"
if [[ $status -ne 0 ]] || grep -qE "^(ERROR|SEVERE)|Exception" "$LOG"; then
    grep -E "^(ERROR|SEVERE)|Exception" "$LOG" | head -5 >&2
    fail "the script failed; see $LOG"
fi

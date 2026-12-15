# ghidra

Builds a Ghidra project for the unpacked executable, for reverse engineering
alongside the recompiler. Analysis only: XenonRecomp reads `default.xex`
directly and does not use this project.

## Requirements

- Ghidra 12.x (Arch: `pacman -S ghidra`, installed to `/opt/ghidra`; elsewhere
  set `GHIDRA_INSTALL_DIR`), which needs Java 25 or newer
- `extracted/default.pe` and `extracted/default.xex` from `./build.sh`

## Usage

```sh
tools/ghidra/import.sh                # import and auto-analyse (slow)
tools/ghidra/import.sh --no-analysis  # import and set up only
ghidraRun                             # then open ghidra/saints-row.gpr
```

The project is written to `ghidra/` (gitignored). Re-running replaces the
program in it, so manual work in the project is lost.

## What it sets up

`import.sh` imports `default.pe` as a raw binary at `0x82000000` with the
language `PowerPC:BE:64:A2ALT-32addr` (64-bit Power ISA with AltiVec and 32-bit
pointers), then runs `XenonSetup.java` before auto-analysis:

- **Sections**: the raw block is split into the PE sections (`.rdata`,
  `.pdata`, `.text`, `BINK`, `.data`, ...) with their names and permissions.
- **Entry point**: labelled `xstart`.
- **Functions**: one per `.pdata` entry (about 16k), disassembled with flow
  followed into the leaf functions they call (leaves have no `.pdata` entry).
- **Register helpers**: the compiler's save/restore routines are found by
  their instruction patterns and named per entry point (`__savegprlr_14..31`,
  `__restgprlr_*`, `__savefpr_*`, `__restfpr_*`, `__savevmx_14..31`,
  `__savevmx_64..127`, `__restvmx_*`). Their addresses are printed in the log;
  XenonRecomp's config needs the `_14` and `_64` ones.
- **setjmp / longjmp**: found by the `jmp_buf` layout they share (f14-f31 at
  0x00, r1 at 0x90, r13-r31 at 0x98, CR at 0x130, LR at 0x134) and named.
  XenonRecomp's config needs both addresses.
- **Imports**: from `xex-unpacker --imports`, saved as `ghidra/imports.txt`.
  Import slots are labelled `__imp_<library>_<ordinal>`; thunks become thunk
  functions of externals named `<library>_<ordinal>` (e.g. `xboxkrnl_00FA`).

## Caveats

- **"Non-Returning Functions - Discovered" is switched off.** Each helper
  entry point falls into the next one, so that analyzer decides they never
  return, and Ghidra then cuts off every function that calls one right after
  the call (most functions with a stack frame). In its place, a function is
  marked non-returning when some call to it is followed directly by zero
  padding (4 functions, including 2 kernel imports). Others it misses have to
  be marked by hand.
- **Thunk bytes are patched in the database.** An import thunk starts with two
  import-record words that the console's loader overwrites; they are replaced
  with `nop` here so the thunk disassembles. The files on disk are untouched.
- **VMX128 is not decoded.** Ghidra has no support for the Xbox 360's VMX128
  extension or its vector load/store variants (about 1,000 sites). Those show as
  bad instructions, and disassembly of that path stops there, so vector-heavy
  functions are incomplete.
- **Import names are ordinals.** A table mapping ordinals to export names can be
  added later.

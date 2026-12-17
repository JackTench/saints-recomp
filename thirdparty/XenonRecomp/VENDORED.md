# Vendored XenonRecomp

This directory is a copy of [XenonRecomp](https://github.com/hedge-dev/XenonRecomp)
by hedge-dev and contributors, with its bundled libraries, brought into this
repository so it can carry local changes. It was previously a git submodule.

XenonRecomp's own code is under the MIT License (`LICENSE.md` in this
directory). The bundled libraries keep their own licenses, in their directories.

## Upstream versions

Copied with `git archive` (tracked files only) from:

| Path | Upstream | Commit |
| ---- | -------- | ------ |
| `.` | https://github.com/hedge-dev/XenonRecomp | `ddd128bcca99fe8bfbb99bea583c972351fa6ace` |
| `thirdparty/fmt` | https://github.com/fmtlib/fmt | `873670ba3f9e7bc77ec2c1c94b04f1f8bef77e9f` |
| `thirdparty/libmspack` | https://github.com/kyz/libmspack | `305907723a4e7ab2018e58040059ffb5e77db837` |
| `thirdparty/simde` | https://github.com/simd-everywhere/simde-no-tests | `a532a12ca9bbdc5e6547eb602e6256b71a5377d4` |
| `thirdparty/tiny-AES-c` | https://github.com/kokke/tiny-AES-c | `23856752fbd139da0b8ca6e471a13d5bcc99a08d` |
| `thirdparty/tomlplusplus` | https://github.com/marzer/tomlplusplus | `c4369ae1d8955cae20c4ab40b9813ef4b60e48be` |
| `thirdparty/xxHash` | https://github.com/Cyan4973/xxHash | `2bf8313b934633b2a5b7e8fd239645b85e10c852` |

`thirdparty/disasm` and `thirdparty/TinySHA1` are part of XenonRecomp's own
repository.

## Licenses of the bundled libraries

| Library | License |
| ------- | ------- |
| fmt, simde, tomlplusplus | MIT |
| xxHash | BSD 2-Clause |
| TinySHA1 | ISC-style |
| tiny-AES-c | Public domain (Unlicense) |
| libmspack (`lzxd.c` is built into XenonUtils) | LGPL 2.1 |
| disasm (`ppc-dis.c`, from GNU binutils) | GPL v2 or later |

Because of disasm and libmspack, binaries of XenonRecomp, XenonAnalyse and
anything linking XenonUtils fall under the GPL/LGPL. Keep the game runtime
from linking XenonUtils; it only needs `XenonUtils/ppc_context.h` (MIT), which
the generated code includes.

## Local changes

Differences from the upstream commits above:

- `XenonRecomp/recompiler.cpp`: translations for instructions Saints Row uses
  that upstream does not handle:
  - `dcbst`: data cache block store, a no-op (like `dcbf`/`dcbt`).
  - `vandc`: the non-VMX128 form of `vandc128` (vD = vA & ~vB).
  - `vpkswss`/`vpkswss128`: pack signed words to signed halfwords with
    saturation; operands swapped like `vpkshus` (host element order is
    reversed).
  - `mulhdu`: high 64 bits of an unsigned 64x64 multiply.
  - `frsqrte`: reciprocal square root estimate, computed exactly (the game
    refines it with Newton-Raphson steps afterwards).
- `XenonRecomp/recompiler.cpp`: a `bctr` through a switch table switches on
  the index register's low 32 bits (`.u32`), not all 64 (`.u64`). The guest's
  bounds check and table load use only the low 32 bits, so a 64-bit value
  above them (0x1_0000_0000 from adding 1 to a loaded -1) matched no case and
  fell into `__builtin_unreachable()`, which read far outside the host's
  jump table.
- `XenonRecomp/recompiler.cpp` and `XenonUtils/ppc_context.h`: `mftb` reads
  `PPC_QUERY_TIMEBASE()`, which calls the runtime's `ppc_query_timebase()`,
  instead of the host's `__rdtsc()`. The runtime counts at the console's
  49.875 MHz: game code hard-codes that rate, so a host counter's (GHz) made
  its timers run some 70 times too fast.
- `XenonUtils/ppc_context.h`: `PPC_EXTERN_FUNC` declares with C linkage
  (`extern "C"`) instead of C++ linkage, so every recompiled function and
  every import (`__imp__Name`) has its plain name as its symbol. The Rust
  runtime defines the imports under those names.
- Removed: `.gitmodules` (XenonRecomp's and tomlplusplus's), and two files the
  libraries' own `.gitignore` rules hide and the build does not use
  (`thirdparty/libmspack/cabextract/config.rpath`,
  `thirdparty/xxHash/tests/bench/.clang_complete`).

Add any further change to this list.

## Updating

1. Export the new upstream commits the same way (`git archive` of XenonRecomp
   and of each of its submodules at the commits it pins) into a scratch
   directory.
2. Diff this directory against the old upstream commits to recover the local
   changes, and re-apply them to the new copy.
3. Replace this directory, update the table above, and rebuild with
   `./build.sh`.

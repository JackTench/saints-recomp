# shader-recomp

The shader tool, dependency-free (C++17 standard library only). Works on Linux
and Windows. It extracts Saints Row's compiled shaders, translates them to
HLSL and compiles that to SPIR-V with DXC. The build scripts run all three
steps, writing `extracted/shaders/`, `build/shaders/` and `build/spirv/`; the
runtime only ever loads the SPIR-V.

## Building

With CMake (Linux, Windows/MSVC, MinGW):

```sh
cmake -S tools/shader-recomp -B tools/shader-recomp/build
cmake --build tools/shader-recomp/build --config Release
```

## Usage

```
shader-recomp extract <game dir> [output dir]
shader-recomp hlsl <shader dir> <output dir>
shader-recomp spirv <dxc> <hlsl dir> <output dir>
shader-recomp disasm <shader file>

  -f, --force        write into a non-empty output directory, overwriting files
  -v, --verbose      log each file read and written
  -q, --quiet        only log warnings, errors and the final summary
      --no-progress  do not show progress
      --no-color     do not use colours (also honours NO_COLOR)
  -h, --help         show this help
      --version      show the version
```

### extract

`<game dir>` is the extracted disc; every package in its `packfiles/` is
searched. The output defaults to `<game dir>/shaders`:

```
effects/<effect>/NN.vso|.pso   the shaders of each .fxo_xbox2 effect, in the
                               order the effect stores them
loose/<name>.vso|.pso          the game's standalone shader files
```

Each output file is one XDK shader container, copied byte for byte. `.vso` is
a vertex shader (`vs_3_0`), `.pso` a pixel shader (`ps_3_0`), as the game
names its own.

### hlsl

Translates every container under `<shader dir>`. Each distinct shader is
written once, named by the XXH64 hash of its container: `<hash>.vs.hlsl` or
`<hash>.ps.hlsl`. The runtime finds a shader's translation by hashing the
container the game creates it from. Each file starts with where the shader
came from and what its header declares, and every instruction is preceded by
its disassembly.

`index.txt`, also written alongside, lists every distinct shader, translated
or skipped, one per line and tab-separated: hash, `vs` or `ps`, `translated`
or `skipped`, then every file it came from. The `spirv` command copies it next
to the SPIR-V, and the runtime names shaders from it in its messages.

All of them include `xenos.hlsli`, written alongside: the whole contract with
the renderer (descriptor bindings, constant buffers, bool constants, alpha
test, and the cube map and texture fetch helpers). Change conventions there.

A shader that uses something the translator does not support is skipped with
a warning giving the reason, rather than translated wrongly. Currently 8 of the
1,233:

- 4 variants of `stencilshadow_cpu` (vertex): they compute their own vertex
  index and fetch with it, which ordinary vertex inputs cannot express.
- 4 `bb_part_*_pp` particle pixel shaders: they read `TEXCOORD0` in two
  registers, most likely a generated point sprite coordinate plus the vertex
  shader's value.

The remaining 1,225 compile with DXC 1.10 and pass `spirv-val`.

### spirv

Compiles every `<hash>.vs.hlsl` and `<hash>.ps.hlsl` in `<hlsl dir>` to
`<hash>.vs.spv` or `<hash>.ps.spv`, running the DXC executable `<dxc>` once
per shader, on as many threads as the machine has:

```
dxc -spirv -fspv-target-env=vulkan1.2 -T vs_6_0|ps_6_0 -E main -O3 -WX
```

Warnings are errors. A shader that fails to compile leaves DXC's output beside
it as `<hash>.vs.log` or `<hash>.ps.log`, and the first few are printed.

The build scripts download a pinned DXC release into `build/tools/dxc-<version>/`
and check it against its SHA-256; the pin is at the top of `build.sh` and
`build.ps1`. Setting the `DXC` environment variable to a `dxc` executable uses
that one instead, for machines the release has no build for (Linux on ARM; the
Windows release covers x64 and arm64). A dxc from a distribution package works
if it was built with SPIR-V support (`dxc -help` lists `-spirv`).

### disasm

Prints a container's header (inputs, interpolators, constants, literals) and
its microcode: the control-flow program, then the instructions each exec runs.

## What the game uses

Surveyed over all 1,233 distinct shaders:

- Control flow: exec, exec conditional on a bool constant (b128, b130) or the
  predicate, alloc. No loops, jumps or calls, so the HLSL is straight-line.
- ALU: most vector and scalar operations; constants indexed by `a0` (skinning
  palettes); no relative temporaries.
- Fetches: vertex fetches of the vertex index only (no mini fetches); 2D and
  cube texture fetches, `getWeights`, filter overrides to point with half-texel
  offsets (shadow map filtering). No LOD bias, register LOD or gradients.
- Vertex inputs: 13 semantics (POSITION0-1, NORMAL0-1, TANGENT0-1,
  TEXCOORD0-3, COLOR0, BLENDWEIGHT0, BLENDINDICES0), given fixed Vulkan
  locations. Interpolators: TEXCOORD0-15 and COLOR0-1 only.
- Pixel shaders write colour 0 only.

## Formats

- `src/vpp.*` reads Volition packages (version 3), including the two
  compressed layouts: one zlib stream per entry, or one for the whole data
  section. `src/inflate.*` is the zlib decoder, written for this because each
  entry's stream is flushed but never finished.
- `src/shader.*` finds the containers in an effect: after its technique and
  pass tables, the effect holds every container it uses, each on a 16-byte
  boundary, to the end of the file.
- `src/program.*` parses a container: shader info, constant table, literal
  constants and microcode. This XDK's layout differs from the newer one
  XenosRecomp reads; it is described at the top of `program.hpp`.
- `src/ucode.*` decodes and disassembles the microcode. Bit layouts and
  instruction semantics follow Xenia's `ucode.h`.
- `src/hlsl.*` writes the HLSL; `src/xenos_hlsli.cpp` holds the header.
- `src/hash.*` is XXH64, checked against `xxhsum`.

## Notes

- `src/console.*` is a copy of the other tools' logging and progress module,
  so each tool builds on its own.

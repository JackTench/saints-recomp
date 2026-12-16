# shader-recomp

The shader tool, dependency-free (C++17 standard library only). Works on Linux
and Windows. For now it extracts the game's compiled shaders; translating them
for the host is still to come. The build scripts run it after the disc is
extracted, writing to `extracted/shaders/`.

## Building

With CMake (Linux, Windows/MSVC, MinGW):

```sh
cmake -S tools/shader-recomp -B tools/shader-recomp/build
cmake --build tools/shader-recomp/build --config Release
```

## Usage

```
shader-recomp [options] <game dir> [output dir]

  -f, --force        extract into a non-empty output directory, overwriting files
  -v, --verbose      log each file read and written
  -q, --quiet        only log warnings, errors and the final summary
      --no-progress  do not show progress
      --no-color     do not use colours (also honours NO_COLOR)
  -h, --help         show this help
      --version      show the version
```

`<game dir>` is the extracted disc; every package in its `packfiles/` is
searched. The output defaults to `<game dir>/shaders`:

```
effects/<effect>/NN.vso|.pso   the shaders of each .fxo_xbox2 effect, in the
                               order the effect stores them
loose/<name>.vso|.pso          the game's standalone shader files
```

Each output file is one XDK shader container, copied byte for byte: header,
D3DX constant table, then the Xenos microcode. `.vso` is a vertex shader
(`vs_3_0`), `.pso` a pixel shader (`ps_3_0`), as the game names its own.

## What the game has

| Where | What | Shaders |
| ----- | ---- | ------- |
| `shaders.vpp_xbox2` | 232 `.fxo_xbox2` effects | 1,307 vertex, 1,307 pixel |
| `misc.vpp_xbox2`, `misc2.vpp_xbox2` | the same 6 `.vso` and 4 `.pso` in both | 6 vertex, 4 pixel |

Many effects share shaders: there are 702 distinct vertex and 485 distinct
pixel microcode programs. A file found in more than one package is written
once, and the tool fails if the copies differ.

## Formats

- `src/vpp.*` reads Volition packages (version 3), including the two
  compressed layouts: one zlib stream per entry, or one for the whole data
  section. `src/inflate.*` is the zlib decoder, written for this because each
  entry's stream is flushed but never finished.
- `src/shader.*` finds the containers in an effect: after its technique and
  pass tables, the effect holds every container it uses, each on a 16-byte
  boundary, to the end of the file.

The layouts are described at the top of each header.

## Notes

- `src/console.*` is a copy of the other tools' logging and progress module,
  so each tool builds on its own.

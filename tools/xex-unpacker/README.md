# xex-unpacker

A small, dependency-free (C++17 standard library only) unpacker for Xbox 360
executables (XEX2). Works on Linux and Windows.

It decrypts and decompresses `default.xex` into its in-memory PE image (the
"basefile"): the layout the console loads at the image base address
(`0x82000000` here), which is what recompilers and disassemblers work on.

Scope is deliberately limited to what this project's disc uses:

| Feature | Supported |
| ------- | --------- |
| AES-128 encryption, retail key | yes |
| Basic compression (data + zero runs) | yes |
| Unencrypted / devkit-signed XEXs | no |
| LZX ("normal") compression, delta patches (`.xexp`) | no |

Unsupported files are detected and rejected with a clear error.

## Building

With CMake (Linux, Windows/MSVC, MinGW):

```sh
cmake -S tools/xex-unpacker -B tools/xex-unpacker/build
cmake --build tools/xex-unpacker/build --config Release
```

Or directly with a compiler, from `tools/xex-unpacker`:

```sh
# Linux (GCC or Clang)
g++ -std=c++17 -O2 src/main.cpp src/console.cpp src/xex.cpp src/aes.cpp -o xex-unpacker

# Windows, MSVC developer prompt
cl /std:c++17 /EHsc /O2 /utf-8 src\main.cpp src\console.cpp src\xex.cpp src\aes.cpp /Fe:xex-unpacker.exe

# Windows, MinGW-w64
g++ -std=c++17 -O2 -municode -static src/main.cpp src/console.cpp src/xex.cpp src/aes.cpp -o xex-unpacker.exe
```

## Usage

```
xex-unpacker [options] <file.xex> [output]

  -i, --info         print header information only, write nothing
      --imports      also list every import record (library, ordinal, address, type)
  -f, --force        overwrite the output file if it exists
  -v, --verbose      log debug detail (optional headers, compression blocks)
  -q, --quiet        only log warnings, errors and the final summary
      --no-progress  do not show progress
      --no-color     do not use colours (also honours NO_COLOR)
  -h, --help         show this help
      --version      show the version
```

The output defaults to the input path with a `.pe` extension, e.g.
`extracted/default.xex` -> `extracted/default.pe`. Existing output is not
overwritten unless `--force` is given.

Logs go to stdout, warnings and errors to stderr. The progress bar is drawn on
stderr when it is a terminal; otherwise progress is logged every 10%.

## Output

Besides the image, it logs what a recompiler needs: entry point, image base,
TLS layout, import libraries (`xboxkrnl.exe`, `xam.xex`) with record counts,
statically linked XDK libraries and their versions, and the PE section map
(`.text`, `.rdata`, `.data`, ...). `--imports` lists each import's ordinal and
the address of its variable slot or function thunk.

## Notes

- `src/xex.hpp` / `src/xex.cpp` (with `src/aes.*`) are a standalone reader
  that can be reused elsewhere, e.g. by the recompiler's runtime.
- `src/console.*` is a copy of the extractor's logging and progress module, so
  the two tools build independently.

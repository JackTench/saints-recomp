# xiso-extractor

A small, dependency-free (C++17 standard library only) extractor for Xbox and
Xbox 360 disc images using the XDVDFS filesystem. Works on Linux and Windows.

Supported image layouts (auto-detected):

| Layout | Game partition offset |
| ------ | --------------------- |
| XGD2 (Xbox 360, e.g. Redump dumps) | `0x0FD90000` |
| XGD3 (Xbox 360)                    | `0x02080000` |
| XGD1 (original Xbox)               | `0x18300000` |
| XISO (game partition only)         | `0x00000000` |

## Building

With CMake (Linux, Windows/MSVC, MinGW):

```sh
cmake -S tools/xiso-extractor -B tools/xiso-extractor/build
cmake --build tools/xiso-extractor/build --config Release
```

Or directly with a compiler:

```sh
# Linux (GCC or Clang)
g++ -std=c++17 -O2 -D_FILE_OFFSET_BITS=64 src/main.cpp src/console.cpp src/xdvdfs.cpp -o xiso-extractor

# Windows, MSVC developer prompt
cl /std:c++17 /EHsc /O2 /utf-8 src\main.cpp src\console.cpp src\xdvdfs.cpp /Fe:xiso-extractor.exe

# Windows, MinGW-w64
g++ -std=c++17 -O2 -municode -static src/main.cpp src/console.cpp src/xdvdfs.cpp -o xiso-extractor.exe
```

## Usage

```
xiso-extractor [options] <image.iso> [output-dir]

  -l, --list    list the contents instead of extracting
  -i, --info    print volume information only
  -q, --quiet   do not print each file while extracting
  -f, --force   extract into a non-empty output directory, overwriting files
  -h, --help    show this help
```

The output directory defaults to the image file name without its extension.
Extraction refuses to write into a non-empty directory unless `--force` is given.

## Notes

- File names that could escape the output directory (`..`, path separators) or
  that Windows cannot represent (reserved device names, `<>:"|?*`, trailing
  dots/spaces) are skipped with an error, so behaviour is identical on both OSes.
- Name bytes above 0x7F are interpreted as Latin-1.
- `src/xdvdfs.hpp` / `src/xdvdfs.cpp` are a standalone reader that can be reused
  elsewhere (e.g. to read files straight from the image at runtime).

# Lunitte

A file-oriented programming language: binary formats are declared, and files are
inspected against them, and programs run on a VM or compile to native
executables, with a garbage collector. Early development (see [the roadmap](docs/ROADMAP.md)).

```bash
cargo run -p lunitte-cli -- inspect formats/png.lun Png image.png
cargo run -p lunitte-cli -- run examples/list_zip.lun archive.zip
```

```text
lunitte lex <file>
lunitte parse <file>
lunitte check <file>
lunitte run <file> [args...]
lunitte build <file|dir> [-o <output>]
lunitte inspect <spec> <format> <target>
```

`inspect` exits with 0 when the file is valid, 1 when it is not, and 2 on a
usage, spec, or i/o error. `run` exits with 0, 1 on an uncaught error, and 2 on
a runtime error or when the program does not compile.

## What works today

- `format` declarations: `sig`, `layout`, `meta`.
- Integers `u8`–`u64` and `i8`–`i64` (`le`/`be`), `f32`/`f64`, `uleb128`, `sleb128`.
- `struct`, `chunk`, `[n]T` with `n` read from the file, `repeat … until`,
  `peek::<[N]u8>()`, `name @offset:`, `== value`, arithmetic, bit operators,
  comparisons.
- `verify CRC32 { covers: a..b }` over fields of the same struct.
- Bundled formats: [PNG](formats/png.lun), [ZIP and ZIP64](formats/zip.lun),
  [ELF64](formats/elf.lun), [WAV](formats/wav.lun), [AIFF](formats/aiff.lun),
  [MP4/M4A/MOV](formats/mp4.lun), [UTF-8 text](formats/text.lun).
- `check`: static types for structs, enums, classes with inheritance, interfaces,
  generics, exhaustive `match`, mutability, error propagation, capabilities, and
  annotations. See [the example](examples/audit.lun).
- `run`: files, streams, cursors, directories, ZIP archives, SHA-256 and safe
  in-place patching. See [audit PNGs](examples/audit_pngs.lun),
  [list a ZIP](examples/list_zip.lun) and
  [patch a header](examples/patch_header.lun).

Development: `just check`. For a fast binary use `just release` (profile-guided,
needs the `llvm-tools` component); `just bench` compares it with CPython.
`cargo build --release` alone is noticeably slower on call-heavy code.

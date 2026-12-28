# Lunitte

A file-oriented programming language: binary formats are declared, and files are
inspected against them. Early development; function bodies are parsed but do not
run yet (see [the roadmap](docs/ROADMAP.md)).

```bash
cargo run -p lunitte-cli -- inspect formats/png.lun Png image.png
```

```text
lunitte lex <file>
lunitte parse <file>
lunitte check <file>
lunitte inspect <spec> <format> <target>
```

`inspect` exits with 0 when the file is valid, 1 when it is not, and 2 on a
usage, spec, or i/o error.

## What works today

- `format` declarations: `sig`, `layout`, `meta`.
- Integers `u8`–`u64` and `i8`–`i64` (`le`/`be`), `f32`/`f64`, `uleb128`, `sleb128`.
- `struct`, `chunk`, `[n]T` with `n` read from the file, `repeat … until`,
  `peek::<[N]u8>()`, `name @offset:`, `== value`, `+ - *`, `== !=`.
- `verify CRC32 { covers: a..b }` over fields of the same struct.
- Bundled formats: [PNG](formats/png.lun), [ZIP](formats/zip.lun), [ELF64](formats/elf.lun).
- `check`: format names and types, and capability rules on `open`. Value types
  in functions are not checked yet.

Development: `just check`.

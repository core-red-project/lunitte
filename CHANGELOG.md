# Changelog

All notable changes to **Lunitte** are documented here.

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [0.1.0] - 2026-12-31

The first release. What it does not do yet is listed in
[the roadmap](docs/ROADMAP.md), and what a later version may change in the
[compatibility policy](docs/reference/compatibility.md).

### Added

#### Documentation

- The specification, a standard library reference, a compatibility policy, the
  stability level of every surface, guides, tutorials and complete examples, in
  [`docs/`](docs/README.md).

#### Releases

- Binaries for Linux x86-64 and arm64 and macOS on Apple silicon, with their
  checksums.

#### Editor

- The language server finds references, renames, helps with signatures, lists
  the symbols of a project, and shows the type and the comment of what is under
  the cursor. A rename reaches a member named in quotes by a reflection, and
  references are found in a file that has errors.

#### Lists

- `sum()`, `count(value)` and `find(value)` on lists of integers and bytes,
  done by the runtime at native speed with both `run` and `build`.

#### Binary formats

- `format` declarations with `sig`, `layout` and `meta`: sizes read from the
  file, `struct`, `chunk`, `[n]T`, `repeat … until`, `peek`, offsets, constant
  values and CRC32 verification.
- Little and big endian integers, floats, `uleb128` and `sleb128`.
- Decoding through `Deflate`, `Zlib`, another `format`, or a codec written in
  Lunitte.
- `@lazy` on a `[n]u8` field: its bytes stay in the file, as a `Binary` to
  slice, read with a cursor or stream. The bundled ZIP and WAV formats use it.
- Bundled formats: PNG, ZIP and ZIP64, ELF64, WAV, AIFF, MP4/M4A/MOV and UTF-8
  text.
- Layered reports, which are values: a key of `meta` that cannot be computed is
  `void`.

#### Language

- Static types with structs, enums, classes with inheritance, interfaces,
  generics, references and exhaustive `match`.
- `match` as a statement or a value, over integer ranges, negative literals and
  `|`, with `if` guards and a warning for an arm that can never run.
- `Ord`, to order your own types.
- Tuple types, `(A, B)`, and parentheses to group a type: `([]u8)?`.
- `==` over any depth of data, cycles included.
- Annotations that nest, name types, are `@inherited` and can be asked of a value.
- Errors as values, propagated with `try`, and cleanup with `defer`.
- Annotations, which a program can read back: on declarations, fields, enum
  variants, parameters and `format`s, with named arguments, defaults, lists and
  `@target`.
- `@deprecated`, which warns where the declaration is used.
- `lunitte test`, which runs each `@test` function on its own, in the virtual
  machine or built (`--native`), with the files it names.
- Projects of several files with `use` and `pub`, rooted at `Cosmos.toml`.

#### Files

- Reading and patching files, cursors, streams, directory walks, ZIP archives
  and SHA-256.
- `inspect`, which reports the identity, structure and metadata of a file.

#### Tools

- `lunitte check`: types, capabilities and formats.
- Diagnostics with a stable code, the source underlined, a note or a suggestion,
  and every syntax error at once.
- Runtime errors name the calls they happened under.
- `--json` for diagnostics and test results, and `--verbose`.
- `lunitte lint`: unused variables, functions and imports, `mut` that is never
  needed and statements nothing reaches.
- `lunitte doctor`: checks the runtime, the compilers, the project and its
  dependencies by building and running a program.
- `lunitte run`: a virtual machine over a typed intermediate representation,
  with a garbage collector.
- `lunitte build`: a native executable, through Cranelift.
- `lunitte build --release`: a faster executable, through LLVM, with the same
  checks. It needs `clang`.
- `lunitte inspect`, `lunitte lex` and `lunitte parse`.
- `lunitte fmt`: indentation and spacing, keeping comments, and breaking lines
  of more than 100 columns.
- `lunitte lsp`: diagnostics, formatting, symbols, go to definition, hover and
  completion.
- Packages: directory and git dependencies, `Cosmos.lock`, `lunitte fetch` and
  `lunitte update`.
- A WebAssembly build that runs under WASI and, through a JavaScript host, in the
  browser over `File` and OPFS.

### Security

- A program reads and writes only what its `cap::read` and `cap::write` name,
  and neither the compiler nor the runtime has an `unsafe` block.
- Hostile input is bounded: limits on parsed values, nesting and decompressed
  size, and checked arithmetic and indexes.
- A patch never grows a file, and a directory walk does not follow links.
- `lunitte fmt` never writes through a link or over an existing temporary file.
- Limits of time and memory for whoever runs a program: `--timeout` and
  `--max-memory`, or `LUNITTE_TIMEOUT` and `LUNITTE_MAX_MEMORY`.

[0.1.0]: https://github.com/core-red-project/lunitte/releases/tag/v0.1.0

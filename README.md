# Lunitte

![Lunitte banner](docs/assets/lunitte-banner.png)

![Version](https://img.shields.io/badge/version-0.1.0-blue)
![License](https://img.shields.io/badge/License-MIT-green)
[![CI](https://github.com/core-red-project/lunitte/actions/workflows/ci.yml/badge.svg)](https://github.com/core-red-project/lunitte/actions/workflows/ci.yml)
![MSRV](https://img.shields.io/badge/MSRV-1.93-orange)
![Status](https://img.shields.io/badge/status-alpha-blueviolet)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2)](https://discord.gg/h3hhNY8VTE)
[![Sponsor](https://img.shields.io/badge/Patreon-SxnnysideProject-F96854)](https://patreon.com/SxnnysideProject)

<p align="center">
  <strong>File-oriented ✦ Statically checked ✦ Compiles to native code</strong><br>
  <em>A programming language where files and binary formats are first-class.</em>
</p>

<p align="center">
  <a href="#about">About</a> ✦
  <a href="#features">Features</a> ✦
  <a href="#installation">Installation</a> ✦
  <a href="#usage">Usage</a> ✦
  <a href="#documentation">Documentation</a> ✦
  <a href="#architecture">Architecture</a> ✦
  <a href="#contributing">Contributing</a>
</p>

---

## About

**Lunitte** is a file-oriented, statically checked programming language designed
around files, binary data, and structured formats as first-class language
concepts.

Unlike general-purpose languages that rely on external libraries and manually
implemented parsers to interpret file structures, Lunitte provides native
abstractions for defining formats, inspecting binary layouts, traversing
archives, processing streams, and manipulating file resources.

Its hybrid programming model combines declarative format definitions with
imperative file operations, allowing developers to describe binary structures and
build programs that process them.

Lunitte supports interpreted execution through its virtual machine and
compilation to native executables.

It is currently in early development. See [the roadmap](docs/ROADMAP.md).

### Philosophy

> *"Files are first-class citizens."*

Part of the Core Red Project realm within the Sxnnyside Project ecosystem.

## Features

- **Declared formats**: `sig`, `layout` and `meta`, sizes read from the file,
  `repeat … until`, offsets and CRC32 verification, with user codecs.
- **Bundled formats**: [PNG](formats/png.lun), [ZIP and ZIP64](formats/zip.lun),
  [ELF64](formats/elf.lun), [WAV](formats/wav.lun), [AIFF](formats/aiff.lun),
  [MP4/M4A/MOV](formats/mp4.lun) and [UTF-8 text](formats/text.lun).
- **Static checks**: structs, enums, classes with inheritance, interfaces,
  generics, exhaustive `match`, mutability, errors, capabilities and annotations.
- **File operations**: streams, cursors, directories, ZIP archives, SHA-256 and
  in-place patching.
- **Two ways to run**: `run` interprets, `build` makes a native executable.
- **Tooling**: a formatter, a language server and packages from directories or
  git repositories.
- **WebAssembly**: the same `check`, `run` and `inspect` under WASI and in the
  browser.

## Installation

### Prerequisites

- Rust 1.93 (`rust-toolchain.toml` selects it)
- [`just`](https://github.com/casey/just)
- A system C compiler, for `lunitte build`
- `clang` 15 or later, for `lunitte build --release`

### Prebuilt Binaries

[GitHub Releases](https://github.com/core-red-project/lunitte/releases) has an
archive for each of these targets, with their checksums in `SHA256SUMS`:

| Target | System |
|---|---|
| `x86_64-unknown-linux-gnu` | Linux x86-64, glibc 2.39 or later |
| `aarch64-unknown-linux-gnu` | Linux arm64, glibc 2.39 or later |
| `aarch64-apple-darwin` | macOS on Apple silicon |

Keep `lunitte` and `liblunitte_rt.a` in the same folder: `build` links the
second.

### From Source

```bash
git clone https://github.com/core-red-project/lunitte.git
cd lunitte

just install
just release
```

The binary is left in `target/release/lunitte`, next to the runtime library that
`build` links. `just release` is a profile-guided build and needs the
`llvm-tools` component, which `just install` adds.

## Usage

```bash
lunitte inspect formats/png.lun Png image.png
lunitte run examples/list_zip.lun archive.zip
lunitte build examples/list_zip.lun -o list_zip
```

```text
lunitte lex <file>
lunitte parse <file>
lunitte check <file>
lunitte lint <file|dir>
lunitte run [limits] <file> [args...]
lunitte test <file|dir> [--native] [limits]
lunitte build <file|dir> [-o <output>] [--release]
lunitte inspect <spec> <format> <target>
lunitte fmt <file|dir>... [--check]
lunitte doctor
lunitte lsp
lunitte fetch [dir]
lunitte update [dir]
```

`inspect` exits with 0 when the file is valid, 1 when it is not, and 2 on a
usage, spec or i/o error. `run` exits with 0, 1 on an uncaught error, and 2 on a
runtime error or when the program does not compile. The limits are
`--max-memory 64M` and `--timeout 2.5`; a built program reads them from
`LUNITTE_MAX_MEMORY` and `LUNITTE_TIMEOUT`.

### Diagnostics

```text
error[E1004]: undefined identifier `x`
  --> main.lun:1:18
   |
 1 | fn main() { emit x; }
   |                  ^
```

Every one has a [code](docs/reference/diagnostics.md). `run` and `build` name the calls a
runtime error happened under. `--json` writes diagnostics and test results one
object per line, for other tools and CI; `--verbose` says what was done and how
long it took. `lunitte lint` reports likely mistakes, and `lunitte doctor` checks
that this machine and project can build and run.

### Annotations

```text
annotation column(title: str, width: u32 = 8);

struct Size {
    @column("Width") width: u32,
    @column("Height", width: 10) height: u32,
}

@test
fn counts_pixels() { ... }
```

Programs declare their own, read them back while compiling, and `lunitte test`
runs the `@test` functions, on the files they name. See [examples/audit.lun](examples/audit.lun).

[examples/tour.lun](examples/tour.lun) walks through the whole language. More
programs: [audit PNGs](examples/audit_pngs.lun) and
[patch a header](examples/patch_header.lun). The language is specified in
[the specification](docs/language/specification/README.md).

### Editor

`lunitte lsp` speaks the Language Server Protocol on stdin and stdout; point your
editor's LSP client at it for `.lun` files. It gives diagnostics, completion,
hover, signature help, definition, references, rename, document and workspace
symbols, and formatting.

### Dependencies

```toml
# Cosmos.toml
[dependencies]
shapes = { path = "../shapes" }
riff = { git = "https://example.com/riff.git", tag = "v1" }
```

`use riff::Chunk;` reads from the dependency. `lunitte fetch` downloads what is
missing and writes `Cosmos.lock`; only it and `update` use the network.

### WebAssembly

`just wasm` builds `lunitte.wasm` for `wasm32-wasip1` and tests
[its JavaScript host](wasm/lunitte.mjs). It needs Node.

## Documentation

[`docs/`](docs/README.md) has [tutorials](docs/tutorials/README.md),
[guides](docs/guides/README.md), the
[language specification](docs/language/specification/README.md), the
[standard library](docs/reference/standard-library.md), and the
[compatibility policy](docs/reference/compatibility.md). Complete programs are in
[`examples/`](examples/README.md).

## Architecture

For a detailed breakdown, see [ARCHITECTURE.md](ARCHITECTURE.md).

## Contributing

Contributions are accepted. See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

Before contributing, read the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

This project is licensed under **MIT** — see the [LICENSE](LICENSE) file for details.

---

<p align="center">
  <strong>Lunitte</strong> — A Core Red Project<br>
  <em>&copy; 2026 Sxnnyside Project</em>
</p>

# Roadmap

Goal: a viable, fast, low-level language with files as first-class citizens.
The MVP is the whole of the Foundation stage, tooling included.

---

Binary parsing is one part of Lunitte. Its architecture is designed to address
file format engineering, digital forensics, archive processing, asset pipelines,
metadata extraction and developer tooling. The stages say in what order; only
what is marked done exists today.

## 1. Foundation — v0.x

The current MVP.

| Scope | State |
|---|---|
| Compiler and interpreter: `lunitte build` through Cranelift, `--release` through LLVM, `lunitte run` on a VM over a typed IR with a garbage collector | Done |
| Static type checking | Done |
| Diagnostics with codes, the source underlined, tracebacks and JSON | Done |
| Linter: `lunitte lint`; environment check: `lunitte doctor` | Done |
| Format registry and binary layouts, validated on PNG, ZIP and ELF | Done |
| `format` design: [language](language/specification/README.md) §4–7, [binary model](language/binary-formats/README.md) §2–5, [runtime](runtime/README.md) §5 | Done |
| File I/O, streams and cursors | Done |
| First bundled formats | Done |
| Security model: capabilities, bounded input, no `unsafe` blocks | Done |
| Formatter: `lunitte fmt` | Done |
| Language server: `lunitte lsp` | Done |
| WASM host: WASI runtimes and the browser | Done |
| Package system: directory and git dependencies with a lock file | Done |
| Language server: references, rename, signature help, workspace symbols, and hover for every declaration | Done |
| Documentation: specification, library reference, compatibility policy, API stability, guides, tutorials and examples | Done |
| Binaries on GitHub Releases: `lunitte` and its runtime library | Done |

## 2. File Intelligence — v0.2–0.3

- MIME and signature detection (`sig` identifies the bundled formats today; there
  are no MIME types).
- Advanced metadata extraction.
- Structured binary inspection.
- Format validation.
- Archive inspection.
- Resource budgets (today the limits are fixed).

## 3. File Engineering — v0.4–0.5

- Format serialization, through a temporary file plus rename, rejecting a
  `format` that cannot be written back.
- Binary mutation.
- Format conversion primitives.
- Memory mapping.
- Advanced filesystem operations.
- Safe archive extraction.

## 4. Ecosystem Integration — v0.6–0.7

- Stable native interoperability API.
- Embeddable runtime.
- C ABI or an equivalent interface.
- Python bindings.
- C++ interoperability.
- Integration with Colossal Conversor.

## 5. Advanced Processing — v0.8–0.9

- Digital forensics capabilities.
- Advanced media container inspection.
- Asset pipeline tooling.
- Advanced integrity verification.
- Developer tooling ecosystem:
  - Language server: semantic tokens and code actions.
  - Tree-sitter grammar, for Neovim, Zed and other editors.
  - Debug adapter: breakpoints, variables, stack frames and stepping.
  - VS Code extension: highlighting, snippets, the language server, running a
    file.
  - Zed and JetBrains extensions, Neovim setup, EditorConfig.
  - A GitHub Action and GitLab CI templates.
  - An MCP server to identify and inspect files.
- Cosmos, the package manager, as a tool of its own: registry, versions and
  resolution. Today `fetch` and `update` are part of `lunitte`; the manifest is
  already `Cosmos.toml`.

## 6. Stable — v1.0

- Stable language specification.
- Runtime compatibility guarantees.
- Cross-platform verification.
- Security testing.
- Stable format registry.
- Windows support.
- Distribution also through Homebrew, Scoop, a container image on GHCR, and the
  VS Code Marketplace and Open VSX. A container does not by itself contain
  hostile input.

### Before closing

Every part is reviewed again, one round each, and its decisions are recorded in
[adr/](adr/). Foundation closes when all of them are done.

| Round | Part | State |
|---|---|---|
| 1 | Lexer, parser, modules and annotations | Done: [ADR 0001](adr/0001-annotations-and-front-end.md) |
| 2 | Types, generics and `match` | Done: [ADR 0002](adr/0002-types-generics-and-match.md) |
| 3 | IR, virtual machine and collector | Done: [ADR 0003](adr/0003-ir-virtual-machine-and-collector.md) |
| 4 | Native backend and runtime, measured against Rust | Done: [ADR 0004](adr/0004-native-backend-and-runtime.md) |
| 5 | Binary engine and formats | Done: [ADR 0005](adr/0005-binary-engine-and-formats.md) |
| 6 | Hosts, capabilities and security | Done: [ADR 0006](adr/0006-hosts-capabilities-and-security.md) |
| 7 | Formatter, language server, packages, WASM and CLI | Done: [ADR 0007](adr/0007-tooling.md) |
| 8 | Specification, examples and documentation | Done: [ADR 0008](adr/0008-specification-examples-and-documentation.md) |
| 9 | LLVM backend for `--release` | Done: [ADR 0009](adr/0009-llvm-backend-through-clang.md) |
| 10 | Test infrastructure, format corpus and fuzzing | Done: [ADR 0010](adr/0010-test-infrastructure.md) |
| 11 | Diagnostics, tracebacks, lint and doctor | Done: [ADR 0011](adr/0011-diagnostics-and-tracebacks.md) |
| 12 | Language server | Done: [ADR 0012](adr/0012-language-server-names.md) |
| 13 | Documentation and language resources | Done: [ADR 0013](adr/0013-documentation-and-stability.md) |
| 14 | Binary releases | Done: [v0.1.0](https://github.com/core-red-project/lunitte/releases/tag/v0.1.0) |

No shortcut marked in the code (`shortcut:`) outlives Foundation. Each is closed
in its round, or reviewed there and replaced by a recorded decision. None is
left.

## MVP acceptance

- Three programs run: [audit a folder of PNGs](../examples/audit_pngs.lun),
  [list a ZIP](../examples/list_zip.lun),
  [patch a header safely](../examples/patch_header.lun). Done.
- A 1 GB file is processed with under 50 MB of memory. Done: 3 MB hashing it in
  64 KiB chunks, 19 MB auditing a 1 GB PNG with 64 KiB chunks.

## Open items

- Speed: `run` interprets and `build` compiles; figures against compiled
  languages in [BENCHMARKS.md](BENCHMARKS.md). A JIT for `run` would need one
  `unsafe` block and is not decided.
- Refused with an error: holding in one variable or list both what a cursor reads
  from a `format` with `meta` and what `inspect` gives. `check` reports it for
  what `main` reaches.
- The collector copies the whole live heap; it is not generational.
- `build` needs the system's C compiler, and `liblunitte_rt.a` next to the
  `lunitte` binary (or `LUNITTE_RT`). It builds for the machine it runs on;
  tried on macOS and Linux, both arm64.
- A built program also stops with a stack overflow when functions with very
  large frames fill its stack, at a depth that `run` still accepts.
- What a `format` reads owns its bytes, however many, unless the field is
  `@lazy`. In a program with `defer`, each
  `try` inside a `defer` repeats the ones left.
- `lunitte inspect` runs the codecs of the spec it is given without limits of
  time or memory. They cannot touch files.
- What differs between the arms of a `match` in a `format` cannot be read from a
  program: the bundled WAV gives no access to its samples.
- `Codec::encode` is checked but not called until format serialization.
- The names in the condition of `find` are checked when a file is read, not by
  `check`.
- `check` compiles generic code only with the types it is used with.
- Packages have no registry and no versions: a dependency is a directory or a git
  repository, and two under one name must be the same.
- While a file does not parse, the language server leaves out the declarations
  that fail. After a `.`, when a statement before the cursor does not parse, it
  offers the members of every type. It runs on Unix paths only.
- `fmt` keeps the line breaks written, and adds its own only past 100 columns.
- WASM runs `check`, `run` and `inspect`, not `build`.
- `inspect` memory grows with the number of parsed items (every value is retained): a
  1 GB PNG peaks near 13 MB with 64 KiB chunks and 69 MB with 8 KiB chunks.

---

*Last updated: 2026-12-31*

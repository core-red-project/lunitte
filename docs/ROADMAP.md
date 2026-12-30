# Roadmap

Goal: a viable, fast, low-level language with files as first-class citizens.
The MVP is the whole of the Foundation stage, tooling included.

Binary parsing is one part of Lunitte. Its architecture is designed to address
file format engineering, digital forensics, archive processing, asset pipelines,
metadata extraction and developer tooling. The stages say in what order; only
what is marked done exists today.

## 1. Foundation — v0.x

The current MVP.

| Scope | State |
|---|---|
| Compiler and interpreter: `lunitte build` through Cranelift, `lunitte run` on a VM over a typed IR with a garbage collector | Done |
| Static type checking, with diagnostics that give line and column | Done |
| Format registry and binary layouts, validated on PNG, ZIP and ELF | Done |
| `format` design: [language](../spec/LANGUAGE_SPEC.md) §6–7, [binary model](../spec/BINARY_MODEL.md) §5–6, [runtime](../spec/RUNTIME_SPEC.md) §5 | Done |
| File I/O, streams and cursors | Done |
| First bundled formats | Done |
| Security model: capabilities, bounded input, no `unsafe` blocks | Done |
| Formatter: `lunitte fmt` | Done |
| Language server: `lunitte lsp` | Done |
| WASM host: WASI runtimes and the browser | Done |
| Package system: directory and git dependencies with a lock file | Done |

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
- Developer tooling ecosystem.

## 6. Stable — v1.0

- Stable language specification.
- Runtime compatibility guarantees.
- Cross-platform verification.
- Security testing.
- Stable format registry.

### Before closing

Every part is reviewed again, one round each, and its decisions are recorded in
[adr/](adr/). Foundation closes when all of them are done.

| Round | Part | State |
|---|---|---|
| 1 | Lexer, parser, modules and annotations | Done: [ADR 0001](adr/0001-annotations-and-front-end.md) |
| 2 | Types, generics and `match` | Done: [ADR 0002](adr/0002-types-generics-and-match.md) |
| 3 | IR, virtual machine and collector | Pending |
| 4 | Native backend and runtime, measured against Rust | Pending |
| 5 | Binary engine and formats | Pending |
| 6 | Hosts, capabilities and security | Pending |
| 7 | Formatter, language server, packages, WASM and CLI | Pending |
| 8 | Specification, examples and documentation | Pending |

No shortcut marked in the code (`shortcut:`) outlives Foundation. Each is closed
in its round, or reviewed there and replaced by a recorded decision:

| Round | Shortcut | Where |
|---|---|---|
| 3 | Two layouts of one `format` in one variable are refused | `lunitte-ir/src/lower.rs` |
| 4 | Deep recursion in a built program on Linux keeps the shell's stack | `lunitte-cli/src/build.rs` |
| 4 | A call per call in programs with `defer` | `lunitte-native/src/lib.rs` |
| 5 | Every parsed value is kept in memory | `lunitte-formats/src/eval.rs` |
| 5 | Digests and directories last until the program ends | `lunitte-ir/src/files.rs` |
| 5 | One decompressed ZIP entry is cached | `lunitte-ir/src/files.rs` |
| 5 | A large blob is copied at once | `lunitte-ir/src/files.rs` |
| 7 | The language server checks again on every request | `lunitte-cli/src/lsp.rs` |
| 7 | The language server checks every open file on every change | `lunitte-cli/src/lsp.rs` |
| 7 | Completion after `.` offers every member of every type | `lunitte-cli/src/lsp.rs` |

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
  from a `format` with `meta` and what `inspect` gives; `emit` of a result nobody
  handled; a codec that is a `class` with fields. `check` reports them for what
  `main` reaches, and in a file without one only for its codecs.
- `File`, `Cursor`, `Directory`, `Digest` and ZIP handles are freed only when the
  program ends.
- The collector copies the whole live heap; it is not generational.
- `build` needs the system's C compiler, and `liblunitte_rt.a` next to the
  `lunitte` binary (or `LUNITTE_RT`). It builds for the machine it runs on;
  tried on macOS only.
- A built program also stops with a stack overflow when functions with very
  large frames fill its stack, at a depth that `run` still accepts.
- Bytes a `format` reads are copied whole. In a program with `defer`, each call
  checks for a trap, and each `try` inside a `defer` repeats the ones left.
- A user codec has no time or memory limit of its own, and `inspect` runs the
  codecs of the spec it is given. They cannot touch files.
- `Codec::encode` is checked but not called until format serialization.
- One decompressed ZIP entry is cached: reading two in turns repeats the work.
- Packages have no registry and no versions: a dependency is a directory or a git
  repository, and two under one name must be the same.
- The language server finds names, not types: after a `.` it offers the members
  of every type, and hover gives a type only for a `let`. It checks every open
  file again on each change.
- `fmt` keeps line breaks as written; it does not wrap long lines.
- WASM runs `check`, `run` and `inspect`, not `build`.
- `inspect` memory grows with the number of parsed items (every value is retained): a
  1 GB PNG peaks near 13 MB with 64 KiB chunks and 69 MB with 8 KiB chunks.

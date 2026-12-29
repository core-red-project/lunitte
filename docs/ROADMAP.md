# Roadmap

Goal: a viable, fast, low-level language with files as first-class citizens.
The MVP is all of the phases below, tooling included.

| Phase | Scope | State |
|---|---|---|
| 0 | Git, README, exit codes, unsupported constructs fail loudly | Done |
| 1 | Complete format engine, validated on PNG, ZIP, ELF | Done |
| 2 | Type system and `format` design: [language](../spec/LANGUAGE_SPEC.md) §6–7, [binary model](../spec/BINARY_MODEL.md) §5–6, [runtime](../spec/RUNTIME_SPEC.md) §5 | Done |
| 3 | `lunitte run`: VM over a typed IR, garbage collector, diagnostics with line and column | Done |
| 4 | `format` writing and editing, through a temporary file plus rename | |
| 5 | Formatter | |
| 6 | Language server | |
| 7 | WASM host | |
| 8 | Package system | |
| 9 | `lunitte build`: the whole program as machine code, through Cranelift | Done |

Formatter and language server come after the syntax of phase 2 settles.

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
- `Codec::encode` is checked but not called until phase 4.
- One decompressed ZIP entry is cached: reading two in turns repeats the work.
- Phase 4: rejecting a `format` that cannot be written back.
- Phase 8: packages. `lunitte.toml` names a project and its entry file; there are
  no dependencies yet.
- `inspect` memory grows with the number of parsed items (every value is retained): a
  1 GB PNG peaks near 13 MB with 64 KiB chunks and 69 MB with 8 KiB chunks.

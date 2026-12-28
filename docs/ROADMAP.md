# Roadmap

Goal: a viable, fast, low-level language with files as first-class citizens.
The MVP is all of the phases below, tooling included.

| Phase | Scope | State |
|---|---|---|
| 0 | Git, README, exit codes, unsupported constructs fail loudly | Done |
| 1 | Complete format engine, validated on PNG, ZIP, ELF | Done |
| 2 | Type system and `format` design: [language](../spec/LANGUAGE_SPEC.md) §6–7, [binary model](../spec/BINARY_MODEL.md) §5–6, [runtime](../spec/RUNTIME_SPEC.md) §5 | Done |
| 3 | `lunitte run`: bytecode VM, garbage collector, diagnostics with line and column | Done |
| 4 | `format` writing and editing, through a temporary file plus rename | |
| 5 | Formatter | |
| 6 | Language server | |
| 7 | WASM host | |
| 8 | Package system | |
| 9 | `lunitte build`: executables through Cranelift. Functions over integers, `bool`, byte strings, local lists and plain structs are machine code; the rest is interpreted | In progress |

Formatter and language server come after the syntax of phase 2 settles.

## MVP acceptance

- Three programs run: [audit a folder of PNGs](../examples/audit_pngs.lun),
  [list a ZIP](../examples/list_zip.lun),
  [patch a header safely](../examples/patch_header.lun). Done.
- A 1 GB file is processed with under 50 MB of memory. Done: 3 MB hashing it in
  64 KiB chunks, 19 MB auditing a 1 GB PNG with 64 KiB chunks.

## Open items

- Speed: Lunitte is a bytecode interpreter. With `just release` it is on a par
  with CPython 3.15 or ahead on the programs in `bench/` (CPU seconds, Apple
  silicon; `fib`, `meth`, `arr` and `bytes` are within timer noise, `loop` and
  `obj` faster). It is far behind compiled code: reaching that needs native code
  generation. A plain `cargo build --release` is slower still. Against compiled
  languages: [BENCHMARKS.md](BENCHMARKS.md).
- `build`: machine code covers integers up to 64 bits, `bool`, `[]u8` parameters
  (read only), byte strings and lists a function creates and keeps, and structs of
  up to 16 integer or `bool` fields with their methods. A function with `!`,
  `with` or generics, or that uses classes, nested structs, lists of structs,
  floats, strings or files, runs as fast as under `run`; so does `main` if it
  does. Next: functions that can fail, then classes.
- `build` needs the system's C compiler, and `liblunitte_rt.a` next to the
  `lunitte` binary (or `LUNITTE_RT`). It builds for the machine it runs on;
  tried on macOS only.
- A built program carries its sources and compiles them when it starts.
- A user codec has no time or memory limit of its own, and `inspect` runs the
  codecs of the spec it is given. They cannot touch files.
- `Codec::encode` is checked but not called until phase 4.
- One decompressed ZIP entry is cached: reading two in turns repeats the work.
- Phase 4: rejecting a `format` that cannot be written back.
- Phase 8: packages. `lunitte.toml` names a project and its entry file; there are
  no dependencies yet.
- `inspect` memory grows with the number of parsed items (every value is retained): a
  1 GB PNG peaks near 13 MB with 64 KiB chunks and 69 MB with 8 KiB chunks.

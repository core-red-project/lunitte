# Lunitte

## Purpose

**Lunitte** is a File-Oriented Programming Language with a hybrid execution model (declarative format schemas and inspections, imperative resource and binary pipelines) and a platform-agnostic runtime (`HostAdapter`).

## Topology

Cargo workspace (`edition = "2024"`, `rust-version = "1.93"`, `unsafe_code = "forbid"`):

- `crates/lunitte-core`: Platform-agnostic core types (`Offset`, `Length`, `ByteCount`), typed errors, capability set, and `HostAdapter` trait.
- `crates/lunitte-binary`: Platform-agnostic binary engine (`ByteView`, CRC32 verification, and lazy cached `BinarySession`).
- `crates/lunitte-formats`: Declarative Format Registry and 3-layer `inspect` evaluator (`identity`, `structure`, `meta`).
- `crates/lunitte-host-memory`: In-memory `HostAdapter` for deterministic tests and embedded sandboxes.
- `crates/lunitte-host-native`: Native OS `HostAdapter` backed by `std::fs`.
- `crates/lunitte-syntax`: Lexer, tokens, spans, AST, parser, and module resolution (one namespace per file, `pub` exports, `Cosmos.toml` marks the root).
- `crates/lunitte-typecheck`: Static type, capability (`cap::read`/`cap::write`), and `!` error-propagation checker.
- `crates/lunitte-ir`: Typed IR with monomorphization, flat heap with a copying collector, the VM of `run` and the file operations both ways of running share.
- `crates/lunitte-native`: The backends of `lunitte build` (Cranelift, and LLVM IR text for `--release`): the whole IR becomes machine code. A new instruction goes in both.
- `crates/lunitte-rt`: Static library a built program links against. The only crate that may write `unsafe(no_mangle)`, and nothing else unsafe (a test checks it).
- `crates/lunitte-cli`: Command-line interface (`lunitte lex`, `lunitte parse`, `lunitte check`, `lunitte lint`, `lunitte doctor`, `lunitte run`, `lunitte test`, `lunitte build`, `lunitte inspect`, `lunitte fmt`, `lunitte lsp`, `lunitte fetch`, `lunitte update`, `lunitte --version`). Its tests also run the cases of `tests/`.
- `wasm/`: JavaScript host of the `wasm32-wasip1` build, and its test.
- `bench/`, `scripts/`: PGO training program, Python-twin benchmarks, release build.
- `tests/`: Cases as data, with what `lunitte` must say of each ([how](tests/README.md); `LUNITTE_BLESS=1` rewrites it).
- `fuzz/`: libFuzzer targets, apart from the workspace.
- `examples/`: Programs that must pass `lunitte check`; `audit`, `audit_pngs`, `list_zip`, `patch_header` and `tour` also run.
- `formats/`: Bundled `.lun` format declarations (PNG, ZIP, ELF64).
- `docs/language/`, `docs/runtime/`: The specification (language, binary model, runtime). `docs/reference/`: standard library, diagnostics, compatibility and API stability.
- `docs/ROADMAP.md`: stages up to v1.0 and MVP acceptance criteria.

## Commands

- `just check`: Run `format-check`, `lint` (`clippy -D warnings`), `typecheck`, and `test`.
- `just test`: Run workspace tests. They need `clang`; `LUNITTE_NO_CLANG=1` leaves `--release` out.
- `just format`: Format all Rust code.
- `just wasm`: build for WebAssembly and test the JavaScript host (needs Node).
- `just fuzz source|formats [seconds]`: coverage-guided fuzzing.
- `just release` / `just bench`: profile-guided build; compare it with CPython.
- `just dev`: Lex `examples/tour.lun` via `lunitte-cli`.

## Where things go

| What | Where |
|---|---|
| A crate | `crates/lunitte-<name>` |
| Tests of one crate's interface | `crates/<crate>/tests` |
| A language case | `tests/{compiler,runtime,security,conformance,regression}` |
| A file a format is judged against | `tests/formats/<format>/`, through `scripts/corpus.py` |
| A page of documentation | `docs/`, linked from `docs/README.md` |
| A bundled format | `formats/<name>.lun` |
| The WASM host | `wasm/` |
| An example program | `examples/<name>.lun` |
| Language, binary model and runtime rules | `docs/language/`, `docs/runtime/` |
| A standard library member | `crates/lunitte-typecheck/src/std.lun` and `docs/reference/standard-library.md` |
| A new diagnostic code | where it is reported, and `docs/reference/diagnostics.md` |
| Roadmap and benchmarks | `docs/` |

## Conventions

- Core crates (`lunitte-core`, `lunitte-syntax`) must remain free of OS-specific filesystem/network calls (`std::fs`, `std::net`). All external I/O goes through `HostAdapter`.
- Preserve separation of **File identity**, **File structure**, and **File content**.

## Do not

- Write `unsafe`, or call the filesystem or network from a core crate.
- Change behaviour of `run` without `build` doing the same.
- Fix a fault without leaving a case in `tests/regression/`.

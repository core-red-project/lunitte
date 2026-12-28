# Lunitte

**Lunitte** is a File-Oriented Programming Language with a hybrid execution model (declarative format schemas & inspections, imperative resource & binary pipelines) and a platform-agnostic runtime (`HostAdapter`).

## Topology

Cargo workspace (`edition = "2024"`, `rust-version = "1.93"`, `unsafe_code = "forbid"`):

- `crates/lunitte-core`: Platform-agnostic core types (`Offset`, `Length`, `ByteCount`), typed errors, capability set, and `HostAdapter` trait.
- `crates/lunitte-binary`: Platform-agnostic binary engine (`ByteView`, `BinaryCursor`, CRC32 verification, and lazy cached `BinarySession`).
- `crates/lunitte-formats`: Declarative Format Registry and 3-layer `inspect` evaluator (`identity`, `structure`, `meta`).
- `crates/lunitte-host-memory`: In-memory `HostAdapter` for deterministic tests and embedded sandboxes.
- `crates/lunitte-host-native`: Native OS `HostAdapter` backed by `std::fs`.
- `crates/lunitte-syntax`: Lexer, tokens, spans, AST, and parser for Lunitte v0.1 syntax.
- `crates/lunitte-typecheck`: Static type, capability (`cap::read`/`cap::write`), and `!` error-propagation checker.
- `crates/lunitte-cli`: Command-line interface (`lunitte lex`, `lunitte parse`, `lunitte check`, `lunitte inspect`, `lunitte --version`).
- `formats/`: Bundled `.lun` format declarations (PNG, ZIP, ELF64).
- `spec/`: Language, binary model, and runtime specifications.
- `docs/ROADMAP.md`: MVP phases and acceptance criteria.

## Commands

- `just check`: Run `format-check`, `lint` (`clippy -D warnings`), `typecheck`, and `test`.
- `just test`: Run workspace tests.
- `just format`: Format all Rust code.
- `just dev`: Lex `example.txt` via `lunitte-cli`.

## Architectural Rules

- Core crates (`lunitte-core`, `lunitte-syntax`) must remain free of OS-specific filesystem/network calls (`std::fs`, `std::net`). All external I/O goes through `HostAdapter`.
- Preserve separation of **File identity**, **File structure**, and **File content**.

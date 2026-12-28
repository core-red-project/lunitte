# Roadmap

Goal: a viable, fast, low-level language with files as first-class citizens.
The MVP is all of the phases below, tooling included.

| Phase | Scope | State |
|---|---|---|
| 0 | Git, README, exit codes, unsupported constructs fail loudly | Done |
| 1 | Complete format engine, validated on PNG, ZIP, ELF | Done |
| 2 | Type system: explicit signatures, local inference, `format` as a type, interfaces, implementations, `@annotations`; decide on OOP | Next |
| 3 | `lunitte run`: bytecode VM, diagnostics with line and column | |
| 4 | Safe writes: temporary file plus rename | |
| 5 | Formatter | |
| 6 | Language server | |
| 7 | WASM host | |
| 8 | Package system | |

Formatter and language server come after the syntax of phase 2 settles.

## MVP acceptance

- Three programs run: audit a folder of PNGs, list a ZIP, patch a header safely.
- A 1 GB file is processed with under 50 MB of memory.

## Open items

- Memory grows with the number of parsed items (every value is retained): a
  1 GB PNG peaks near 13 MB with 64 KiB chunks and 69 MB with 8 KiB chunks.
- `@` marks binary offsets today; annotations in phase 2 must not collide with it.

# Architecture

## Overview

Lunitte is a Cargo workspace. A front end reads and checks a program, lowers it
to a typed intermediate representation (IR), and that IR is either interpreted
(`lunitte run`) or compiled to machine code (`lunitte build`). Binary formats are
read by a separate engine that both ways share.

## Components

| Component | Responsibility | Depends on |
|---|---|---|
| `crates/lunitte-core` | Core types, errors, capabilities and the `HostAdapter` trait | — |
| `crates/lunitte-binary` | Cached reads of a file, byte views, CRC32 | core |
| `crates/lunitte-syntax` | Lexer, parser, AST and module resolution | core |
| `crates/lunitte-formats` | The `format` engine and `inspect` | core, binary, syntax |
| `crates/lunitte-typecheck` | Types, capabilities and error propagation | core, syntax |
| `crates/lunitte-ir` | Typed IR, heap and collector, virtual machine, file operations | core, binary, syntax, formats, typecheck |
| `crates/lunitte-native` | Cranelift backend of `build` | ir |
| `crates/lunitte-rt` | Static library a built program links against | ir, syntax, host-native |
| `crates/lunitte-host-memory` | In-memory host, for tests and sandboxes | core |
| `crates/lunitte-host-native` | Host over the operating system's files | core |
| `crates/lunitte-cli` | The `lunitte` command | all of the above but rt and host-memory |

`wasm/` holds the JavaScript host of the WebAssembly build, `formats/` the
bundled declarations, `examples/` programs that must pass
`check`, `spec/` the language, binary model and runtime, `docs/` the roadmap and
benchmarks, `bench/` and `scripts/` the profile-guided build and measurements.

The command line also holds the language server and the packages; `fmt` works
over the tokens, in `lunitte-syntax`.

## Data flow

1. `lunitte-syntax` reads the files of a project and links their modules.
2. `lunitte-typecheck` checks them.
3. `lunitte-ir` lowers them to the IR.
4. The virtual machine runs the IR, or `lunitte-native` compiles it and the
   system's C compiler links it with `lunitte-rt`.
5. Every file access goes through a `HostAdapter`, which enforces capabilities.

## Decisions

| Decision | Why | Alternatives rejected |
|---|---|---|
| One typed IR for `run` and `build` | Both must behave the same | A bytecode VM apart from the compiler |
| Flat heap with a copying collector | `struct` values stay inline and allocation is cheap | Reference counting |
| Cranelift for `build` | Native code without a C++ toolchain | Keeping an interpreter inside the executable |
| The WASM host is the WASI calls, written in JavaScript | One binary for runtimes and the browser, without `unsafe` | A second adapter crate with its own imports |
| Only `fetch` and `update` use the network | Checking or opening a file in an editor downloads nothing | Fetching during `check` |
| A read pauses at each codec and resumes | The engine never calls into compiled code, so no `unsafe` | Function pointers from the engine |

## Constraints

- `unsafe` code is forbidden. `lunitte-rt` writes only `unsafe(no_mangle)`, and a
  test checks it.
- The core crates make no filesystem or network calls; external I/O goes through
  `HostAdapter`.
- Rust 1.93, edition 2024.
- File identity, file structure and file content stay separate.

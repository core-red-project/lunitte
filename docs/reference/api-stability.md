# API Stability

Two questions are answered separately: who a surface is for, and how much it may
still change.

| Visibility | Who it is for |
|---|---|
| **Public** | Whoever uses Lunitte |
| **Internal** | The parts of this repository |
| **Private** | One part only. Not to be used from outside |

| Maturity of a public surface | Promise |
|---|---|
| **Stable** | Governed by the [compatibility policy](compatibility.md) |
| **Experimental** | Usable, but may change or go in any release |

Internal and private surfaces carry no promise.

## By surface

| Surface | Level |
|---|---|
| The language, as specified | Public, stable |
| The [standard library](standard-library.md) | Public, stable |
| Commands, flags and exit codes of [`lunitte`](../tooling/cli/README.md), except those below | Public, stable |
| Diagnostic codes and `--json` output | Public, stable |
| `CC`, `CLANG`, `LUNITTE_RT`, `LUNITTE_MAX_MEMORY`, `LUNITTE_TIMEOUT` | Public, stable |
| What `lunitte lsp` offers over the protocol | Public, stable |
| Cosmos: `Cosmos.toml`, `Cosmos.lock`, dependencies, `fetch`, `update`, `LUNITTE_HOME` | Public, experimental |
| Writing through a `format` (specified, not built; `Codec::encode`) | Public, experimental |
| The bundled [`formats/`](../../formats/README.md): their names and fields | Public, experimental |
| The WebAssembly build and [its JavaScript host](../../wasm/README.md) | Public, experimental |
| `lunitte_core::HostAdapter`, to embed Lunitte on another host | Public, experimental |
| `lunitte lex`, `lunitte parse` | Public, experimental |
| Every other `pub` item of the Rust crates | Internal |
| The IR, the runtime library's symbols (`lir_*`), `LUNITTE_TEST`, `LUNITTE_GC_STRESS`, items that are not `pub` | Private |

"Stable" says what the promise covers; before 1.0 the
[policy](compatibility.md) still lets a minor version break it.

## By crate

No crate is published to a registry (`publish = false`). Each says its level at
the top of its `lib.rs`.

| Crate | Level |
|---|---|
| `lunitte-core` | Public, experimental (`HostAdapter` and its types) |
| `lunitte-binary`, `lunitte-syntax`, `lunitte-typecheck`, `lunitte-formats` | Internal |
| `lunitte-host-native`, `lunitte-host-memory` | Internal |
| `lunitte-ir`, `lunitte-native` | Internal; the IR itself is private |
| `lunitte-rt` | Private: only built programs link it |
| `lunitte-cli` | The command is public (see above); its code is private |
| `fuzz/` | Private |

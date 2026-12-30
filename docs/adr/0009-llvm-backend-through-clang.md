# 0009. A second backend: LLVM IR compiled by `clang`

Status: Accepted

## Context

Lunitte aims at the speed of C and Rust. Cranelift, the backend of
`lunitte build` ([ADR 0004](0004-native-backend-and-runtime.md)), optimizes
little: loops and calls run at 1.3 to 2 times the time of Rust with overflow
checks.

A prototype wrote the typed IR as LLVM IR text and had `clang -O2` compile it
against the same runtime, keeping the checks of overflow, bounds, depth and
division. It covered the instructions the comparison programs need.

The prototype's seconds, best of 20, on an Apple M4 Pro (figures of the backend
as it was built are in [BENCHMARKS.md](../BENCHMARKS.md)):

| Workload | C | Rust | Rust checked | LLVM prototype | Cranelift |
|---|---|---|---|---|---|
| `fib(30)` | 0.0033 | 0.0033 | 0.0034 | 0.0034 | 0.0056 |
| 10M-step loop | 0.0056 | 0.0057 | 0.0062 | 0.0058 | 0.0088 |
| Map, filter, fold over 1M | 0.0035 | 0.0040 | 0.0047 | 0.0056 | 0.0078 |
| 1M array updates | 0.0022 | 0.0023 | 0.0024 | 0.0025 | 0.0031 |
| Binary trees | 0.0303 | 0.0321 | 0.0322 | 0.0240 | 0.0276 |
| 100k string appends | 0.0018 | 0.0021 | 0.0020 | 0.0017 | 0.0017 |
| Sum the bytes of a 100 MB file | 0.0115 | 0.0116 | 0.0313 | 0.0378 | 0.0615 |

## Decision

- `lunitte build --release` writes LLVM IR text and compiles it with `clang`.
  Nothing from LLVM is linked into `lunitte`, so it needs no new dependency and
  no `unsafe`.
- `lunitte build` keeps Cranelift and needs no more than it does today.
- Both backends read the same typed IR and call the same runtime, and the tests
  compare what both print with what `run` prints.

## Consequences

- With the checks on, `--release` is level with checked Rust on calls, loops
  and array updates, and about 20% behind on lists and on the file sum.
- Unchecked C and Rust stay about three times faster on the file sum: they
  vectorize, and a checked sum cannot. `sum()` closes that case.
- `--release` needs `clang` 15 or later, for opaque pointers. Where `cc` is GCC
  it has to be installed.
- Every instruction of the IR has a second translation. Both match on every
  instruction, so a new one does not compile until both have it.
- The tests build every program both ways and need `clang`.
- `lunitte test --native` stays on Cranelift.
- Tried on macOS arm64 (`clang` 21) and Linux arm64 (`clang` 19). Not tried:
  x86_64. Not measured: the time to compile a large program.

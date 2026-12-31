# Benchmarks

Lunitte against languages that compile to machine code. `Lunitte build` is the
executable of `lunitte build`, `Lunitte release` that of `build --release`, and
`Lunitte run` is the VM.

---

```bash
just release
python3 bench/compare/run.py
```

Programs: [`bench/compare/`](../bench/compare/), one folder per language. Each
figure is the best of five runs and includes process startup, and for
`Lunitte run` type checking. Compilation is not counted for the others.

Measured 2026-12-30 on an Apple M4 Pro (macOS, arm64): Lunitte 0.1.0 (profile
guided, built with Rust 1.93.0), Apple clang 21.0.0 with `-O2`, rustc 1.93.0
with `opt-level=3`, Swift 6.4.2 with `-O`.

## Time (seconds, lower is better)

| Workload | C | C++ | Rust | Rust checked | Swift | Lunitte build | Lunitte release | Lunitte run |
|---|---|---|---|---|---|---|---|---|
| Startup | 0.002 | 0.002 | 0.003 | 0.003 | 0.003 | 0.004 | 0.003 | 0.003 |
| `fib(30)` | 0.005 | 0.005 | 0.005 | 0.005 | 0.006 | 0.007 | 0.005 | 0.038 |
| 10M-step loop | 0.008 | 0.007 | 0.008 | 0.008 | 0.009 | 0.010 | 0.008 | 0.069 |
| Map, filter, fold over 1M | 0.005 | 0.007 | 0.006 | 0.007 | 0.009 | 0.010 | 0.008 | 0.046 |
| 1M array updates | 0.004 | 0.003 | 0.003 | 0.003 | 0.004 | 0.005 | 0.004 | 0.015 |
| Map: 200k inserts and lookups | 0.004 | 0.009 | 0.008 | 0.008 | 0.012 | no map type | no map type | no map type |
| Binary trees | 0.031 | 0.033 | 0.033 | 0.033 | 0.051 | 0.028 | 0.025 | 0.115 |
| 100k string appends | 0.002 | 0.003 | 0.004 | 0.003 | 0.005 | 0.003 | 0.003 | 0.004 |
| 200k-deep recursion | 0.003 | 0.002 | 0.002 | 0.005 | 0.006 | fails | fails | fails |
| Sum the bytes of a 100 MB file | 0.013 | 0.013 | 0.014 | 0.035 | 0.035 | 0.064 | 0.042 | 0.599 |

## Peak memory (MB)

| Workload | C | C++ | Rust | Rust checked | Swift | Lunitte build | Lunitte release | Lunitte run |
|---|---|---|---|---|---|---|---|---|
| Startup | 1 | 1 | 2 | 2 | 2 | 2 | 2 | 3 |
| `fib(30)` | 1 | 1 | 2 | 2 | 2 | 2 | 2 | 3 |
| 10M-step loop | 1 | 1 | 2 | 2 | 2 | 2 | 2 | 3 |
| Map, filter, fold over 1M | 23 | 27 | 22 | 22 | 29 | 36 | 37 | 36 |
| 1M array updates | 1 | 1 | 2 | 2 | 2 | 2 | 2 | 3 |
| Map: 200k inserts and lookups | 9 | 11 | 10 | 10 | 18 | no map type | no map type | no map type |
| Binary trees | 2 | 2 | 2 | 2 | 3 | 7 | 7 | 31 |
| 100k string appends | 2 | 2 | 2 | 2 | 2 | 2 | 2 | 3 |
| 200k-deep recursion | 1 | 1 | 2 | 8 | 8 | fails | fails | fails |
| Sum the bytes of a 100 MB file | 1 | 1 | 2 | 2 | 6 | 7 | 7 | 8 |

## Files of 1 GB

Same machine, best of three runs (one for `Lunitte run`), file in the page cache.

| Workload | Time (s) | Peak memory (MB) |
|---|---|---|
| Sum its bytes: C, Rust | 0.11 | 2 |
| Sum its bytes: Rust checked | 0.32 | 2 |
| Sum its bytes: Lunitte release | 0.39 | 7 |
| Sum its bytes: Lunitte build | 0.63 | 7 |
| Sum its bytes: CPython (`sum` of each chunk) | 1.76 | — |
| Sum its bytes: Lunitte run | 6.2 | 8 |
| SHA-256: `openssl` | 0.41 | — |
| SHA-256: Lunitte run | 0.53 | 8 |
| `lunitte inspect` a PNG, every CRC checked | 0.10 | 10 |
| `audit_pngs.lun` on it, data left in the file | 0.11 | 18 |



* Most programs take under 10 ms in C: much of that is startup, so ratios
  between those figures are rough.
* C, C++ and Rust do not check integer overflow here; Rust checked, Swift and
  Lunitte do.
* Lunitte beats C on binary trees because its collector hands out memory by
  moving a pointer, and C asks `malloc` for each node.
* The C and C++ compilers may turn the recursion of `deep` into a loop.
* `fails`: Lunitte stops at 10,000 nested calls.

## Where Lunitte is behind

| Workload | Cause |
|---|---|
| `run`, all | The typed IR is interpreted. |
| Summing a file, `build` | Cranelift optimizes little and every sum checks for overflow. Over 1 GB it takes twice as long as checked Rust; `--release` takes a fifth longer. `sum()` avoids the loop. |
| Loop, `fib`, `build` | Cranelift optimizes little. With `--release` they are level with checked Rust. |
| Map, filter, fold, memory | The collector copies the live heap into new space, so both exist at once. |
| Deep recursion | A fixed limit of 10,000 frames. |
| Maps | The language has none. |

---

*Last updated: 2026-12-31*

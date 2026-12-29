# Benchmarks

Lunitte against languages that compile to machine code. `Lunitte build` is the
executable of `lunitte build`; `Lunitte run` is the VM.

```bash
just release
python3 bench/compare/run.py
```

Programs: [`bench/compare/`](../bench/compare/), one folder per language. Each
figure is the best of five runs and includes process startup, and for
`Lunitte run` type checking. Compilation is not counted for the others.

Measured 2026-12-29 on an Apple M4 Pro (macOS, arm64): Lunitte 0.1.0 (profile
guided, built with Rust 1.93.0), Apple clang 21.0.0 with `-O2`, rustc 1.93.0
with `opt-level=3`, Swift 6.4.2 with `-O`.

## Time (seconds, lower is better)

| Workload | C | C++ | Rust | Swift | Lunitte build | Lunitte run |
|---|---|---|---|---|---|---|
| Startup | 0.002 | 0.003 | 0.003 | 0.004 | 0.003 | 0.003 |
| `fib(30)` | 0.005 | 0.005 | 0.005 | 0.006 | 0.008 | 0.039 |
| 10M-step loop | 0.008 | 0.008 | 0.008 | 0.009 | 0.011 | 0.085 |
| Map, filter, fold over 1M | 0.006 | 0.008 | 0.006 | 0.010 | 0.011 | 0.066 |
| 1M array updates | 0.004 | 0.002 | 0.004 | 0.005 | 0.005 | 0.019 |
| Map: 200k inserts and lookups | 0.004 | 0.009 | 0.009 | 0.013 | no map type | no map type |
| Binary trees | 0.031 | 0.033 | 0.033 | 0.051 | 0.062 | 0.151 |
| 100k string appends | 0.002 | 0.003 | 0.004 | 0.005 | 0.003 | 0.004 |
| 200k-deep recursion | 0.002 | 0.003 | 0.003 | 0.005 | fails | fails |
| Sum the bytes of a 100 MB file | 0.013 | 0.013 | 0.013 | 0.035 | 0.086 | 1.220 |

## Peak memory (MB)

| Workload | C | C++ | Rust | Swift | Lunitte build | Lunitte run |
|---|---|---|---|---|---|---|
| Startup | 1 | 1 | 2 | 2 | 2 | 3 |
| `fib(30)` | 1 | 1 | 2 | 2 | 2 | 3 |
| 10M-step loop | 1 | 1 | 2 | 2 | 2 | 3 |
| Map, filter, fold over 1M | 23 | 29 | 22 | 32 | 47 | 48 |
| 1M array updates | 1 | 1 | 2 | 2 | 2 | 3 |
| Map: 200k inserts and lookups | 9 | 11 | 10 | 18 | no map type | no map type |
| Binary trees | 2 | 2 | 2 | 3 | 7 | 18 |
| 100k string appends | 2 | 2 | 2 | 2 | 2 | 3 |
| 200k-deep recursion | 1 | 1 | 2 | 8 | fails | fails |
| Sum the bytes of a 100 MB file | 1 | 1 | 2 | 6 | 7 | 8 |

## Reading the figures

* Most programs take under 10 ms in C: much of that is startup, so ratios
  between those figures are rough.
* C, C++ and Rust do not check integer overflow here; Swift and Lunitte do.
* The C and C++ compilers may turn the recursion of `deep` into a loop.
* `fails`: Lunitte stops at 10,000 nested calls.

## Where Lunitte is behind

| Workload | Cause |
|---|---|
| `run`, all | The typed IR is interpreted. |
| Summing a file, `build` | Each chunk read is copied into the heap, the sum checks for overflow and the loop reloads where the bytes are. |
| Loop, `build` | Every sum checks for overflow. |
| Map, filter, fold, memory | The collector copies the live heap into new space, so both exist at once. |
| Deep recursion | A fixed limit of 10,000 frames. |
| Maps | The language has none. |

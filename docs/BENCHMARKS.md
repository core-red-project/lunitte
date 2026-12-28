# Benchmarks

Lunitte against languages that compile to machine code. `Lunitte build` is the
executable of `lunitte build`; `Lunitte run` is the bytecode interpreter.

```bash
just release
python3 bench/compare/run.py
```

Programs: [`bench/compare/`](../bench/compare/), one folder per language. Each
figure is the best of five runs and includes process startup, and for
`Lunitte run` type checking. Compilation is not counted for the others.

Measured 2026-12-28 on an Apple M4 Pro (macOS, arm64): Lunitte 0.1.0 (profile
guided, built with Rust 1.93.0), Apple clang 21.0.0 with `-O2`, rustc 1.93.0
with `opt-level=3`, Swift 6.4.2 with `-O`.

## Time (seconds, lower is better)

| Workload | C | C++ | Rust | Swift | Lunitte build | Lunitte run |
|---|---|---|---|---|---|---|
| Startup | 0.002 | 0.002 | 0.002 | 0.002 | 0.002 | 0.002 |
| `fib(30)` | 0.003 | 0.003 | 0.004 | 0.004 | 0.008 | 0.047 |
| 10M-step loop | 0.006 | 0.006 | 0.006 | 0.007 | 0.020 | 0.121 |
| Map, filter, fold over 1M | 0.004 | 0.006 | 0.005 | 0.009 | 0.008 | 0.129 |
| 1M array updates | 0.003 | 0.002 | 0.002 | 0.003 | 0.004 | 0.031 |
| Map: 200k inserts and lookups | 0.003 | 0.007 | 0.007 | 0.012 | no map type | no map type |
| Binary trees | 0.032 | 0.033 | 0.035 | 0.051 | 0.500 | 0.439 |
| 100k string appends | 0.002 | 0.002 | 0.002 | 0.004 | 0.002 | 0.004 |
| 200k-deep recursion | 0.002 | 0.002 | 0.002 | 0.004 | fails | fails |
| Sum the bytes of a 100 MB file | 0.013 | 0.013 | 0.013 | 0.037 | 0.117 | 2.542 |

## Peak memory (MB)

| Workload | C | C++ | Rust | Swift | Lunitte build | Lunitte run |
|---|---|---|---|---|---|---|
| Startup | 1 | 1 | 2 | 2 | 3 | 3 |
| `fib(30)` | 1 | 1 | 2 | 2 | 2 | 3 |
| 10M-step loop | 1 | 1 | 2 | 2 | 3 | 3 |
| Map, filter, fold over 1M | 21 | 25 | 24 | 32 | 23 | 43 |
| 1M array updates | 1 | 1 | 2 | 2 | 3 | 3 |
| Map: 200k inserts and lookups | 9 | 11 | 10 | 18 | no map type | no map type |
| Binary trees | 2 | 2 | 2 | 3 | 44 | 44 |
| 100k string appends | 2 | 2 | 2 | 2 | 3 | 3 |
| 200k-deep recursion | 1 | 1 | 2 | 8 | fails | fails |
| Sum the bytes of a 100 MB file | 1 | 1 | 2 | 6 | 3 | 3 |

## Reading the figures

* Most programs take under 10 ms in C: much of that is startup, so ratios
  between those figures are rough.
* C, C++ and Rust do not check integer overflow here; Swift and Lunitte do.
* The C and C++ compilers may turn the recursion of `deep` into a loop.
* `fails`: Lunitte stops at 10,000 nested calls.

## Where Lunitte is behind

| Workload | Cause | How it was seen |
|---|---|---|
| `run`, all | Bytecode is interpreted, and values carry their type at run time. | profiler |
| Summing a file, `run` | `for` over bytes leaves the fast path: 34 ns a byte against 15 ns with `while` and an index. | timing both |
| Summing a file and loop, `build` | Redundant code around each overflow check: without it they take 0.064 and 0.012 s. C without vectorization takes 0.034 and 0.007 s. | disassembly, trial patch |
| Binary trees | `T?` allocates: three objects per node. | allocation count |
| Deep recursion | A fixed limit of frames. | |
| Maps | The language has none. | |

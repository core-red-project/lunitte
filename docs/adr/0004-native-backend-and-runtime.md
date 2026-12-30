# 0004. Native backend and runtime

Status: Accepted

## Context

A built program called into the runtime for things it asks constantly: where the
heap is after every call, one call to keep each reference and one to take it
back, and one to know whether a `defer` has to run. In a program that builds
objects that was about half of the time. On Linux, deep recursion depended on
the shell's stack limit.

## Decision

- The runtime keeps a few words that compiled code reads and writes itself:
  where the heap is, whether a trap is going up, and the stack of references.
  Only growing that stack and collecting are calls.
- A `class` instance that fits is one call.
- The program runs on a thread with a 64 MiB stack of its own, on every system,
  so no linker option or shell limit decides how deep it may recurse.
- A loop over bytes that neither allocates nor calls finds where they start
  once, before it, in both ways of running.
- Cranelift stays. A second backend through LLVM would buy vectorized loops and
  bring C++ into the build.
- Overflow stays checked: the figures are compared with Rust both ways.

## Consequences

- Loops over bytes run at about half the speed of checked Rust, and further
  behind unchecked Rust. See [BENCHMARKS.md](../BENCHMARKS.md).
- Calls nest 10,000 deep at most, by the language's rule.
- The tests pass on macOS (arm64) and Linux (arm64). x86_64 has not been
  tried.

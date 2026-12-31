# 0011. Diagnostics and tracebacks

Status: Accepted

## Context

An error gave a line, a column and a sentence. The parser stopped at the first
one, a runtime error did not say how the program got there, and nothing could be
read by another tool without parsing prose.

## Decision

- Every expression keeps its own position.
- Every diagnostic has a stable code, written where it is reported and listed in
  [DIAGNOSTICS](../reference/diagnostics.md), which a test compares with the
  sources.
- The parser goes on after an error, at the next statement or declaration.
- A trap lists the calls above it, the same with `run` and `build`.
- With Cranelift each function that makes calls records where it was called from
  in a fixed array, read only after a trap.
- With `--release` nothing is recorded while the program runs: a trap unwinds the
  frames, as an exception does, and each one names its call on the way. The
  runtime catches it at the entry. A program with `defer` already returns from a
  trap frame by frame, and records there.
- `lint` rules live where the knowledge is: variables in the type checker,
  unused names over the tokens, erring towards silence.
- `doctor` proves the toolchain by building and running a program.

## Consequences

- A code cannot be reused for another rule, and tools may depend on it.
- On a program that only calls, recording costs `build` about 30% of its time;
  `--release` costs none.
- The workspace is no longer built with `panic = "abort"`, since the runtime has
  to unwind: `lunitte` and built programs are about 20% larger.
- `--release` needs the personality routine of the C compiler's support library,
  `__gcc_personality_v0`.
- An unused function whose name is written anywhere else is not reported.

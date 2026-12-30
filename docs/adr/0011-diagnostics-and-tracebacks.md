# 0011. Diagnostics and tracebacks

Status: Accepted

## Context

An error gave a line, a column and a sentence. The parser stopped at the first
one, a runtime error did not say how the program got there, and nothing could be
read by another tool without parsing prose.

## Decision

- Every expression keeps its own position.
- Every diagnostic has a stable code, written where it is reported and listed in
  [DIAGNOSTICS](../../spec/DIAGNOSTICS.md), which a test compares with the
  sources.
- The parser goes on after an error, at the next statement or declaration.
- A trap lists the calls above it. In a built program each function that makes
  calls records where it was called from in a fixed array, which is read only
  after a trap.
- `build --release` records nothing: on a program that only calls, the record
  cost about 30% of its time.
- `lint` rules live where the knowledge is: variables in the type checker,
  unused names over the tokens, erring towards silence.
- `doctor` proves the toolchain by building and running a program.

## Consequences

- A code cannot be reused for another rule, and tools may depend on it.
- A trap of a `--release` program has to be run again without the flag to see how
  it was reached.
- `build` without `--release` is slower on call-heavy programs than before.
- An unused function whose name is written anywhere else is not reported.

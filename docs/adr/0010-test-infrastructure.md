# 0010. Test infrastructure

Status: Accepted

## Context

The programs that test the language lived inside Rust source. Their expected
diagnostics were fragments, nothing said which part of the specification they
covered, and the bundled formats had no set of files to be judged against,
though Lunitte reads data nobody trusts.

## Decision

- A test of the language is a file in [`tests/`](../../tests/README.md) with
  what `lunitte` says of it, whole. Tests of one crate's own interface stay in
  the crate.
- `conformance/` follows the sections of the specification. A fixed fault leaves
  a case in `regression/`.
- Each bundled format has `valid`, `corrupted` and `malformed` files, written by
  a script.
- Two fuzzers: a deterministic one in the tests, on every run, and libFuzzer
  targets in `fuzz/`, apart from the workspace. They use the compiler's coverage
  pass on stable Rust, without a sanitizer.
- CI runs on Linux x86_64 and arm64 and on macOS arm64, and fuzzes each target
  for a minute.

## Consequences

- Adding a case needs no Rust, and a changed message shows as a changed file.
- `LUNITTE_BLESS` can record a wrong answer as the right one: its changes are
  to be read.
- `fuzz/` depends on `libfuzzer-sys`, which contains `unsafe`. Nothing built or
  shipped from the workspace does.
- Reports of `inspect` record errors as the runtime words them today.

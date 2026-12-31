# 0013. Documentation, stability and compatibility

Status: Accepted

## Context

The specification sat in `spec/`, the library had no reference, nothing said what
a new version may change, and 703 public items of the crates had no
documentation.

## Decision

- Everything is under `docs/`, by subject. The specification stays three
  normative documents.
- Every surface has a visibility (public, internal or private), and a public one
  a maturity (stable or experimental). The Rust APIs are internal, except
  `HostAdapter`; no crate is published. Cosmos is public and experimental: it
  will become a tool of its own.
- Semantic Versioning, with one number for the compiler, runtime, library and
  specification. Before 1.0 a minor version may break, and says how to adapt.
- `missing_docs` is a lint of the workspace, and a test checks the links, the
  programs in the pages and that the library reference is complete.
- The manifest is `Cosmos.toml`, before the first release, for the package
  manager that will become a tool of its own.

## Consequences

- A new public item without documentation fails `just check`.
- A change to the standard library needs its line in the reference.
- A project written for a development version must rename `lunitte.toml` and
  `lunitte.lock`.

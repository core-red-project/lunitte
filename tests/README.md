# Test cases

Cases are data: a new one needs no Rust.

---

| Folder | What a case is | What runs it |
|---|---|---|
| `compiler/` | A program that `check` accepts or refuses, with its diagnostics | `check` |
| `security/` | The same, about what a program may touch | `check` |
| `runtime/` | A program and what it does | `check`, then `run`, `build` and `build --release` |
| `conformance/` | One statement of [the specification](../docs/language/specification/README.md), in the folder of its section | As `runtime/` |
| `regression/` | A fixed fault | As `runtime/` |
| `formats/` | Files that `inspect` must accept or refuse | `inspect` |

A case is `<name>.lun` with `<name>.out`, what `lunitte` says: its output, its
errors after `--- stderr` and its exit code. `<name>.input` is a file the program
is given as its argument, and `<name>.left` what the program leaves in it.

**Every fixed fault leaves a case in `regression/`** that failed before the fix,
and says in its first line what was wrong.

In `formats/<format>/`, `valid/` files pass, `corrupted/` ones are valid files
damaged afterwards and `malformed/` ones were written wrong. Each has a
`.report`. [`scripts/corpus.py`](../scripts/corpus.py) writes them all.

`crates/lunitte-cli/tests/docs.rs` keeps the documentation true: its links, the
whole programs written in it, the examples and the library reference.

```bash
just test
LUNITTE_BLESS=1 cargo test -p lunitte-cli   # write .out and .report again
LUNITTE_FUZZ=20000 cargo test -p lunitte-cli --test fuzz
just fuzz source 300                        # coverage-guided, also `formats`
```

Read what `LUNITTE_BLESS` changed before committing it.

---

*Last updated: 2026-12-31*

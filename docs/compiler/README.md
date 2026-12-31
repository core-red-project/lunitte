# Compiler

```text
source ─ lex ─ parse ─ link ─ check ─ lower ─┬─ interpret            (run, test)
                                             ├─ Cranelift + cc       (build)
                                             └─ LLVM IR + clang      (build --release)
```

| Stage | Crate | What it does |
|---|---|---|
| Lex, parse, link | `lunitte-syntax` | Tokens and syntax tree; one namespace per file |
| Check | `lunitte-typecheck` | Types, capabilities, errors, exhaustiveness; diagnostics with [codes](../reference/diagnostics.md) |
| Lower | `lunitte-ir` | A typed IR, one instance of a generic per set of types |
| Interpret | `lunitte-ir` | The virtual machine of `run`, over a flat heap with a copying collector |
| Compile | `lunitte-native` | The whole IR to machine code |
| Link | `lunitte-rt` | The static library a built program uses |

**One IR, two ways of running.** `run` and `build` must behave the same: a new
instruction goes in the interpreter and both backends, and the runtime cases run
all three ways.

The IR is private: it has no stable form and is never written to disk.

Why it is built this way: [decisions](../adr/) 0001 to 0004 and 0009.

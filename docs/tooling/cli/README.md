# Command Line

```text
lunitte <command> [arguments]
```

| Command | Does |
|---|---|
| `check <file>` | Types, capabilities and formats |
| `lint <file\|dir>` | Likely mistakes |
| `run [--max-memory <size>] [--timeout <s>] <file> [args...]` | Runs `main` |
| `test <file\|dir> [--native]` | Runs the `@test` functions |
| `build <file\|dir> [-o <out>] [--release]` | Native executable; `--release` needs clang |
| `inspect <spec> <format> <target>` | Inspects a file with a format |
| `fmt <file\|dir>... [--check]` | Formats sources |
| `fetch [dir]`, `update [dir]` | [Dependencies](../../guides/projects.md) |
| `doctor [--json]` | Checks the toolchain and the project |
| `lsp` | [Language server](../lsp/README.md) on stdin and stdout |
| `lex <file>`, `parse <file>` | Tokens and syntax tree, for working on the compiler |
| `--version` | |

`check`, `lint`, `run`, `test` and `build` take `--json` and `--verbose`
([what they write](../../runtime/README.md) §6.3).

## Exit codes

| Command | 0 | 1 | 2 |
|---|---|---|---|
| `run` | finished | an error escaped `main` | trap, limit, or the program does not compile |
| `inspect` | the file is valid | it is not | usage, spec or i/o error |
| `lint` | nothing to report | something was | |

## Environment

| Variable | Meaning |
|---|---|
| `CC` | C compiler that `build` links with (default `cc`) |
| `CLANG` | clang that `build --release` uses |
| `LUNITTE_RT` | Path of the runtime library (default: beside `lunitte`) |
| `LUNITTE_HOME` | Where dependencies are kept (default `~/.lunitte`) |
| `LUNITTE_MAX_MEMORY`, `LUNITTE_TIMEOUT` | Limits of `run`, `test` and built programs |

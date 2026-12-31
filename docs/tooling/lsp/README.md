# Language Server

Point an editor's LSP client at `lunitte lsp` for `.lun` files.

| Feature | Notes |
|---|---|
| Diagnostics | Every syntax error at once |
| Completion, hover, signature help | Hover shows the type and the comment above a declaration |
| Definition, references, rename | A rename is refused if it would change what the program means |
| Document and workspace symbols | |
| Formatting | The same as `lunitte fmt` |

* It never uses the network: run `lunitte fetch` first.
* It reads the project of `Cosmos.toml`, or the files beside the open one.
* While a file does not parse, the declarations that fail are left out.
* It supports Unix paths only.

How names are resolved: [decision 0012](../../adr/0012-language-server-names.md).

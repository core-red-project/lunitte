# WebAssembly and the Browser

`lunitte` builds for `wasm32-wasip1`, with `check`, `run`, `test` and `inspect`.
`build` does not exist there.

```bash
just wasm     # builds and tests with Node
```

The JavaScript host, its API and its limits are described in
[`wasm/`](../../wasm/README.md). It is **experimental**: see
[API stability](../reference/api-stability.md).

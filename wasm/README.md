# WebAssembly Host

**Experimental.** `lunitte.mjs` runs `lunitte.wasm`, the command line built for
`wasm32-wasip1`, wherever JavaScript runs: it serves the WASI calls over files
kept in memory, in a `Blob` or in OPFS.

```bash
just wasm        # build, and run test.mjs under Node
```

## API

One export:

```js
import { run } from './lunitte.mjs';

const { code, read } = await run(wasm, ['run', 'main.lun', 'data.bin'], {
  files: { 'main.lun': source, 'data.bin': bytes },
  stdout: (text) => process.stdout.write(text),
  stderr: (text) => process.stderr.write(text),
});
```

| Argument | Meaning |
|---|---|
| `wasm` | The module or its bytes |
| `args` | Arguments of `lunitte`, without its name |
| `files` | Relative path to a `Uint8Array`, a `Blob` (read only) or an OPFS `FileSystemSyncAccessHandle` |
| `stdout`, `stderr` | Called with text as it is written |

It returns the exit `code` and `read(path)`, the bytes of a file afterwards.
Everything else in the module is private.

## Limits

* `build`, `fetch` and `update` do not work.
* Reading a `Blob` and OPFS are synchronous only in a Web Worker: run it there.
* The caller's bytes are not modified; a write works on a copy.

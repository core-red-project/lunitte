# Untrusted Programs and Files

**A file you did not write** can be inspected: the engine bounds depth, values
and decompressed bytes ([binary model](../language/binary-formats/README.md)
§5.3.1), and `inspect` never writes.

**A program you did not write** can only touch what its `main` declares over the
arguments you give it. Read that signature before running it, and limit it:

```bash
lunitte run --max-memory 64M --timeout 5 program.lun input.bin
```

Capabilities are not an operating-system sandbox. A built executable is a native
program: run one you did not build only as you would any other.

Report a vulnerability as [SECURITY.md](../../SECURITY.md) says.

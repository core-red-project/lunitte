# Fuzzing

libFuzzer targets, apart from the workspace. **Private.**

| Target | Feeds |
|---|---|
| `source` | Any text to the lexer, formatter, parser and checker |
| `formats` | Any bytes to a bundled format; the first byte says which |

```bash
just fuzz source 300
just fuzz formats 300
```

Neither may panic. A crash is left in `fuzz/artifacts/<target>/`: fix it and add
the case to `tests/regression/`.

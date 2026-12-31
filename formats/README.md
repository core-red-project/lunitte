# Bundled Formats

Declarations of common files, usable with `lunitte inspect`. **Experimental**:
their names and fields may change in any release.

| File | Format | Reads |
|---|---|---|
| `png.lun` | `Png` | PNG |
| `zip.lun` | `Zip` | ZIP and ZIP64 |
| `elf.lun` | `Elf64` | ELF64 |
| `wav.lun` | `Wave` | WAV |
| `aiff.lun` | `Aiff` | AIFF |
| `mp4.lun` | `Mp4` | MP4, M4A, MOV |
| `text.lun` | `Text` | UTF-8 text |

```bash
lunitte inspect formats/png.lun Png image.png
```

Each is checked against the valid, corrupted and malformed files of
[`tests/formats`](../tests/README.md). How to write one:
[binary formats](../docs/language/binary-formats/README.md).

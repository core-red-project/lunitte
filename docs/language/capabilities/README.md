# Capabilities

A function touches only what its signature declares, and a program only what
`main` declares. `check` refuses the rest, and the host refuses it again while
the program runs.

```lunitte
use std::File;

fn size_of(path: Path) -> ByteCount ! IoError
    with cap::read(path)                 // needed to open it
{
    let file = try File::open(path, OpenMode::ReadOnly);
    defer file.close();
    return file.binary().len();
}

fn main(args: []Path) -> void ! IoError
    with cap::read(args[0])              // the caller must hold it too
{
    emit try size_of(args[0]);
}
```

| Capability | Allows |
|---|---|
| `cap::read(p)` | Opening `p`, a file or a directory, to read |
| `cap::write(p)` | Opening `p` to write; `File::open` needs it unless the mode is literally `OpenMode::ReadOnly` |

A `Path` comes only from the program's arguments, `Directory::walk` or an archive
entry, never from a string. There is no capability for the network or for
processes: a program has no way to reach them.

Exact rules: [specification](../specification/README.md) §6.5 and
[runtime](../../runtime/README.md) §3.

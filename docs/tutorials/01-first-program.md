# 1. A first program

The size and SHA-256 of a file. This is [`examples/digest.lun`](../../examples/digest.lun):

```lunitte
// The size and SHA-256 of a file: `lunitte run examples/digest.lun file`.
use std::{Digest, File};

fn report(path: Path) -> void ! IoError
    with cap::read(path)
{
    let file = try File::open(path, OpenMode::ReadOnly);
    defer file.close();

    let mut size: usize = 0;
    let mut hasher = Digest::sha256();
    for chunk in try file.stream(64 * 1024) {
        size = size + chunk.len();
        hasher.update(chunk);
    }
    let digest = hasher.finalize();
    emit (path, size, digest.encode(Encoding::Hex));
}

fn main(args: []Path) -> void ! IoError
    with cap::read(args[0])
{
    try report(args[0]);
}
```

```bash
lunitte run examples/digest.lun LICENSE
```

What to notice:

* `main` receives the arguments as paths, and declares `cap::read(args[0])`.
  Without it, `lunitte check` refuses the program.
* `! IoError` lists what can go wrong, and `try` passes it up. A failure that
  escapes `main` exits with code 1.
* `defer file.close();` closes the file however the function is left.
* `stream` reads in pieces, so a file larger than memory is no problem.

Try `lunitte build examples/digest.lun -o digest` for an executable that does the
same without `lunitte`.

Next: [reading a binary format](02-binary-format.md).

# 2. Reading a binary format

A `format` says what a file's bytes mean; `inspect` reads them. This is
[`examples/bitmap.lun`](../../examples/bitmap.lun):

```lunitte
// Reads the header of a Windows bitmap: `lunitte run examples/bitmap.lun a.bmp`.
use std::File;

format Bmp {
    mime: "image/bmp",
    ext:  ["bmp"],

    sig @0 { b"BM" }

    layout @2 {
        size:     u32le,
        reserved: u32le == 0,
        pixels:   u32le,
        header:   u32le,
        width:    i32le,
        height:   i32le,
        planes:   u16le == 1,
        depth:    u16le,
    }

    meta {
        bottom_up: layout.height > 0,
    }
}

fn main(args: []Path) -> void ! IoError
    with cap::read(args[0])
{
    let file = try File::open(args[0], OpenMode::ReadOnly);
    defer file.close();

    match inspect file using Bmp {
        Ok(image) -> emit (image.width, image.height, image.depth),
        Err(why) -> emit why,
    }
}
```

```bash
lunitte run examples/bitmap.lun picture.bmp
```

* `sig @0` is how the file is recognized; `layout @2` is what follows.
* `u32le`: in a file, a number says its byte order.
* `== 0` and `== 1` are checks. A file that fails one is not a `Bmp`.
* `meta` holds what is computed, not read.
* `inspect` returns `Ok(value)` or `Err(FormatError)`: a damaged file is a value
  to handle, not a crash.

The same declaration works without a program:

```bash
lunitte inspect examples/bitmap.lun Bmp picture.bmp
```

The bundled declarations are in [`formats/`](../../formats/README.md), and the
full model is in [binary formats](../language/binary-formats/README.md).

Next: [a project with tests](03-project-and-tests.md).

# 0005. Binary engine and formats

Status: Accepted

## Context

Reading two archive entries in turns expanded one of them again at every switch.
Every field a `format` read, cached or not, asked the system whether the file had
changed. `len(list)` in `meta` copied the list to count it, and `require` copied
the whole layout. `inspect` held each large field twice while handing it over.
Four limits were marked in the code as shortcuts.

## Decision

- Up to 16 archive entries, 256 MiB in all, stay expanded behind the one being
  read.
- The system is asked whether a file changed when the file is read again, when
  `inspect` ends and before a cursor reads. Bytes already in the cache are what
  the file held before.
- What `inspect` and a cursor give owns its bytes, whatever their size, unless
  the field is `@lazy`: then it is a `Binary` over that part of the file. The
  runtime keeps it as a file of its own, a window on the other, so slices,
  cursors and streams need nothing new in the heap or in compiled code. Making
  every large field lazy without being asked would change the type of fields
  programs already read.
- Every parsed value is kept, about 120 bytes each, up to 4 000 000; more is
  `ParseError::LimitExceeded`.
- Digests, directories, cursors and streams last until the program ends: about
  100 bytes for a digest and less for the others. Collecting them would have the
  collector trace handles in both ways of running.

## Consequences

- Inspecting a 500 MB PNG takes under 3 MB with `@lazy` on its chunk data, and
  1.5 GB without.
- Each `@lazy` field read adds a handle of the runtime, which lasts until the
  program ends.
- Adding `@lazy` to a field changes its type from `[]u8` to `Binary`, so code
  that used it as a list has to change.
- A range whose file changed stops the program when sliced or read with a
  cursor, as `binary()` does; a `stream` over it gives an `IoError`.
- A program that makes millions of digests or cursors pays about 100 MB a
  million.
- macOS keeps freed large blocks, so its figures for peak memory run higher than
  what the program holds.

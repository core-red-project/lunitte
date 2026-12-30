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
- A handle of the runtime (file, cursor, stream, digest, directory, archive) is
  an object of one word in the heap, holding its number. The collector keeps
  the list of those objects and, after a collection, the runtime frees every
  number no surviving object holds. Roots, `run` and compiled code need nothing
  new, and a number is given again only when nothing names it.

## Consequences

- Inspecting a 500 MB PNG takes under 3 MB with `@lazy` on its chunk data, and
  1.5 GB without.
- Adding `@lazy` to a field changes its type from `[]u8` to `Binary`, so code
  that used it as a list has to change.
- A range whose file changed stops the program when sliced or read with a
  cursor, as `binary()` does; a `stream` over it gives an `IoError`.
- A program that goes through millions of files, cursors or digests does not
  grow. Creating one allocates two words in the heap.
- A file the program opened and did not close is not freed: closing is the
  program's.
- macOS keeps freed large blocks, so its figures for peak memory run higher than
  what the program holds.

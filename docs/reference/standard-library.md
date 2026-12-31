# Standard Library Reference

Everything a program can use without declaring it. The signatures are those of
[`std.lun`](../../crates/lunitte-typecheck/src/std.lun), and a test checks that
each name there appears here. `use std::{File, Directory};` names what a file
uses.

`! E` is an error to take with `try` or `match`; `with cap::…` is a
[capability](../language/capabilities/README.md) the caller must hold.

## Statements and built-in functions

| Form | Does |
|---|---|
| `emit value` | Writes a value and a newline to standard output |
| `assert(condition)` | Stops the program if `false` |
| `Some(v)`, `None` | Build a `T?` |
| `Ok(v)`, `Err(e)` | In `match`, and `return Err(e)` |

## Lists and text

On `[]T`, `[N]T` and `[]u8` (`ByteView`):

| Member | Result |
|---|---|
| `len()`, `count()` | `usize` |
| `push(value)` | Appends; needs a `mut` list |
| `[i]`, `[a..b]` | An element, or a slice; out of range stops the program |
| `sum()` | `u64`, or `i64` for signed elements. Integers of up to 64 bits |
| `count(value)`, `find(value)` | How many are `value`; the position of the first, as `usize?` |
| `encode(Encoding::…)` | Bytes as `str` |

`str` has `len()` (in bytes) and `count()`. Numbers, `str` and `Ord` types have
`compare(other) -> i64`. `==` compares content and `===` identity.

## Files

| Type | Member |
|---|---|
| `Path` | A file or folder name. Comes from arguments, `walk` or an archive; has no members |
| `File` | `File::open(path: Path, mode: OpenMode) -> File ! IoError with cap::read(path)`, and `cap::write(path)` unless the mode is `OpenMode::ReadOnly` |
| | `close() ! IoError`, `flush() ! IoError` |
| | `write_all_at(offset: Offset, data: []u8) ! IoError, BoundsError`: overwrites, never grows |
| | `binary() -> Binary`, `stream(chunk: usize) -> Stream`, `path() -> Path` |
| | `matches(format) -> bool`: whether the signature is that of the format |
| `Directory` | `Directory::open(path: Path) -> Directory ! IoError with cap::read(path)` |
| | `walk() -> []File ! IoError`: regular files, links not followed; `close() ! IoError` |
| `Archive` | A ZIP. `Archive::open(path: Path) -> Archive ! IoError with cap::read(path)` |
| | `entries() -> []File`, `close() ! IoError` |

## Bytes

| Type | Member |
|---|---|
| `Binary` | `len() -> ByteCount`, `cursor() -> Cursor`, `stream(chunk: usize) -> Stream` |
| | `[i] -> u8 ! BoundsError`, `[a..b] -> []u8 ! BoundsError` |
| `Cursor` | `read<T>() -> T ! ParseError, BoundsError`, `peek<T>()` the same without moving |
| | `seek(position: Offset)`, `skip(count: Length)`, `align(boundary: Length)`, each `! BoundsError` |
| | `position() -> Offset`, `remaining() -> ByteCount` |
| `Stream` | `for chunk in try stream`: each chunk a `[]u8` |
| `Digest` | `Digest::sha256()`, `update(data: []u8)`, `finalize() -> [32]u8` |

`read<T>` takes a number with its byte order (`u16le`), any primitive of the
[binary model](../language/binary-formats/README.md), a `format`, or `[n]` of
them. `[n]utf8` is one text of `n` bytes.

## Formats and reports

| Type | Member |
|---|---|
| `Format` | A `format` named where a value goes, as in `file.matches(Png)`. Cannot be written as a type |
| `InspectReport` | `path: Path`, `identity: Identity`, `structure: Structure`, `meta: Metadata` |
| `Identity` | `sig: Signature`, `matches(format) -> bool` |
| `Structure` | `ok: bool`, `err: FormatError` |
| `Metadata`, `Signature` | Values to `emit` and compare |
| `Codec<T>` | Interface of a user codec: `decode(input) -> T ! ParseError`, `encode(value: T, out: &mut Writer) ! IoError` (not called yet) |
| `Writer` | What `encode` writes to; only as `&mut Writer` |

## Errors and other enums

| Enum | Variants |
|---|---|
| `IoError` | `NotFound`, `PermissionDenied`, `UnexpectedEof`, `ConcurrentModification`, `ClosedResource`, `Corrupted`, `Other` |
| `BoundsError` | `OutOfRange` |
| `ParseError` | `UnexpectedTag`, `InvalidLength`, `Truncated`, `LimitExceeded` |
| `IntegrityError` | `ChecksumMismatch` |
| `FormatError` | `Signature`, `Bounds`, `Parse`, `Integrity` |
| `OpenMode` | `ReadOnly`, `ReadWrite` |
| `Encoding` | `Hex`, `Utf8`, `Base64` |

## Interfaces

| Interface | |
|---|---|
| `Eq` | Every value has it; it cannot be implemented |
| `Ord` | `compare(&self, other: Self) -> i64`. Gives `<` `<=` `>` `>=` |
